//! Fundação de segurança fail-closed do Portal Remoto de Tela/Janela (#150, Fatia 1A).
//!
//! - [`ConfigTelaRemota`]: opt-in **local** desta máquina (`tela_remota.json` na pasta do atelier). Nunca entra em
//!   `CHAVES_PREFERENCIAS_GLOBAIS` nem sincroniza. O arquivo leva um selo HMAC-SHA256 (`ring::hmac`) cuja chave mora
//!   só no chaveiro nativo do SO ([`CHAVEIRO_REDE_CONTA_SELO_TELA`]): quem edita o arquivo sem a chave (um agente, um
//!   script) não consegue ligar nada; selo ausente/inválido ou chaveiro indisponível = tudo desligado + aviso.
//! - Política do hospedeiro ([`avaliar_abertura`], [`avaliar_elevacao_par`], [`verificar_elevacao_companion`]):
//!   `Librarian` e terceiros sempre bloqueados; kill-switch ou opt-in desligado bloqueiam tudo; `Par` do mesmo dono
//!   vê e (com `permitir_controle`) controla; `Companion` só se listado, e controla só com assinatura ECDSA P-256 da
//!   chave já fixada, dentro de 120 s e sem replay do `nonce_cliente`.
//! - [`AreaProtegida`]: retângulo normalizado da pílula `alwaysOnTop` do hospedeiro, onde a entrada remota não chega.
//! - [`AuditoriaTela`]: linhas JSON locais (início, elevação, colar texto, rebaixamento, encerramento, recusa).

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::chaveiro::CofreChavesRede;
use super::companion_rpc::extrair_ponto_p256;
use super::tela::{
    AssinaturaTelaP256, TIMEOUT_DECAIMENTO_CONTROLE_SEGS, TIMEOUT_OCIOSIDADE_TELA_SEGS,
    bytes_para_assinar_elevacao_tela, validar_janela_elevacao,
};
use super::tipos::{ErroRede, PapelDispositivo, ResRede};
use super::transporte::{decodificar_hex, hex_minusculo, igual_tempo_constante};
use crate::contratos_v1::CHAVEIRO_REDE_CONTA_SELO_TELA;

/// Arquivo local (pasta do atelier) com a [`ConfigTelaRemota`] selada.
pub const ARQUIVO_CONFIG_TELA: &str = "tela_remota.json";

/// Arquivo local de auditoria do Portal de Tela (uma linha JSON por evento).
pub const ARQUIVO_AUDITORIA_TELA: &str = "tela_auditoria.log";

/// Teto do arquivo de auditoria antes de girar para `.1`.
const MAX_BYTES_AUDITORIA: u64 = 2 * 1024 * 1024;

/// Teto de `companions_permitidos`.
pub const MAX_COMPANIONS_PERMITIDOS: usize = 64;

/// Teto de nonces lembrados pelo anti-replay.
const MAX_NONCES_LEMBRADOS: usize = 4096;

const DOMINIO_SELO_CONFIG: &[u8] = b"atelier-tela-config-selo-v1\0";

/// Aviso quando o arquivo foi mexido sem selo válido.
pub const AVISO_SELO_INVALIDO: &str = "selo_invalido";
/// Aviso quando o chaveiro não pôde ser lido para conferir o selo.
pub const AVISO_CHAVEIRO_INDISPONIVEL: &str = "chaveiro_indisponivel";
/// Aviso quando o arquivo não é JSON válido.
pub const AVISO_ARQUIVO_CORROMPIDO: &str = "arquivo_corrompido";

/// Opt-in local do Portal de Tela neste hospedeiro.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigTelaRemota {
    /// Liga o hospedeiro (padrão: desligado).
    #[serde(default)]
    pub habilitada: bool,
    /// Permite elevar uma sessão para `Controlar` (padrão: desligado).
    #[serde(default)]
    pub permitir_controle: bool,
    /// `device_id` dos Companions liberados a abrir a tela deste hospedeiro (padrão: nenhum).
    #[serde(default)]
    pub companions_permitidos: Vec<String>,
}

impl ConfigTelaRemota {
    /// Ordena, tira duplicatas/vazios e confere tetos.
    pub fn normalizada(mut self) -> ResRede<Self> {
        for id in &mut self.companions_permitidos {
            *id = id.trim().to_string();
        }
        self.companions_permitidos.retain(|s| !s.is_empty());
        self.companions_permitidos.sort();
        self.companions_permitidos.dedup();
        if self.companions_permitidos.len() > MAX_COMPANIONS_PERMITIDOS {
            return Err(ErroRede::Invalido(format!(
                "no máximo {MAX_COMPANIONS_PERMITIDOS} Companions liberados"
            )));
        }
        if self.companions_permitidos.iter().any(|s| s.len() > 256) {
            return Err(ErroRede::Invalido("device_id de Companion longo demais".into()));
        }
        Ok(self)
    }

    fn bytes_selo(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(64 + self.companions_permitidos.len() * 40);
        b.extend_from_slice(DOMINIO_SELO_CONFIG);
        b.push(u8::from(self.habilitada));
        b.push(u8::from(self.permitir_controle));
        b.extend_from_slice(&(self.companions_permitidos.len() as u32).to_be_bytes());
        for id in &self.companions_permitidos {
            b.extend_from_slice(&(id.len() as u32).to_be_bytes());
            b.extend_from_slice(id.as_bytes());
        }
        b
    }
}

#[derive(Serialize, Deserialize)]
struct ArquivoConfigTela {
    #[serde(flatten)]
    config: ConfigTelaRemota,
    #[serde(default)]
    selo: String,
}

/// Configuração efetiva + aviso de segurança (quando caiu fechado).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EstadoConfigTela {
    #[serde(flatten)]
    pub config: ConfigTelaRemota,
    /// `None` = arquivo íntegro (ou ausente). `Some(codigo)` = caiu fechado por segurança.
    pub aviso: Option<String>,
}

fn calcular_selo(chave: &[u8], cfg: &ConfigTelaRemota) -> Vec<u8> {
    let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, chave);
    ring::hmac::sign(&k, &cfg.bytes_selo()).as_ref().to_vec()
}

/// Leitura/gravação selada da [`ConfigTelaRemota`], com cache por `(mtime, tamanho)` do arquivo.
pub struct ArmazemConfigTela {
    arquivo: PathBuf,
    chaveiro: Arc<dyn CofreChavesRede>,
    cache: Mutex<Option<(Option<(SystemTime, u64)>, EstadoConfigTela)>>,
    gravacao: Mutex<()>,
}

impl ArmazemConfigTela {
    pub fn novo(pasta_atelier: &Path, chaveiro: Arc<dyn CofreChavesRede>) -> Self {
        Self {
            arquivo: pasta_atelier.join(ARQUIVO_CONFIG_TELA),
            chaveiro,
            cache: Mutex::new(None),
            gravacao: Mutex::new(()),
        }
    }

    pub fn caminho(&self) -> &Path {
        &self.arquivo
    }

    fn assinatura_arquivo(&self) -> Option<(SystemTime, u64)> {
        std::fs::metadata(&self.arquivo)
            .ok()
            .map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()))
    }

    /// Configuração efetiva. **Nunca** devolve algo ligado sem selo válido.
    pub fn carregar(&self) -> EstadoConfigTela {
        let assinatura = self.assinatura_arquivo();
        {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((a, est)) = cache.as_ref()
                && *a == assinatura
                && assinatura.is_some()
            {
                return est.clone();
            }
        }
        let est = self.carregar_sem_cache();
        // só guarda em cache leitura conclusiva (chaveiro indisponível tenta de novo na próxima)
        if est.aviso.as_deref() != Some(AVISO_CHAVEIRO_INDISPONIVEL) {
            *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((assinatura, est.clone()));
        }
        est
    }

    fn fechado(aviso: &str) -> EstadoConfigTela {
        EstadoConfigTela { config: ConfigTelaRemota::default(), aviso: Some(aviso.to_string()) }
    }

    fn carregar_sem_cache(&self) -> EstadoConfigTela {
        let texto = match std::fs::read_to_string(&self.arquivo) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return EstadoConfigTela { config: ConfigTelaRemota::default(), aviso: None };
            }
            Err(_) => return Self::fechado(AVISO_ARQUIVO_CORROMPIDO),
        };
        let Ok(arq) = serde_json::from_str::<ArquivoConfigTela>(&texto) else {
            return Self::fechado(AVISO_ARQUIVO_CORROMPIDO);
        };
        let Ok(cfg) = arq.config.normalizada() else {
            return Self::fechado(AVISO_ARQUIVO_CORROMPIDO);
        };
        let chave = match self.chaveiro.ler_segredo_local(CHAVEIRO_REDE_CONTA_SELO_TELA) {
            Ok(Some(k)) => k,
            Ok(None) => return Self::fechado(AVISO_SELO_INVALIDO),
            Err(_) => return Self::fechado(AVISO_CHAVEIRO_INDISPONIVEL),
        };
        let Ok(selo) = decodificar_hex(arq.selo.trim()) else {
            return Self::fechado(AVISO_SELO_INVALIDO);
        };
        let esperado = calcular_selo(&chave, &cfg);
        if !igual_tempo_constante(&selo, &esperado) {
            return Self::fechado(AVISO_SELO_INVALIDO);
        }
        EstadoConfigTela { config: cfg, aviso: None }
    }

    /// Grava a configuração + selo. Sem chaveiro, recusa (nada é ligado sem selo).
    pub fn salvar(&self, cfg: ConfigTelaRemota) -> ResRede<EstadoConfigTela> {
        let cfg = cfg.normalizada()?;
        let _g = self.gravacao.lock().unwrap_or_else(|e| e.into_inner());
        let chave = match self.chaveiro.ler_segredo_local(CHAVEIRO_REDE_CONTA_SELO_TELA)? {
            Some(k) if k.len() == 32 => k.to_vec(),
            _ => {
                let mut nova = [0u8; 32];
                getrandom::getrandom(&mut nova)
                    .map_err(|e| ErroRede::Cripto(format!("falha CSPRNG ao gerar chave do selo: {e}")))?;
                self.chaveiro.guardar_segredo_local(CHAVEIRO_REDE_CONTA_SELO_TELA, &nova)?;
                nova.to_vec()
            }
        };
        let selo = hex_minusculo(&calcular_selo(&chave, &cfg));
        let arq = ArquivoConfigTela { config: cfg.clone(), selo };
        let json = serde_json::to_string_pretty(&arq)
            .map_err(|e| ErroRede::FormatoInvalido(format!("falha ao serializar config de tela: {e}")))?;
        if let Some(pai) = self.arquivo.parent() {
            std::fs::create_dir_all(pai)?;
        }
        let tmp = self.arquivo.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4().simple()));
        let res = (|| -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(json.as_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &self.arquivo)
        })();
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp);
            return Err(ErroRede::Io(format!("falha ao gravar {ARQUIVO_CONFIG_TELA}: {e}")));
        }
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(self.carregar())
    }
}

// ---------- política ----------

/// Recusa tipada (código estável para a tela/cliente + mensagem legível).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecusaTela {
    pub codigo: &'static str,
    pub mensagem: String,
}

impl RecusaTela {
    pub fn nova(codigo: &'static str, mensagem: impl Into<String>) -> Self {
        Self { codigo, mensagem: mensagem.into() }
    }
}

/// Quem está do outro lado do canal de tela (identidade mTLS + catálogo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerTela {
    pub device_pub: [u8; 32],
    pub device_id: String,
    pub nome: String,
    pub papel: PapelDispositivo,
    pub dono_id: String,
}

/// Regras de abertura no hospedeiro (fail-closed).
pub fn avaliar_abertura(
    cfg: &EstadoConfigTela,
    controle_remoto_bloqueado: bool,
    proprio_dono_id: &str,
    peer: &PeerTela,
) -> Result<(), RecusaTela> {
    if peer.dono_id.is_empty() || proprio_dono_id.is_empty() || peer.dono_id != proprio_dono_id {
        return Err(RecusaTela::nova("terceiro_bloqueado", "dispositivo de outro dono nunca abre a tela"));
    }
    if peer.papel == PapelDispositivo::Librarian {
        return Err(RecusaTela::nova("librarian_bloqueado", "Librarian nunca abre a tela"));
    }
    if controle_remoto_bloqueado {
        return Err(RecusaTela::nova("controle_remoto_bloqueado", "controle remoto bloqueado neste computador"));
    }
    if let Some(aviso) = &cfg.aviso {
        return Err(RecusaTela::nova(
            "config_tela_invalida",
            format!("configuração do Portal de Tela recusada por segurança ({aviso})"),
        ));
    }
    if !cfg.config.habilitada {
        return Err(RecusaTela::nova("tela_desabilitada", "o Portal de Tela está desligado neste computador"));
    }
    match peer.papel {
        PapelDispositivo::Par => Ok(()),
        PapelDispositivo::Companion => {
            if cfg.config.companions_permitidos.iter().any(|d| d == &peer.device_id) {
                Ok(())
            } else {
                Err(RecusaTela::nova("companion_nao_permitido", "este Companion não foi liberado neste computador"))
            }
        }
        PapelDispositivo::Librarian => Err(RecusaTela::nova("librarian_bloqueado", "Librarian nunca abre a tela")),
    }
}

/// Elevação de um `Par`: só com `permitir_controle`.
pub fn avaliar_elevacao_par(cfg: &EstadoConfigTela) -> Result<(), RecusaTela> {
    if cfg.aviso.is_some() || !cfg.config.habilitada || !cfg.config.permitir_controle {
        return Err(RecusaTela::nova("controle_nao_permitido", "controle remoto não liberado neste computador"));
    }
    Ok(())
}

/// Anti-replay de `nonce_cliente` (por Companion), com esquecimento depois de `expira_em`.
#[derive(Default)]
pub struct RegistroNonces {
    vistos: HashMap<(String, String), i64>,
}

impl RegistroNonces {
    /// `true` se o nonce é inédito (e passa a ser lembrado até `expira_em`).
    pub fn registrar(&mut self, device_id: &str, nonce: &str, expira_em: i64, agora: i64) -> bool {
        self.vistos.retain(|_, exp| *exp >= agora);
        let chave = (device_id.to_string(), nonce.to_string());
        if self.vistos.contains_key(&chave) {
            return false;
        }
        if self.vistos.len() >= MAX_NONCES_LEMBRADOS {
            // cheio de nonces vivos: recusa (fail-closed) em vez de esquecer um
            return false;
        }
        self.vistos.insert(chave, expira_em);
        true
    }
}

/// Dados do pedido de elevação de um Companion.
pub struct PedidoElevacaoCompanion<'a> {
    pub sessao_id: &'a str,
    pub hospedeiro_device_id: &'a str,
    pub nonce_cliente: &'a str,
    pub expira_em: i64,
    pub assinatura: Option<&'a AssinaturaTelaP256>,
}

/// Elevação de um `Companion`: `permitir_controle` + ainda liberado + assinatura ECDSA P-256 da chave **já fixada**
/// (nunca TOFU aqui) + janela curta + nonce inédito.
pub fn verificar_elevacao_companion(
    cfg: &EstadoConfigTela,
    peer: &PeerTela,
    chave_pinada: Option<&[u8]>,
    pedido: &PedidoElevacaoCompanion<'_>,
    nonces: &mut RegistroNonces,
    agora_unix: i64,
) -> Result<(), RecusaTela> {
    avaliar_elevacao_par(cfg)?;
    if !cfg.config.companions_permitidos.iter().any(|d| d == &peer.device_id) {
        return Err(RecusaTela::nova("companion_nao_permitido", "este Companion não está mais liberado"));
    }
    let Some(assinatura) = pedido.assinatura else {
        return Err(RecusaTela::nova("assinatura_ausente", "elevação do Companion exige confirmação biométrica"));
    };
    let Some(pinada) = chave_pinada else {
        return Err(RecusaTela::nova("chave_p256_nao_fixada", "nenhuma chave P-256 fixada para este Companion"));
    };
    if pedido.nonce_cliente.is_empty() {
        return Err(RecusaTela::nova("nonce_invalido", "nonce_cliente vazio"));
    }
    validar_janela_elevacao(pedido.expira_em, agora_unix)
        .map_err(|m| RecusaTela::nova("elevacao_expirada", m))?;
    let ponto = extrair_ponto_p256(pinada).map_err(|m| RecusaTela::nova("chave_p256_invalida", m))?;
    if let Some(do_quadro) = assinatura.chave_pub.as_deref() {
        let q = extrair_ponto_p256(do_quadro).map_err(|m| RecusaTela::nova("chave_p256_invalida", m))?;
        if q != ponto {
            return Err(RecusaTela::nova("chave_p256_divergente", "chave P-256 do pedido diverge da fixada"));
        }
    }
    if assinatura.assinatura_der.is_empty() || assinatura.assinatura_der.len() > 80 {
        return Err(RecusaTela::nova("assinatura_invalida", "assinatura ECDSA DER com tamanho inválido"));
    }
    let msg = bytes_para_assinar_elevacao_tela(
        pedido.sessao_id,
        pedido.hospedeiro_device_id,
        &peer.device_id,
        pedido.nonce_cliente,
        pedido.expira_em,
    );
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, &ponto[..])
        .verify(&msg, &assinatura.assinatura_der)
        .map_err(|_| RecusaTela::nova("assinatura_invalida", "assinatura ECDSA P-256 da elevação inválida"))?;
    // o nonce só é consumido depois da assinatura válida (lixo não envenena o registro)
    if !nonces.registrar(&peer.device_id, pedido.nonce_cliente, pedido.expira_em, agora_unix) {
        return Err(RecusaTela::nova("replay_nonce", "nonce_cliente já usado (replay)"));
    }
    Ok(())
}

// ---------- área protegida da pílula ----------

/// Retângulo normalizado (`0.0..=1.0`) da pílula física do hospedeiro, onde a entrada remota é bloqueada.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetanguloProtegido {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl RetanguloProtegido {
    pub fn validar(&self) -> ResRede<()> {
        let ok = [self.x0, self.y0, self.x1, self.y1].iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            && self.x0 < self.x1
            && self.y0 < self.y1;
        if !ok {
            return Err(ErroRede::Invalido(
                "retângulo da pílula inválido (esperado 0 <= x0 < x1 <= 1 e 0 <= y0 < y1 <= 1)".into(),
            ));
        }
        Ok(())
    }

    pub fn contem(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
}

/// Área protegida registrada (opcionalmente presa a um monitor).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AreaProtegida {
    #[serde(flatten)]
    pub retangulo: RetanguloProtegido,
    /// `None` = vale para qualquer monitor ativo.
    #[serde(default)]
    pub monitor_id: Option<String>,
}

impl AreaProtegida {
    pub fn bloqueia(&self, monitor_ativo: &str, x: f32, y: f32) -> bool {
        self.monitor_id.as_deref().is_none_or(|m| m == monitor_ativo) && self.retangulo.contem(x, y)
    }
}

// ---------- tempos ----------

/// Tempos da sessão (padrão: decaimento 120 s, ociosidade 600 s; testes encurtam).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemposTela {
    pub decaimento_controle: Duration,
    pub ociosidade: Duration,
    /// Intervalo de reconferência da política (kill-switch, opt-in, revogação) durante a sessão.
    pub reconferir_politica: Duration,
}

impl Default for TemposTela {
    fn default() -> Self {
        Self {
            decaimento_controle: Duration::from_secs(TIMEOUT_DECAIMENTO_CONTROLE_SEGS),
            ociosidade: Duration::from_secs(TIMEOUT_OCIOSIDADE_TELA_SEGS),
            reconferir_politica: Duration::from_secs(2),
        }
    }
}

// ---------- auditoria ----------

/// Auditoria local do Portal de Tela (o texto colado nunca é gravado, só o tamanho).
pub struct AuditoriaTela {
    arquivo: PathBuf,
    trava: Mutex<()>,
}

impl AuditoriaTela {
    pub fn nova(pasta_atelier: &Path) -> Self {
        Self { arquivo: pasta_atelier.join(ARQUIVO_AUDITORIA_TELA), trava: Mutex::new(()) }
    }

    pub fn caminho(&self) -> &Path {
        &self.arquivo
    }

    /// Grava uma linha; falha de disco não derruba a sessão (mas é tentada sempre).
    pub fn registrar(&self, evento: &str, sessao_id: &str, peer: &PeerTela, motivo: Option<&str>, extra: serde_json::Value) {
        let linha = json!({
            "em": crate::db::agora(),
            "evento": evento,
            "sessao_id": sessao_id,
            "peer_device_id": peer.device_id,
            "peer_nome": peer.nome,
            "papel": peer.papel.as_str(),
            "motivo": motivo,
            "extra": extra,
        });
        let _g = self.trava.lock().unwrap_or_else(|e| e.into_inner());
        if std::fs::metadata(&self.arquivo).map(|m| m.len()).unwrap_or(0) > MAX_BYTES_AUDITORIA {
            let _ = std::fs::rename(&self.arquivo, self.arquivo.with_extension("log.1"));
        }
        if let Some(pai) = self.arquivo.parent() {
            let _ = std::fs::create_dir_all(pai);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.arquivo) {
            let _ = writeln!(f, "{linha}");
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::rede::chaveiro::{ChaveiroIndisponivelSimulado, ChaveiroMemoria};
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    fn pasta() -> PathBuf {
        let p = std::env::temp_dir().join(format!("atelier-tela-seg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn peer(papel: PapelDispositivo, dono: &str) -> PeerTela {
        PeerTela { device_pub: [7; 32], device_id: "dev-c".into(), nome: "X".into(), papel, dono_id: dono.into() }
    }

    fn ligada(controle: bool, companions: &[&str]) -> EstadoConfigTela {
        EstadoConfigTela {
            config: ConfigTelaRemota {
                habilitada: true,
                permitir_controle: controle,
                companions_permitidos: companions.iter().map(|s| s.to_string()).collect(),
            },
            aviso: None,
        }
    }

    #[test]
    fn padrao_e_desligado_e_selo_protege_o_arquivo() {
        let p = pasta();
        let ch: Arc<dyn CofreChavesRede> = Arc::new(ChaveiroMemoria::novo());
        let a = ArmazemConfigTela::novo(&p, ch.clone());
        assert_eq!(a.carregar(), EstadoConfigTela { config: ConfigTelaRemota::default(), aviso: None });

        let est = a
            .salvar(ConfigTelaRemota {
                habilitada: true,
                permitir_controle: true,
                companions_permitidos: vec!["b".into(), "a".into(), "a".into(), " ".into()],
            })
            .unwrap();
        assert_eq!(est.aviso, None);
        assert!(est.config.habilitada && est.config.permitir_controle);
        assert_eq!(est.config.companions_permitidos, vec!["a".to_string(), "b".to_string()]);

        // outra instância (sem cache) lê igual
        assert_eq!(ArmazemConfigTela::novo(&p, ch.clone()).carregar(), est);

        // adulteração: um script tenta liberar mais um Companion sem a chave do selo
        let caminho = p.join(ARQUIVO_CONFIG_TELA);
        let texto = std::fs::read_to_string(&caminho).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&texto).unwrap();
        v["companions_permitidos"] = json!(["a", "b", "intruso"]);
        std::fs::write(&caminho, v.to_string()).unwrap();
        let caiu = a.carregar();
        assert_eq!(caiu.aviso.as_deref(), Some(AVISO_SELO_INVALIDO));
        assert!(!caiu.config.habilitada && !caiu.config.permitir_controle);
        assert!(caiu.config.companions_permitidos.is_empty());

        // arquivo criado do zero por fora (sem selo) também não liga nada
        std::fs::write(&caminho, r#"{"habilitada":true,"permitir_controle":true}"#).unwrap();
        assert_eq!(a.carregar().aviso.as_deref(), Some(AVISO_SELO_INVALIDO));
        // lixo
        std::fs::write(&caminho, "{{{").unwrap();
        assert_eq!(a.carregar().aviso.as_deref(), Some(AVISO_ARQUIVO_CORROMPIDO));

        // chaveiro sem a chave (outra máquina copiou o arquivo): cai fechado
        let est2 = a.salvar(ConfigTelaRemota { habilitada: true, ..Default::default() }).unwrap();
        assert!(est2.config.habilitada);
        let outro: Arc<dyn CofreChavesRede> = Arc::new(ChaveiroMemoria::novo());
        assert_eq!(ArmazemConfigTela::novo(&p, outro).carregar().aviso.as_deref(), Some(AVISO_SELO_INVALIDO));
        // chaveiro indisponível: cai fechado e não salva
        let ind: Arc<dyn CofreChavesRede> = Arc::new(ChaveiroIndisponivelSimulado::default());
        let a3 = ArmazemConfigTela::novo(&p, ind);
        assert_eq!(a3.carregar().aviso.as_deref(), Some(AVISO_CHAVEIRO_INDISPONIVEL));
        assert!(a3.salvar(ConfigTelaRemota { habilitada: true, ..Default::default() }).is_err());
        let _ = std::fs::remove_dir_all(&p);
    }

    #[test]
    fn politica_de_abertura_fail_closed() {
        let dono = "d1";
        let off = EstadoConfigTela { config: ConfigTelaRemota::default(), aviso: None };
        let on = ligada(false, &["dev-c"]);
        // opt-in desligado
        assert_eq!(avaliar_abertura(&off, false, dono, &peer(PapelDispositivo::Par, dono)).unwrap_err().codigo, "tela_desabilitada");
        // Par ok, Companion listado ok
        assert!(avaliar_abertura(&on, false, dono, &peer(PapelDispositivo::Par, dono)).is_ok());
        assert!(avaliar_abertura(&on, false, dono, &peer(PapelDispositivo::Companion, dono)).is_ok());
        // Companion fora da lista
        let on_sem = ligada(false, &["outro"]);
        assert_eq!(
            avaliar_abertura(&on_sem, false, dono, &peer(PapelDispositivo::Companion, dono)).unwrap_err().codigo,
            "companion_nao_permitido"
        );
        // Librarian e terceiros sempre
        assert_eq!(avaliar_abertura(&on, false, dono, &peer(PapelDispositivo::Librarian, dono)).unwrap_err().codigo, "librarian_bloqueado");
        assert_eq!(avaliar_abertura(&on, false, dono, &peer(PapelDispositivo::Par, "d2")).unwrap_err().codigo, "terceiro_bloqueado");
        assert_eq!(avaliar_abertura(&on, false, "", &peer(PapelDispositivo::Par, "")).unwrap_err().codigo, "terceiro_bloqueado");
        // kill-switch
        assert_eq!(avaliar_abertura(&on, true, dono, &peer(PapelDispositivo::Par, dono)).unwrap_err().codigo, "controle_remoto_bloqueado");
        // aviso de selo
        let mut av = ligada(true, &["dev-c"]);
        av.aviso = Some(AVISO_SELO_INVALIDO.into());
        assert_eq!(avaliar_abertura(&av, false, dono, &peer(PapelDispositivo::Par, dono)).unwrap_err().codigo, "config_tela_invalida");
        // elevação do Par
        assert!(avaliar_elevacao_par(&on).is_err());
        assert!(avaliar_elevacao_par(&ligada(true, &[])).is_ok());
    }

    #[test]
    fn elevacao_companion_exige_p256_fixada_janela_e_nonce_inedito() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let par = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let ponto = par.public_key().as_ref().to_vec();
        let pkcs8_b = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let outro = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8_b.as_ref(), &rng).unwrap();

        let cfg = ligada(true, &["dev-c"]);
        let p = peer(PapelDispositivo::Companion, "d");
        let agora = 1_000_000;
        let assinar = |k: &EcdsaKeyPair, nonce: &str, exp: i64| AssinaturaTelaP256 {
            assinatura_der: k
                .sign(&rng, &bytes_para_assinar_elevacao_tela("s", "host", "dev-c", nonce, exp))
                .unwrap()
                .as_ref()
                .to_vec(),
            chave_pub: None,
        };
        let mut nonces = RegistroNonces::default();
        let pedido = |nonce: &'static str, exp: i64, a: Option<&'static AssinaturaTelaP256>| PedidoElevacaoCompanion {
            sessao_id: "s",
            hospedeiro_device_id: "host",
            nonce_cliente: nonce,
            expira_em: exp,
            assinatura: a,
        };
        let a1: &'static AssinaturaTelaP256 = Box::leak(Box::new(assinar(&par, "n1", agora + 60)));
        // sem assinatura
        assert_eq!(
            verificar_elevacao_companion(&cfg, &p, Some(&ponto), &pedido("n1", agora + 60, None), &mut nonces, agora).unwrap_err().codigo,
            "assinatura_ausente"
        );
        // sem chave fixada
        assert_eq!(
            verificar_elevacao_companion(&cfg, &p, None, &pedido("n1", agora + 60, Some(a1)), &mut nonces, agora).unwrap_err().codigo,
            "chave_p256_nao_fixada"
        );
        // assinatura de outra chave
        let a_outro: &'static AssinaturaTelaP256 = Box::leak(Box::new(assinar(&outro, "n1", agora + 60)));
        assert_eq!(
            verificar_elevacao_companion(&cfg, &p, Some(&ponto), &pedido("n1", agora + 60, Some(a_outro)), &mut nonces, agora)
                .unwrap_err()
                .codigo,
            "assinatura_invalida"
        );
        // válida
        assert!(verificar_elevacao_companion(&cfg, &p, Some(&ponto), &pedido("n1", agora + 60, Some(a1)), &mut nonces, agora).is_ok());
        // replay
        assert_eq!(
            verificar_elevacao_companion(&cfg, &p, Some(&ponto), &pedido("n1", agora + 60, Some(a1)), &mut nonces, agora).unwrap_err().codigo,
            "replay_nonce"
        );
        // janela longa demais
        let a_longa: &'static AssinaturaTelaP256 = Box::leak(Box::new(assinar(&par, "n2", agora + 500)));
        assert_eq!(
            verificar_elevacao_companion(&cfg, &p, Some(&ponto), &pedido("n2", agora + 500, Some(a_longa)), &mut nonces, agora)
                .unwrap_err()
                .codigo,
            "elevacao_expirada"
        );
        // sem permitir_controle
        assert!(
            verificar_elevacao_companion(&ligada(false, &["dev-c"]), &p, Some(&ponto), &pedido("n3", agora + 60, Some(a1)), &mut nonces, agora)
                .is_err()
        );
    }

    #[test]
    fn area_protegida_e_retangulo() {
        let r = RetanguloProtegido { x0: 0.9, y0: 0.0, x1: 1.0, y1: 0.1 };
        assert!(r.validar().is_ok());
        assert!(RetanguloProtegido { x0: 0.5, y0: 0.0, x1: 0.4, y1: 0.1 }.validar().is_err());
        assert!(RetanguloProtegido { x0: f32::NAN, y0: 0.0, x1: 0.4, y1: 0.1 }.validar().is_err());
        let a = AreaProtegida { retangulo: r, monitor_id: Some("m1".into()) };
        assert!(a.bloqueia("m1", 0.95, 0.05));
        assert!(!a.bloqueia("m2", 0.95, 0.05));
        assert!(!a.bloqueia("m1", 0.5, 0.5));
        let todas = AreaProtegida { retangulo: r, monitor_id: None };
        assert!(todas.bloqueia("qualquer", 1.0, 0.0));
    }

    #[test]
    fn nonces_esquecem_depois_de_expirar() {
        let mut n = RegistroNonces::default();
        assert!(n.registrar("d", "x", 10, 0));
        assert!(!n.registrar("d", "x", 10, 5));
        assert!(n.registrar("outro", "x", 10, 5));
        assert!(n.registrar("d", "x", 30, 11));
    }

    #[test]
    fn auditoria_grava_linhas_sem_texto_colado() {
        let p = pasta();
        let a = AuditoriaTela::nova(&p);
        a.registrar("colar_texto", "s1", &peer(PapelDispositivo::Par, "d"), None, json!({ "bytes": 5 }));
        let t = std::fs::read_to_string(a.caminho()).unwrap();
        let v: serde_json::Value = serde_json::from_str(t.lines().next().unwrap()).unwrap();
        assert_eq!(v["evento"], "colar_texto");
        assert_eq!(v["extra"]["bytes"], 5);
        let _ = std::fs::remove_dir_all(&p);
    }
}
