//! Pareamento isolado em `ALPN atelier-pair/1`:
//! - `JanelaPareamento` (nasce fechada, TTL de 3 min, máx. 3 tentativas reservadas atomicamente,
//!   semáforo de 1 permissão serializando tentativas simultâneas, papel fixado pelo admin e
//!   consumo atômico de uso único do token QR);
//! - Código curto PAKE (`SPAKE2` sobre `Ed25519Group`) + SAS de 6 dígitos com envio prévio dos
//!   metadados do candidato e aprovação humana obrigatória nos dois lados;
//! - QR Code com fingerprint SHA-256 exato do certificado TLS (anti-MITM direto) + token efêmero
//!   + SVG + aprovação humana obrigatória no dispositivo confiável com nome, SO e papel;
//! - Troca final cifrada (`XChaCha20-Poly1305`) com compactação Base64: o servidor persiste o
//!   `Delegar` no log **antes** de enviar `PacoteBoasVindas` (nenhuma chave circula sem rastro no
//!   log — B3), o cliente valida e persiste chaveiro + catálogo **antes** de enviar `ACK`, e se o
//!   `ACK` não chegar o servidor revoga e rotaciona automaticamente o dispositivo recém-delegado.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use qrcode::{Color, EcLevel, QrCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Semaphore, oneshot};
use zeroize::Zeroize;

use super::tipos::{AtestadoVigencia, EnvelopeChave, ErroRede, PapelDispositivo, ResRede};
use super::transporte::{
    LIMITE_FRAME_CONTROLE, LIMITE_FRAME_PADRAO, conectar_tls_pareamento, decodificar_hex,
    escrever_json, hex_minusculo, igual_tempo_constante, ler_json,
};
use super::{PAREAMENTO_MAX_TENTATIVAS, PAREAMENTO_TTL_SEGS};

type HmacSha256 = Hmac<Sha256>;

/// Alfabeto sem caracteres visualmente ambíguos (`0/O/1/I/L`): 31 símbolos.
/// Com 9 caracteres (`XXX-XXX-XXX`), fornece `log2(31^9) ≈ 44,59` bits de entropia efetiva (`>= 40` bits).
pub const ALFABETO_CODIGO_CURTO: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

/// Comprimento do código curto sem hífens (9 símbolos -> ~44,59 bits de entropia).
pub const TAMANHO_CODIGO_CURTO: usize = 9;

/// Timeout rígido por frame de controle no protocolo de pareamento (2s).
pub const TIMEOUT_FRAME_PAREAMENTO: Duration = Duration::from_secs(2);

/// Timeout máximo de transferência do pacote cifrado de boas-vindas (5s).
pub const TIMEOUT_BOAS_VINDAS: Duration = Duration::from_secs(5);

const ID_SPAKE_SERVIDOR: &[u8] = b"atelier-pair-servidor-v1";
const ID_SPAKE_CLIENTE: &[u8] = b"atelier-pair-cliente-v1";
const INFO_SESSAO_PAKE: &[u8] = b"atelier-pake-sessao-v1";
const INFO_SESSAO_QR: &[u8] = b"atelier-qr-sessao-v1";
const CONTEXTO_SAS: &[u8] = b"atelier-sas-v1\0";
const CONTEXTO_PROVA_PAKE_CLI: &[u8] = b"atelier-pake-cli-v1";
const CONTEXTO_PROVA_PAKE_SRV: &[u8] = b"atelier-pake-srv-v1";
const CONTEXTO_PROVA_QR_CLI: &[u8] = b"atelier-qr-cli-v1";
const CONTEXTO_PROVA_QR_SRV: &[u8] = b"atelier-qr-srv-v1";
const AAD_DELEGACAO: &[u8] = b"atelier-pair-delegacao-v1";
pub(super) const AAD_BOAS_VINDAS: &[u8] = b"atelier-pair-boas-vindas-v1";
pub(super) const AAD_ACK_BOAS_VINDAS: &[u8] = b"atelier-pair-ack-v1";
pub(super) const AAD_COMMIT_SERVIDOR: &[u8] = b"atelier-pair-commit-srv-v1";

/// Payload JSON embutido no QR Code exibido pelo dispositivo confiável.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PayloadQrPareamento {
    pub v: u8,
    pub fp_sha256: String,
    pub token: String,
    pub enderecos: Vec<String>,
}

impl PayloadQrPareamento {
    /// Serializa o payload do QR em JSON compacto.
    pub fn to_json(&self) -> ResRede<String> {
        serde_json::to_string(self)
            .map_err(|e| ErroRede::FormatoInvalido(format!("falha ao serializar payload QR: {e}")))
    }

    /// Desserializa e valida versão, fingerprint (32 bytes hex) e token (32 bytes hex).
    pub fn from_json(json: &str) -> ResRede<Self> {
        let p: Self = serde_json::from_str(json)
            .map_err(|e| ErroRede::FormatoInvalido(format!("payload QR inválido: {e}")))?;
        if p.v != 1 {
            return Err(ErroRede::FormatoInvalido(format!(
                "versão de QR não suportada: {}",
                p.v
            )));
        }
        let _ = p.fingerprint_bytes()?;
        let _ = p.token_bytes()?;
        Ok(p)
    }

    pub fn fingerprint_bytes(&self) -> ResRede<[u8; 32]> {
        let bytes = decodificar_hex(&self.fp_sha256)?;
        bytes.try_into().map_err(|_| {
            ErroRede::FormatoInvalido("fp_sha256 no QR deve ter exatamente 32 bytes (64 hex)".into())
        })
    }

    pub fn token_bytes(&self) -> ResRede<[u8; 32]> {
        let bytes = decodificar_hex(&self.token)?;
        bytes.try_into().map_err(|_| {
            ErroRede::FormatoInvalido("token no QR deve ter exatamente 32 bytes (64 hex)".into())
        })
    }
}

/// Dados exibidos na UI do dispositivo confiável uma única vez ao abrir a janela de pareamento.
#[derive(Clone, Debug)]
pub struct DadosJanelaPareamento {
    /// Código curto formatado `XXX-XXX-XXX` (~44,6 bits de entropia, sem `0/O/1/I/L`).
    pub codigo_curto: String,
    /// Payload estruturado do QR Code.
    pub payload_qr: PayloadQrPareamento,
    /// JSON exato embutido no QR Code.
    pub payload_qr_json: String,
    /// SVG pronto para exibição na tela do dispositivo confiável.
    pub qr_svg: String,
    /// Duração configurada para esta janela.
    pub ttl: Duration,
    /// Papel fixado pelo admin ao abrir esta janela.
    pub papel_autorizado: PapelDispositivo,
}

/// Solicitação enviada pelo novo dispositivo com seus metadados e chaves públicas.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SolicitacaoDelegacao {
    pub device_id: String,
    pub device_pub: [u8; 32],
    pub x25519_pub: [u8; 32],
    pub nome: String,
    pub papel: PapelDispositivo,
    pub os: String,
    #[serde(default)]
    pub agentes_disponiveis: Vec<String>,
}

/// Pacote de boas-vindas entregue cifrado ao novo dispositivo após aprovação humana.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PacoteBoasVindas {
    pub dono_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atestado: Option<AtestadoVigencia>,
    #[serde(default)]
    pub envelopes: Vec<EnvelopeChave>,
    #[serde(default)]
    pub enderecos_pares: Vec<String>,
    #[serde(default, with = "super::tipos::serde_bytes_b64")]
    pub payload_extra: Vec<u8>,
}

/// Canal de interação humana no lado cliente (PAKE) para exibição e confirmação do SAS de 6 dígitos.
pub struct ConfirmacaoSas {
    /// O protocolo envia o SAS de 6 dígitos aqui assim que o PAKE conclui.
    pub tx_sas: oneshot::Sender<String>,
    /// A UI (ou teste) responde `true` para confirmar ou `false` para rejeitar.
    pub rx_confirmacao: oneshot::Receiver<bool>,
}

/// Metadados do candidato entregues à UI do dispositivo confiável para aprovação humana obrigatória.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PedidoAprovacaoPareamento {
    /// `"pake"` ou `"qr"`.
    pub metodo: String,
    /// `Some("123456")` no fluxo PAKE; `None` no fluxo QR.
    pub sas: Option<String>,
    pub candidato_nome: String,
    pub candidato_os: String,
    pub papel: PapelDispositivo,
}

/// Canal de aprovação humana obrigatória no dispositivo confiável (tanto PAKE quanto QR).
pub struct AprovacaoServidor {
    /// O protocolo envia nome, SO, papel, método e SAS (se PAKE) aqui antes de aprovar.
    pub tx_pedido: oneshot::Sender<PedidoAprovacaoPareamento>,
    /// A UI (ou teste) responde `true` para aprovar ou `false` para rejeitar.
    pub rx_aprovacao: oneshot::Receiver<bool>,
}

struct EstadoJanela {
    aberta: bool,
    expira_em: Option<Instant>,
    tentativas_usadas: u8,
    tentativas_falhas: u8,
    codigo_normalizado: String,
    token_qr: [u8; 32],
    token_qr_consumido: bool,
    papel_autorizado: PapelDispositivo,
    workspaces_autorizados: Vec<String>,
}

impl Default for EstadoJanela {
    fn default() -> Self {
        Self {
            aberta: false,
            expira_em: None,
            tentativas_usadas: 0,
            tentativas_falhas: 0,
            codigo_normalizado: String::new(),
            token_qr: [0u8; 32],
            token_qr_consumido: false,
            papel_autorizado: PapelDispositivo::Par,
            workspaces_autorizados: Vec::new(),
        }
    }
}

impl EstadoJanela {
    fn limpar_e_fechar(&mut self) {
        self.aberta = false;
        self.expira_em = None;
        self.codigo_normalizado.zeroize();
        self.codigo_normalizado.clear();
        self.token_qr.zeroize();
        self.token_qr_consumido = true;
        self.workspaces_autorizados.clear();
    }

    fn verificar_vigencia(&mut self) -> bool {
        if !self.aberta {
            return false;
        }
        let expirada = self
            .expira_em
            .map(|exp| Instant::now() > exp)
            .unwrap_or(true);
        if expirada || self.tentativas_falhas >= PAREAMENTO_MAX_TENTATIVAS {
            self.limpar_e_fechar();
            return false;
        }
        true
    }
}

impl Drop for EstadoJanela {
    fn drop(&mut self) {
        self.limpar_e_fechar();
    }
}

/// Controlador thread-safe da janela explícita de pareamento (`ALPN atelier-pair/1`).
///
/// Nasce sempre **fechada**; abre somente sob ação explícita do admin com papel fixado,
/// serializa tentativas simultâneas via semáforo de 1 permissão, consome o token QR
/// atomicamente (uso único) e fecha automaticamente ao expirar o TTL (3 min), atingir
/// 3 tentativas ou concluir.
#[derive(Clone)]
pub struct JanelaPareamento {
    estado: Arc<Mutex<EstadoJanela>>,
    semaforo: Arc<Semaphore>,
}

impl Default for JanelaPareamento {
    fn default() -> Self {
        Self {
            estado: Arc::new(Mutex::new(EstadoJanela::default())),
            semaforo: Arc::new(Semaphore::new(1)),
        }
    }
}

impl JanelaPareamento {
    /// Cria uma janela inicialmente **fechada**.
    pub fn nova_fechada() -> Self {
        Self::default()
    }

    /// Abre a janela com o TTL padrão (`PAREAMENTO_TTL_SEGS` = 180s) e papel fixado pelo admin.
    pub fn abrir(
        &self,
        cert_fingerprint_sha256: [u8; 32],
        enderecos: Vec<String>,
        papel_autorizado: PapelDispositivo,
    ) -> ResRede<DadosJanelaPareamento> {
        self.abrir_com_opcoes(
            Duration::from_secs(PAREAMENTO_TTL_SEGS),
            cert_fingerprint_sha256,
            enderecos,
            papel_autorizado,
            Vec::new(),
        )
    }

    /// Abre a janela com TTL, papel e lista opcional de bancadas autorizadas (usada para `Companion`).
    pub fn abrir_com_opcoes(
        &self,
        ttl: Duration,
        cert_fingerprint_sha256: [u8; 32],
        enderecos: Vec<String>,
        papel_autorizado: PapelDispositivo,
        workspaces_autorizados: Vec<String>,
    ) -> ResRede<DadosJanelaPareamento> {
        let codigo_formatado = gerar_codigo_curto()?;
        let codigo_norm = normalizar_codigo_curto(&codigo_formatado)?;

        let mut token = [0u8; 32];
        getrandom::getrandom(&mut token)
            .map_err(|e| ErroRede::Cripto(format!("falha no CSPRNG ao gerar token QR: {e}")))?;

        let payload_qr = PayloadQrPareamento {
            v: 1,
            fp_sha256: hex_minusculo(&cert_fingerprint_sha256),
            token: hex_minusculo(&token),
            enderecos,
        };
        let payload_qr_json = payload_qr.to_json()?;
        let qr_svg = gerar_svg_qr(&payload_qr_json)?;

        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        guarda.limpar_e_fechar();
        guarda.aberta = true;
        guarda.expira_em = Some(Instant::now() + ttl);
        guarda.tentativas_usadas = 0;
        guarda.tentativas_falhas = 0;
        guarda.codigo_normalizado = codigo_norm;
        guarda.token_qr = token;
        guarda.token_qr_consumido = false;
        guarda.papel_autorizado = papel_autorizado;
        guarda.workspaces_autorizados = workspaces_autorizados;

        token.zeroize();

        Ok(DadosJanelaPareamento {
            codigo_curto: codigo_formatado,
            payload_qr,
            payload_qr_json,
            qr_svg,
            ttl,
            papel_autorizado,
        })
    }

    /// Fecha a janela imediatamente e zera o código curto e o token da RAM.
    pub fn fechar(&self) {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        guarda.limpar_e_fechar();
    }

    /// Informa se a janela está atualmente aberta, dentro do TTL e com tentativas disponíveis.
    pub fn esta_aberta(&self) -> bool {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        guarda.verificar_vigencia()
    }

    /// Retorna o papel fixado pelo admin na janela aberta, se vigente.
    pub fn papel_autorizado(&self) -> Option<PapelDispositivo> {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if guarda.verificar_vigencia() {
            Some(guarda.papel_autorizado)
        } else {
            None
        }
    }

    /// Retorna a lista de `bancada_id`s autorizadas na janela atual (relevante para `Companion`).
    pub fn workspaces_autorizados(&self) -> Vec<String> {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if guarda.verificar_vigencia() {
            guarda.workspaces_autorizados.clone()
        } else {
            Vec::new()
        }
    }

    /// Retorna o tempo restante da janela aberta, ou `None` se fechada/expirada.
    pub fn tempo_restante(&self) -> Option<Duration> {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if !guarda.verificar_vigencia() {
            return None;
        }
        guarda
            .expira_em
            .and_then(|exp| exp.checked_duration_since(Instant::now()))
    }

    /// Retorna quantas tentativas falhas já ocorreram na janela atual.
    pub fn tentativas_falhas(&self) -> u8 {
        let guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        guarda.tentativas_falhas
    }

    /// Retorna quantas tentativas ainda restam antes do encerramento automático.
    pub fn tentativas_restantes(&self) -> u8 {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if !guarda.verificar_vigencia() {
            return 0;
        }
        PAREAMENTO_MAX_TENTATIVAS.saturating_sub(guarda.tentativas_usadas)
    }

    /// Registra uma tentativa falha; ao atingir `PAREAMENTO_MAX_TENTATIVAS` (3),
    /// fecha a janela automaticamente e zera os segredos efêmeros.
    pub fn registrar_falha(&self) -> u8 {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        guarda.tentativas_falhas = guarda.tentativas_falhas.saturating_add(1);
        let falhas = guarda.tentativas_falhas;
        if falhas >= PAREAMENTO_MAX_TENTATIVAS || guarda.tentativas_usadas >= PAREAMENTO_MAX_TENTATIVAS
        {
            guarda.limpar_e_fechar();
        }
        falhas
    }

    /// Reserva atomicamente uma tentativa na entrada, retornando snapshot dos segredos e papel.
    fn reservar_tentativa(&self) -> ResRede<(String, [u8; 32], bool, PapelDispositivo, Duration)> {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if !guarda.verificar_vigencia() || guarda.tentativas_usadas >= PAREAMENTO_MAX_TENTATIVAS {
            guarda.limpar_e_fechar();
            return Err(ErroRede::Pareamento(
                "janela de pareamento está fechada, expirada ou sem tentativas restantes".into(),
            ));
        }
        guarda.tentativas_usadas = guarda.tentativas_usadas.saturating_add(1);
        let restante = guarda
            .expira_em
            .and_then(|e| e.checked_duration_since(Instant::now()))
            .unwrap_or(Duration::ZERO);
        Ok((
            guarda.codigo_normalizado.clone(),
            guarda.token_qr,
            guarda.token_qr_consumido,
            guarda.papel_autorizado,
            restante,
        ))
    }

    /// Consome o token QR atomicamente (uso único garantido) e zera o segredo em RAM.
    fn consumir_token_qr(&self) -> ResRede<()> {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if !guarda.verificar_vigencia() {
            return Err(ErroRede::Pareamento(
                "janela de pareamento fechada ou expirada".into(),
            ));
        }
        if guarda.token_qr_consumido {
            return Err(ErroRede::Pareamento(
                "token QR já foi consumido (uso único)".into(),
            ));
        }
        guarda.token_qr_consumido = true;
        guarda.token_qr.zeroize();
        Ok(())
    }

    /// Confirma que a janela não foi cancelada nem expirou antes de emitir `PacoteBoasVindas`.
    fn garantir_aberta_para_emissao(&self) -> ResRede<()> {
        let mut guarda = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if !guarda.verificar_vigencia() {
            return Err(ErroRede::Pareamento(
                "janela de pareamento foi fechada ou expirou antes da conclusão".into(),
            ));
        }
        Ok(())
    }
}

/// Gera código curto de 9 caracteres sem `0/O/1/I/L` (~44,6 bits de entropia) com rejection sampling.
pub fn gerar_codigo_curto() -> ResRede<String> {
    let base = ALFABETO_CODIGO_CURTO.len(); // 31
    let limite_uniforme = (256 / base) * base; // 248 (elimina modulo bias)

    let mut chars = String::with_capacity(TAMANHO_CODIGO_CURTO + 2);
    let mut gerado = 0usize;
    let mut buf = [0u8; 32];

    while gerado < TAMANHO_CODIGO_CURTO {
        getrandom::getrandom(&mut buf)
            .map_err(|e| ErroRede::Cripto(format!("falha no CSPRNG ao gerar código curto: {e}")))?;
        for &b in &buf {
            if (b as usize) < limite_uniforme {
                if gerado > 0 && gerado % 3 == 0 {
                    chars.push('-');
                }
                chars.push(ALFABETO_CODIGO_CURTO[(b as usize) % base] as char);
                gerado += 1;
                if gerado == TAMANHO_CODIGO_CURTO {
                    break;
                }
            }
        }
    }

    buf.zeroize();
    Ok(chars)
}

/// Normaliza um código curto digitado pelo usuário (maiúsculas, remove espaços/hífens, valida alfabeto).
pub fn normalizar_codigo_curto(entrada: &str) -> ResRede<String> {
    let mut limpo = String::with_capacity(TAMANHO_CODIGO_CURTO);
    for ch in entrada.chars() {
        if ch == '-' || ch.is_whitespace() {
            continue;
        }
        let upper = ch.to_ascii_uppercase();
        if !upper.is_ascii() || !ALFABETO_CODIGO_CURTO.contains(&(upper as u8)) {
            return Err(ErroRede::Pareamento(format!(
                "caractere inválido no código de pareamento: '{ch}'"
            )));
        }
        limpo.push(upper);
    }

    if limpo.len() != TAMANHO_CODIGO_CURTO {
        return Err(ErroRede::Pareamento(format!(
            "código de pareamento deve ter {TAMANHO_CODIGO_CURTO} caracteres (recebido {})",
            limpo.len()
        )));
    }
    Ok(limpo)
}

/// Largura da margem branca exigida pela especificação do QR Code.
const MARGEM_QR_MODULOS: usize = 4;

/// Renderiza um QR Code em SVG limpo usando `qrcode::QrCode` (sem depender de features extras).
///
/// O nível de correção `L` permite usar menos módulos, ampliando cada módulo na tela.
pub fn gerar_svg_qr(conteudo: &str) -> ResRede<String> {
    let code = QrCode::with_error_correction_level(conteudo.as_bytes(), EcLevel::L)
        .map_err(|e| ErroRede::FormatoInvalido(format!("falha ao codificar QR Code: {e}")))?;
    let largura = code.width();
    let margem = MARGEM_QR_MODULOS;
    let tamanho_total = largura + 2 * margem;

    let mut path_dados = String::with_capacity(largura * largura * 6);
    for y in 0..largura {
        for x in 0..largura {
            if code[(x, y)] == Color::Dark {
                let px = x + margem;
                let py = y + margem;
                path_dados.push_str(&format!("M{px},{py}h1v1h-1z"));
            }
        }
    }

    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {tamanho_total} {tamanho_total}" shape-rendering="crispEdges"><rect width="100%" height="100%" fill="#ffffff"/><path d="{path_dados}" fill="#000000"/></svg>"##
    ))
}

/// Deriva deterministicamente o SAS de 6 dígitos (`000000..999999`) a partir do segredo PAKE,
/// do `tls_exporter` e das mensagens SPAKE2 (`msg_a` do servidor e `msg_b` do cliente).
pub fn derivar_sas_6_digitos(
    chave_pake: &[u8],
    tls_exporter: &[u8; 32],
    msg_a: &[u8],
    msg_b: &[u8],
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CONTEXTO_SAS);
    hasher.update(&(chave_pake.len() as u32).to_be_bytes());
    hasher.update(chave_pake);
    hasher.update(tls_exporter);
    hasher.update(&(msg_a.len() as u32).to_be_bytes());
    hasher.update(msg_a);
    hasher.update(&(msg_b.len() as u32).to_be_bytes());
    hasher.update(msg_b);
    let hash = hasher.finalize();
    let n = u32::from_be_bytes([
        hash.as_bytes()[0],
        hash.as_bytes()[1],
        hash.as_bytes()[2],
        hash.as_bytes()[3],
    ]);
    format!("{:06}", n % 1_000_000)
}

#[derive(Serialize, Deserialize)]
enum InicioPareamento {
    Pake {
        #[serde(with = "super::tipos::serde_bytes_b64")]
        msg_cliente: Vec<u8>,
    },
    Qr {
        prova_token: [u8; 32],
    },
}

#[derive(Serialize, Deserialize)]
struct RespostaPakeMsg {
    #[serde(with = "super::tipos::serde_bytes_b64")]
    msg_servidor: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct ProvaSessao {
    mac: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct FrameConfirmacaoSas {
    aceito: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct FrameAckBoasVindas {
    pub(super) recebido: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct EnvelopeCifrado {
    nonce: [u8; 24],
    #[serde(with = "super::tipos::serde_bytes_b64")]
    ciphertext: Vec<u8>,
}

pub(super) async fn ler_json_com_timeout<R: AsyncRead + Unpin, T: DeserializeOwned>(
    reader: &mut R,
    limite: usize,
    prazo: Duration,
    contexto: &str,
) -> ResRede<T> {
    tokio::time::timeout(prazo, ler_json(reader, limite))
        .await
        .map_err(|_| ErroRede::Timeout(format!("tempo esgotado ({contexto})")))?
}

pub(super) async fn escrever_json_com_timeout<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    valor: &T,
    limite: usize,
    prazo: Duration,
    contexto: &str,
) -> ResRede<()> {
    tokio::time::timeout(prazo, escrever_json(writer, valor, limite))
        .await
        .map_err(|_| ErroRede::Timeout(format!("tempo esgotado ({contexto})")))?
}

fn derivar_chave_sessao_pake(
    chave_pake: &[u8],
    tls_exporter: &[u8; 32],
    msg_a: &[u8],
    msg_b: &[u8],
) -> ResRede<[u8; 32]> {
    let hk = Hkdf::<Sha256>::new(Some(tls_exporter), chave_pake);
    let mut info = Vec::with_capacity(INFO_SESSAO_PAKE.len() + 8 + msg_a.len() + msg_b.len());
    info.extend_from_slice(INFO_SESSAO_PAKE);
    info.extend_from_slice(&(msg_a.len() as u32).to_be_bytes());
    info.extend_from_slice(msg_a);
    info.extend_from_slice(&(msg_b.len() as u32).to_be_bytes());
    info.extend_from_slice(msg_b);
    let mut chave = [0u8; 32];
    hk.expand(&info, &mut chave)
        .map_err(|e| ErroRede::Cripto(format!("falha HKDF na sessão PAKE: {e}")))?;
    Ok(chave)
}

fn derivar_chave_sessao_qr(token: &[u8; 32], tls_exporter: &[u8; 32]) -> ResRede<[u8; 32]> {
    let hk = Hkdf::<Sha256>::new(Some(tls_exporter), token);
    let mut chave = [0u8; 32];
    hk.expand(INFO_SESSAO_QR, &mut chave)
        .map_err(|e| ErroRede::Cripto(format!("falha HKDF na sessão QR: {e}")))?;
    Ok(chave)
}

fn calcular_mac_pareamento(chave: &[u8; 32], contexto: &[u8], tls_exporter: &[u8; 32]) -> [u8; 32] {
    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(chave).expect("HMAC-SHA256 aceita chave de 32 bytes");
    mac.update(contexto);
    mac.update(tls_exporter);
    let res = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&res);
    out
}

pub(super) fn montar_aad_pareamento(contexto: &[u8], tls_exporter: &[u8; 32]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(contexto.len() + 32);
    aad.extend_from_slice(contexto);
    aad.extend_from_slice(tls_exporter);
    aad
}

pub(super) fn cifrar_json<T: Serialize>(
    chave: &[u8; 32],
    aad: &[u8],
    valor: &T,
) -> ResRede<EnvelopeCifrado> {
    let plaintext = serde_json::to_vec(valor)
        .map_err(|e| ErroRede::FormatoInvalido(format!("falha ao serializar payload cifrado: {e}")))?;
    let mut nonce_bytes = [0u8; 24];
    getrandom::getrandom(&mut nonce_bytes)
        .map_err(|e| ErroRede::Cripto(format!("falha no CSPRNG para nonce AEAD: {e}")))?;
    let cipher = XChaCha20Poly1305::new(chave.into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce_bytes),
            Payload {
                msg: &plaintext,
                aad,
            },
        )
        .map_err(|_| ErroRede::Cripto("falha ao cifrar payload de pareamento".into()))?;
    Ok(EnvelopeCifrado {
        nonce: nonce_bytes,
        ciphertext,
    })
}

pub(super) fn decifrar_json<T: DeserializeOwned>(
    chave: &[u8; 32],
    aad: &[u8],
    envelope: &EnvelopeCifrado,
) -> ResRede<T> {
    let cipher = XChaCha20Poly1305::new(chave.into());
    let plaintext = cipher
        .decrypt(
            XNonce::from_slice(&envelope.nonce),
            Payload {
                msg: &envelope.ciphertext,
                aad,
            },
        )
        .map_err(|_| ErroRede::Cripto("falha ao autenticar/decifrar payload de pareamento".into()))?;
    serde_json::from_slice(&plaintext)
        .map_err(|e| ErroRede::FormatoInvalido(format!("JSON inválido dentro do envelope: {e}")))
}

/// Resultado retornado ao servidor confiável após concluir um pareamento com sucesso.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultadoPareamentoServidor {
    pub solicitacao: SolicitacaoDelegacao,
    /// `Some(sas)` quando ocorreu via código curto PAKE; `None` quando ocorreu via QR Code.
    pub sas_confirmado: Option<String>,
}

/// Atende uma conexão `ALPN atelier-pair/1` no lado servidor (dispositivo confiável).
///
/// Regras de segurança (C3 + A7 + B3):
/// - Serializa tentativas simultâneas via semáforo da `JanelaPareamento` (1 permissão);
/// - Reserva a tentativa atomicamente na entrada e consome o token QR atomicamente (uso único);
/// - Valida o papel solicitado contra o `papel_autorizado` fixado pelo admin (`ErroRede::NaoAutorizado`);
/// - Exige aprovação humana explícita com `candidato_nome`, `candidato_os` e `papel` em **AMBOS**
///   os fluxos (PAKE e QR), respeitando o tempo restante da janela;
/// - Aplica timeouts (`TIMEOUT_FRAME_PAREAMENTO` = 2s) em todos os frames de controle;
/// - **B3:** Invoca `emitir_delegacao` (persistindo o `Delegar` no log/catálogo) **ANTES** de
///   enviar `PacoteBoasVindas` ao cliente, garantindo que nenhuma chave circule sem rastro;
/// - Aguarda `FrameAckBoasVindas` cifrado do cliente (que só o envia após validar e persistir
///   chaveiro + catálogo). Se o envio ou o `ACK` falhar, invoca `ao_falhar_ack` para revogar e
///   rotacionar automaticamente o dispositivo recém-delegado.
pub async fn atender_pareamento_servidor<S, T, F, FutF, G, FutG>(
    mut stream: S,
    tls_exporter: [u8; 32],
    janela: &JanelaPareamento,
    aprovacao: AprovacaoServidor,
    emitir_delegacao: F,
    ao_falhar_ack: G,
) -> ResRede<ResultadoPareamentoServidor>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(&SolicitacaoDelegacao) -> FutF,
    FutF: Future<Output = ResRede<(PacoteBoasVindas, T)>>,
    G: FnOnce(T) -> FutG,
    FutG: Future<Output = ()>,
{
    let prazo_semaforo = janela
        .tempo_restante()
        .unwrap_or(Duration::ZERO)
        .min(TIMEOUT_FRAME_PAREAMENTO);
    let _permissao = tokio::time::timeout(prazo_semaforo, janela.semaforo.acquire())
        .await
        .map_err(|_| ErroRede::Timeout("outra tentativa de pareamento já está em andamento".into()))?
        .map_err(|_| ErroRede::Pareamento("semáforo de pareamento encerrado".into()))?;

    let (mut codigo_norm, mut token_qr, token_qr_consumido, papel_autorizado, _restante_inicial) =
        janela.reservar_tentativa()?;

    let inicio: InicioPareamento = match ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "leitura de InicioPareamento",
    )
    .await
    {
        Ok(m) => m,
        Err(e) => {
            codigo_norm.zeroize();
            token_qr.zeroize();
            janela.registrar_falha();
            return Err(e);
        }
    };

    let (mut chave_sessao, solicitacao, sas_confirmado) = match inicio {
        InicioPareamento::Pake { msg_cliente } => {
            let (estado_srv, msg_servidor) = Spake2::<Ed25519Group>::start_a(
                &Password::new(codigo_norm.as_bytes()),
                &Identity::new(ID_SPAKE_SERVIDOR),
                &Identity::new(ID_SPAKE_CLIENTE),
            );
            codigo_norm.zeroize();
            token_qr.zeroize();

            let mut chave_pake = match estado_srv.finish(&msg_cliente) {
                Ok(k) => k,
                Err(_) => {
                    janela.registrar_falha();
                    return Err(ErroRede::Pareamento(
                        "mensagem PAKE inválida recebida do cliente".into(),
                    ));
                }
            };

            let mut chave_sessao = derivar_chave_sessao_pake(
                &chave_pake,
                &tls_exporter,
                &msg_servidor,
                &msg_cliente,
            )?;

            // Envia apenas msg_servidor; o cliente prova o segredo primeiro (evita ataque offline).
            if let Err(e) = escrever_json_com_timeout(
                &mut stream,
                &RespostaPakeMsg {
                    msg_servidor: msg_servidor.clone(),
                },
                LIMITE_FRAME_CONTROLE,
                TIMEOUT_FRAME_PAREAMENTO,
                "envio RespostaPakeMsg",
            )
            .await
            {
                chave_pake.zeroize();
                chave_sessao.zeroize();
                janela.registrar_falha();
                return Err(e);
            }

            // Recebe e valida prova do cliente.
            let prova_cli: ProvaSessao = match ler_json_com_timeout(
                &mut stream,
                LIMITE_FRAME_CONTROLE,
                TIMEOUT_FRAME_PAREAMENTO,
                "leitura ProvaSessao cliente",
            )
            .await
            {
                Ok(p) => p,
                Err(e) => {
                    chave_pake.zeroize();
                    chave_sessao.zeroize();
                    janela.registrar_falha();
                    return Err(e);
                }
            };
            let esperado_cli =
                calcular_mac_pareamento(&chave_sessao, CONTEXTO_PROVA_PAKE_CLI, &tls_exporter);
            if !igual_tempo_constante(&prova_cli.mac, &esperado_cli) {
                chave_pake.zeroize();
                chave_sessao.zeroize();
                let falhas = janela.registrar_falha();
                return Err(ErroRede::Pareamento(format!(
                    "código de pareamento incorreto (tentativa {falhas}/{PAREAMENTO_MAX_TENTATIVAS})"
                )));
            }

            // Envia prova do servidor.
            let prova_srv = ProvaSessao {
                mac: calcular_mac_pareamento(&chave_sessao, CONTEXTO_PROVA_PAKE_SRV, &tls_exporter),
            };
            if let Err(e) = escrever_json_com_timeout(
                &mut stream,
                &prova_srv,
                LIMITE_FRAME_CONTROLE,
                TIMEOUT_FRAME_PAREAMENTO,
                "envio ProvaSessao servidor",
            )
            .await
            {
                chave_pake.zeroize();
                chave_sessao.zeroize();
                return Err(e);
            }

            // Deriva SAS de 6 dígitos e zera `chave_pake`.
            let sas =
                derivar_sas_6_digitos(&chave_pake, &tls_exporter, &msg_servidor, &msg_cliente);
            chave_pake.zeroize();

            // C3: Recebe os metadados cifrados (`SolicitacaoDelegacao`) ANTES de exibir o SAS na UI!
            let env_del: EnvelopeCifrado = match ler_json_com_timeout(
                &mut stream,
                LIMITE_FRAME_CONTROLE,
                TIMEOUT_FRAME_PAREAMENTO,
                "leitura SolicitacaoDelegacao PAKE",
            )
            .await
            {
                Ok(e) => e,
                Err(e) => {
                    chave_sessao.zeroize();
                    return Err(e);
                }
            };
            let aad_del = montar_aad_pareamento(AAD_DELEGACAO, &tls_exporter);
            let solicitacao: SolicitacaoDelegacao =
                match decifrar_json(&chave_sessao, &aad_del, &env_del) {
                    Ok(s) => s,
                    Err(e) => {
                        chave_sessao.zeroize();
                        return Err(e);
                    }
                };

            // C3: O papel é fixado exclusivamente pelo admin ao abrir a janela!
            if solicitacao.papel != papel_autorizado {
                chave_sessao.zeroize();
                return Err(ErroRede::NaoAutorizado(format!(
                    "papel solicitado ('{}') diverge do papel autorizado pelo admin ('{}')",
                    solicitacao.papel.as_str(),
                    papel_autorizado.as_str()
                )));
            }

            // Envia pedido completo (SAS + nome + SO + papel) para aprovação humana no servidor.
            let _ = aprovacao.tx_pedido.send(PedidoAprovacaoPareamento {
                metodo: "pake".into(),
                sas: Some(sas.clone()),
                candidato_nome: solicitacao.nome.clone(),
                candidato_os: solicitacao.os.clone(),
                papel: solicitacao.papel,
            });

            let prazo_aprov = janela.tempo_restante().unwrap_or(Duration::ZERO);
            let aceito_local = match tokio::time::timeout(prazo_aprov, aprovacao.rx_aprovacao).await
            {
                Ok(Ok(v)) => v,
                _ => false,
            };

            let aad_sas = montar_aad_pareamento(b"atelier-sas-confirm-srv", &tls_exporter);
            let env_local = cifrar_json(
                &chave_sessao,
                &aad_sas,
                &FrameConfirmacaoSas {
                    aceito: aceito_local,
                },
            )?;
            let _ = escrever_json_com_timeout(
                &mut stream,
                &env_local,
                LIMITE_FRAME_CONTROLE,
                TIMEOUT_FRAME_PAREAMENTO,
                "envio confirmação SAS servidor",
            )
            .await;

            if !aceito_local {
                chave_sessao.zeroize();
                return Err(ErroRede::Pareamento(
                    "pareamento cancelado: SAS não confirmado localmente".into(),
                ));
            }

            // Aguarda confirmação do cliente (limitada ao tempo restante da janela).
            let prazo_cli = janela
                .tempo_restante()
                .unwrap_or(Duration::ZERO)
                .max(TIMEOUT_FRAME_PAREAMENTO);
            let env_cli: EnvelopeCifrado = match ler_json_com_timeout(
                &mut stream,
                LIMITE_FRAME_CONTROLE,
                prazo_cli,
                "leitura confirmação SAS cliente",
            )
            .await
            {
                Ok(e) => e,
                Err(e) => {
                    chave_sessao.zeroize();
                    return Err(e);
                }
            };
            let aad_sas_cli = montar_aad_pareamento(b"atelier-sas-confirm-cli", &tls_exporter);
            let conf_cli: FrameConfirmacaoSas =
                match decifrar_json(&chave_sessao, &aad_sas_cli, &env_cli) {
                    Ok(c) => c,
                    Err(e) => {
                        chave_sessao.zeroize();
                        return Err(e);
                    }
                };
            if !conf_cli.aceito {
                chave_sessao.zeroize();
                return Err(ErroRede::Pareamento(
                    "pareamento cancelado: SAS rejeitado pelo novo dispositivo".into(),
                ));
            }

            (chave_sessao, solicitacao, Some(sas))
        }
        InicioPareamento::Qr { prova_token } => {
            codigo_norm.zeroize();
            if token_qr_consumido {
                token_qr.zeroize();
                janela.registrar_falha();
                return Err(ErroRede::Pareamento(
                    "token QR já foi utilizado (uso único)".into(),
                ));
            }
            let esperado =
                calcular_mac_pareamento(&token_qr, CONTEXTO_PROVA_QR_CLI, &tls_exporter);
            if !igual_tempo_constante(&prova_token, &esperado) {
                token_qr.zeroize();
                let falhas = janela.registrar_falha();
                return Err(ErroRede::Pareamento(format!(
                    "token QR inválido (tentativa {falhas}/{PAREAMENTO_MAX_TENTATIVAS})"
                )));
            }

            // A7: Consome o token QR atomicamente assim que validado (uso único real!).
            if let Err(e) = janela.consumir_token_qr() {
                token_qr.zeroize();
                return Err(e);
            }

            let prova_srv = ProvaSessao {
                mac: calcular_mac_pareamento(&token_qr, CONTEXTO_PROVA_QR_SRV, &tls_exporter),
            };
            let mut chave_sessao = derivar_chave_sessao_qr(&token_qr, &tls_exporter)?;
            token_qr.zeroize();

            if let Err(e) = escrever_json_com_timeout(
                &mut stream,
                &prova_srv,
                LIMITE_FRAME_CONTROLE,
                TIMEOUT_FRAME_PAREAMENTO,
                "envio ProvaSessao QR",
            )
            .await
            {
                chave_sessao.zeroize();
                return Err(e);
            }

            // Recebe SolicitacaoDelegacao cifrada pela chave de sessão QR.
            let env_del: EnvelopeCifrado = match ler_json_com_timeout(
                &mut stream,
                LIMITE_FRAME_CONTROLE,
                TIMEOUT_FRAME_PAREAMENTO,
                "leitura SolicitacaoDelegacao QR",
            )
            .await
            {
                Ok(e) => e,
                Err(e) => {
                    chave_sessao.zeroize();
                    return Err(e);
                }
            };
            let aad_del = montar_aad_pareamento(AAD_DELEGACAO, &tls_exporter);
            let solicitacao: SolicitacaoDelegacao =
                match decifrar_json(&chave_sessao, &aad_del, &env_del) {
                    Ok(s) => s,
                    Err(e) => {
                        chave_sessao.zeroize();
                        return Err(e);
                    }
                };

            // C3: Papel fixado exclusivamente pelo admin ao abrir a janela!
            if solicitacao.papel != papel_autorizado {
                chave_sessao.zeroize();
                return Err(ErroRede::NaoAutorizado(format!(
                    "papel solicitado ('{}') diverge do papel autorizado pelo admin ('{}')",
                    solicitacao.papel.as_str(),
                    papel_autorizado.as_str()
                )));
            }

            // C3: Aprovação humana obrigatória TAMBÉM no fluxo QR (nunca emite boas-vindas sem aprovação!).
            let _ = aprovacao.tx_pedido.send(PedidoAprovacaoPareamento {
                metodo: "qr".into(),
                sas: None,
                candidato_nome: solicitacao.nome.clone(),
                candidato_os: solicitacao.os.clone(),
                papel: solicitacao.papel,
            });

            let prazo_aprov = janela.tempo_restante().unwrap_or(Duration::ZERO);
            let aceito_local = match tokio::time::timeout(prazo_aprov, aprovacao.rx_aprovacao).await
            {
                Ok(Ok(v)) => v,
                _ => false,
            };

            let aad_qr_aprov = montar_aad_pareamento(b"atelier-qr-aprov-srv", &tls_exporter);
            let env_aprov = cifrar_json(
                &chave_sessao,
                &aad_qr_aprov,
                &FrameConfirmacaoSas {
                    aceito: aceito_local,
                },
            )?;
            let _ = escrever_json_com_timeout(
                &mut stream,
                &env_aprov,
                LIMITE_FRAME_CONTROLE,
                TIMEOUT_FRAME_PAREAMENTO,
                "envio aprovação QR servidor",
            )
            .await;

            if !aceito_local {
                chave_sessao.zeroize();
                return Err(ErroRede::Pareamento(
                    "pareamento QR rejeitado pelo usuário no dispositivo confiável".into(),
                ));
            }

            (chave_sessao, solicitacao, None)
        }
    };

    // A7 + B3: Confere se a janela continua aberta e PERSISTE `Delegar` no catálogo/log
    // ANTES de enviar qualquer chave em `PacoteBoasVindas`!
    if let Err(e) = janela.garantir_aberta_para_emissao() {
        chave_sessao.zeroize();
        return Err(e);
    }

    let (boas_vindas, contexto_delegado) = match emitir_delegacao(&solicitacao).await {
        Ok(par) => par,
        Err(e) => {
            chave_sessao.zeroize();
            return Err(e);
        }
    };

    let aad_bv = montar_aad_pareamento(AAD_BOAS_VINDAS, &tls_exporter);
    let env_bv = match cifrar_json(&chave_sessao, &aad_bv, &boas_vindas) {
        Ok(e) => e,
        Err(e) => {
            chave_sessao.zeroize();
            janela.fechar();
            ao_falhar_ack(contexto_delegado).await;
            return Err(e);
        }
    };

    if let Err(e) = escrever_json_com_timeout(
        &mut stream,
        &env_bv,
        LIMITE_FRAME_PADRAO,
        TIMEOUT_BOAS_VINDAS,
        "envio PacoteBoasVindas",
    )
    .await
    {
        chave_sessao.zeroize();
        janela.fechar();
        ao_falhar_ack(contexto_delegado).await;
        return Err(e);
    }

    // B3: Aguarda confirmação cifrada (ACK) de que o cliente validou e persistiu chaveiro + catálogo.
    // Se o cliente cair ou rejeitar sem ACK, revoga e rotaciona automaticamente o recém-delegado!
    let env_ack: EnvelopeCifrado = match ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_BOAS_VINDAS,
        "leitura ACK boas-vindas",
    )
    .await
    {
        Ok(e) => e,
        Err(e) => {
            chave_sessao.zeroize();
            janela.fechar();
            ao_falhar_ack(contexto_delegado).await;
            return Err(e);
        }
    };
    let aad_ack = montar_aad_pareamento(AAD_ACK_BOAS_VINDAS, &tls_exporter);
    let ack: FrameAckBoasVindas = match decifrar_json(&chave_sessao, &aad_ack, &env_ack) {
        Ok(a) => a,
        Err(e) => {
            chave_sessao.zeroize();
            janela.fechar();
            ao_falhar_ack(contexto_delegado).await;
            return Err(e);
        }
    };

    if !ack.recebido {
        chave_sessao.zeroize();
        janela.fechar();
        ao_falhar_ack(contexto_delegado).await;
        return Err(ErroRede::Pareamento(
            "cliente não confirmou o recebimento e persistência do pacote de boas-vindas".into(),
        ));
    }

    // Fecha a janela ao concluir o pareamento com sucesso (código/token são de uso único).
    janela.fechar();

    // Envia confirmação final de encerramento limpo ao cliente.
    let aad_commit = montar_aad_pareamento(AAD_COMMIT_SERVIDOR, &tls_exporter);
    if let Ok(env_commit) = cifrar_json(
        &chave_sessao,
        &aad_commit,
        &FrameAckBoasVindas { recebido: true },
    ) {
        let _ = escrever_json_com_timeout(
            &mut stream,
            &env_commit,
            LIMITE_FRAME_CONTROLE,
            TIMEOUT_FRAME_PAREAMENTO,
            "envio confirmação final servidor",
        )
        .await;
    }
    chave_sessao.zeroize();

    Ok(ResultadoPareamentoServidor {
        solicitacao,
        sas_confirmado,
    })
}

/// Resultado recebido pelo novo dispositivo ao finalizar o pareamento com sucesso.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultadoPareamentoCliente {
    pub boas_vindas: PacoteBoasVindas,
    pub sas_confirmado: Option<String>,
}

/// Executa pareamento via **código curto (PAKE SPAKE2 + SAS de 6 dígitos)** no novo dispositivo.
pub async fn parear_cliente_por_codigo(
    endereco: SocketAddr,
    codigo_curto: &str,
    solicitacao: SolicitacaoDelegacao,
    confirmacao_sas: ConfirmacaoSas,
    timeout_conexao: Duration,
) -> ResRede<ResultadoPareamentoCliente> {
    let (boas_vindas, sas_confirmado) = parear_cliente_por_codigo_com_confirmacao(
        endereco,
        codigo_curto,
        solicitacao,
        confirmacao_sas,
        timeout_conexao,
        |bv| async move { Ok(bv) },
    )
    .await?;
    Ok(ResultadoPareamentoCliente {
        boas_vindas,
        sas_confirmado,
    })
}

/// Executa pareamento via **código curto PAKE + SAS**, validando e persistindo `PacoteBoasVindas`
/// via `validar_e_persistir` **ANTES** de enviar `FrameAckBoasVindas` ao servidor (B3).
pub async fn parear_cliente_por_codigo_com_confirmacao<R, F, Fut>(
    endereco: SocketAddr,
    codigo_curto: &str,
    solicitacao: SolicitacaoDelegacao,
    confirmacao_sas: ConfirmacaoSas,
    timeout_conexao: Duration,
    validar_e_persistir: F,
) -> ResRede<(R, Option<String>)>
where
    F: FnOnce(PacoteBoasVindas) -> Fut,
    Fut: Future<Output = ResRede<R>>,
{
    let mut codigo_norm = normalizar_codigo_curto(codigo_curto)?;
    let (mut stream, tls_exporter) = conectar_tls_pareamento(endereco, None, timeout_conexao).await?;

    let (estado_cli, msg_cliente) = Spake2::<Ed25519Group>::start_b(
        &Password::new(codigo_norm.as_bytes()),
        &Identity::new(ID_SPAKE_SERVIDOR),
        &Identity::new(ID_SPAKE_CLIENTE),
    );
    codigo_norm.zeroize();

    escrever_json_com_timeout(
        &mut stream,
        &InicioPareamento::Pake {
            msg_cliente: msg_cliente.clone(),
        },
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio InicioPareamento PAKE",
    )
    .await?;

    let resp: RespostaPakeMsg = ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "leitura RespostaPakeMsg",
    )
    .await?;
    let mut chave_pake = estado_cli
        .finish(&resp.msg_servidor)
        .map_err(|_| ErroRede::Pareamento("falha ao finalizar SPAKE2 com o servidor".into()))?;

    let mut chave_sessao = derivar_chave_sessao_pake(
        &chave_pake,
        &tls_exporter,
        &resp.msg_servidor,
        &msg_cliente,
    )?;

    // Cliente prova conhecimento do código curto primeiro.
    let prova_cli = ProvaSessao {
        mac: calcular_mac_pareamento(&chave_sessao, CONTEXTO_PROVA_PAKE_CLI, &tls_exporter),
    };
    escrever_json_com_timeout(
        &mut stream,
        &prova_cli,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio ProvaSessao cliente",
    )
    .await?;

    // Aguarda prova do servidor (se o código estava errado, o servidor fecha a conexão aqui).
    let prova_srv: ProvaSessao = match ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "leitura ProvaSessao servidor",
    )
    .await
    {
        Ok(p) => p,
        Err(_) => {
            chave_pake.zeroize();
            chave_sessao.zeroize();
            return Err(ErroRede::Pareamento(
                "código de pareamento rejeitado pelo servidor".into(),
            ));
        }
    };
    let esperado_srv =
        calcular_mac_pareamento(&chave_sessao, CONTEXTO_PROVA_PAKE_SRV, &tls_exporter);
    if !igual_tempo_constante(&prova_srv.mac, &esperado_srv) {
        chave_pake.zeroize();
        chave_sessao.zeroize();
        return Err(ErroRede::Pareamento(
            "prova criptográfica do servidor falhou no PAKE".into(),
        ));
    }

    // Deriva SAS de 6 dígitos e zera `chave_pake`.
    let sas = derivar_sas_6_digitos(&chave_pake, &tls_exporter, &resp.msg_servidor, &msg_cliente);
    chave_pake.zeroize();

    // C3: Envia `SolicitacaoDelegacao` cifrada (nome, SO, papel) ANTES da confirmação humana,
    // para que o servidor exiba os metadados do candidato junto com o SAS!
    let aad_del = montar_aad_pareamento(AAD_DELEGACAO, &tls_exporter);
    let env_del = cifrar_json(&chave_sessao, &aad_del, &solicitacao)?;
    escrever_json_com_timeout(
        &mut stream,
        &env_del,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio SolicitacaoDelegacao PAKE",
    )
    .await?;

    // Exibe SAS localmente e aguarda confirmação humana no cliente (limitada ao TTL da janela).
    let _ = confirmacao_sas.tx_sas.send(sas.clone());
    let prazo_janela = Duration::from_secs(PAREAMENTO_TTL_SEGS + 5);
    let aceito_local = match tokio::time::timeout(prazo_janela, confirmacao_sas.rx_confirmacao).await
    {
        Ok(Ok(v)) => v,
        _ => false,
    };

    // Lê decisão do servidor (que também aguarda aprovação humana lá) e envia a nossa.
    let env_srv: EnvelopeCifrado = match ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        prazo_janela,
        "leitura confirmação SAS servidor",
    )
    .await
    {
        Ok(e) => e,
        Err(e) => {
            chave_sessao.zeroize();
            return Err(e);
        }
    };
    let aad_sas_srv = montar_aad_pareamento(b"atelier-sas-confirm-srv", &tls_exporter);
    let conf_srv: FrameConfirmacaoSas = match decifrar_json(&chave_sessao, &aad_sas_srv, &env_srv) {
        Ok(c) => c,
        Err(e) => {
            chave_sessao.zeroize();
            return Err(e);
        }
    };

    let aad_sas_cli = montar_aad_pareamento(b"atelier-sas-confirm-cli", &tls_exporter);
    let env_cli = cifrar_json(
        &chave_sessao,
        &aad_sas_cli,
        &FrameConfirmacaoSas {
            aceito: aceito_local,
        },
    )?;
    let _ = escrever_json_com_timeout(
        &mut stream,
        &env_cli,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio confirmação SAS cliente",
    )
    .await;

    if !aceito_local {
        chave_sessao.zeroize();
        return Err(ErroRede::Pareamento(
            "pareamento cancelado: SAS não confirmado neste dispositivo".into(),
        ));
    }
    if !conf_srv.aceito {
        chave_sessao.zeroize();
        return Err(ErroRede::Pareamento(
            "pareamento cancelado: SAS rejeitado pelo dispositivo confiável".into(),
        ));
    }

    // B3: Recebe PacoteBoasVindas, valida + persiste chaveiro/catálogo e SÓ ENTÃO envia ACK!
    let resultado = receber_boas_vindas_validar_e_enviar_ack(
        &mut stream,
        &tls_exporter,
        &chave_sessao,
        validar_e_persistir,
    )
    .await;
    chave_sessao.zeroize();

    Ok((resultado?, Some(sas)))
}

/// Executa pareamento via **QR Code** no novo dispositivo:
/// - Valida o **fingerprint SHA-256 exato** do certificado TLS no handshake (bloqueio anti-MITM direto);
/// - Prova posse do `token` efêmero vinculado ao `tls_exporter`;
/// - Envia `SolicitacaoDelegacao` cifrada e aguarda a **aprovação humana obrigatória** no
///   dispositivo confiável;
/// - Recebe `PacoteBoasVindas` cifrado e devolve `ACK` de entrega.
pub async fn parear_cliente_por_qr(
    endereco: SocketAddr,
    payload_qr: &PayloadQrPareamento,
    solicitacao: SolicitacaoDelegacao,
    timeout_conexao: Duration,
) -> ResRede<ResultadoPareamentoCliente> {
    let (boas_vindas, sas_confirmado) = parear_cliente_por_qr_com_confirmacao(
        endereco,
        payload_qr,
        solicitacao,
        timeout_conexao,
        |bv| async move { Ok(bv) },
    )
    .await?;
    Ok(ResultadoPareamentoCliente {
        boas_vindas,
        sas_confirmado,
    })
}

/// Executa pareamento via **QR Code**, validando e persistindo `PacoteBoasVindas` via
/// `validar_e_persistir` **ANTES** de enviar `FrameAckBoasVindas` ao servidor (B3).
pub async fn parear_cliente_por_qr_com_confirmacao<R, F, Fut>(
    endereco: SocketAddr,
    payload_qr: &PayloadQrPareamento,
    solicitacao: SolicitacaoDelegacao,
    timeout_conexao: Duration,
    validar_e_persistir: F,
) -> ResRede<(R, Option<String>)>
where
    F: FnOnce(PacoteBoasVindas) -> Fut,
    Fut: Future<Output = ResRede<R>>,
{
    if payload_qr.v != 1 {
        return Err(ErroRede::FormatoInvalido(format!(
            "versão de QR não suportada: {}",
            payload_qr.v
        )));
    }
    let fp_esperado = payload_qr.fingerprint_bytes()?;
    let mut token = payload_qr.token_bytes()?;

    // Handshake TLS valida o fingerprint SHA-256 exato do certificado do servidor!
    let (mut stream, tls_exporter) =
        match conectar_tls_pareamento(endereco, Some(fp_esperado), timeout_conexao).await {
            Ok(par) => par,
            Err(e) => {
                token.zeroize();
                return Err(e);
            }
        };

    let prova_token = calcular_mac_pareamento(&token, CONTEXTO_PROVA_QR_CLI, &tls_exporter);
    escrever_json_com_timeout(
        &mut stream,
        &InicioPareamento::Qr { prova_token },
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio InicioPareamento QR",
    )
    .await?;

    let prova_srv: ProvaSessao = match ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "leitura ProvaSessao QR",
    )
    .await
    {
        Ok(p) => p,
        Err(_) => {
            token.zeroize();
            return Err(ErroRede::Pareamento(
                "token QR rejeitado ou janela fechada no servidor".into(),
            ));
        }
    };
    let esperado_srv = calcular_mac_pareamento(&token, CONTEXTO_PROVA_QR_SRV, &tls_exporter);
    if !igual_tempo_constante(&prova_srv.mac, &esperado_srv) {
        token.zeroize();
        return Err(ErroRede::Pareamento(
            "prova do servidor inválida no pareamento por QR".into(),
        ));
    }

    let mut chave_sessao = derivar_chave_sessao_qr(&token, &tls_exporter)?;
    token.zeroize();

    // Envia SolicitacaoDelegacao cifrada para que o usuário no servidor aprove nome, SO e papel.
    let aad_del = montar_aad_pareamento(AAD_DELEGACAO, &tls_exporter);
    let env_del = cifrar_json(&chave_sessao, &aad_del, &solicitacao)?;
    escrever_json_com_timeout(
        &mut stream,
        &env_del,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio SolicitacaoDelegacao QR",
    )
    .await?;

    // Aguarda aprovação humana explícita no dispositivo confiável (até TTL da janela).
    let prazo_janela = Duration::from_secs(PAREAMENTO_TTL_SEGS + 5);
    let env_aprov: EnvelopeCifrado = match ler_json_com_timeout(
        &mut stream,
        LIMITE_FRAME_CONTROLE,
        prazo_janela,
        "aguardando aprovação humana no dispositivo confiável",
    )
    .await
    {
        Ok(e) => e,
        Err(e) => {
            chave_sessao.zeroize();
            return Err(e);
        }
    };
    let aad_qr_aprov = montar_aad_pareamento(b"atelier-qr-aprov-srv", &tls_exporter);
    let aprov: FrameConfirmacaoSas = match decifrar_json(&chave_sessao, &aad_qr_aprov, &env_aprov) {
        Ok(a) => a,
        Err(e) => {
            chave_sessao.zeroize();
            return Err(e);
        }
    };
    if !aprov.aceito {
        chave_sessao.zeroize();
        return Err(ErroRede::Pareamento(
            "pareamento QR rejeitado pelo usuário no dispositivo confiável".into(),
        ));
    }

    let resultado = receber_boas_vindas_validar_e_enviar_ack(
        &mut stream,
        &tls_exporter,
        &chave_sessao,
        validar_e_persistir,
    )
    .await;
    chave_sessao.zeroize();

    Ok((resultado?, None))
}

pub(super) async fn receber_boas_vindas_validar_e_enviar_ack<S, R, F, Fut>(
    stream: &mut S,
    tls_exporter: &[u8; 32],
    chave_sessao: &[u8; 32],
    validar_e_persistir: F,
) -> ResRede<R>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(PacoteBoasVindas) -> Fut,
    Fut: Future<Output = ResRede<R>>,
{
    let env_bv: EnvelopeCifrado = ler_json_com_timeout(
        stream,
        LIMITE_FRAME_PADRAO,
        TIMEOUT_BOAS_VINDAS,
        "leitura PacoteBoasVindas",
    )
    .await?;
    let aad_bv = montar_aad_pareamento(AAD_BOAS_VINDAS, tls_exporter);
    let boas_vindas: PacoteBoasVindas = decifrar_json(chave_sessao, &aad_bv, &env_bv)?;

    let aad_ack = montar_aad_pareamento(AAD_ACK_BOAS_VINDAS, tls_exporter);

    // B3: Valida o pacote e persiste chaveiro + catálogo ANTES de enviar AckBoasVindas!
    let resultado = match validar_e_persistir(boas_vindas).await {
        Ok(r) => r,
        Err(e) => {
            if let Ok(env_nack) =
                cifrar_json(chave_sessao, &aad_ack, &FrameAckBoasVindas { recebido: false })
            {
                let _ = escrever_json_com_timeout(
                    stream,
                    &env_nack,
                    LIMITE_FRAME_CONTROLE,
                    TIMEOUT_FRAME_PAREAMENTO,
                    "envio NACK boas-vindas",
                )
                .await;
            }
            return Err(e);
        }
    };

    let env_ack = cifrar_json(chave_sessao, &aad_ack, &FrameAckBoasVindas { recebido: true })?;
    escrever_json_com_timeout(
        stream,
        &env_ack,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "envio ACK boas-vindas",
    )
    .await?;

    // Aguarda confirmação final do servidor de encerramento limpo.
    let env_commit: EnvelopeCifrado = ler_json_com_timeout(
        stream,
        LIMITE_FRAME_CONTROLE,
        TIMEOUT_FRAME_PAREAMENTO,
        "leitura confirmação final servidor",
    )
    .await?;
    let aad_commit = montar_aad_pareamento(AAD_COMMIT_SERVIDOR, tls_exporter);
    let commit: FrameAckBoasVindas = decifrar_json(chave_sessao, &aad_commit, &env_commit)?;
    if !commit.recebido {
        return Err(ErroRede::Pareamento(
            "servidor não confirmou o encerramento do pareamento".into(),
        ));
    }

    Ok(resultado)
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::rede::cripto::ChaveSimetrica;
    use crate::rede::tipos::{AtestadoVigencia, CabecaLog};
    use crate::rede::transporte::{
        ConfigServidorTransporte, ConexaoEntrada, IdentidadeTransporte, OpcoesTransporte,
        ValidadorConexao, aceitar_conexao_entrada, gerar_certificado_anonimo,
    };
    use ed25519_dalek::SigningKey;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::net::TcpListener;

    struct ValidadorDummy;
    impl ValidadorConexao for ValidadorDummy {
        fn validar_par(&self, _: &[u8; 32], _: &AtestadoVigencia) -> ResRede<()> {
            Ok(())
        }
    }

    fn id_dummy() -> IdentidadeTransporte {
        let chave = SigningKey::from_bytes(&[7u8; 32]);
        let device_pub = chave.verifying_key().to_bytes();
        IdentidadeTransporte {
            k_rede_vigentes: vec![(1, ChaveSimetrica::de_bytes([8u8; 32]))],
            chave_privada: chave,
            atestado: AtestadoVigencia {
                device_pub,
                dono_id: "dono-pair".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into()],
                emitido_em: 1_750_000_000,
                expira_em: 1_750_000_000 + 86_400 * 180,
                cabeca_log: CabecaLog {
                    seq: 1,
                    hash: [1u8; 32],
                },
                assinaturas: vec![],
            },
        }
    }

    fn solicitacao_teste(papel: PapelDispositivo) -> SolicitacaoDelegacao {
        SolicitacaoDelegacao {
            device_id: "dev-novo-1".into(),
            device_pub: [0x11; 32],
            x25519_pub: [0x22; 32],
            nome: "Notebook Windows".into(),
            papel,
            os: "windows".into(),
            agentes_disponiveis: vec!["claude".into(), "codex".into()],
        }
    }

    fn boas_vindas_teste(s: &SolicitacaoDelegacao) -> ResRede<(PacoteBoasVindas, String)> {
        let bv = PacoteBoasVindas {
            dono_id: "dono-pair".into(),
            atestado: None,
            envelopes: vec![],
            enderecos_pares: vec!["192.168.1.10:7478".into()],
            payload_extra: s.device_id.as_bytes().to_vec(),
        };
        Ok((bv, s.device_id.clone()))
    }

    #[test]
    fn codigo_curto_tem_entropia_minima_40_bits_e_sem_caracteres_ambiguos() {
        let entropia = (TAMANHO_CODIGO_CURTO as f64) * (ALFABETO_CODIGO_CURTO.len() as f64).log2();
        assert!(entropia >= 40.0, "entropia deve ser >= 40 bits (obtido {entropia:.2})");

        for proibido in [b'0', b'O', b'1', b'I', b'L'] {
            assert!(
                !ALFABETO_CODIGO_CURTO.contains(&proibido),
                "caractere ambíguo {} não pode estar no alfabeto",
                proibido as char
            );
        }

        let cod = gerar_codigo_curto().unwrap();
        assert_eq!(cod.len(), TAMANHO_CODIGO_CURTO + 2);
        let norm = normalizar_codigo_curto(&cod.to_lowercase()).unwrap();
        assert_eq!(norm.len(), TAMANHO_CODIGO_CURTO);
    }

    #[test]
    fn qr_usa_correcao_l_margem_de_quatro_modulos_e_fundo_branco_puro() {
        // JSON de pareamento realista (fingerprint 32 bytes, 2 endereços, token).
        let payload = PayloadQrPareamento {
            v: 1,
            fp_sha256: "ab".repeat(32),
            token: "11".repeat(32),
            enderecos: vec!["192.168.1.5:7478".into(), "100.64.0.2:7478".into()],
        }
        .to_json()
        .unwrap();
        let svg = gerar_svg_qr(&payload).unwrap();

        let em_l = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::L).unwrap();
        let em_m = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M).unwrap();
        assert!(
            em_l.width() < em_m.width(),
            "EcLevel::L deve gerar menos módulos que M ({} vs {})",
            em_l.width(),
            em_m.width()
        );
        let lado = em_l.width() + 8;
        assert!(svg.contains(&format!(r#"viewBox="0 0 {lado} {lado}""#)));
        assert!(svg.contains(r##"<rect width="100%" height="100%" fill="#ffffff"/>"##));
        let (_, caminho) = svg.split_once(r#"<path d=""#).unwrap();
        let (caminho, _) = caminho.split_once(r##"" fill="#000000"/>"##).unwrap();
        let desenhados: Vec<(usize, usize)> = caminho
            .split_terminator("h1v1h-1z")
            .map(|modulo| {
                let (x, y) = modulo.strip_prefix('M').unwrap().split_once(',').unwrap();
                (x.parse().unwrap(), y.parse().unwrap())
            })
            .collect();

        let mut esperados = Vec::new();
        for y in 0..em_l.width() {
            for x in 0..em_l.width() {
                if em_l[(x, y)] == Color::Dark {
                    esperados.push((x + 4, y + 4));
                }
            }
        }
        assert_eq!(desenhados, esperados);
    }

    #[test]
    fn qr_gera_svg_valido_e_pacote_boas_vindas_serializa_base64_compacto() {
        let janela = JanelaPareamento::nova_fechada();
        assert!(!janela.esta_aberta());

        let fp = [0xABu8; 32];
        let dados = janela
            .abrir(
                fp,
                vec!["192.168.1.5:7478".into(), "100.64.0.2:7478".into()],
                PapelDispositivo::Par,
            )
            .unwrap();
        assert!(janela.esta_aberta());
        assert!(dados.qr_svg.starts_with("<svg "));
        assert!(dados.qr_svg.ends_with("</svg>"));
        assert!(dados.qr_svg.contains("<path d=\"M"));

        let parsed = PayloadQrPareamento::from_json(&dados.payload_qr_json).unwrap();
        assert_eq!(parsed.v, 1);
        assert_eq!(parsed.fingerprint_bytes().unwrap(), fp);
        assert_eq!(parsed.enderecos.len(), 2);

        let bv = PacoteBoasVindas {
            dono_id: "dono-x".into(),
            atestado: None,
            envelopes: vec![],
            enderecos_pares: vec![],
            payload_extra: vec![0xCD; 256],
        };
        let json = serde_json::to_string(&bv).unwrap();
        assert!(!json.contains("[205,205"), "payload_extra deve ser base64 compacto");
        let volta: PacoteBoasVindas = serde_json::from_str(&json).unwrap();
        assert_eq!(volta, bv);
    }

    #[tokio::test]
    async fn pareamento_pake_envia_metadados_antes_do_sas_confirma_ack_e_rejeita_papel_errado() {
        let cert = gerar_certificado_anonimo().unwrap();
        let cfg_srv = ConfigServidorTransporte::novo(&cert).unwrap();
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let addr = listener.local_addr().unwrap();

        // 1) Admin abre janela para `Companion`; candidato tenta pedir `Par` -> NaoAutorizado!
        {
            let janela = JanelaPareamento::nova_fechada();
            let dados = janela
                .abrir(
                    cert.fingerprint_sha256,
                    vec![addr.to_string()],
                    PapelDispositivo::Companion,
                )
                .unwrap();

            let (tx_ped, _rx_ped) = oneshot::channel();
            let (_tx_ok, rx_ok) = oneshot::channel();
            let (tx_sas_cli, _rx_sas_cli) = oneshot::channel();
            let (tx_ok_cli, rx_ok_cli) = oneshot::channel();
            let _ = tx_ok_cli.send(true);

            let cfg_c = cfg_srv.clone();
            let j_srv = janela.clone();
            let l_c = Arc::clone(&listener);
            let srv = tokio::spawn(async move {
                let (tcp, peer) = l_c.accept().await.unwrap();
                let ConexaoEntrada::Pareamento {
                    stream,
                    tls_exporter,
                    ..
                } = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    true,
                    &id_dummy(),
                    &ValidadorDummy,
                    OpcoesTransporte::default(),
                )
                .await
                .unwrap()
                else {
                    panic!("esperava pareamento");
                };
                atender_pareamento_servidor(
                    stream,
                    tls_exporter,
                    &j_srv,
                    AprovacaoServidor {
                        tx_pedido: tx_ped,
                        rx_aprovacao: rx_ok,
                    },
                    |s| {
                        let res = boas_vindas_teste(s);
                        async move { res }
                    },
                    |_| async {},
                )
                .await
            });

            let res_cli = parear_cliente_por_codigo(
                addr,
                &dados.codigo_curto,
                solicitacao_teste(PapelDispositivo::Par),
                ConfirmacaoSas {
                    tx_sas: tx_sas_cli,
                    rx_confirmacao: rx_ok_cli,
                },
                Duration::from_secs(2),
            )
            .await;

            assert!(res_cli.is_err());
            assert!(matches!(srv.await.unwrap(), Err(ErroRede::NaoAutorizado(_))));
        }

        // 2) Fluxo PAKE feliz: metadados chegam ANTES da aprovação humana e ACK aciona commit!
        {
            let janela = JanelaPareamento::nova_fechada();
            let dados = janela
                .abrir(
                    cert.fingerprint_sha256,
                    vec![addr.to_string()],
                    PapelDispositivo::Par,
                )
                .unwrap();

            let (tx_ped, rx_ped) = oneshot::channel();
            let (tx_ok_srv, rx_ok_srv) = oneshot::channel();
            let (tx_sas_cli, rx_sas_cli) = oneshot::channel();
            let (tx_ok_cli, rx_ok_cli) = oneshot::channel();

            let delegacao_emitida = Arc::new(AtomicBool::new(false));
            let delegacao_flag = delegacao_emitida.clone();
            let rollback_chamado = Arc::new(AtomicBool::new(false));
            let rollback_flag = rollback_chamado.clone();
            let cfg_c = cfg_srv.clone();
            let j_srv = janela.clone();
            let l_c = Arc::clone(&listener);
            let srv = tokio::spawn(async move {
                let (tcp, peer) = l_c.accept().await.unwrap();
                let ConexaoEntrada::Pareamento {
                    stream,
                    tls_exporter,
                    ..
                } = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    true,
                    &id_dummy(),
                    &ValidadorDummy,
                    OpcoesTransporte::default(),
                )
                .await
                .unwrap()
                else {
                    panic!("esperava pareamento");
                };
                atender_pareamento_servidor(
                    stream,
                    tls_exporter,
                    &j_srv,
                    AprovacaoServidor {
                        tx_pedido: tx_ped,
                        rx_aprovacao: rx_ok_srv,
                    },
                    move |s| {
                        delegacao_flag.store(true, Ordering::SeqCst);
                        let res = boas_vindas_teste(s);
                        async move { res }
                    },
                    move |_| async move {
                        rollback_flag.store(true, Ordering::SeqCst);
                    },
                )
                .await
                .unwrap()
            });

            let sol = solicitacao_teste(PapelDispositivo::Par);
            let codigo = dados.codigo_curto.clone();
            let sol_cli = sol.clone();
            let persistido_antes_ack = Arc::new(AtomicBool::new(false));
            let persistido_flag = persistido_antes_ack.clone();
            let delegacao_check = delegacao_emitida.clone();
            let cli = tokio::spawn(async move {
                parear_cliente_por_codigo_com_confirmacao(
                    addr,
                    &codigo,
                    sol_cli,
                    ConfirmacaoSas {
                        tx_sas: tx_sas_cli,
                        rx_confirmacao: rx_ok_cli,
                    },
                    Duration::from_secs(2),
                    move |bv| {
                        // B3: quando o cliente recebe PacoteBoasVindas, o servidor JÁ gravou Delegar!
                        assert!(delegacao_check.load(Ordering::SeqCst));
                        persistido_flag.store(true, Ordering::SeqCst);
                        async move { Ok(bv) }
                    },
                )
                .await
            });

            let pedido_srv = rx_ped.await.unwrap();
            let sas_cli = rx_sas_cli.await.unwrap();
            assert_eq!(pedido_srv.metodo, "pake");
            assert_eq!(pedido_srv.candidato_nome, "Notebook Windows");
            assert_eq!(pedido_srv.candidato_os, "windows");
            assert_eq!(pedido_srv.papel, PapelDispositivo::Par);
            assert_eq!(pedido_srv.sas.as_deref(), Some(sas_cli.as_str()));

            // Delegação ainda NÃO foi emitida antes da aprovação humana
            assert!(!delegacao_emitida.load(Ordering::SeqCst));

            tx_ok_srv.send(true).unwrap();
            tx_ok_cli.send(true).unwrap();

            let res_srv = srv.await.unwrap();
            let (bv_cli, _) = cli.await.unwrap().unwrap();
            assert!(delegacao_emitida.load(Ordering::SeqCst));
            assert!(persistido_antes_ack.load(Ordering::SeqCst));
            assert!(!rollback_chamado.load(Ordering::SeqCst));
            assert_eq!(res_srv.solicitacao, sol);
            assert_eq!(res_srv.sas_confirmado.as_deref(), Some(sas_cli.as_str()));
            assert_eq!(bv_cli.payload_extra, b"dev-novo-1");
            assert!(!janela.esta_aberta());
        }
    }

    #[tokio::test]
    async fn pareamento_pake_fecha_janela_apos_3_falhas() {
        let cert = gerar_certificado_anonimo().unwrap();
        let cfg_srv = ConfigServidorTransporte::novo(&cert).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let janela = JanelaPareamento::nova_fechada();
        let dados = janela
            .abrir(
                cert.fingerprint_sha256,
                vec![addr.to_string()],
                PapelDispositivo::Par,
            )
            .unwrap();
        let codigo_errado = if dados.codigo_curto == "AAA-AAA-AAA" {
            "BBB-BBB-BBB"
        } else {
            "AAA-AAA-AAA"
        };

        for tentativa in 1..=PAREAMENTO_MAX_TENTATIVAS {
            let cfg_c = cfg_srv.clone();
            let j = janela.clone();
            let listener_ref = &listener;
            let (tx_ped, _rx_ped) = oneshot::channel();
            let (_tx_ok_s, rx_ok_s) = oneshot::channel();
            let (tx_s, _rx_s) = oneshot::channel();
            let (_tx_c, rx_c) = oneshot::channel();

            let cli_fut = parear_cliente_por_codigo(
                addr,
                codigo_errado,
                solicitacao_teste(PapelDispositivo::Par),
                ConfirmacaoSas {
                    tx_sas: tx_s,
                    rx_confirmacao: rx_c,
                },
                Duration::from_secs(2),
            );
            let srv_fut = async {
                let (tcp, peer) = listener_ref.accept().await.unwrap();
                let ConexaoEntrada::Pareamento {
                    stream,
                    tls_exporter,
                    ..
                } = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    true,
                    &id_dummy(),
                    &ValidadorDummy,
                    OpcoesTransporte::default(),
                )
                .await
                .unwrap()
                else {
                    panic!("esperava pareamento");
                };
                atender_pareamento_servidor(
                    stream,
                    tls_exporter,
                    &j,
                    AprovacaoServidor {
                        tx_pedido: tx_ped,
                        rx_aprovacao: rx_ok_s,
                    },
                    |s| {
                        let res = boas_vindas_teste(s);
                        async move { res }
                    },
                    |_| async {},
                )
                .await
            };

            let (res_srv, res_cli) = tokio::join!(srv_fut, cli_fut);
            assert!(res_srv.is_err());
            assert!(res_cli.is_err());
            assert_eq!(janela.tentativas_falhas(), tentativa);
            if tentativa < PAREAMENTO_MAX_TENTATIVAS {
                assert!(janela.esta_aberta());
            } else {
                assert!(!janela.esta_aberta());
            }
        }
    }

    #[tokio::test]
    async fn pareamento_qr_exige_aprovacao_humana_bloqueia_mitm_e_consome_token_uma_vez() {
        let cert_real = gerar_certificado_anonimo().unwrap();
        let cfg_real = ConfigServidorTransporte::novo(&cert_real).unwrap();
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let addr = listener.local_addr().unwrap();

        let janela = JanelaPareamento::nova_fechada();
        let dados = janela
            .abrir(
                cert_real.fingerprint_sha256,
                vec![addr.to_string()],
                PapelDispositivo::Par,
            )
            .unwrap();

        // Caso 1: fingerprint adulterado -> falha no handshake TLS sem gastar tentativa!
        {
            let mut qr_mitm = dados.payload_qr.clone();
            let mut fp_errado = cert_real.fingerprint_sha256;
            fp_errado[0] ^= 0xFF;
            qr_mitm.fp_sha256 = hex_minusculo(&fp_errado);

            let cfg_c = cfg_real.clone();
            let srv_fut = async {
                let (tcp, peer) = listener.accept().await.unwrap();
                let _ = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    true,
                    &id_dummy(),
                    &ValidadorDummy,
                    OpcoesTransporte::default(),
                )
                .await;
            };
            let cli_fut = parear_cliente_por_qr(
                addr,
                &qr_mitm,
                solicitacao_teste(PapelDispositivo::Par),
                Duration::from_secs(2),
            );
            let (_, res_mitm) = tokio::join!(srv_fut, cli_fut);
            assert!(res_mitm.is_err());
            assert!(janela.esta_aberta());
        }

        // Caso 2: humano REJEITA no servidor -> nunca emite boas-vindas e token já foi consumido!
        {
            let cfg_c = cfg_real.clone();
            let j = janela.clone();
            let l_c = Arc::clone(&listener);
            let (tx_ped, rx_ped) = oneshot::channel();
            let (tx_aprov, rx_aprov) = oneshot::channel();

            let srv = tokio::spawn(async move {
                let (tcp, peer) = l_c.accept().await.unwrap();
                let ConexaoEntrada::Pareamento {
                    stream,
                    tls_exporter,
                    ..
                } = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    true,
                    &id_dummy(),
                    &ValidadorDummy,
                    OpcoesTransporte::default(),
                )
                .await
                .unwrap()
                else {
                    panic!("esperava pareamento");
                };
                atender_pareamento_servidor(
                    stream,
                    tls_exporter,
                    &j,
                    AprovacaoServidor {
                        tx_pedido: tx_ped,
                        rx_aprovacao: rx_aprov,
                    },
                    |_| async move {
                        panic!("não deve emitir boas-vindas quando usuário rejeita QR")
                    },
                    |_: ()| async {},
                )
                .await
            });

            let qr = dados.payload_qr.clone();
            let cli = tokio::spawn(async move {
                parear_cliente_por_qr(
                    addr,
                    &qr,
                    solicitacao_teste(PapelDispositivo::Par),
                    Duration::from_secs(2),
                )
                .await
            });

            let pedido = rx_ped.await.unwrap();
            assert_eq!(pedido.metodo, "qr");
            assert_eq!(pedido.sas, None);
            assert_eq!(pedido.candidato_nome, "Notebook Windows");
            assert_eq!(pedido.candidato_os, "windows");
            assert_eq!(pedido.papel, PapelDispositivo::Par);

            tx_aprov.send(false).unwrap();
            assert!(srv.await.unwrap().is_err());
            assert!(cli.await.unwrap().is_err());
        }

        // Caso 3: nova janela + humano APROVA no servidor -> sucesso e janela fecha!
        let dados2 = janela
            .abrir(
                cert_real.fingerprint_sha256,
                vec![addr.to_string()],
                PapelDispositivo::Par,
            )
            .unwrap();
        {
            let cfg_c = cfg_real.clone();
            let j = janela.clone();
            let l_c = Arc::clone(&listener);
            let sol = solicitacao_teste(PapelDispositivo::Par);
            let (tx_ped, rx_ped) = oneshot::channel();
            let (tx_aprov, rx_aprov) = oneshot::channel();

            let srv = tokio::spawn(async move {
                let (tcp, peer) = l_c.accept().await.unwrap();
                let ConexaoEntrada::Pareamento {
                    stream,
                    tls_exporter,
                    ..
                } = aceitar_conexao_entrada(
                    tcp,
                    peer,
                    &cfg_c,
                    true,
                    &id_dummy(),
                    &ValidadorDummy,
                    OpcoesTransporte::default(),
                )
                .await
                .unwrap()
                else {
                    panic!("esperava pareamento");
                };
                atender_pareamento_servidor(
                    stream,
                    tls_exporter,
                    &j,
                    AprovacaoServidor {
                        tx_pedido: tx_ped,
                        rx_aprovacao: rx_aprov,
                    },
                    |s| {
                        let res = boas_vindas_teste(s);
                        async move { res }
                    },
                    |_| async {},
                )
                .await
                .unwrap()
            });

            let qr2 = dados2.payload_qr.clone();
            let sol_c = sol.clone();
            let cli = tokio::spawn(async move {
                parear_cliente_por_qr(addr, &qr2, sol_c, Duration::from_secs(2)).await
            });

            let pedido = rx_ped.await.unwrap();
            assert_eq!(pedido.metodo, "qr");
            tx_aprov.send(true).unwrap();

            let res_srv = srv.await.unwrap();
            let res_cli = cli.await.unwrap().unwrap();
            assert_eq!(res_srv.solicitacao, sol);
            assert_eq!(res_srv.sas_confirmado, None);
            assert_eq!(res_cli.boas_vindas.payload_extra, b"dev-novo-1");
            assert!(!janela.esta_aberta());
        }
    }

    #[tokio::test]
    async fn b3_cliente_falha_antes_de_ack_aciona_rollback_servidor_com_delegar_ja_gravado() {
        let cert = gerar_certificado_anonimo().unwrap();
        let cfg_srv = ConfigServidorTransporte::novo(&cert).unwrap();
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let addr = listener.local_addr().unwrap();

        let janela = JanelaPareamento::nova_fechada();
        let dados = janela
            .abrir(
                cert.fingerprint_sha256,
                vec![addr.to_string()],
                PapelDispositivo::Par,
            )
            .unwrap();

        let (tx_ped, rx_ped) = oneshot::channel();
        let (tx_aprov, rx_aprov) = oneshot::channel();
        let delegar_gravado = Arc::new(AtomicBool::new(false));
        let delegar_flag = delegar_gravado.clone();
        let revogacao_acionada = Arc::new(AtomicBool::new(false));
        let rev_flag = revogacao_acionada.clone();

        let cfg_c = cfg_srv.clone();
        let j = janela.clone();
        let l_c = Arc::clone(&listener);
        let srv = tokio::spawn(async move {
            let (tcp, peer) = l_c.accept().await.unwrap();
            let ConexaoEntrada::Pareamento {
                stream,
                tls_exporter,
                ..
            } = aceitar_conexao_entrada(
                tcp,
                peer,
                &cfg_c,
                true,
                &id_dummy(),
                &ValidadorDummy,
                OpcoesTransporte::default(),
            )
            .await
            .unwrap()
            else {
                panic!("esperava pareamento");
            };
            atender_pareamento_servidor(
                stream,
                tls_exporter,
                &j,
                AprovacaoServidor {
                    tx_pedido: tx_ped,
                    rx_aprovacao: rx_aprov,
                },
                move |s| {
                    delegar_flag.store(true, Ordering::SeqCst);
                    let res = boas_vindas_teste(s);
                    async move { res }
                },
                move |_| async move {
                    rev_flag.store(true, Ordering::SeqCst);
                },
            )
            .await
        });

        let qr = dados.payload_qr.clone();
        let cli = tokio::spawn(async move {
            parear_cliente_por_qr_com_confirmacao(
                addr,
                &qr,
                solicitacao_teste(PapelDispositivo::Par),
                Duration::from_secs(2),
                |_bv| async move {
                    // Simula falha de validação/chaveiro no cliente ANTES de enviar ACK!
                    Err::<(), _>(ErroRede::ChaveiroIndisponivel(
                        "falha simulada antes do ACK".into(),
                    ))
                },
            )
            .await
        });

        let _pedido = rx_ped.await.unwrap();
        tx_aprov.send(true).unwrap();

        assert!(cli.await.unwrap().is_err());
        assert!(srv.await.unwrap().is_err());
        assert!(
            delegar_gravado.load(Ordering::SeqCst),
            "servidor deve gravar Delegar antes de enviar PacoteBoasVindas"
        );
        assert!(
            revogacao_acionada.load(Ordering::SeqCst),
            "servidor deve acionar revogação+rotação quando o ACK não é confirmado"
        );
        assert!(!janela.esta_aberta());
    }
}
