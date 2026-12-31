//! RPCs do Companion Android v0.6.0, travas de servidor e verificador ECDSA P-256.
//!
//! Tudo o que é específico do `Companion` vive aqui, para o `gerente.rs` só ter a colagem:
//!
//! - **Wire**: os tipos aninhados dos quadros `companion_hello`, `conversa_listar_*`,
//!   `conversa_explorar_*`, `conversa_arquivo_*`, `conversa_plano_*`, `swarm_*` e `sinal_atencao*`.
//!   Os nomes JSON são **bit-a-bit** os de `QuadrosRpc.kt` (app Android); os campos a mais que o
//!   servidor devolve (ex.: `entrada_id`, `transferencia_id`, `capacidades`) são opcionais e o app
//!   (que lê com `opt*`) os ignora.
//! - **Verificador `assinatura_permissao_v2`**: ECDSA P-256/SHA-256 (DER) com `ring`, chave SPKI DER
//!   do Android Keystore (ou ponto cru de 65 bytes) e os bytes canônicos de `AssinaturaPermissaoV2.kt`.
//! - **Confinamento da pasta de trabalho** (explorar/abrir arquivo): `entrada_id` opacos com TTL, sem `..`,
//!   caminho absoluto, UNC, drive, ADS, symlink/reparse point, `.atelier-versoes`, `.atelier-quarentena`,
//!   `.git`, `node_modules`, `target`, `cofre.db` e `cofre.db-*`.
//! - **Transferência P0 restrita** em chunks de 512 KiB, presa ao dispositivo, à bancada, à conversa e
//!   à geração do Bastão, revalidada a cada chunk.
//! - **Fila de sinais de atenção** em memória com cursor monotônico (snapshot/replay, ao vivo e `ack`).
//! - **Travas de servidor**: `Companion` não faz P1 de dados (`Watermarks*`, `SyncOpsLote`, `Cofre*`,
//!   `Chat*`) nem `chunk_pedido` genérico de bancada; só controle/vigência, catálogo restrito e estes RPCs.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use super::rpc::MAX_TTL_PERMISSAO_COMPANION_SEGS;
use std::sync::Arc;
use tokio::sync::mpsc;

use super::gerente::{
    LeituraWorkspaceId, MensagemControleRede, RedeGerente, agora_unix_secs, eh_workspace_somente_local,
    ler_workspace_id_com_status,
};
use crate::conversa::EstadoVivaResumo;
use crate::sync::identidade::DeviceLocal;
use super::rpc::{
    CompanionDocumentosListarReq, CompanionDocumentosListarResp, ContextoPoliticaRpc, MensagemRpc, OperacaoPoliticaRpc,
    validar_politica_rpc,
};


// ---------- Constantes do protocolo ----------

/// Versão do protocolo Companion negociada em `companion_hello`.
pub const VERSAO_PROTOCOLO_COMPANION: u32 = 1;

/// Capacidades que este servidor anuncia em `companion_hello_resp`.
pub const CAPACIDADES_SERVIDOR: [&str; 14] = [
    "conversa_listar",
    "conversa_explorar",
    "conversa_arquivo_p0",
    "conversa_plano",
    "swarm_leitura",
    "sinal_atencao",
    "permissao_p256_v2",
    "escopos_detalhe",
    "mesas_v2",
    "documento_listar",
    "conversa_historico",
    "conversa_upload_anexo",
    "companion_ditado_nativo",
    "conversa_arquivo_midia",
];

pub use super::{MAX_BYTES_ARQUIVO_COMPANION, TAMANHO_CHUNK_COMPANION};
/// Até este tamanho o `conversa_arquivo_abrir_resp` já leva o conteúdo (`conteudo`/`dados_b64`) por padrão.
pub const LIMITE_INLINE_BYTES: u64 = 64 * 1024;
/// Teto máximo de entrega inline quando o cliente informa `inline_ate_bytes` (2 MiB brutos ≈ 2,67 MiB em Base64,
/// cabendo com folga em `LIMITE_FRAME_PADRAO` = 4 MiB).
pub const LIMITE_INLINE_MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Validade de uma sessão de transferência.
pub const TTL_TRANSFERENCIA_SEGS: i64 = 600;
/// Validade de um `entrada_id` opaco.
pub const TTL_ENTRADA_SEGS: i64 = 900;
/// Página padrão e máxima de listagens (conversas, entradas de pasta, mensagens).
pub const LIMITE_PAGINA_PADRAO: u32 = 100;
pub const LIMITE_PAGINA_MAX: u32 = 100;
/// Máximo de `entrada_id` guardados ao mesmo tempo **por dispositivo** (evita um dispositivo expulsar outro).
const MAX_ENTRADAS_OPACAS_POR_DISPOSITIVO: usize = 1024;
/// Máximo de transferências simultâneas por dispositivo.
const MAX_TRANSFERENCIAS_POR_DISPOSITIVO: usize = 8;
/// Tamanho da fila de sinais de atenção em memória (descarta os mais antigos).
const MAX_SINAIS_FILA: usize = 512;
/// Algoritmo único aceito em `assinatura_permissao_v2`.
pub const ALGORITMO_P256: &str = "ecdsa_p256_sha256";

const DOMINIO_ASSINATURA_PERMISSAO_V2: &[u8] = b"atelier-permissao-v2\0";

/// Nomes (comparados sem diferenciar caixa) que o Companion nunca enxerga no workspace.
const NOMES_EXCLUIDOS: [&str; 6] = [
    ".atelier-versoes",
    ".atelier-quarentena",
    ".git",
    "node_modules",
    "target",
    "cofre.db",
];

pub fn versao_padrao() -> u32 {
    VERSAO_PROTOCOLO_COMPANION
}

pub fn verdadeiro() -> bool {
    true
}

fn agora_unix() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

// ---------- Tipos de fio (nomes JSON idênticos ao `QuadrosRpc.kt`) ----------

/// Workspace autorizado com o nome humano (`escopos_detalhe`). Campo novo: o nome do fio não leva
/// "bancada"/"workspace" de propósito, fora do vocabulário congelado da v0.7.5.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct EscopoCompanionWire {
    pub id: String,
    pub nome: String,
}

/// Computador `Par` da Rede Pessoal visto pelo Companion (Multi-PC). Campos opcionais para que apps antigos
/// ignorem; `escopos` são os ids de Workspace autorizados a este celular que o computador tem disponíveis
/// (nome sem "bancada"/"workspace" de propósito: é um campo novo, fora do vocabulário congelado da v0.7.5).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct ParRedeCompanionWire {
    pub device_id: String,
    pub nome: String,
    #[serde(default)]
    pub enderecos: Vec<String>,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub escopos: Vec<String>,
    /// `true` no computador que está respondendo esta sessão.
    #[serde(default)]
    pub local: bool,
    /// Nomes humanos de `escopos` (os que o catálogo/configuração deste PC conhece).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub escopos_detalhe: Vec<EscopoCompanionWire>,
}

/// Capacidades efetivas por conversa. As cinco primeiras são as do app (`CapacidadesConversa`);
/// as demais detalham o que o servidor permite (o app as ignora).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CapacidadesConversaWire {
    #[serde(default = "verdadeiro")]
    pub assinar: bool,
    #[serde(default = "verdadeiro")]
    pub responder: bool,
    #[serde(default = "verdadeiro")]
    pub parar: bool,
    #[serde(default)]
    pub enviar: bool,
    #[serde(default)]
    pub permissao: bool,
    #[serde(default)]
    pub acompanhar: bool,
    #[serde(default)]
    pub responder_opcoes: bool,
    #[serde(default)]
    pub responder_texto: bool,
    #[serde(default)]
    pub ler_anexos: bool,
    #[serde(default)]
    #[serde(rename = "listar_workspace")]
    pub listar_pasta_trabalho: bool,
    #[serde(default)]
    pub exportar_arquivo: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConversaResumoWire {
    pub conversa_uuid: String,
    pub titulo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesa_chave: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documento_codigo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documento_titulo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agente: Option<String>,
    #[serde(default = "padrao_verdadeiro")]
    pub aberta: bool,
    pub mandatario_device_id: String,
    #[serde(default)]
    pub mandatario_geracao: i64,
    pub capacidades: CapacidadesConversaWire,
    #[serde(default)]
    pub em_andamento: bool,
    #[serde(default)]
    #[serde(rename = "tem_workspace")]
    pub tem_pasta_trabalho: bool,
    #[serde(default)]
    pub tem_plano: bool,
    /// Pendências abertas (permissão + pergunta + ajuda); as conversas com mais pendências vêm primeiro.
    #[serde(default)]
    pub pendencias: u32,
    /// Só com `incluir_historico`: última atividade (RFC 3339 / texto do banco).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atualizada_em: Option<String>,
    /// Só com `incluir_historico`: nome da bancada da conversa ("Geral" ou o título do documento).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesa_titulo: Option<String>,
    /// A conversa está numa aba da tela do Desktop agora.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub em_aba: bool,
    /// A sessão do agente está ligada (ou trabalhando) neste PC.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sessao_ligada: bool,
}

pub type AbaMesaWire = crate::api::AbaAbertaTela;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MesaResumoWire {
    pub chave: String,
    pub titulo: String,
    pub documento_codigo: Option<String>,
    pub documento_tipo: Option<String>,
    pub aberta: bool,
    pub ativa: bool,
    pub conversas_ativas: u32,
    pub total_conversas: u32,
    pub pendencias: u32,
    pub terminais_ativos: u32,
    pub abas: Vec<AbaMesaWire>,
    /// `mesas_v2`: de onde vêm `abas` (`"ao_vivo" | "ultima_foto" | "indisponivel"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abas_fonte: Option<String>,
    /// `mesas_v2`: quando a foto das abas foi tirada (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abas_em: Option<String>,
    /// `mesas_v2`: UUIDs das conversas ligadas da bancada que não estão em `abas`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conversas_ligadas: Vec<String>,
    /// `mesas_v2`: ids dos terminais vivos da bancada que não estão em `abas`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminais: Vec<String>,
}

/// Visão do workspace com a contagem de documentos (`companion_documentos_listar`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct VisaoResumoWire {
    pub id: i64,
    pub nome: String,
    #[serde(default)]
    pub icone: Option<String>,
    #[serde(default)]
    pub grupo: Option<String>,
    #[serde(default)]
    pub contagem: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct DocumentoResumoWire {
    pub codigo: String,
    pub titulo: String,
    pub tipo_doc: String,
    #[serde(default)]
    pub tipo_icone: Option<String>,
    #[serde(default)]
    pub favorito: bool,
    #[serde(default)]
    pub atualizado_em: Option<String>,
    /// Chave da bancada do documento quando ela existe (`item:<id>`).
    #[serde(default)]
    pub mesa_chave: Option<String>,
    /// A bancada do documento está aberta na tela do Desktop agora.
    #[serde(default)]
    pub tem_mesa_aberta: bool,
}


#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PropriedadeDocWire {
    pub id: i64,
    pub nome: String,
    pub especie: String,
    pub valor: Value,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NotaDocWire {
    pub id: i64,
    pub texto: String,
    pub autor: String,
    pub criado_em: String,
    pub editado_em: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TerminalResumoWire {
    pub terminal_id: String,
    pub mesa_chave: String,
    pub titulo: String,
    pub cwd_relativo: String,
    pub criado_por_companion: bool,
}

impl From<crate::terminal::InfoTerminal> for TerminalResumoWire {
    fn from(t: crate::terminal::InfoTerminal) -> Self {
        Self {
            terminal_id: t.id,
            mesa_chave: t.mesa_chave,
            titulo: t.titulo,
            cwd_relativo: t.cwd_relativo,
            criado_por_companion: t.criado_por_companion,
        }
    }
}

fn padrao_verdadeiro() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EntradaPastaTrabalhoWire {
    pub caminho: String,
    #[serde(default)]
    pub pasta: bool,
    #[serde(default)]
    pub tamanho: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// Id opaco desta entrada (vale só para o dispositivo/bancada/conversa/geração que a listou).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrada_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tamanho_bytes: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ArquivoAlteradoWire {
    pub caminho: String,
    #[serde(default)]
    pub adicoes: i64,
    #[serde(default)]
    pub remocoes: i64,
    #[serde(default)]
    pub horario: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TrechoDiffWire {
    #[serde(default)]
    pub inicio_antigo: i64,
    #[serde(default)]
    pub inicio_novo: i64,
    #[serde(default)]
    pub linhas: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DiffUnificadoWire {
    pub caminho: String,
    #[serde(default)]
    pub trechos: Vec<TrechoDiffWire>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PlanoItemWire {
    pub titulo: String,
    #[serde(default)]
    pub concluido: bool,
    #[serde(default)]
    pub atual: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TarefaOrquestradorWire {
    pub titulo: String,
    pub responsavel: String,
    #[serde(default)]
    pub espera_externa: bool,
    #[serde(default)]
    pub concluida: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CanalSwarmWire {
    pub id: String,
    pub nome: String,
    #[serde(default)]
    pub direta: bool,
    #[serde(default)]
    pub novas: u32,
    #[serde(default)]
    pub trabalhando: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MensagemSwarmWire {
    pub canal: String,
    pub autor: String,
    #[serde(default)]
    pub papel: String,
    #[serde(default)]
    pub endereco: String,
    pub texto: String,
    #[serde(default)]
    pub ajuda: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
}

/// Base64 padrão opcional em `Option<Vec<u8>>` (o app manda `chave_pub_spki_b64` só quando quer).
mod b64_opcional {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(v: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(b) => s.serialize_str(&STANDARD.encode(b)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        let t: Option<String> = Option::deserialize(d)?;
        t.map(|s| STANDARD.decode(s.as_bytes()).map_err(de::Error::custom))
            .transpose()
    }
}

/// Base64 padrão obrigatório em `Vec<u8>` (assinatura DER).
mod b64_bytes {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let t = String::deserialize(d)?;
        STANDARD.decode(t.as_bytes()).map_err(de::Error::custom)
    }
}

fn algoritmo_padrao() -> String {
    ALGORITMO_P256.to_string()
}

/// `assinatura_permissao_v2` de `conversa_cmd`: ECDSA P-256 (DER) emitida pelo Android Keystore biométrico.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AssinaturaPermissaoV2Payload {
    #[serde(default = "algoritmo_padrao")]
    pub algoritmo: String,
    #[serde(with = "b64_bytes")]
    pub assinatura_der_b64: Vec<u8>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "b64_opcional"
    )]
    pub chave_pub_spki_b64: Option<Vec<u8>>,
}

// ---------- Verificador ECDSA P-256 `assinatura_permissao_v2` ----------

/// `SubjectPublicKeyInfo` DER fixo de uma chave EC P-256 (id-ecPublicKey + prime256v1 + BIT STRING de 65 bytes):
/// tudo antes do ponto não comprimido.
const PREFIXO_SPKI_P256: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
    0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// Extrai o ponto não comprimido (65 bytes, `04 || X || Y`) de uma chave P-256 em SPKI DER (91 bytes,
/// com o OID de `id-ecPublicKey` + `prime256v1` conferido byte a byte) ou já em ponto cru de 65 bytes.
pub fn extrair_ponto_p256(chave: &[u8]) -> Result<[u8; 65], &'static str> {
    let ponto: &[u8] = if chave.len() == 65 {
        chave
    } else if chave.len() == PREFIXO_SPKI_P256.len() + 65 {
        if chave[..PREFIXO_SPKI_P256.len()] != PREFIXO_SPKI_P256 {
            return Err("chave pública SPKI não é EC P-256 (OID/estrutura divergente)");
        }
        &chave[PREFIXO_SPKI_P256.len()..]
    } else {
        return Err("chave pública P-256 com tamanho inválido (esperado SPKI de 91 bytes ou ponto de 65)");
    };
    if ponto[0] != 0x04 {
        return Err("ponto P-256 deve estar no formato não comprimido (0x04)");
    }
    let mut saida = [0u8; 65];
    saida.copy_from_slice(ponto);
    Ok(saida)
}

fn escrever_texto(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u32).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

/// Bytes canônicos cobertos pela `assinatura_permissao_v2`; idêntico a `AssinaturaPermissaoV2.bytesCanonicos`
/// (`AssinaturaPermissaoV2.kt`): domínio, `request_uuid`, `conversa_uuid`, `permissao_id` (i64 BE), `opcao`,
/// `sha256_comando` em minúsculas e `expira_em` (i64 BE); textos com prefixo de tamanho `u32` BE.
pub fn bytes_para_assinar_permissao_v2(
    request_uuid: &str,
    conversa_uuid: &str,
    permissao_id: i64,
    opcao: &str,
    sha256_comando: &str,
    expira_em: i64,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(
        DOMINIO_ASSINATURA_PERMISSAO_V2.len()
            + 48
            + request_uuid.len()
            + conversa_uuid.len()
            + opcao.len()
            + sha256_comando.len(),
    );
    buf.extend_from_slice(DOMINIO_ASSINATURA_PERMISSAO_V2);
    escrever_texto(&mut buf, request_uuid);
    escrever_texto(&mut buf, conversa_uuid);
    buf.extend_from_slice(&permissao_id.to_be_bytes());
    escrever_texto(&mut buf, opcao);
    escrever_texto(&mut buf, &sha256_comando.to_lowercase());
    buf.extend_from_slice(&expira_em.to_be_bytes());
    buf
}

/// Resolve a chave P-256 efetiva de uma assinatura v2: a já fixada para o dispositivo (se houver), que
/// nunca pode ser trocada pela do quadro; sem fixada, a do quadro (primeiro uso).
pub fn chave_efetiva_permissao_v2(
    chave_pinada: Option<&[u8]>,
    payload: &AssinaturaPermissaoV2Payload,
) -> Result<[u8; 65], &'static str> {
    let do_quadro = payload
        .chave_pub_spki_b64
        .as_deref()
        .map(extrair_ponto_p256)
        .transpose()?;
    match (chave_pinada, do_quadro) {
        (Some(pinada), quadro) => {
            let pinada = extrair_ponto_p256(pinada)?;
            if quadro.is_some_and(|q| q != pinada) {
                return Err("chave P-256 do quadro diverge da chave fixada para este dispositivo");
            }
            Ok(pinada)
        }
        (None, Some(q)) => Ok(q),
        (None, None) => Err("assinatura v2 sem chave pública P-256 (nenhuma fixada para o dispositivo)"),
    }
}

/// Verifica estritamente a `assinatura_permissao_v2`: algoritmo, janela de validade (`agora < expira_em <=
/// agora + 300 s`), formato do `sha256_comando` e a assinatura ECDSA P-256/SHA-256 (DER) sobre
/// [`bytes_para_assinar_permissao_v2`].
#[allow(clippy::too_many_arguments)]
pub fn verificar_assinatura_permissao_v2(
    chave_pinada: Option<&[u8]>,
    request_uuid: &str,
    conversa_uuid: &str,
    permissao_id: i64,
    opcao: &str,
    sha256_comando: &str,
    expira_em: i64,
    agora_unix: i64,
    payload: &AssinaturaPermissaoV2Payload,
) -> Result<(), &'static str> {
    if payload.algoritmo != ALGORITMO_P256 {
        return Err("algoritmo da assinatura v2 não suportado (esperado ecdsa_p256_sha256)");
    }
    if expira_em <= agora_unix {
        return Err("assinatura v2 de permissão expirada");
    }
    if expira_em > agora_unix.saturating_add(MAX_TTL_PERMISSAO_COMPANION_SEGS) {
        return Err("validade da assinatura v2 excede o teto de 5 minutos");
    }
    if sha256_comando.len() != 64 || !sha256_comando.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("sha256_comando da assinatura v2 inválido");
    }
    if payload.assinatura_der_b64.is_empty() || payload.assinatura_der_b64.len() > 80 {
        return Err("assinatura ECDSA DER com tamanho inválido");
    }
    let ponto = chave_efetiva_permissao_v2(chave_pinada, payload)?;
    let msg = bytes_para_assinar_permissao_v2(
        request_uuid,
        conversa_uuid,
        permissao_id,
        opcao,
        sha256_comando,
        expira_em,
    );
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, &ponto[..])
        .verify(&msg, &payload.assinatura_der_b64)
        .map_err(|_| "assinatura ECDSA P-256 da permissão remota inválida")
}

// ---------- Confinamento da pasta de trabalho ----------

/// Erro tipado de uma operação da pasta de trabalho: `codigo` estável + mensagem para o app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErroCompanion {
    pub codigo: &'static str,
    pub mensagem: String,
}

impl ErroCompanion {
    pub fn novo(codigo: &'static str, mensagem: impl Into<String>) -> Self {
        Self {
            codigo,
            mensagem: mensagem.into(),
        }
    }

    pub fn texto(&self) -> String {
        format!("{}: {}", self.codigo, self.mensagem)
    }

    /// `true` para erros transitórios de leitura/banco que não indicam revogação nem perda de autorização.
    pub fn eh_transitorio(&self) -> bool {
        self.codigo == "erro_interno"
    }
}

/// O nome é proibido na pasta de trabalho do Companion (`.git`, `node_modules`, `cofre.db*`, versões, quarentena…)?
pub fn nome_excluido(nome: &str) -> bool {
    let baixo = nome.to_lowercase();
    NOMES_EXCLUIDOS.contains(&baixo.as_str()) || baixo.starts_with("cofre.db")
}

/// Bloqueio estrito anti-LFI por segmento de caminho, aplicado em TODAS as origens do Companion.
pub fn eh_componente_sensivel_companion(seg: &str) -> bool {
    let baixo = seg.to_lowercase();
    if nome_excluido(&baixo) {
        return true;
    }
    if baixo.starts_with("catalogo_dono.db")
        || baixo.starts_with("atelier.db")
        || baixo.starts_with("chat.db")
        || baixo == "companion_p256.json"
        || baixo == ".env"
        || baixo.starts_with(".env.")
        || baixo.ends_with(".pem")
        || baixo.ends_with(".key")
        || baixo.ends_with(".p12")
        || baixo.ends_with(".pfx")
        || baixo.starts_with("id_rsa")
        || baixo.starts_with("id_ed25519")
        || baixo.starts_with("id_ecdsa")
    {
        return true;
    }
    matches!(
        baixo.as_str(),
        "credentials.json" | ".netrc" | "shadow" | "passwd" | ".ssh" | ".gnupg" | ".aws"
    )
}

/// `true` se qualquer componente do caminho for sensível/proibido para exposição ao Companion
/// (em qualquer origem: `pasta_trabalho`, `anexos_conversa`, `citado_na_conversa` ou `aba_bancada`).
pub fn eh_arquivo_sensivel_companion(caminho: &Path) -> bool {
    for comp in caminho.components() {
        if let std::path::Component::Normal(os) = comp {
            let Some(s) = os.to_str() else {
                return true;
            };
            if eh_componente_sensivel_companion(s) {
                return true;
            }
        }
    }
    false
}

/// Detecta nomes curtos 8.3 do Windows (ex.: `COFRE~1.DB`, `ATELIE~1`, `GIT~1`).
fn parece_nome_curto_83(seg: &str) -> bool {
    let base = seg.split('.').next().unwrap_or(seg);
    base.rsplit_once('~')
        .is_some_and(|(_, sufixo)| !sufixo.is_empty() && sufixo.bytes().all(|b| b.is_ascii_digit()))
}

/// Valida e normaliza um caminho relativo à pasta de trabalho (`""` = a raiz): separador `/`, nada de `.`/`..`,
/// caminho absoluto, `\`, UNC, drive/ADS (`:`), byte nulo, nome terminado em ponto/espaço, alias 8.3 nem nome excluído.
pub fn normalizar_caminho_pasta_trabalho(rel: &str) -> Result<Vec<String>, ErroCompanion> {
    let invalido = |m: &str| ErroCompanion::novo("caminho_invalido", m);
    if rel.contains('\0') || rel.contains('\\') || rel.contains(':') {
        return Err(invalido("caminho com caractere proibido (nulo, barra invertida ou dois-pontos)"));
    }
    if rel.starts_with('/') {
        return Err(invalido("caminho absoluto proibido"));
    }
    let mut partes = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() {
            if partes.is_empty() && rel.is_empty() {
                continue;
            }
            // `a//b` ou `a/` → segmento vazio: recusa (o app manda caminhos canônicos)
            return Err(invalido("segmento de caminho vazio"));
        }
        if seg == "." || seg == ".." {
            return Err(invalido("path traversal ('.' ou '..') proibido"));
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(invalido("nome terminado em ponto ou espaço proibido"));
        }
        if eh_componente_sensivel_companion(seg) || parece_nome_curto_83(seg) {
            return Err(ErroCompanion::novo(
                "caminho_proibido",
                "este caminho não é exposto ao companion",
            ));
        }
        partes.push(seg.to_string());
    }
    Ok(partes)
}

/// `true` se o metadado é symlink ou (Windows) ponto de reanálise.
fn eh_link_ou_reparse(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// `true` se o arquivo possui mais de um hardlink no filesystem (Unix `nlink > 1`).
fn tem_multiplos_links(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() > 1
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

/// Abre um arquivo sem seguir symlinks/reparse points (`O_NOFOLLOW` no Unix; `FILE_FLAG_OPEN_REPARSE_POINT` no Windows).
fn abrir_sem_seguir_link(caminho: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    opts.open(caminho)
}

/// Confere que todos os componentes de `alvo_canon.strip_prefix(base_canon)` são nomes seguros
/// (sem `nome_excluido`, sem ponto/espaço final, sem alias 8.3).
fn validar_componentes_canonicos(
    base_canon: &Path,
    alvo_canon: &Path,
) -> Result<Vec<String>, ErroCompanion> {
    let Ok(rel_canon) = alvo_canon.strip_prefix(base_canon) else {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "caminho escapa da pasta de trabalho da conversa",
        ));
    };
    let mut comps = Vec::new();
    for comp in rel_canon.components() {
        let std::path::Component::Normal(os) = comp else {
            return Err(ErroCompanion::novo(
                "caminho_proibido",
                "componente canônico inválido na pasta de trabalho",
            ));
        };
        let Some(s) = os.to_str() else {
            return Err(ErroCompanion::novo(
                "caminho_proibido",
                "nome de arquivo não-UTF-8 na pasta de trabalho",
            ));
        };
        if eh_componente_sensivel_companion(s) || s.ends_with('.') || s.ends_with(' ') || parece_nome_curto_83(s) {
            return Err(ErroCompanion::novo(
                "caminho_proibido",
                "este caminho não é exposto ao companion",
            ));
        }
        comps.push(s.to_string());
    }
    Ok(comps)
}

/// Resolve `partes` (já normalizadas) sob `raiz`, componente por componente, recusando symlink/reparse point
/// em qualquer nível e conferindo a canonicalização + nomes excluídos/8.3 após canonicalizar.
/// Devolve o caminho absoluto e o metadado do alvo.
pub fn resolver_confinado(
    raiz: &Path,
    partes: &[String],
) -> Result<(PathBuf, std::fs::Metadata), ErroCompanion> {
    let meta_raiz = std::fs::symlink_metadata(raiz)
        .map_err(|_| ErroCompanion::novo("workspace_indisponivel", "pasta de trabalho indisponível"))?;
    if eh_link_ou_reparse(&meta_raiz) || !meta_raiz.is_dir() {
        return Err(ErroCompanion::novo(
            "workspace_indisponivel",
            "pasta de trabalho inválida (symlink ou não é diretório)",
        ));
    }
    let mut atual = raiz.to_path_buf();
    let mut meta = meta_raiz;
    for (i, p) in partes.iter().enumerate() {
        if !meta.is_dir() {
            return Err(ErroCompanion::novo("nao_encontrado", "componente intermediário não é pasta"));
        }
        atual.push(p);
        meta = std::fs::symlink_metadata(&atual)
            .map_err(|_| ErroCompanion::novo("nao_encontrado", "caminho não encontrado"))?;
        if eh_link_ou_reparse(&meta) {
            return Err(ErroCompanion::novo(
                "caminho_proibido",
                "symlinks e pontos de reanálise são proibidos na pasta de trabalho remota",
            ));
        }
        let ultimo = i + 1 == partes.len();
        if !ultimo && !meta.is_dir() {
            return Err(ErroCompanion::novo("nao_encontrado", "componente intermediário não é pasta"));
        }
    }
    let raiz_canon = raiz
        .canonicalize()
        .map_err(|_| ErroCompanion::novo("workspace_indisponivel", "pasta de trabalho indisponível"))?;
    let alvo_canon = atual
        .canonicalize()
        .map_err(|_| ErroCompanion::novo("nao_encontrado", "caminho não encontrado"))?;
    let comps_canon = validar_componentes_canonicos(&raiz_canon, &alvo_canon)?;
    if comps_canon.len() != partes.len() {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "caminho canônico diverge da profundidade solicitada",
        ));
    }
    // M4: se algum componente pedido contém `~`, só aceita se casar exatamente com o nome real canônico
    // (recusa aliases curtos 8.3 do Windows que resolvem para outro nome).
    for (pedido, real) in partes.iter().zip(&comps_canon) {
        if pedido.contains('~') && !pedido.eq_ignore_ascii_case(real) {
            return Err(ErroCompanion::novo(
                "caminho_proibido",
                "nome curto (8.3) proibido na pasta de trabalho remota",
            ));
        }
    }
    Ok((atual, meta))
}

/// Abre um arquivo confinado sob `raiz` uma **única vez** com `O_NOFOLLOW`/`FILE_FLAG_OPEN_REPARSE_POINT`,
/// executa `fstat` (`file.metadata()`) no próprio handle aberto, confirma arquivo regular e rejeita hardlinks (`nlink > 1`).
pub fn abrir_arquivo_confinado(
    raiz: &Path,
    partes: &[String],
) -> Result<(std::fs::File, std::fs::Metadata, PathBuf), ErroCompanion> {
    let (abs, _) = resolver_confinado(raiz, partes)?;
    if eh_arquivo_sensivel_companion(&abs) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "este caminho não é exposto ao companion",
        ));
    }
    let file = abrir_sem_seguir_link(&abs).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return ErroCompanion::novo(
                "caminho_proibido",
                "symlinks e pontos de reanálise são proibidos na pasta de trabalho remota",
            );
        }
        let _ = e;
        ErroCompanion::novo("nao_encontrado", "arquivo indisponível")
    })?;
    let meta = file
        .metadata()
        .map_err(|_| ErroCompanion::novo("nao_encontrado", "falha ao ler metadados do arquivo"))?;
    if eh_link_ou_reparse(&meta) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "symlinks e pontos de reanálise são proibidos na pasta de trabalho remota",
        ));
    }
    if !meta.file_type().is_file() {
        return Err(ErroCompanion::novo("nao_eh_arquivo", "o alvo não é um arquivo regular"));
    }
    if tem_multiplos_links(&meta) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "hardlinks são proibidos na pasta de trabalho remota",
        ));
    }
    Ok((file, meta, abs))
}

/// Verifica se algum diretório pai de usuário no caminho é symlink/reparse point.
/// No Unix ignora o nível 1 da raiz (ex.: `/tmp` -> `/private/tmp` no macOS), bloqueando qualquer symlink em profundidade >= 2.
fn tem_symlink_em_pais_usuario(caminho: &Path) -> bool {
    let Some(pai) = caminho.parent() else {
        return false;
    };
    let mut atual = PathBuf::new();
    let mut profundidade_normal = 0usize;
    for comp in pai.components() {
        atual.push(comp.as_os_str());
        if matches!(comp, std::path::Component::Normal(_)) {
            profundidade_normal += 1;
            if profundidade_normal >= 2 {
                if let Ok(m) = std::fs::symlink_metadata(&atual)
                    && eh_link_ou_reparse(&m)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Abre um arquivo já autorizado por política (`citado_na_conversa` ou `aba_bancada`) sem seguir symlinks/reparse points,
/// bloqueando arquivos sensíveis, diretórios, symlinks nos pais de usuário e hardlinks (`nlink > 1`).
fn abrir_arquivo_autorizado(
    caminho: &Path,
) -> Result<(std::fs::File, std::fs::Metadata, PathBuf), ErroCompanion> {
    if eh_arquivo_sensivel_companion(caminho) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "este caminho não é exposto ao companion",
        ));
    }
    if tem_symlink_em_pais_usuario(caminho) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "symlinks e pontos de reanálise são proibidos no acesso remoto",
        ));
    }
    let lmeta = std::fs::symlink_metadata(caminho)
        .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
    if eh_link_ou_reparse(&lmeta) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "symlinks e pontos de reanálise são proibidos no acesso remoto",
        ));
    }
    if !lmeta.file_type().is_file() {
        return Err(ErroCompanion::novo("nao_eh_arquivo", "o alvo não é um arquivo regular"));
    }
    let canon = caminho
        .canonicalize()
        .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
    if eh_arquivo_sensivel_companion(&canon) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "este caminho não é exposto ao companion",
        ));
    }
    let file = abrir_sem_seguir_link(&canon).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return ErroCompanion::novo(
                "caminho_proibido",
                "symlinks e pontos de reanálise são proibidos no acesso remoto",
            );
        }
        let _ = e;
        ErroCompanion::novo("nao_encontrado", "arquivo indisponível")
    })?;
    let meta = file
        .metadata()
        .map_err(|_| ErroCompanion::novo("nao_encontrado", "falha ao ler metadados do arquivo"))?;
    if eh_link_ou_reparse(&meta) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "symlinks e pontos de reanálise são proibidos no acesso remoto",
        ));
    }
    if !meta.file_type().is_file() {
        return Err(ErroCompanion::novo("nao_eh_arquivo", "o alvo não é um arquivo regular"));
    }
    if tem_multiplos_links(&meta) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "hardlinks são proibidos no acesso remoto",
        ));
    }
    Ok((file, meta, canon))
}

/// MIME garantido para tipos comuns de mídia/documentos, com fallback em `mime_guess::from_path`.
pub fn detectar_mime_arquivo(caminho: &Path) -> String {
    if let Some(ext) = caminho
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    {
        match ext.as_str() {
            "png" => return "image/png".to_string(),
            "jpg" | "jpeg" => return "image/jpeg".to_string(),
            "webp" => return "image/webp".to_string(),
            "gif" => return "image/gif".to_string(),
            "bmp" => return "image/bmp".to_string(),
            "svg" => return "image/svg+xml".to_string(),
            "md" | "markdown" => return "text/markdown".to_string(),
            "pdf" => return "application/pdf".to_string(),
            _ => {}
        }
    }
    mime_guess::from_path(caminho)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
}

fn eh_binario_inline_forcado(mime: &str) -> bool {
    matches!(
        mime,
        "image/png"
            | "image/jpeg"
            | "image/webp"
            | "image/gif"
            | "image/bmp"
            | "image/x-icon"
            | "image/avif"
            | "image/heic"
            | "image/heif"
            | "application/pdf"
    )
}

/// Decide se bytes inline vão em `conteudo` (texto UTF-8 / `.svg` / `.md` / código) ou `dados_b64` (imagens binárias / PDF / binários).
fn separar_conteudo_inline(bytes: Vec<u8>, mime: &str) -> (Option<String>, Option<String>) {
    if eh_binario_inline_forcado(mime) {
        return (None, Some(b64(&bytes)));
    }
    match String::from_utf8(bytes) {
        Ok(t) => (Some(t), None),
        Err(e) => (None, Some(b64(e.as_bytes()))),
    }
}

/// Lê o handle aberto uma única vez para calcular SHA-256 e (quando `tamanho_esperado <= limite_inline`)
/// devolver os bytes inline, validando que o tamanho lido e o `fstat` final batem (sem TOCTOU).
fn ler_sha256_e_inline(
    f: &mut std::fs::File,
    tamanho_esperado: u64,
    modificado_esperado: Option<SystemTime>,
    limite_inline: u64,
) -> Result<(String, Option<Vec<u8>>), ErroCompanion> {
    use std::io::Read;
    let guardar_inline = tamanho_esperado <= limite_inline;
    let mut inline = if guardar_inline {
        Vec::with_capacity(tamanho_esperado as usize)
    } else {
        Vec::new()
    };
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    let mut limitado = f.take(tamanho_esperado.saturating_add(1));
    loop {
        let n = limitado
            .read(&mut buf)
            .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo ilegível"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > tamanho_esperado {
            return Err(ErroCompanion::novo(
                "arquivo_alterado",
                "o arquivo mudou durante a leitura: abra de novo",
            ));
        }
        h.update(&buf[..n]);
        if guardar_inline {
            inline.extend_from_slice(&buf[..n]);
        }
    }
    let meta_final = f
        .metadata()
        .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo indisponível"))?;
    if total != tamanho_esperado
        || meta_final.len() != tamanho_esperado
        || meta_final.modified().ok() != modificado_esperado
    {
        return Err(ErroCompanion::novo(
            "arquivo_alterado",
            "o arquivo mudou durante a leitura: abra de novo",
        ));
    }
    Ok((hex(&h.finalize()), guardar_inline.then_some(inline)))
}

/// Tamanho legível ("12 B", "3,4 KB", "1,2 MB").
pub fn formatar_tamanho(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.1} KB", b / KB).replace('.', ",")
    } else if b < KB * KB * KB {
        format!("{:.1} MB", b / (KB * KB)).replace('.', ",")
    } else {
        format!("{:.1} GB", b / (KB * KB * KB)).replace('.', ",")
    }
}

fn sha256_hex_bytes(dados: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(dados);
    hex(&h.finalize())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// SHA-256 hex de um arquivo, lido em blocos abrindo sem seguir link.
pub fn sha256_arquivo(caminho: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = abrir_sem_seguir_link(caminho)?;
    let meta = f.metadata()?;
    if eh_link_ou_reparse(&meta) || !meta.file_type().is_file() || tem_multiplos_links(&meta) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "arquivo proibido (link ou não regular)",
        ));
    }
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// Resolve a pasta de trabalho de uma conversa dentro do workspace:
/// - com documento vinculado e `pasta` válida estritamente sob `<bancada>/itens/` (sem nenhum componente excluído);
/// - quando sem pasta de documento: `<bancada>/conversas/<conversa_uuid>` (estritamente sob `<bancada>/conversas/`, sem excluídos);
/// - senão `workspace_indisponivel`.
pub fn resolver_pasta_trabalho(
    workspace: &Path,
    conn: &Connection,
    item_id: Option<i64>,
    conversa_uuid: &str,
) -> Result<PathBuf, ErroCompanion> {
    let indisponivel = || {
        ErroCompanion::novo(
            "workspace_indisponivel",
            "esta conversa não tem pasta de trabalho",
        )
    };
    let workspace_canon = workspace.canonicalize().map_err(|_| indisponivel())?;
    if let Some(iid) = item_id
        && let Ok(item) = crate::db::ler_item(conn, iid)
        && let Some(pasta) = item.pasta.as_deref().map(str::trim).filter(|p| !p.is_empty())
    {
        let p = PathBuf::from(pasta);
        let itens_dir = workspace.join("itens");
        let meta_itens = std::fs::symlink_metadata(&itens_dir).map_err(|_| indisponivel())?;
        if eh_link_ou_reparse(&meta_itens) || !meta_itens.is_dir() {
            return Err(indisponivel());
        }
        let itens_canon = itens_dir.canonicalize().map_err(|_| indisponivel())?;
        if !itens_canon.starts_with(&workspace_canon) || itens_canon == workspace_canon {
            return Err(indisponivel());
        }
        let meta = std::fs::symlink_metadata(&p).map_err(|_| indisponivel())?;
        if eh_link_ou_reparse(&meta) || !meta.is_dir() {
            return Err(indisponivel());
        }
        let canon = p.canonicalize().map_err(|_| indisponivel())?;
        if !canon.starts_with(&itens_canon) || canon == itens_canon {
            return Err(indisponivel());
        }
        let comps = validar_componentes_canonicos(&workspace_canon, &canon).map_err(|_| indisponivel())?;
        if comps.len() < 2 {
            return Err(indisponivel());
        }
        // Garante ausência de symlinks intermediários entre `<bancada>` e o alvo.
        let mut cursor = workspace.to_path_buf();
        for c in &comps {
            cursor.push(c);
            let m = std::fs::symlink_metadata(&cursor).map_err(|_| indisponivel())?;
            if eh_link_ou_reparse(&m) || !m.is_dir() {
                return Err(indisponivel());
            }
        }
        return Ok(canon);
    }
    let seg = conversa_uuid.trim();
    if seg.is_empty()
        || seg == "."
        || seg == ".."
        || seg.contains(['/', '\\', ':', '\0'])
        || seg.ends_with('.')
        || seg.ends_with(' ')
        || nome_excluido(seg)
        || parece_nome_curto_83(seg)
    {
        return Err(indisponivel());
    }
    let base = workspace.join("conversas");
    let meta_base = std::fs::symlink_metadata(&base).map_err(|_| indisponivel())?;
    if eh_link_ou_reparse(&meta_base) || !meta_base.is_dir() {
        return Err(indisponivel());
    }
    let pasta = base.join(seg);
    let meta = std::fs::symlink_metadata(&pasta).map_err(|_| indisponivel())?;
    if eh_link_ou_reparse(&meta) || !meta.is_dir() {
        return Err(indisponivel());
    }
    let base_canon = base.canonicalize().map_err(|_| indisponivel())?;
    if !base_canon.starts_with(&workspace_canon) || base_canon == workspace_canon {
        return Err(indisponivel());
    }
    let canon = pasta.canonicalize().map_err(|_| indisponivel())?;
    if !canon.starts_with(&base_canon) || canon == base_canon {
        return Err(indisponivel());
    }
    let comps = validar_componentes_canonicos(&workspace_canon, &canon).map_err(|_| indisponivel())?;
    if comps.len() < 2 {
        return Err(indisponivel());
    }
    Ok(canon)
}

/// Resolve estritamente `<ws>/conversas/<conversa_uuid>` (sem symlinks, confinado sob `<ws>/conversas/`).
pub fn resolver_pasta_conversa_estrita(
    workspace: &Path,
    conversa_uuid: &str,
) -> Result<PathBuf, ErroCompanion> {
    let indisponivel = || {
        ErroCompanion::novo(
            "workspace_indisponivel",
            "esta conversa não tem pasta de anexos",
        )
    };
    let seg = conversa_uuid.trim();
    if seg.is_empty()
        || seg == "."
        || seg == ".."
        || seg.contains(['/', '\\', ':', '\0'])
        || seg.ends_with('.')
        || seg.ends_with(' ')
        || eh_componente_sensivel_companion(seg)
        || parece_nome_curto_83(seg)
    {
        return Err(indisponivel());
    }
    let workspace_canon = workspace.canonicalize().map_err(|_| indisponivel())?;
    let base = workspace.join("conversas");
    let meta_base = std::fs::symlink_metadata(&base).map_err(|_| indisponivel())?;
    if eh_link_ou_reparse(&meta_base) || !meta_base.is_dir() {
        return Err(indisponivel());
    }
    let pasta = base.join(seg);
    let meta = std::fs::symlink_metadata(&pasta).map_err(|_| indisponivel())?;
    if eh_link_ou_reparse(&meta) || !meta.is_dir() {
        return Err(indisponivel());
    }
    let base_canon = base.canonicalize().map_err(|_| indisponivel())?;
    if !base_canon.starts_with(&workspace_canon) || base_canon == workspace_canon {
        return Err(indisponivel());
    }
    let canon = pasta.canonicalize().map_err(|_| indisponivel())?;
    if !canon.starts_with(&base_canon) || canon == base_canon {
        return Err(indisponivel());
    }
    let comps = validar_componentes_canonicos(&workspace_canon, &canon).map_err(|_| indisponivel())?;
    if comps.len() < 2 {
        return Err(indisponivel());
    }
    Ok(canon)
}

/// Valida `conversa.cwd` (pasta de trabalho explícita configurada pelo usuário na conversa).
/// Rejeita symlinks, diretórios sensíveis, a própria raiz do workspace e raízes proibidas internas (`itens`, `conversas`, `.git`...).
fn resolver_pasta_cwd_conversa(workspace: &Path, cwd: Option<&str>) -> Option<PathBuf> {
    let bruto = cwd?.trim();
    if bruto.is_empty() || bruto.contains('\0') {
        return None;
    }
    let p = PathBuf::from(bruto);
    if eh_arquivo_sensivel_companion(&p) || tem_symlink_em_pais_usuario(&p) {
        return None;
    }
    let meta = std::fs::symlink_metadata(&p).ok()?;
    if eh_link_ou_reparse(&meta) || !meta.is_dir() {
        return None;
    }
    let canon = p.canonicalize().ok()?;
    if eh_arquivo_sensivel_companion(&canon) {
        return None;
    }
    if let Ok(ws_canon) = workspace.canonicalize() {
        if canon == ws_canon {
            return None;
        }
        if canon.starts_with(&ws_canon) {
            let comps = validar_componentes_canonicos(&ws_canon, &canon).ok()?;
            // Dentro do workspace, exige subpasta real (nunca `itens` raiz ou `conversas` raiz)
            if comps.len() < 2 {
                return None;
            }
        }
    }
    Some(canon)
}

/// Decodifica percent-encoding `%XX` de URLs `file://` e links Markdown para UTF-8.
fn percent_decode_utf8(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                out.push(((a << 4) | b) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let texto = String::from_utf8(out).ok()?;
    (!texto.contains('\0')).then_some(texto)
}

/// Remove `<...>`, âncora `#L...` / query `?`, prefixo `file://` (`file://localhost/` / `file:///` / `/C:/...`)
/// e decodifica `%20` etc. Rejeita URLs web (`http://`, `https://`, `data:`, `atelier://`) e UNC remoto.
pub fn limpar_caminho_citado(bruto: &str) -> Option<String> {
    let mut s = bruto.trim();
    if s.starts_with('<') && s.ends_with('>') && s.len() >= 2 {
        s = s[1..s.len() - 1].trim();
    }
    if s.is_empty() || s.contains('\0') {
        return None;
    }
    let baixo = s.to_ascii_lowercase();
    for esquema_nao_arquivo in ["http://", "https://", "data:", "javascript:", "mailto:", "atelier://"] {
        if baixo.starts_with(esquema_nao_arquivo) {
            return None;
        }
    }
    // Remove âncora `#L...` e query `?...` antes de decodificar `%XX`
    if let Some(pos) = s.find(['#', '?']) {
        s = &s[..pos];
    }
    let baixo = s.to_ascii_lowercase();
    if baixo.starts_with("file://") {
        let resto = &s[7..];
        let rb = resto.as_bytes();
        if resto.len() >= 10 && resto[..10].eq_ignore_ascii_case("localhost/") {
            s = &resto[9..]; // mantém a `/` inicial
        } else if resto.starts_with('/') {
            s = resto;
        } else if rb.len() >= 3
            && rb[0].is_ascii_alphabetic()
            && rb[1] == b':'
            && (rb[2] == b'/' || rb[2] == b'\\')
        {
            // Windows com 2 barras: `file://C:/...` ou `file://C:\...`
            s = resto;
        } else {
            // `file://host/...` (remoto/UNC): recusado
            return None;
        }
        // Windows: `/C:/Users/...` ou `/C:\Users\...` → `C:/Users/...`
        let b = s.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
            s = &s[1..];
        }
    }
    let decodificado = percent_decode_utf8(s)?;
    let limpo = decodificado.trim();
    if limpo.is_empty() || limpo.contains('\0') {
        return None;
    }
    Some(limpo.to_string())
}

fn contem_parent_dir(p: &Path) -> bool {
    p.components().any(|c| matches!(c, std::path::Component::ParentDir))
}

/// Extrai URLs `file://...`, destinos Markdown `](...)` e caminhos absolutos delimitados de uma string livre.
fn extrair_candidatos_texto(s: &str, saida: &mut Vec<String>) {
    // 1. Links `file://...`
    let mut inicio = 0usize;
    let baixo = s.to_ascii_lowercase();
    while let Some(rel) = baixo[inicio..].find("file://") {
        let pos = inicio + rel;
        let fatia = &s[pos..];
        let fim = fatia
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '`'))
            .unwrap_or(fatia.len());
        let cand = fatia[..fim].trim_end_matches([',', ';', '.']);
        if !cand.is_empty() {
            saida.push(cand.to_string());
        }
        inicio = pos + fim.max(7);
    }

    // 2. Destinos Markdown `](...)` (cobre `[texto](caminho)` e `![alt](caminho)`)
    let mut i = 0usize;
    let bytes = s.as_bytes();
    while let Some(rel) = s[i..].find("](") {
        let ini_alvo = i + rel + 2;
        if ini_alvo >= s.len() {
            break;
        }
        if bytes[ini_alvo] == b'<' {
            if let Some(fecha) = s[ini_alvo + 1..].find('>') {
                saida.push(s[ini_alvo + 1..ini_alvo + 1 + fecha].to_string());
                i = ini_alvo + 2 + fecha;
                continue;
            }
        }
        let mut prof = 1usize;
        let mut fim = None;
        for (off, ch) in s[ini_alvo..].char_indices() {
            match ch {
                '(' => prof += 1,
                ')' => {
                    prof -= 1;
                    if prof == 0 {
                        fim = Some(ini_alvo + off);
                        break;
                    }
                }
                '\n' | '\r' => break,
                _ => {}
            }
        }
        if let Some(fim) = fim {
            let mut alvo = s[ini_alvo..fim].trim();
            // Título opcional de link markdown: `(caminho "título")`
            if let Some(sp) = alvo.find(" \"") {
                alvo = alvo[..sp].trim();
            } else if let Some(sp) = alvo.find(" '") {
                alvo = alvo[..sp].trim();
            }
            if !alvo.is_empty() {
                saida.push(alvo.to_string());
            }
            i = fim + 1;
        } else {
            i = ini_alvo;
        }
    }

    // 3. Caminhos absolutos entre aspas ou crases (`"/tmp/x.png"`, `'/tmp/x.md'`, `` `/tmp/x.rs` ``)
    for delim in ['"', '\'', '`'] {
        let mut pos = 0usize;
        while let Some(rel) = s[pos..].find(delim) {
            let a = pos + rel + 1;
            let Some(rel_b) = s[a..].find(delim) else { break };
            let trecho = s[a..a + rel_b].trim();
            if parece_caminho_absoluto(trecho) {
                saida.push(trecho.to_string());
            }
            pos = a + rel_b + 1;
        }
    }
}

fn parece_caminho_absoluto(s: &str) -> bool {
    if s.len() < 3 || s.len() > 2048 || s.contains('\n') || s.contains('\r') || s.contains('\0') {
        return false;
    }
    if s.starts_with('/') && !s.starts_with("//") {
        return s[1..].contains('/') || s.contains('.');
    }
    let b = s.as_bytes();
    b.len() >= 4 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Remove prefixos `./` repetidos de caminhos relativos (ex.: `./artefatos/doc.md` → `artefatos/doc.md`).
fn remover_prefixo_ponto_barra(rel: &str) -> &str {
    let mut s = rel;
    while let Some(resto) = s.strip_prefix("./") {
        s = resto;
    }
    s
}

/// Remove prefixo `@bancada/` (case-insensitive) se presente.
fn extrair_caminho_arroba_bancada(limpo: &str) -> Option<String> {
    let norm = limpo.replace('\\', "/");
    if norm.len() > 9 && norm[..9].eq_ignore_ascii_case("@bancada/") {
        Some(remover_prefixo_ponto_barra(&norm[9..]).to_string())
    } else {
        None
    }
}

/// Normalização lexical pura (sem tocar no filesystem) para comparar caminhos citados com o alvo.
fn normalizar_caminho_citado_para_match(limpo: &str) -> String {
    let mut s = limpo.trim().replace('\\', "/");
    if let Some(resto) = extrair_caminho_arroba_bancada(&s) {
        let limpo_rel: Vec<&str> = resto.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        return format!("@bancada/{}", limpo_rel.join("/"));
    }
    let eh_abs_unix = s.starts_with('/');
    let b = s.as_bytes();
    let tem_drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/';
    if tem_drive {
        // Normaliza letra de drive para maiúscula; no Windows o FS é case-insensitive.
        let letra = (b[0] as char).to_ascii_uppercase();
        let resto: Vec<&str> = s[3..].split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        let montado = format!("{letra}:/{}", resto.join("/"));
        #[cfg(windows)]
        return montado.to_lowercase();
        #[cfg(not(windows))]
        return montado;
    }
    if eh_abs_unix {
        let partes: Vec<&str> = s.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        return format!("/{}", partes.join("/"));
    }
    let partes: Vec<&str> = remover_prefixo_ponto_barra(&s)
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    s = partes.join("/");
    s
}

/// Verifica se um candidato bruto combina lexicalmente com o alvo normalizado (sem tocar no disco).
fn candidato_combina_alvo(bruto: &str, alvo_norm: &str) -> bool {
    let Some(limpo) = limpar_caminho_citado(bruto) else {
        return false;
    };
    let p = Path::new(&limpo);
    if contem_parent_dir(p) || eh_arquivo_sensivel_companion(p) {
        return false;
    }
    normalizar_caminho_citado_para_match(&limpo) == alvo_norm
}

/// Verifica se uma string livre cita o alvo (parando imediatamente no 1º match).
fn texto_cita_alvo(s: &str, alvo_norm: &str) -> bool {
    let mut candidatos = Vec::new();
    extrair_candidatos_texto(s, &mut candidatos);
    candidatos.iter().any(|c| candidato_combina_alvo(c, alvo_norm))
}

/// Percorre recursivamente um evento JSON com parada imediata no 1º match de citação do alvo.
/// Ignora eventos `pensamento` e campos binários inline (`base64`, `dados_b64`).
fn valor_cita_alvo(v: &Value, chave: Option<&str>, alvo_norm: &str) -> bool {
    match v {
        Value::String(s) => {
            if let Some(k) = chave {
                if CAMPOS_BINARIOS_ANEXO.contains(&k) {
                    return false;
                }
                if (matches!(
                    k,
                    "caminho"
                        | "arquivo"
                        | "path"
                        | "file_path"
                        | "Path"
                        | "TargetFile"
                        | "src"
                        | "url"
                        | "entrada_arquivo"
                        | "saida_arquivo"
                ) || parece_caminho_absoluto(s.trim()))
                    && candidato_combina_alvo(s, alvo_norm)
                {
                    return true;
                }
            } else if parece_caminho_absoluto(s.trim()) && candidato_combina_alvo(s, alvo_norm) {
                return true;
            }
            texto_cita_alvo(s, alvo_norm)
        }
        Value::Array(arr) => {
            let direta = matches!(chave, Some("locais" | "alterados"));
            for item in arr {
                if direta && let Some(s) = item.as_str() && candidato_combina_alvo(s, alvo_norm) {
                    return true;
                }
                if valor_cita_alvo(item, None, alvo_norm) {
                    return true;
                }
            }
            false
        }
        Value::Object(map) => {
            if chave.is_none() && map.get("tipo").and_then(Value::as_str) == Some("pensamento") {
                return false;
            }
            for (k, val) in map {
                if CAMPOS_BINARIOS_ANEXO.contains(&k.as_str()) {
                    continue;
                }
                if valor_cita_alvo(val, Some(k.as_str()), alvo_norm) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// Verifica se o alvo (já limpo e normalizado lexicalmente) foi **literalmente citado** nos eventos
/// da conversa, com parada imediata no 1º match:
/// - Lê `VIVAS` in-place (sem clonar `Vec<Value>`) ignorando eventos `pensamento`.
/// - Itera SQLite em streaming linha a linha apenas para eventos não cobertos pela memória.
fn caminho_citado_na_conversa(
    conn: &Connection,
    workspace_caminho: &str,
    conv_id: i64,
    alvo_norm: &str,
) -> bool {
    let cobertos_mem = match crate::conversa::com_eventos_se_viva(workspace_caminho, conv_id, |_, evs| {
        let achou = evs.iter().any(|ev| valor_cita_alvo(ev, None, alvo_norm));
        (achou, evs.len())
    }) {
        Some((true, _)) => return true,
        Some((false, n)) => Some(n as i64),
        None => None,
    };

    if let Some(desde_seq) = cobertos_mem {
        if let Ok(mut st) = conn.prepare(
            "SELECT dados FROM conversa_eventos WHERE conversa_id = ?1 AND seq >= ?2 ORDER BY seq",
        ) && let Ok(mut rows) = st.query(rusqlite::params![conv_id, desde_seq])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(raw) = row.get::<_, String>(0)
                    && let Ok(v) = serde_json::from_str::<Value>(&raw)
                    && valor_cita_alvo(&v, None, alvo_norm)
                {
                    return true;
                }
            }
        }
    } else if let Ok(mut st) = conn.prepare(
        "SELECT dados FROM conversa_eventos WHERE conversa_id = ?1 ORDER BY seq",
    ) && let Ok(mut rows) = st.query([conv_id])
    {
        while let Ok(Some(row)) = rows.next() {
            if let Ok(raw) = row.get::<_, String>(0)
                && let Ok(v) = serde_json::from_str::<Value>(&raw)
                && valor_cita_alvo(&v, None, alvo_norm)
            {
                return true;
            }
        }
    }
    false
}

/// Verifica se o alvo (já normalizado lexicalmente) foi citado no corpo ou em alguma nota ativa do documento.
fn caminho_citado_no_documento(
    conn: &Connection,
    item_id: i64,
    corpo: &str,
    alvo_norm: &str,
) -> bool {
    if texto_cita_alvo(corpo, alvo_norm) {
        return true;
    }
    if let Ok(mut st) = conn.prepare(
        "SELECT texto FROM notas WHERE item_id = ?1 AND apagado_em IS NULL ORDER BY id",
    ) && let Ok(mut rows) = st.query([item_id])
    {
        while let Ok(Some(row)) = rows.next() {
            if let Ok(texto) = row.get::<_, String>(0)
                && texto_cita_alvo(&texto, alvo_norm)
            {
                return true;
            }
        }
    }
    false
}

/// Tenta extrair as partes relativas de `p_abs` dentro de `raiz` (sem fazer `canonicalize` no alvo `p_abs`).
fn partes_lexicais_sob_raiz(p_abs: &Path, raiz: &Path, ws_path: &Path) -> Option<Vec<String>> {
    let rel_opt = p_abs.strip_prefix(raiz).ok().or_else(|| {
        let ws_canon = ws_path.canonicalize().ok()?;
        let sub = raiz.strip_prefix(&ws_canon).ok()?;
        let raiz_nao_canon = ws_path.join(sub);
        p_abs.strip_prefix(&raiz_nao_canon).ok()
    });
    let rel = rel_opt?;
    let mut partes = Vec::new();
    for c in rel.components() {
        match c {
            std::path::Component::Normal(s) => partes.push(s.to_str()?.to_string()),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    (!partes.is_empty()).then_some(partes)
}

/// `true` se `partes` está dentro da área segura de anexos da pasta da conversa (`anexos/**` ou `imagem-*`).
fn partes_permitidas_em_rc_restrito(partes: &[String]) -> bool {
    (partes.len() >= 2 && partes[0] == "anexos")
        || (partes.len() == 1 && partes[0].starts_with("imagem-"))
}

/// Resolve a pasta confinada de um documento (`itens.pasta`) sob `<ws>/itens/`, sem symlinks.
fn resolver_pasta_documento_confinada(workspace: &Path, pasta_raw: Option<&str>) -> Option<PathBuf> {
    let pasta = pasta_raw?.trim();
    if pasta.is_empty() || pasta.contains('\0') {
        return None;
    }
    let workspace_canon = workspace.canonicalize().ok()?;
    let itens_base = workspace.join("itens");
    let meta_itens = std::fs::symlink_metadata(&itens_base).ok()?;
    if eh_link_ou_reparse(&meta_itens) || !meta_itens.is_dir() {
        return None;
    }
    let itens_canon = itens_base.canonicalize().ok()?;
    if !itens_canon.starts_with(&workspace_canon) || itens_canon == workspace_canon {
        return None;
    }
    let p = PathBuf::from(pasta);
    let alvo = if p.is_absolute() { p } else { workspace.join(p) };
    let meta = std::fs::symlink_metadata(&alvo).ok()?;
    if eh_link_ou_reparse(&meta) || !meta.is_dir() {
        return None;
    }
    let canon = alvo.canonicalize().ok()?;
    if !canon.starts_with(&itens_canon) || canon == itens_canon {
        return None;
    }
    let comps = validar_componentes_canonicos(&workspace_canon, &canon).ok()?;
    if comps.len() < 2 {
        return None;
    }
    let mut cursor = workspace.to_path_buf();
    for c in &comps {
        cursor.push(c);
        let m = std::fs::symlink_metadata(&cursor).ok()?;
        if eh_link_ou_reparse(&m) || !m.is_dir() {
            return None;
        }
    }
    Some(canon)
}

/// Caminho real no disco associado a uma aba de arquivo da foto da tela.
pub(super) fn caminho_real_da_aba(a: &AbaMesaWire, workspace_caminho: &str) -> Option<PathBuf> {
    if let Some(real) = a.arquivo_real.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let p = Path::new(real);
        return Some(if p.is_absolute() {
            p.to_path_buf()
        } else {
            Path::new(workspace_caminho).join(p)
        });
    }
    let exib = a.arquivo_caminho.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    let p = Path::new(exib);
    Some(if p.is_absolute() {
        p.to_path_buf()
    } else {
        Path::new(workspace_caminho).join(p)
    })
}

/// `true` quando o caminho da aba aponta para um arquivo real legível, não-sensível, sem symlink/hardlink.
pub(super) fn arquivo_de_aba_legivel(caminho: &Path) -> bool {
    abrir_arquivo_autorizado(caminho).is_ok()
}

/// Nome/caminho de exibição seguro (relativo ao workspace se estiver dentro dele; senão apenas o nome do arquivo).
pub(super) fn nome_exibicao_arquivo(caminho: &Path, workspace: &Path) -> String {
    if let (Ok(ws_canon), Ok(c_canon)) = (workspace.canonicalize(), caminho.canonicalize())
        && let Ok(rel) = c_canon.strip_prefix(&ws_canon)
    {
        let partes: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(s) => s.to_str().map(str::to_owned),
                _ => None,
            })
            .collect();
        if !partes.is_empty() {
            return partes.join("/");
        }
    }
    caminho
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("arquivo")
        .to_string()
}

/// Resolve uma aba aberta (`tipo == Arquivo`) pelo `aba_id` exclusivamente pelo estado da tela do desktop
/// registrado para este workspace. Nunca usa caminhos enviados pelo cliente.
fn resolver_caminho_aba_bancada(
    workspace_caminho: &str,
    aba_id: &str,
) -> Result<(PathBuf, String), ErroCompanion> {
    let aba_id = aba_id.trim();
    if aba_id.is_empty() {
        return Err(ErroCompanion::novo("aba_invalida", "aba_id vazio"));
    }
    let fontes = [
        crate::api::foto_viva_da_tela(workspace_caminho).map(|(_, m)| m),
        crate::api::ultima_foto_da_tela(workspace_caminho).map(|(_, m)| m),
    ];
    for mesas in fontes.into_iter().flatten() {
        for mesa in mesas {
            for a in mesa.abas {
                if a.tipo != crate::api::TipoAbaTela::Arquivo {
                    continue;
                }
                let id_efetivo = a
                    .aba_id
                    .clone()
                    .unwrap_or_else(|| format!("{}:{}", a.tipo.nome_fio(), a.ref_id));
                if id_efetivo != aba_id {
                    continue;
                }
                let Some(real) = caminho_real_da_aba(&a, workspace_caminho) else {
                    return Err(ErroCompanion::novo(
                        "nao_encontrado",
                        "esta aba não aponta para um arquivo legível",
                    ));
                };
                let exib = a
                    .arquivo_caminho
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !Path::new(s).is_absolute())
                    .map(str::to_owned)
                    .unwrap_or_else(|| nome_exibicao_arquivo(&real, Path::new(workspace_caminho)));
                return Ok((real, exib));
            }
        }
    }
    Err(ErroCompanion::novo(
        "nao_encontrado",
        "aba de arquivo não encontrada neste workspace",
    ))
}

/// Resolve `caminho_relativo` / `caminho_citado` sob `<ws>/conversas/<uuid>` confinando estritamente
/// em `anexos/` ou em `imagem-*` na raiz da pasta da conversa.
fn resolver_partes_anexo_conversa(
    workspace: &Path,
    raiz_conv: &Path,
    conversa_uuid: &str,
    caminho_relativo: &str,
    caminho_citado: Option<&str>,
) -> Result<Vec<String>, ErroCompanion> {
    let bruto = if !caminho_relativo.trim().is_empty() {
        caminho_relativo.trim()
    } else if let Some(c) = caminho_citado.map(str::trim).filter(|s| !s.is_empty()) {
        c
    } else {
        return Err(ErroCompanion::novo("caminho_invalido", "informe o caminho do anexo"));
    };
    let limpo = limpar_caminho_citado(bruto)
        .ok_or_else(|| ErroCompanion::novo("caminho_invalido", "caminho de anexo inválido"))?;
    let p_limpo = Path::new(&limpo);
    if contem_parent_dir(p_limpo) {
        return Err(ErroCompanion::novo("caminho_invalido", "path traversal proibido"));
    }
    let rel_str = if p_limpo.is_absolute() {
        let ws_conv = workspace.join("conversas").join(conversa_uuid.trim());
        let rel = p_limpo
            .strip_prefix(raiz_conv)
            .or_else(|_| p_limpo.strip_prefix(&ws_conv))
            .map_err(|_| {
                ErroCompanion::novo(
                    "caminho_proibido",
                    "anexo fora da pasta de anexos desta conversa",
                )
            })?;
        rel.components()
            .map(|c| match c {
                std::path::Component::Normal(s) => s
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| ErroCompanion::novo("caminho_invalido", "caminho não-UTF-8")),
                _ => Err(ErroCompanion::novo("caminho_invalido", "componente de caminho inválido")),
            })
            .collect::<Result<Vec<_>, _>>()?
            .join("/")
    } else {
        let norm = limpo.replace('\\', "/");
        let pref = format!("conversas/{}/", conversa_uuid.trim());
        norm.strip_prefix(&pref).unwrap_or(&norm).to_string()
    };
    let partes = normalizar_caminho_pasta_trabalho(&rel_str)?;
    if partes.is_empty() {
        return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
    }
    if partes[0] == "anexos" {
        if partes.len() < 2 {
            return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
        }
        Ok(partes)
    } else if partes.len() == 1 && partes[0].starts_with("imagem-") {
        Ok(partes)
    } else {
        let mut sob_anexos = Vec::with_capacity(partes.len() + 1);
        sob_anexos.push("anexos".to_string());
        sob_anexos.extend(partes);
        Ok(sob_anexos)
    }
}

/// Núcleo de `conversa_arquivo_abrir_req` (todas as 5 origens + teto inline dinâmico + transferência P0).
/// Retornando `(resposta, transferencia_id)` para que `abrir_arquivo_sync` possa revogar o `tid` se a política mudar
/// durante a leitura do arquivo.
#[allow(clippy::too_many_arguments)]
fn executar_abrir_arquivo_companion(
    companion: &EstadoCompanion,
    par_pub: [u8; 32],
    request_uuid: &str,
    workspace_id: &str,
    workspace_caminho: &str,
    conn: Option<&Connection>,
    linha: Option<&crate::conversa::banco::Linha>,
    caminho_relativo: &str,
    entrada_id: Option<&str>,
    incluir_diff: bool,
    origem: Option<&str>,
    caminho_citado: Option<&str>,
    aba_id: Option<&str>,
    documento_codigo: Option<&str>,
    inline_ate_bytes: Option<u64>,
) -> Result<(MensagemRpc, String), ErroCompanion> {
    let limite_inline = inline_ate_bytes
        .map(|solicitado| solicitado.min(LIMITE_INLINE_MAX_BYTES))
        .unwrap_or(LIMITE_INLINE_BYTES);
    let ws_path = Path::new(workspace_caminho);
    let origem_efetiva = origem.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("pasta_trabalho");

    let (mut file, meta, abs, sessao, destino, rel_exib, raiz_diff, conv_id_opt) = match origem_efetiva {
        "pasta_trabalho" => {
            let conn = conn.ok_or_else(|| ErroCompanion::novo("erro_interno", "banco indisponível"))?;
            let linha = linha.ok_or_else(|| ErroCompanion::novo("conversa_nao_encontrada", "conversa ausente"))?;
            let sessao = SessaoPastaTrabalho {
                device_pub: par_pub,
                workspace_id: workspace_id.to_string(),
                conversa_uuid: linha.uuid.clone(),
                geracao: linha.mandatario_geracao,
            };
            if let Some(eid) = entrada_id {
                let raiz = resolver_pasta_trabalho(ws_path, conn, linha.item_id, &linha.uuid)?;
                let (partes, _) = companion.resolver_entrada(eid, &sessao)?;
                if partes.is_empty() {
                    return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
                }
                let (f, m, a) = abrir_arquivo_confinado(&raiz, &partes)?;
                let rel = partes.join("/");
                (
                    f,
                    m,
                    a,
                    sessao,
                    DestinoTransferencia::PastaTrabalho { partes },
                    rel,
                    Some(raiz),
                    Some(linha.id),
                )
            } else {
                let partes = normalizar_caminho_pasta_trabalho(caminho_relativo)?;
                if partes.is_empty() {
                    return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
                }
                match resolver_pasta_trabalho(ws_path, conn, linha.item_id, &linha.uuid) {
                    Ok(raiz) => match abrir_arquivo_confinado(&raiz, &partes) {
                        Ok((f, m, a)) => {
                            let rel = partes.join("/");
                            (
                                f,
                                m,
                                a,
                                sessao,
                                DestinoTransferencia::PastaTrabalho { partes },
                                rel,
                                Some(raiz),
                                Some(linha.id),
                            )
                        }
                        Err(e) if e.codigo == "nao_encontrado" => {
                            if let Some(cwd_raiz) = resolver_pasta_cwd_conversa(ws_path, linha.cwd.as_deref())
                                && cwd_raiz != raiz
                            {
                                let (f, m, a) = abrir_arquivo_confinado(&cwd_raiz, &partes)?;
                                let rel = partes.join("/");
                                (
                                    f,
                                    m,
                                    a,
                                    sessao,
                                    DestinoTransferencia::PastaCwd { partes },
                                    rel,
                                    Some(cwd_raiz),
                                    Some(linha.id),
                                )
                            } else {
                                return Err(e);
                            }
                        }
                        Err(e) => return Err(e),
                    },
                    Err(e_ws) => {
                        let item_tem_pasta = linha
                            .item_id
                            .and_then(|iid| crate::db::ler_item(conn, iid).ok())
                            .and_then(|it| it.pasta)
                            .is_some_and(|p| !p.trim().is_empty());
                        if !item_tem_pasta
                            && let Some(cwd_raiz) = resolver_pasta_cwd_conversa(ws_path, linha.cwd.as_deref())
                        {
                            let (f, m, a) = abrir_arquivo_confinado(&cwd_raiz, &partes)?;
                            let rel = partes.join("/");
                            (
                                f,
                                m,
                                a,
                                sessao,
                                DestinoTransferencia::PastaCwd { partes },
                                rel,
                                Some(cwd_raiz),
                                Some(linha.id),
                            )
                        } else {
                            return Err(e_ws);
                        }
                    }
                }
            }
        }
        "anexos_conversa" => {
            let linha = linha.ok_or_else(|| ErroCompanion::novo("conversa_nao_encontrada", "conversa ausente"))?;
            let raiz_conv = resolver_pasta_conversa_estrita(ws_path, &linha.uuid)?;
            let partes = resolver_partes_anexo_conversa(
                ws_path,
                &raiz_conv,
                &linha.uuid,
                caminho_relativo,
                caminho_citado,
            )?;
            let (f, m, a) = abrir_arquivo_confinado(&raiz_conv, &partes)?;
            let sessao = SessaoPastaTrabalho {
                device_pub: par_pub,
                workspace_id: workspace_id.to_string(),
                conversa_uuid: linha.uuid.clone(),
                geracao: linha.mandatario_geracao,
            };
            let rel = partes.join("/");
            (
                f,
                m,
                a,
                sessao,
                DestinoTransferencia::AnexosConversa { partes },
                rel,
                None,
                Some(linha.id),
            )
        }
        "citado_na_conversa" => {
            let conn = conn.ok_or_else(|| ErroCompanion::novo("erro_interno", "banco indisponível"))?;
            let linha = linha.ok_or_else(|| ErroCompanion::novo("conversa_nao_encontrada", "conversa ausente"))?;
            let bruto = caminho_citado
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| caminho_relativo.trim());
            let limpo = limpar_caminho_citado(bruto)
                .ok_or_else(|| ErroCompanion::novo("caminho_invalido", "caminho citado inválido"))?;
            let p_limpo = Path::new(&limpo);
            if eh_arquivo_sensivel_companion(p_limpo) {
                return Err(ErroCompanion::novo(
                    "caminho_proibido",
                    "este caminho não é exposto ao companion",
                ));
            }
            if contem_parent_dir(p_limpo) {
                return Err(ErroCompanion::novo("caminho_invalido", "path traversal proibido"));
            }

            let item_tem_pasta = linha
                .item_id
                .and_then(|iid| crate::db::ler_item(conn, iid).ok())
                .and_then(|it| it.pasta)
                .is_some_and(|p| !p.trim().is_empty());

            let mut pastas_trabalho: Vec<PathBuf> = Vec::new();
            let mut add_pasta = |p: PathBuf| {
                if !pastas_trabalho.contains(&p) {
                    pastas_trabalho.push(p);
                }
            };
            if let Ok(r) = resolver_pasta_trabalho(ws_path, conn, linha.item_id, &linha.uuid) {
                add_pasta(r);
            }
            if let Some(c) = resolver_pasta_cwd_conversa(ws_path, linha.cwd.as_deref()) {
                add_pasta(c);
            }
            // Quando a conversa pertence a um documento com `item.pasta`, restringe `rc` apenas a `anexos/**` e `imagem-*`
            // (não expõe `ferramentas/*` sem citação explícita).
            let rc_estrito = resolver_pasta_conversa_estrita(ws_path, &linha.uuid).ok();
            if !item_tem_pasta
                && let Some(rc) = rc_estrito.clone()
            {
                add_pasta(rc);
            }

            let sessao = SessaoPastaTrabalho {
                device_pub: par_pub,
                workspace_id: workspace_id.to_string(),
                conversa_uuid: linha.uuid.clone(),
                geracao: linha.mandatario_geracao,
            };

            if let Some(resto_bancada) = extrair_caminho_arroba_bancada(&limpo) {
                let partes = normalizar_caminho_pasta_trabalho(&resto_bancada)?;
                if partes.is_empty() {
                    return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
                }
                let alvo_norm = format!("@bancada/{}", partes.join("/"));
                let citado = caminho_citado_na_conversa(conn, workspace_caminho, linha.id, &alvo_norm);
                if !citado {
                    return Err(ErroCompanion::novo(
                        "nao_autorizado",
                        "arquivo não citado nesta conversa",
                    ));
                }
                let (f, m, a) = abrir_arquivo_confinado(ws_path, &partes)?;
                let alvo_canon = a
                    .canonicalize()
                    .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
                let exib = partes.join("/");
                (
                    f,
                    m,
                    alvo_canon.clone(),
                    sessao,
                    DestinoTransferencia::Citado { caminho_canon: alvo_canon },
                    exib,
                    None,
                    Some(linha.id),
                )
            } else if p_limpo.is_absolute() {
                // 1) Verifica se o caminho absoluto cai sintaticamente sob alguma raiz autorizada (`pastas_trabalho`
                //    ou `rc` restrito a `anexos/**` / `imagem-*`), sem abrir FD fora dessas raízes.
                let mut resolvido_interno: Option<(std::fs::File, std::fs::Metadata, PathBuf, Option<PathBuf>, String)> =
                    None;
                for raiz in &pastas_trabalho {
                    if let Some(partes_raw) = partes_lexicais_sob_raiz(p_limpo, raiz, ws_path) {
                        let rel_norm = partes_raw.join("/");
                        let partes = normalizar_caminho_pasta_trabalho(&rel_norm)?;
                        let (f, m, a) = abrir_arquivo_confinado(raiz, &partes)?;
                        let canon = a
                            .canonicalize()
                            .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
                        resolvido_interno = Some((f, m, canon, Some(raiz.clone()), partes.join("/")));
                        break;
                    }
                }
                if resolvido_interno.is_none()
                    && item_tem_pasta
                    && let Some(rc) = rc_estrito.as_ref()
                    && let Some(partes_raw) = partes_lexicais_sob_raiz(p_limpo, rc, ws_path)
                    && partes_permitidas_em_rc_restrito(&partes_raw)
                {
                    let rel_norm = partes_raw.join("/");
                    let partes = normalizar_caminho_pasta_trabalho(&rel_norm)?;
                    let (f, m, a) = abrir_arquivo_confinado(rc, &partes)?;
                    let canon = a
                        .canonicalize()
                        .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
                    resolvido_interno = Some((f, m, canon, None, partes.join("/")));
                }

                if let Some((f, m, alvo_canon, raiz_para_diff, exib)) = resolvido_interno {
                    (
                        f,
                        m,
                        alvo_canon.clone(),
                        sessao,
                        DestinoTransferencia::Citado { caminho_canon: alvo_canon },
                        exib,
                        raiz_para_diff,
                        Some(linha.id),
                    )
                } else {
                    // 2) Fora de `pastas_trabalho`: valida pertença à allowlist de citados ANTES de abrir FD no SO
                    //    (elimina oráculo de filesystem — devolve `nao_autorizado` uniforme para não citados).
                    let alvo_norm = normalizar_caminho_citado_para_match(&limpo);
                    if !caminho_citado_na_conversa(conn, workspace_caminho, linha.id, &alvo_norm) {
                        return Err(ErroCompanion::novo(
                            "nao_autorizado",
                            "arquivo não citado nesta conversa",
                        ));
                    }
                    let (f, m, alvo_canon) = abrir_arquivo_autorizado(p_limpo)?;
                    let exib = nome_exibicao_arquivo(&alvo_canon, ws_path);
                    (
                        f,
                        m,
                        alvo_canon.clone(),
                        sessao,
                        DestinoTransferencia::Citado { caminho_canon: alvo_canon },
                        exib,
                        None,
                        Some(linha.id),
                    )
                }
            } else {
                let rel_slash = limpo.replace('\\', "/");
                let rel_limpo = remover_prefixo_ponto_barra(&rel_slash);
                let partes = normalizar_caminho_pasta_trabalho(rel_limpo)?;
                if partes.is_empty() {
                    return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
                }
                let mut achado = None;
                for raiz in &pastas_trabalho {
                    match abrir_arquivo_confinado(raiz, &partes) {
                        Ok((f, m, a)) => {
                            achado = Some((f, m, a, Some(raiz.clone()), partes.join("/")));
                            break;
                        }
                        Err(e) if e.codigo == "nao_encontrado" => continue,
                        Err(e) => return Err(e),
                    }
                }
                if achado.is_none()
                    && let Some(rc) = rc_estrito.as_ref()
                {
                    if partes_permitidas_em_rc_restrito(&partes) {
                        match abrir_arquivo_confinado(rc, &partes) {
                            Ok((f, m, a)) => {
                                achado = Some((f, m, a, None, partes.join("/")));
                            }
                            Err(e) if e.codigo == "nao_encontrado" => {}
                            Err(e) => return Err(e),
                        }
                    } else if partes[0] != "anexos" {
                        let mut sob_anexos = Vec::with_capacity(partes.len() + 1);
                        sob_anexos.push("anexos".to_string());
                        sob_anexos.extend(partes.iter().cloned());
                        if let Ok((f, m, a)) = abrir_arquivo_confinado(rc, &sob_anexos) {
                            achado = Some((f, m, a, None, sob_anexos.join("/")));
                        }
                    }
                }
                let Some((f, m, a, raiz, exib)) = achado else {
                    return Err(ErroCompanion::novo("nao_encontrado", "arquivo citado não encontrado"));
                };
                let alvo_canon = a
                    .canonicalize()
                    .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
                (
                    f,
                    m,
                    alvo_canon.clone(),
                    sessao,
                    DestinoTransferencia::Citado { caminho_canon: alvo_canon },
                    exib,
                    raiz,
                    Some(linha.id),
                )
            }
        }
        "citado_no_documento" => {
            let conn = conn.ok_or_else(|| ErroCompanion::novo("erro_interno", "banco indisponível"))?;
            let codigo_raw = documento_codigo
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ErroCompanion::novo(
                        "documento_nao_encontrado",
                        "informe documento_codigo para origem citado_no_documento",
                    )
                })?;
            let item_id_chave = crate::terminal::item_da_mesa(codigo_raw);
            let codigo_limpo = codigo_raw.strip_prefix('#').unwrap_or(codigo_raw);
            let (doc_id, corpo, pasta_raw): (i64, String, Option<String>) = conn
                .query_row(
                    "SELECT id, corpo, pasta FROM itens
                     WHERE apagado_em IS NULL AND (id = ?1 OR (?1 IS NULL AND codigo = ?2 COLLATE NOCASE))",
                    rusqlite::params![item_id_chave, codigo_limpo],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|e| ErroCompanion::novo("erro_interno", e.to_string()))?
                .ok_or_else(|| ErroCompanion::novo("documento_nao_encontrado", "documento não encontrado"))?;

            let bruto = caminho_citado
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| caminho_relativo.trim());
            let limpo = limpar_caminho_citado(bruto)
                .ok_or_else(|| ErroCompanion::novo("caminho_invalido", "caminho citado inválido"))?;
            let p_limpo = Path::new(&limpo);
            if eh_arquivo_sensivel_companion(p_limpo) {
                return Err(ErroCompanion::novo(
                    "caminho_proibido",
                    "este caminho não é exposto ao companion",
                ));
            }
            if contem_parent_dir(p_limpo) {
                return Err(ErroCompanion::novo("caminho_invalido", "path traversal proibido"));
            }

            let pasta_doc = resolver_pasta_documento_confinada(ws_path, pasta_raw.as_deref());
            let sessao = SessaoPastaTrabalho {
                device_pub: par_pub,
                workspace_id: workspace_id.to_string(),
                conversa_uuid: String::new(),
                geracao: 0,
            };

            if let Some(resto_bancada) = extrair_caminho_arroba_bancada(&limpo) {
                let partes = normalizar_caminho_pasta_trabalho(&resto_bancada)?;
                if partes.is_empty() {
                    return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
                }
                let alvo_norm = format!("@bancada/{}", partes.join("/"));
                if !caminho_citado_no_documento(conn, doc_id, &corpo, &alvo_norm) {
                    return Err(ErroCompanion::novo(
                        "nao_autorizado",
                        "arquivo não citado neste documento",
                    ));
                }
                let (f, m, a) = abrir_arquivo_confinado(ws_path, &partes)?;
                let alvo_canon = a
                    .canonicalize()
                    .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
                (
                    f,
                    m,
                    alvo_canon.clone(),
                    sessao,
                    DestinoTransferencia::CitadoDocumento {
                        documento_id: doc_id,
                        caminho_canon: alvo_canon,
                    },
                    partes.join("/"),
                    None,
                    None,
                )
            } else if p_limpo.is_absolute() {
                if let Some(raiz) = pasta_doc.as_ref()
                    && let Some(partes_raw) = partes_lexicais_sob_raiz(p_limpo, raiz, ws_path)
                {
                    let rel_norm = partes_raw.join("/");
                    let partes = normalizar_caminho_pasta_trabalho(&rel_norm)?;
                    let (f, m, a) = abrir_arquivo_confinado(raiz, &partes)?;
                    let alvo_canon = a
                        .canonicalize()
                        .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
                    (
                        f,
                        m,
                        alvo_canon.clone(),
                        sessao,
                        DestinoTransferencia::CitadoDocumento {
                            documento_id: doc_id,
                            caminho_canon: alvo_canon,
                        },
                        partes.join("/"),
                        None,
                        None,
                    )
                } else {
                    // Fora de `itens.pasta`: valida citação em `itens.corpo`/`notas` ANTES de tocar no filesystem.
                    let alvo_norm = normalizar_caminho_citado_para_match(&limpo);
                    if !caminho_citado_no_documento(conn, doc_id, &corpo, &alvo_norm) {
                        return Err(ErroCompanion::novo(
                            "nao_autorizado",
                            "arquivo não citado neste documento",
                        ));
                    }
                    let (f, m, alvo_canon) = abrir_arquivo_autorizado(p_limpo)?;
                    let exib = nome_exibicao_arquivo(&alvo_canon, ws_path);
                    (
                        f,
                        m,
                        alvo_canon.clone(),
                        sessao,
                        DestinoTransferencia::CitadoDocumento {
                            documento_id: doc_id,
                            caminho_canon: alvo_canon,
                        },
                        exib,
                        None,
                        None,
                    )
                }
            } else {
                let rel_slash = limpo.replace('\\', "/");
                let rel_limpo = remover_prefixo_ponto_barra(&rel_slash);
                let partes = normalizar_caminho_pasta_trabalho(rel_limpo)?;
                if partes.is_empty() {
                    return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
                }
                let Some(raiz) = pasta_doc.as_ref() else {
                    return Err(ErroCompanion::novo(
                        "nao_encontrado",
                        "este documento não tem pasta de arquivos",
                    ));
                };
                let (f, m, a) = abrir_arquivo_confinado(raiz, &partes)?;
                let alvo_canon = a
                    .canonicalize()
                    .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo não encontrado"))?;
                (
                    f,
                    m,
                    alvo_canon.clone(),
                    sessao,
                    DestinoTransferencia::CitadoDocumento {
                        documento_id: doc_id,
                        caminho_canon: alvo_canon,
                    },
                    partes.join("/"),
                    None,
                    None,
                )
            }
        }
        "aba_bancada" => {
            let aba_id_str = aba_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ErroCompanion::novo("aba_invalida", "informe aba_id para origem aba_bancada"))?;
            let (caminho_real, exib) = resolver_caminho_aba_bancada(workspace_caminho, aba_id_str)?;
            let (f, m, canon) = abrir_arquivo_autorizado(&caminho_real)?;
            let sessao = SessaoPastaTrabalho {
                device_pub: par_pub,
                workspace_id: workspace_id.to_string(),
                conversa_uuid: String::new(),
                geracao: 0,
            };
            (
                f,
                m,
                canon.clone(),
                sessao,
                DestinoTransferencia::AbaBancada {
                    aba_id: aba_id_str.to_string(),
                    caminho_canon: canon,
                },
                exib,
                None,
                None,
            )
        }
        outra => {
            return Err(ErroCompanion::novo(
                "origem_invalida",
                format!("origem de arquivo desconhecida: {outra}"),
            ));
        }
    };

    let tamanho = meta.len();
    if tamanho > MAX_BYTES_ARQUIVO_COMPANION {
        return Err(ErroCompanion::novo(
            "arquivo_grande",
            format!(
                "arquivo acima do limite de {} MiB",
                MAX_BYTES_ARQUIVO_COMPANION / (1024 * 1024)
            ),
        ));
    }
    let modificado = meta.modified().ok();
    let (sha, inline_bytes) = ler_sha256_e_inline(&mut file, tamanho, modificado, limite_inline)?;
    let (tid, expira_em, total) = companion.abrir_transferencia_destino(&sessao, destino, tamanho, &sha, modificado)?;
    let mime = detectar_mime_arquivo(&abs);
    let (conteudo, dados_b64) = match inline_bytes {
        Some(bytes) => separar_conteudo_inline(bytes, &mime),
        None => (None, None),
    };
    let diff = if incluir_diff
        && let (Some(conv_id), Some(raiz)) = (conv_id_opt, raiz_diff.as_ref())
    {
        crate::conversa::com_eventos_se_viva(workspace_caminho, conv_id, |_, ev| {
            diff_do_arquivo(ev, &rel_exib, raiz)
        })
        .unwrap_or_else(|| {
            crate::conversa::resumo_para_rpc(workspace_caminho, conv_id)
                .ok()
                .and_then(|(_, ev)| diff_do_arquivo(&ev, &rel_exib, raiz))
        })
    } else {
        None
    };
    let mut resp = MensagemRpc::ConversaArquivoAbrirResp {
        request_uuid: request_uuid.to_string(),
        ok: true,
        caminho_relativo: rel_exib,
        tamanho: formatar_tamanho(tamanho),
        mime: Some(mime),
        conteudo,
        dados_b64,
        diff,
        erro: None,
        codigo: None,
        transferencia_id: Some(tid.clone()),
        tamanho_bytes: Some(tamanho),
        sha256: Some(sha),
        tamanho_chunk: Some(TAMANHO_CHUNK_COMPANION),
        total_chunks: Some(total),
        expira_em: Some(expira_em),
    };
    // C1: garante que o quadro JSON serializado nunca exceda `TETO_QUADRO_STREAMING_COMPANION` (bem abaixo
    // de `LIMITE_FRAME_PADRAO = 4 MiB`), mesmo para UTF-8 cheio de escapes JSON ou `diff` grande.
    // Preservando `transferencia_id`, o Companion baixa automaticamente via P0.
    if serde_json::to_vec(&resp).map_or(true, |b| b.len() > TETO_QUADRO_STREAMING_COMPANION) {
        if let MensagemRpc::ConversaArquivoAbrirResp {
            conteudo, dados_b64, ..
        } = &mut resp
        {
            *conteudo = None;
            *dados_b64 = None;
        }
        if serde_json::to_vec(&resp).map_or(true, |b| b.len() > TETO_QUADRO_STREAMING_COMPANION)
            && let MensagemRpc::ConversaArquivoAbrirResp { diff, .. } = &mut resp
        {
            *diff = None;
        }
    }
    Ok((resp, tid))
}

// ---------- Estado em memória: entradas opacas, transferências, sinais de atenção, chaves P-256 ----------

/// Contexto da sessão a que um `entrada_id`/`transferencia_id` está preso.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessaoPastaTrabalho {
    pub device_pub: [u8; 32],
    pub workspace_id: String,
    pub conversa_uuid: String,
    pub geracao: i64,
}

#[derive(Clone, Debug)]
struct EntradaOpaca {
    sessao: SessaoPastaTrabalho,
    partes: Vec<String>,
    pasta: bool,
    expira_em: i64,
    criada_seq: u64,
}

#[derive(Clone, Debug)]
enum DestinoTransferencia {
    PastaTrabalho { partes: Vec<String> },
    PastaCwd { partes: Vec<String> },
    AnexosConversa { partes: Vec<String> },
    Citado { caminho_canon: PathBuf },
    CitadoDocumento { documento_id: i64, caminho_canon: PathBuf },
    AbaBancada { aba_id: String, caminho_canon: PathBuf },
}

#[derive(Clone, Debug)]
struct Transferencia {
    sessao: SessaoPastaTrabalho,
    destino: DestinoTransferencia,
    tamanho: u64,
    sha256: String,
    total_chunks: u64,
    modificado: Option<SystemTime>,
    expira_em: i64,
}

/// Um sinal de atenção já com cursor.
#[derive(Clone, Debug, PartialEq)]
pub struct SinalAtencaoItem {
    pub cursor: i64,
    pub evento_id: String,
    pub workspace_id: String,
    pub pendencia_tipo: String,
    pub destino: String,
    pub titulo: String,
    pub resolvido: bool,
    pub payload: Option<Value>,
    pub contexto: ContextoSinal,
}

/// Contexto rico (aditivo) de um sinal de atenção, quando o servidor o conhece ao emitir.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ContextoSinal {
    pub mesa_chave: Option<String>,
    pub aba_id: Option<String>,
    pub agente: Option<String>,
    pub escopo_nome: Option<String>,
}

#[derive(Default)]
struct FilaAtencao {
    proximo_cursor: i64,
    itens: Vec<SinalAtencaoItem>,
    /// `evento_id` → último sinal publicado (aberto enquanto `resolvido == false`): evita duplicar e permite resolver.
    abertos: HashMap<String, SinalAtencaoItem>,
    /// último `ack` recebido por (dispositivo, bancada)
    acks: HashMap<([u8; 32], String), i64>,
}

/// Estado do dedupe atômico de `swarm_canal_responder` por `(device_pub, request_uuid)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReservaSwarmResponder {
    Reservado,
    DuplicataConcluida,
    EmAndamento,
}

#[derive(Default)]
struct DedupeSwarmResponder {
    ordem: std::collections::VecDeque<([u8; 32], String)>,
    /// `true` = concluído com sucesso; `false` = em andamento.
    estados: HashMap<([u8; 32], String), bool>,
}

/// Estado do Companion no gerente (uma instância por [`RedeGerente`](super::gerente::RedeGerente)).
pub struct EstadoCompanion {
    pasta_atelier: PathBuf,
    pins_p256: Mutex<()>,
    entradas: Mutex<(u64, HashMap<String, EntradaOpaca>)>,
    transferencias: Mutex<HashMap<String, Transferencia>>,
    fila: Mutex<FilaAtencao>,
    pub(super) atencao_tx: broadcast::Sender<SinalAtencaoItem>,
    pub(super) poller_ativo: AtomicBool,
    /// Assinaturas `sinal_atencao_assinar` ativas: (dispositivo, bancada) → tarefa de entrega.
    pub(super) assinantes_atencao: Mutex<HashMap<([u8; 32], String), (u64, tokio::task::AbortHandle)>>,
    pub(super) prox_assinante: std::sync::atomic::AtomicU64,
    /// `(device_pub, request_uuid)` reservados/aplicados (dedupe atômico de `swarm_canal_responder`).
    requisicoes_vistas: Mutex<DedupeSwarmResponder>,
    /// Último `companion_estado_rede` enviado (ou entregue no hello) a cada celular: evita repetir o push.
    ultimo_estado_rede: Mutex<HashMap<[u8; 32], Vec<u8>>>,
    /// Fotos e arquivos que o celular está mandando para uma conversa (`conversa_upload_*`).
    pub(crate) uploads: uploads::EstadoUploads,
    /// A sessão única de ditado silencioso no motor nativo do PC (`ditado_*`).
    pub(crate) ditado: ditado::EstadoDitado,
}

impl EstadoCompanion {
    pub fn novo(pasta_atelier: &Path) -> Self {
        let (atencao_tx, _) = broadcast::channel(256);
        let est = Self {
            pasta_atelier: pasta_atelier.to_path_buf(),
            pins_p256: Mutex::new(()),
            entradas: Mutex::new((0, HashMap::new())),
            transferencias: Mutex::new(HashMap::new()),
            fila: Mutex::new(FilaAtencao::default()),
            atencao_tx,
            poller_ativo: AtomicBool::new(false),
            assinantes_atencao: Mutex::new(HashMap::new()),
            prox_assinante: std::sync::atomic::AtomicU64::new(1),
            requisicoes_vistas: Mutex::new(DedupeSwarmResponder::default()),
            ultimo_estado_rede: Mutex::new(HashMap::new()),
            uploads: uploads::EstadoUploads::default(),
            ditado: ditado::EstadoDitado::default(),
        };
        // o estado dos uploads é só de memória: um parcial no disco a esta altura é de uma execução anterior
        est.faxinar_uploads();
        est
    }

    /// Guarda o estado enviado; `false` quando é idêntico ao último (nada a empurrar).
    pub(super) fn registrar_estado_rede_enviado(&self, par_pub: [u8; 32], bytes: &[u8]) -> bool {
        let mut m = self.ultimo_estado_rede.lock().unwrap_or_else(|e| e.into_inner());
        if m.get(&par_pub).is_some_and(|b| b == bytes) {
            return false;
        }
        m.insert(par_pub, bytes.to_vec());
        true
    }

    pub(super) fn esquecer_estado_rede_enviado(&self, par_pub: &[u8; 32]) {
        self.ultimo_estado_rede
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(par_pub);
    }

    // ----- chaves P-256 fixadas (primeiro uso, fail-closed) -----

    fn arquivo_pins(&self) -> PathBuf {
        self.pasta_atelier.join("companion_p256.json")
    }

    /// Lê e valida `companion_p256.json`. Falha fechado em qualquer erro de leitura, JSON corrompido
    /// ou chave malformada (nunca devolve mapa vazio reabrindo TOFU!).
    fn ler_mapa_pins(&self) -> Result<BTreeMap<String, String>, ErroCompanion> {
        let arq = self.arquivo_pins();
        let texto = match std::fs::read_to_string(&arq) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => {
                return Err(ErroCompanion::novo(
                    "pins_p256_corrompido",
                    format!("falha ao ler companion_p256.json: {e}"),
                ));
            }
        };
        let mapa = serde_json::from_str::<BTreeMap<String, String>>(&texto).map_err(|e| {
            ErroCompanion::novo(
                "pins_p256_corrompido",
                format!("companion_p256.json corrompido: {e}"),
            )
        })?;
        for (k, v) in &mapa {
            if k.len() != 64 || decodificar_hex(k).is_none() {
                return Err(ErroCompanion::novo(
                    "pins_p256_corrompido",
                    "chave de dispositivo inválida em companion_p256.json",
                ));
            }
            let Some(bytes) = decodificar_hex(v) else {
                return Err(ErroCompanion::novo(
                    "pins_p256_corrompido",
                    "chave P-256 com hex inválido em companion_p256.json",
                ));
            };
            if extrair_ponto_p256(&bytes).is_err() {
                return Err(ErroCompanion::novo(
                    "pins_p256_corrompido",
                    "ponto P-256 inválido em companion_p256.json",
                ));
            }
        }
        Ok(mapa)
    }

    /// Chave P-256 (ponto de 65 bytes) fixada para o dispositivo, se houver.
    /// Falha fechado se `companion_p256.json` estiver corrompido ou ilegível.
    pub fn chave_p256_pinada(&self, device_pub: &[u8; 32]) -> Result<Option<Vec<u8>>, ErroCompanion> {
        let _g = self.pins_p256.lock().unwrap_or_else(|e| e.into_inner());
        let mapa = self.ler_mapa_pins()?;
        let k = hex(device_pub);
        match mapa.get(&k) {
            Some(h) => {
                let bytes = decodificar_hex(h).ok_or_else(|| {
                    ErroCompanion::novo(
                        "pins_p256_corrompido",
                        "chave P-256 inválida em companion_p256.json",
                    )
                })?;
                Ok(Some(bytes))
            }
            None => Ok(None),
        }
    }

    /// Fixa (se ainda não houver) a chave P-256 do dispositivo; devolve `Ok(true)` só se gravou em disco
    /// com sucesso. Qualquer falha de leitura/corrupção ou escrita propaga erro (nunca mente `true`).
    pub fn fixar_chave_p256(
        &self,
        device_pub: &[u8; 32],
        ponto: &[u8; 65],
    ) -> Result<bool, ErroCompanion> {
        use std::io::Write;
        let _g = self.pins_p256.lock().unwrap_or_else(|e| e.into_inner());
        let mut mapa = self.ler_mapa_pins()?;
        let k = hex(device_pub);
        if mapa.contains_key(&k) {
            return Ok(false);
        }
        mapa.insert(k, hex(ponto));
        let json = serde_json::to_string_pretty(&mapa).map_err(|e| {
            ErroCompanion::novo("pins_p256_erro_escrita", format!("falha ao serializar pins P-256: {e}"))
        })?;
        let arq = self.arquivo_pins();
        if let Some(pai) = arq.parent() {
            std::fs::create_dir_all(pai).map_err(|e| {
                ErroCompanion::novo("pins_p256_erro_escrita", format!("falha ao criar pasta de pins: {e}"))
            })?;
        }
        let tmp = arq.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4().simple()));
        let res_escrita = (|| -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            f.write_all(json.as_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &arq)?;
            Ok(())
        })();
        if let Err(e) = res_escrita {
            let _ = std::fs::remove_file(&tmp);
            return Err(ErroCompanion::novo(
                "pins_p256_erro_escrita",
                format!("falha ao gravar companion_p256.json: {e}"),
            ));
        }
        Ok(true)
    }

    // ----- entradas opacas -----

    /// Cria um `entrada_id` opaco preso à `sessao`, com teto **por dispositivo** (N5).
    pub fn criar_entrada(&self, sessao: &SessaoPastaTrabalho, partes: &[String], pasta: bool) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let agora = agora_unix();
        let mut g = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        g.0 += 1;
        let seq = g.0;
        g.1.retain(|_, e| e.expira_em > agora);
        let mut do_dispositivo: Vec<(u64, String)> = g
            .1
            .iter()
            .filter(|(_, e)| e.sessao.device_pub == sessao.device_pub)
            .map(|(k, e)| (e.criada_seq, k.clone()))
            .collect();
        if do_dispositivo.len() >= MAX_ENTRADAS_OPACAS_POR_DISPOSITIVO {
            do_dispositivo.sort_by_key(|(criada_seq, _)| *criada_seq);
            let remover = (do_dispositivo.len() - MAX_ENTRADAS_OPACAS_POR_DISPOSITIVO) + 1;
            for (_, k) in do_dispositivo.into_iter().take(remover) {
                g.1.remove(&k);
            }
        }
        g.1.insert(
            id.clone(),
            EntradaOpaca {
                sessao: sessao.clone(),
                partes: partes.to_vec(),
                pasta,
                expira_em: agora + TTL_ENTRADA_SEGS,
                criada_seq: seq,
            },
        );
        id
    }

    /// Resolve um `entrada_id`: só vale para a mesma sessão (dispositivo, bancada, conversa e geração) e antes de expirar.
    pub fn resolver_entrada(
        &self,
        id: &str,
        sessao: &SessaoPastaTrabalho,
    ) -> Result<(Vec<String>, bool), ErroCompanion> {
        let g = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = g.1.get(id) else {
            return Err(ErroCompanion::novo("entrada_invalida", "entrada desconhecida ou já expirada"));
        };
        if e.expira_em <= agora_unix() {
            return Err(ErroCompanion::novo("entrada_invalida", "entrada expirada"));
        }
        if &e.sessao != sessao {
            return Err(ErroCompanion::novo(
                "entrada_invalida",
                "entrada de outra sessão (dispositivo, conversa ou geração diferente)",
            ));
        }
        Ok((e.partes.clone(), e.pasta))
    }

    // ----- transferências -----

    /// Abre uma sessão de transferência de arquivo na pasta de trabalho e devolve `(transferencia_id, expira_em, total_chunks)`.
    #[allow(clippy::too_many_arguments)]
    pub fn abrir_transferencia(
        &self,
        sessao: &SessaoPastaTrabalho,
        partes: &[String],
        tamanho: u64,
        sha256: &str,
        modificado: Option<SystemTime>,
    ) -> Result<(String, i64, u64), ErroCompanion> {
        self.abrir_transferencia_destino(
            sessao,
            DestinoTransferencia::PastaTrabalho { partes: partes.to_vec() },
            tamanho,
            sha256,
            modificado,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn abrir_transferencia_destino(
        &self,
        sessao: &SessaoPastaTrabalho,
        destino: DestinoTransferencia,
        tamanho: u64,
        sha256: &str,
        modificado: Option<SystemTime>,
    ) -> Result<(String, i64, u64), ErroCompanion> {
        let agora = agora_unix();
        let mut g = self.transferencias.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|_, t| t.expira_em > agora);
        let do_dispositivo = g.values().filter(|t| t.sessao.device_pub == sessao.device_pub).count();
        if do_dispositivo >= MAX_TRANSFERENCIAS_POR_DISPOSITIVO {
            return Err(ErroCompanion::novo(
                "transferencias_demais",
                "muitas transferências abertas neste dispositivo",
            ));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let total = tamanho.div_ceil(TAMANHO_CHUNK_COMPANION).max(1);
        let expira_em = agora + TTL_TRANSFERENCIA_SEGS;
        g.insert(
            id.clone(),
            Transferencia {
                sessao: sessao.clone(),
                destino,
                tamanho,
                sha256: sha256.to_string(),
                total_chunks: total,
                modificado,
                expira_em,
            },
        );
        Ok((id, expira_em, total))
    }

    /// Encerra todas as transferências de um dispositivo (kill-switch, queda da conexão).
    pub fn cancelar_transferencias_do_par(&self, device_pub: &[u8; 32]) -> usize {
        let mut g = self.transferencias.lock().unwrap_or_else(|e| e.into_inner());
        let antes = g.len();
        g.retain(|_, t| &t.sessao.device_pub != device_pub);
        antes - g.len()
    }

    pub(super) fn cancelar_recursos_workspace_se(
        &self,
        par_pub: &[u8; 32],
        revogado: &impl Fn(&str) -> bool,
    ) {
        self.assinantes_atencao
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(pk, wid), (_, tarefa)| {
                if pk == par_pub && revogado(wid) {
                    tarefa.abort();
                    return false;
                }
                true
            });
        self.transferencias
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, t| &t.sessao.device_pub != par_pub || !revogado(&t.sessao.workspace_id));
        self.descartar_uploads_se(par_pub, revogado);
    }

    pub fn cancelar_todas_transferencias(&self) -> usize {
        let mut g = self.transferencias.lock().unwrap_or_else(|e| e.into_inner());
        let n = g.len();
        g.clear();
        n
    }

    /// Quantas transferências estão abertas (testes).
    pub fn transferencias_abertas(&self) -> usize {
        self.transferencias.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Serve o chunk `indice` da transferência `id` para `device_pub`, revalidando dono, validade, geração
    /// (`geracao_atual`), confinamento e integridade (arquivo regular, mesmo tamanho e mesma data de modificação).
    /// Devolve `(bytes_do_chunk, total_chunks)`.
    pub fn servir_chunk(
        &self,
        id: &str,
        device_pub: &[u8; 32],
        indice: u64,
        geracao_atual: i64,
        raiz: &Path,
    ) -> Result<(Vec<u8>, u64), ErroCompanion> {
        self.servir_chunk_com_abridor(id, device_pub, indice, Some(geracao_atual), |destino| match destino {
            DestinoTransferencia::PastaTrabalho { partes }
            | DestinoTransferencia::PastaCwd { partes }
            | DestinoTransferencia::AnexosConversa { partes } => abrir_arquivo_confinado(raiz, partes),
            DestinoTransferencia::Citado { caminho_canon }
            | DestinoTransferencia::CitadoDocumento { caminho_canon, .. }
            | DestinoTransferencia::AbaBancada { caminho_canon, .. } => abrir_arquivo_autorizado(caminho_canon),
        })
    }

    fn servir_chunk_com_abridor<F>(
        &self,
        id: &str,
        device_pub: &[u8; 32],
        indice: u64,
        geracao_atual: Option<i64>,
        abrir: F,
    ) -> Result<(Vec<u8>, u64), ErroCompanion>
    where
        F: FnOnce(&DestinoTransferencia) -> Result<(std::fs::File, std::fs::Metadata, PathBuf), ErroCompanion>,
    {
        let t = {
            let g = self.transferencias.lock().unwrap_or_else(|e| e.into_inner());
            g.get(id).cloned()
        };
        let Some(t) = t else {
            return Err(ErroCompanion::novo("transferencia_invalida", "transferência desconhecida"));
        };
        // dono: outro dispositivo nunca usa o `transferencia_id` (e não descobre se ele existe)
        if &t.sessao.device_pub != device_pub {
            return Err(ErroCompanion::novo("transferencia_invalida", "transferência desconhecida"));
        }
        if t.expira_em <= agora_unix() {
            self.transferencias.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            return Err(ErroCompanion::novo("transferencia_expirada", "transferência expirada"));
        }
        if let Some(g_atual) = geracao_atual
            && t.sessao.geracao != g_atual
        {
            self.transferencias.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            return Err(ErroCompanion::novo(
                "geracao_divergente",
                "o Bastão da conversa mudou: abra o arquivo de novo",
            ));
        }
        if indice >= t.total_chunks {
            return Err(ErroCompanion::novo("indice_invalido", "índice de chunk fora do arquivo"));
        }
        let (mut f, meta, _abs) = abrir(&t.destino)?;
        if meta.len() != t.tamanho || meta.modified().ok() != t.modificado {
            self.transferencias.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            return Err(ErroCompanion::novo(
                "arquivo_alterado",
                "o arquivo mudou durante a transferência: abra de novo",
            ));
        }
        use std::io::{Read, Seek, SeekFrom};
        let inicio = indice * TAMANHO_CHUNK_COMPANION;
        let n = (t.tamanho.saturating_sub(inicio)).min(TAMANHO_CHUNK_COMPANION) as usize;
        let mut buf = vec![0u8; n];
        f.seek(SeekFrom::Start(inicio))
            .and_then(|_| f.read_exact(&mut buf))
            .map_err(|_| ErroCompanion::novo("erro_interno", "falha ao ler o arquivo"))?;
        Ok((buf, t.total_chunks))
    }

    fn transferencia_do_par(&self, id: &str, device_pub: &[u8; 32]) -> Option<Transferencia> {
        self.transferencias
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .filter(|t| &t.sessao.device_pub == device_pub)
            .cloned()
    }

    /// SHA-256 total prometido na abertura (para o teste conferir o que o servidor anunciou).
    pub fn sha256_da_transferencia(&self, id: &str) -> Option<String> {
        self.transferencias
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|t| t.sha256.clone())
    }


    // ----- dedupe atômico de requisições com efeito (por dispositivo + request_uuid) -----

    pub fn reservar_request_swarm(
        &self,
        device_pub: [u8; 32],
        request_uuid: &str,
    ) -> ReservaSwarmResponder {
        let mut g = self.requisicoes_vistas.lock().unwrap_or_else(|e| e.into_inner());
        let chave = (device_pub, request_uuid.to_string());
        if let Some(&concluida) = g.estados.get(&chave) {
            return if concluida {
                ReservaSwarmResponder::DuplicataConcluida
            } else {
                ReservaSwarmResponder::EmAndamento
            };
        }
        // Evicta apenas entradas concluídas antigas do mesmo dispositivo quando ultrapassa 512 por dispositivo.
        let do_par = g.estados.keys().filter(|(p, _)| *p == device_pub).count();
        if do_par >= 512 {
            let mut removida = None;
            for (idx, k) in g.ordem.iter().enumerate() {
                if k.0 == device_pub && g.estados.get(k) == Some(&true) {
                    removida = Some((idx, k.clone()));
                    break;
                }
            }
            if let Some((idx, k)) = removida {
                g.ordem.remove(idx);
                g.estados.remove(&k);
            }
        }
        g.estados.insert(chave.clone(), false);
        g.ordem.push_back(chave);
        ReservaSwarmResponder::Reservado
    }

    pub fn concluir_request_swarm(&self, device_pub: [u8; 32], request_uuid: &str, sucesso: bool) {
        let mut g = self.requisicoes_vistas.lock().unwrap_or_else(|e| e.into_inner());
        let chave = (device_pub, request_uuid.to_string());
        if sucesso {
            if let Some(st) = g.estados.get_mut(&chave) {
                *st = true;
            }
        } else {
            g.estados.remove(&chave);
            if let Some(pos) = g.ordem.iter().position(|k| k == &chave) {
                g.ordem.remove(pos);
            }
        }
    }

    /// Sessão (dispositivo/bancada/conversa/geração) a que a transferência pertence, só se for do `device_pub`.
    pub fn sessao_da_transferencia(&self, id: &str, device_pub: &[u8; 32]) -> Option<SessaoPastaTrabalho> {
        self.transferencias
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .filter(|t| &t.sessao.device_pub == device_pub)
            .map(|t| t.sessao.clone())
    }

    // ----- sinais de atenção -----

    /// Publica (ou atualiza) um sinal de atenção. Dedupe por `evento_id`: só gera cursor novo quando o estado
    /// (aberto/resolvido) muda. Devolve o item publicado.
    #[allow(clippy::too_many_arguments)]
    pub fn publicar_sinal(
        &self,
        workspace_id: &str,
        pendencia_tipo: &str,
        destino: &str,
        titulo: &str,
        evento_id: &str,
        resolvido: bool,
        payload: Option<Value>,
    ) -> Option<SinalAtencaoItem> {
        self.publicar_sinal_com_contexto(
            workspace_id,
            pendencia_tipo,
            destino,
            titulo,
            evento_id,
            resolvido,
            payload,
            ContextoSinal::default(),
        )
    }

    /// Como [`publicar_sinal`](Self::publicar_sinal), com o contexto rico (bancada, aba, agente, nome do Workspace).
    #[allow(clippy::too_many_arguments)]
    pub fn publicar_sinal_com_contexto(
        &self,
        workspace_id: &str,
        pendencia_tipo: &str,
        destino: &str,
        titulo: &str,
        evento_id: &str,
        resolvido: bool,
        payload: Option<Value>,
        contexto: ContextoSinal,
    ) -> Option<SinalAtencaoItem> {
        let item = {
            let mut f = self.fila.lock().unwrap_or_else(|e| e.into_inner());
            match f.abertos.get(evento_id) {
                Some(ant) if ant.resolvido == resolvido => return None,
                None if resolvido => return None,
                _ => {}
            }
            f.proximo_cursor += 1;
            let item = SinalAtencaoItem {
                cursor: f.proximo_cursor,
                evento_id: evento_id.to_string(),
                workspace_id: workspace_id.to_string(),
                pendencia_tipo: pendencia_tipo.to_string(),
                destino: destino.to_string(),
                titulo: titulo.to_string(),
                resolvido,
                payload,
                contexto,
            };
            f.abertos.insert(evento_id.to_string(), item.clone());
            f.itens.push(item.clone());
            if f.itens.len() > MAX_SINAIS_FILA {
                let sobra = f.itens.len() - MAX_SINAIS_FILA;
                f.itens.drain(..sobra);
            }
            item
        };
        let _ = self.atencao_tx.send(item.clone());
        Some(item)
    }

    /// Sinais com `cursor > apos` visíveis à bancada `bancada_id` (`""` em um sinal = vale para todas as bancadas).
    pub fn sinais_desde(&self, workspace_id: &str, apos: i64) -> Vec<SinalAtencaoItem> {
        let f = self.fila.lock().unwrap_or_else(|e| e.into_inner());
        f.itens
            .iter()
            .filter(|s| s.cursor > apos && (s.workspace_id == workspace_id || s.workspace_id.is_empty()))
            .cloned()
            .collect()
    }

    /// Registra o `ack` (cursor monotônico: nunca recua). Devolve o cursor efetivo.
    pub fn registrar_ack(&self, device_pub: &[u8; 32], workspace_id: &str, cursor: i64) -> i64 {
        let mut f = self.fila.lock().unwrap_or_else(|e| e.into_inner());
        let teto = f.proximo_cursor;
        let e = f.acks.entry((*device_pub, workspace_id.to_string())).or_insert(0);
        *e = (*e).max(cursor.min(teto));
        *e
    }

    pub fn ultimo_ack(&self, device_pub: &[u8; 32], workspace_id: &str) -> i64 {
        let f = self.fila.lock().unwrap_or_else(|e| e.into_inner());
        f.acks
            .get(&(*device_pub, workspace_id.to_string()))
            .copied()
            .unwrap_or(0)
    }

    /// Sinais ainda abertos das bancadas `escopo` que **não** estão em `vigentes` (candidatos a `resolvido`).
    /// Os de rede (`rede:`) nunca se resolvem sozinhos.
    pub fn abertos_fora_de(
        &self,
        escopo: &std::collections::HashSet<String>,
        vigentes: &std::collections::HashSet<String>,
    ) -> Vec<SinalAtencaoItem> {
        let f = self.fila.lock().unwrap_or_else(|e| e.into_inner());
        f.abertos
            .values()
            .filter(|i| {
                !i.resolvido
                    && !i.evento_id.starts_with("rede:")
                    && escopo.contains(&i.workspace_id)
                    && !vigentes.contains(&i.evento_id)
            })
            .cloned()
            .collect()
    }

    /// Sinais de segurança de rede (`evento == "sinal_atencao"` na tela) viram atenção para o app, para todas as
    /// bancadas. O contrato do app só tem `permissao|pergunta|ajuda`: vão como `pergunta` com `destino:"rede"`,
    /// sem vazar detalhes ou identificadores de outros dispositivos (N2).
    pub fn registrar_sinal_rede(&self, ev: &Value) {
        if ev["evento"] != "sinal_atencao" {
            return;
        }
        let titulo = "Atenção na rede do Atelier";
        let eid = format!("rede:{}", uuid::Uuid::new_v4().simple());
        self.publicar_sinal("", "pergunta", "rede", titulo, &eid, false, Some(json!({ "origem": "rede" })));
    }

    pub fn cursor_atual(&self) -> i64 {
        self.fila.lock().unwrap_or_else(|e| e.into_inner()).proximo_cursor
    }

    /// Aborta as entregas de atenção (`derrubar` = só as do par; `None` = todas). Devolve quantas.
    pub fn cancelar_assinantes_atencao(&self, device_pub: Option<&[u8; 32]>) -> usize {
        let mut m = self.assinantes_atencao.lock().unwrap_or_else(|e| e.into_inner());
        let chaves: Vec<([u8; 32], String)> = m
            .keys()
            .filter(|(p, _)| device_pub.is_none_or(|d| d == p))
            .cloned()
            .collect();
        let n = chaves.len();
        for k in chaves {
            if let Some((_, h)) = m.remove(&k) {
                h.abort();
            }
        }
        n
    }

    pub fn assinantes_atencao_ativos(&self) -> usize {
        self.assinantes_atencao.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn marcar_poller(&self, ativo: bool) -> bool {
        self.poller_ativo.swap(ativo, Ordering::SeqCst)
    }
}

fn decodificar_hex(h: &str) -> Option<Vec<u8>> {
    if h.len() % 2 != 0 {
        return None;
    }
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok())
        .collect()
}

pub(super) fn intervalo_poller() -> Duration {
    Duration::from_millis(700)
}

// ---------- Projeções de leitura (puras sobre `Connection`/eventos) ----------

/// Limite pedido (ou o padrão), sempre em `1..=LIMITE_PAGINA_MAX`.
pub fn limite_efetivo(pedido: Option<u32>) -> usize {
    pedido
        .unwrap_or(LIMITE_PAGINA_PADRAO)
        .clamp(1, LIMITE_PAGINA_MAX) as usize
}

/// Conta as pendências abertas nos eventos da conversa (`pergunta`/`formulario` sem resposta e, só com a
/// conversa viva, `permissao` sem resposta). Devolve `(perguntas, permissoes)`.
pub fn contar_pendencias_eventos(eventos: &[Value], viva: bool) -> (u32, u32) {
    let mut perguntas = 0u32;
    let mut permissoes = 0u32;
    for e in eventos {
        if !e["resposta"].is_null() || e["ignorada"] == true {
            continue;
        }
        match e["tipo"].as_str() {
            Some("pergunta") | Some("formulario") => perguntas += 1,
            Some("permissao") if viva => permissoes += 1,
            _ => {}
        }
    }
    (perguntas, permissoes)
}

/// Projeta `estado.plano.itens` em itens do app (`concluido` = `feito`; `atual` = `fazendo`).
pub fn plano_do_estado(estado: &Value) -> Vec<PlanoItemWire> {
    estado["plano"]["itens"]
        .as_array()
        .map(|itens| {
            itens
                .iter()
                .filter_map(|i| {
                    let titulo = crate::conversa::banco::texto_do_item_plano(i)?;
                    let st = crate::conversa::banco::estado_do_plano(
                        i["estado"].as_str().or_else(|| i["status"].as_str()).unwrap_or(""),
                    );
                    Some(PlanoItemWire {
                        titulo,
                        concluido: st == "feito",
                        atual: st == "fazendo",
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Tarefas do orquestrador desta conversa (`conversa_tarefas.pai_id`), sem expor pasta nem pedido.
pub fn tarefas_da_conversa(conn: &Connection, conversa_id: i64) -> Vec<TarefaOrquestradorWire> {
    let Ok(mut st) = conn.prepare(
        "SELECT titulo, agente, estado FROM conversa_tarefas WHERE pai_id = ?1 OR conversa_id = ?1 ORDER BY id LIMIT 200",
    ) else {
        return Vec::new();
    };
    st.query_map([conversa_id], |r| {
        let estado: String = r.get(2)?;
        Ok(TarefaOrquestradorWire {
            titulo: r.get(0)?,
            responsavel: r.get(1)?,
            espera_externa: estado == "esperando",
            concluida: estado == "pronta",
        })
    })
    .map(|it| it.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Arquivos alterados pela conversa (eventos `ferramenta` com `diffs`), recentes primeiro, só os que ainda existem
/// na pasta de trabalho e passam pelo confinamento. `(caminho relativo, adicoes, remocoes, horario)`.
pub fn arquivos_alterados(
    eventos: &[Value],
    raiz: &Path,
    limite: usize,
) -> Vec<ArquivoAlteradoWire> {
    let raiz_canon = raiz.canonicalize().ok();
    let mut vistos: Vec<ArquivoAlteradoWire> = Vec::new();
    for e in eventos.iter().rev() {
        if e["tipo"] != "ferramenta" {
            continue;
        }
        let horario = ["horario", "hora", "criada_em", "em"]
            .iter()
            .find_map(|k| e[*k].as_str())
            .unwrap_or("")
            .to_string();
        for d in e["diffs"].as_array().into_iter().flatten() {
            let Some(c) = d["caminho"].as_str() else { continue };
            let Some(rel) = caminho_relativo_a_pasta_trabalho(c, raiz, raiz_canon.as_deref()) else {
                continue;
            };
            let Ok(partes) = normalizar_caminho_pasta_trabalho(&rel) else { continue };
            if partes.is_empty() {
                continue;
            }
            let Ok((_, meta)) = resolver_confinado(raiz, &partes) else { continue };
            if !meta.is_file() || tem_multiplos_links(&meta) {
                continue;
            }
            let (add, rem) = contar_linhas_diff(d);
            if let Some(ja) = vistos.iter_mut().find(|v| v.caminho == rel) {
                ja.adicoes += add;
                ja.remocoes += rem;
            } else {
                if vistos.len() >= limite {
                    continue;
                }
                vistos.push(ArquivoAlteradoWire {
                    caminho: rel,
                    adicoes: add,
                    remocoes: rem,
                    horario: horario.clone(),
                });
            }
        }
    }
    vistos
}

fn caminho_relativo_a_pasta_trabalho(c: &str, raiz: &Path, raiz_canon: Option<&Path>) -> Option<String> {
    let p = PathBuf::from(c);
    let rel = if p.is_absolute() {
        p.strip_prefix(raiz)
            .ok()
            .or_else(|| raiz_canon.and_then(|rc| p.strip_prefix(rc).ok()))?
            .to_path_buf()
    } else {
        p
    };
    let partes: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(partes.join("/"))
}

fn contar_linhas_diff(d: &Value) -> (i64, i64) {
    let linhas = |t: Option<&str>| t.map(|s| s.lines().count() as i64).unwrap_or(0);
    (linhas(d["depois"].as_str()), linhas(d["antes"].as_str()))
}

/// Diff unificado simplificado (um trecho) do último `diff` de um arquivo nos eventos da conversa.
pub fn diff_do_arquivo(eventos: &[Value], rel: &str, raiz: &Path) -> Option<DiffUnificadoWire> {
    let raiz_canon = raiz.canonicalize().ok();
    for e in eventos.iter().rev() {
        if e["tipo"] != "ferramenta" {
            continue;
        }
        for d in e["diffs"].as_array().into_iter().flatten() {
            let Some(c) = d["caminho"].as_str() else { continue };
            if caminho_relativo_a_pasta_trabalho(c, raiz, raiz_canon.as_deref()).as_deref() != Some(rel) {
                continue;
            }
            let antes: Vec<&str> = d["antes"].as_str().unwrap_or("").lines().collect();
            let depois: Vec<&str> = d["depois"].as_str().unwrap_or("").lines().collect();
            let pre = antes.iter().zip(&depois).take_while(|(a, b)| a == b).count();
            let suf = antes[pre..]
                .iter()
                .rev()
                .zip(depois[pre..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let mut linhas = Vec::new();
            for l in &antes[pre.saturating_sub(3)..pre] {
                linhas.push(format!(" {l}"));
            }
            for l in &antes[pre..antes.len() - suf] {
                linhas.push(format!("-{l}"));
            }
            for l in &depois[pre..depois.len() - suf] {
                linhas.push(format!("+{l}"));
            }
            for l in &antes[antes.len() - suf..(antes.len() - suf + 3.min(suf))] {
                linhas.push(format!(" {l}"));
            }
            return Some(DiffUnificadoWire {
                caminho: rel.to_string(),
                trechos: vec![TrechoDiffWire {
                    inicio_antigo: (pre.saturating_sub(3) + 1) as i64,
                    inicio_novo: (pre.saturating_sub(3) + 1) as i64,
                    linhas,
                }],
            });
        }
    }
    None
}

/// Uma conversa listável: o que o servidor sabe dela antes de projetar para o app.
#[derive(Clone, Debug)]
pub struct ConversaParaListar {
    pub id: i64,
    pub item_id: Option<i64>,
    pub uuid: String,
    pub titulo: String,
    pub agente: Option<String>,
    pub aberta: bool,
    pub mandatario_device_id: String,
    pub mandatario_geracao: i64,
    pub em_andamento: bool,
    pub tem_pasta_trabalho: bool,
    pub tem_plano: bool,
    pub pendencias: u32,
    pub atualizada_em: String,
    pub companion_permitido: bool,
    /// Listagem com `incluir_historico`: preenche os campos aditivos (`atualizada_em`, `em_aba`, `sessao_ligada`).
    pub historico: bool,
    pub em_aba: bool,
    pub sessao_ligada: bool,
}

/// Capacidades efetivas de uma conversa para o Companion (`companion_permitido` vale por celular: liberado por padrão
/// nas bancadas autorizadas, a menos que o celular esteja em somente leitura em `ConfigLocal`).
pub fn capacidades_da_conversa(c: &ConversaParaListar) -> CapacidadesConversaWire {
    CapacidadesConversaWire {
        assinar: true,
        responder: true,
        parar: true,
        enviar: c.companion_permitido,
        permissao: c.companion_permitido,
        acompanhar: true,
        responder_opcoes: true,
        responder_texto: c.companion_permitido,
        ler_anexos: true,
        listar_pasta_trabalho: c.tem_pasta_trabalho,
        exportar_arquivo: c.tem_pasta_trabalho,
    }
}

/// Ordena (pendências primeiro, depois a mais recente) e pagina; devolve `(página, proximo_deslocamento)`.
pub fn paginar_conversas(
    mut todas: Vec<ConversaParaListar>,
    limite: usize,
    deslocamento: usize,
) -> (Vec<ConversaResumoWire>, Option<u32>) {
    todas.sort_by(|a, b| {
        (b.pendencias > 0)
            .cmp(&(a.pendencias > 0))
            .then(b.pendencias.cmp(&a.pendencias))
            .then(b.atualizada_em.cmp(&a.atualizada_em))
            .then(a.id.cmp(&b.id))
    });
    cortar_pagina_conversas(todas, limite, deslocamento)
}

/// Como [`paginar_conversas`], mas só pela atualização mais recente (listagem de histórico).
pub fn paginar_conversas_por_recencia(
    mut todas: Vec<ConversaParaListar>,
    limite: usize,
    deslocamento: usize,
) -> (Vec<ConversaResumoWire>, Option<u32>) {
    todas.sort_by(|a, b| b.atualizada_em.cmp(&a.atualizada_em).then(a.id.cmp(&b.id)));
    cortar_pagina_conversas(todas, limite, deslocamento)
}

fn cortar_pagina_conversas(
    todas: Vec<ConversaParaListar>,
    limite: usize,
    deslocamento: usize,
) -> (Vec<ConversaResumoWire>, Option<u32>) {
    let total = todas.len();
    let pagina: Vec<ConversaResumoWire> = todas
        .into_iter()
        .skip(deslocamento)
        .take(limite)
        .map(|c| ConversaResumoWire {
            capacidades: capacidades_da_conversa(&c),
            conversa_uuid: c.uuid,
            titulo: c.titulo,
            mesa_chave: Some(mesas::chave_da_mesa(c.item_id)),
            documento_codigo: None,
            documento_titulo: None,
            agente: c.agente,
            aberta: c.aberta,
            mandatario_device_id: c.mandatario_device_id,
            mandatario_geracao: c.mandatario_geracao,
            em_andamento: c.em_andamento,
            tem_pasta_trabalho: c.tem_pasta_trabalho,
            tem_plano: c.tem_plano,
            pendencias: c.pendencias,
            atualizada_em: (c.historico && !c.atualizada_em.is_empty()).then_some(c.atualizada_em),
            mesa_titulo: None,
            em_aba: c.em_aba,
            sessao_ligada: c.sessao_ligada,
        })
        .collect();
    let proximo = (deslocamento + pagina.len() < total).then(|| (deslocamento + pagina.len()) as u32);
    (pagina, proximo)
}

/// Lê o `conversas.estado` bruto (JSON) para saber o plano; barato (sem eventos).
///
/// `vivas` é o retrato em memória (`conversa::estado_vivas_da_bancada`). Com `Some`, só entram as conversas
/// realmente ligadas neste PC (`sessao_ligada || trabalhando`), e `em_andamento`/`pendencias` vêm da memória:
/// o `mandatario_turno_ativo` do SQLite fica preso em `executando` quando a conversa é desligada. Com `None`
/// (só ferramentas de diagnóstico) vale o que o banco diz.
pub fn ler_conversas_para_listar(
    conn: &Connection,
    dev_local: &str,
    companion_permitido: bool,
    vivas: Option<&HashMap<i64, EstadoVivaResumo>>,
) -> Vec<ConversaParaListar> {
    let lista = crate::conversa::banco::listar(conn, None, false, false).unwrap_or_default();
    montar_conversas_para_listar(conn, dev_local, companion_permitido, vivas, lista)
}

fn montar_conversas_para_listar(
    conn: &Connection,
    dev_local: &str,
    companion_permitido: bool,
    vivas: Option<&HashMap<i64, EstadoVivaResumo>>,
    lista: Vec<Value>,
) -> Vec<ConversaParaListar> {
    lista
        .into_iter()
        .filter_map(|j| {
            let uuid = j["uuid"].as_str()?.to_string();
            if uuid.is_empty() {
                return None;
            }
            // só as conversas sob mandato deste PC
            let mand = j["mandatario_device_id"].as_str().unwrap_or("").trim().to_string();
            if !mand.is_empty() && mand != dev_local.trim() {
                return None;
            }
            let id = j["id"].as_i64()?;
            let (em_andamento, pendencias) = match vivas {
                Some(mapa) => {
                    let v = mapa.get(&id).filter(|v| v.sessao_ligada || v.trabalhando)?;
                    (v.trabalhando, v.pendencias)
                }
                None => (
                    j["mandatario_turno_ativo"].as_str().unwrap_or("ocioso") != "ocioso",
                    j["pendencias"].as_u64().unwrap_or(0) as u32,
                ),
            };
            let estado: Value = conn
                .query_row("SELECT estado FROM conversas WHERE id = ?1", [id], |r| r.get::<_, String>(0))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(|| json!({}));
            let tem_plano = !plano_do_estado(&estado).is_empty();
            Some(ConversaParaListar {
                agente: agente_nao_vazio(&j["agente"]).map(str::to_owned),
                aberta: vivas.is_some(),
                id,
                item_id: j["item_id"].as_i64(),
                titulo: j["titulo"].as_str().unwrap_or("").to_string(),
                mandatario_device_id: if mand.is_empty() { dev_local.to_string() } else { mand },
                mandatario_geracao: j["mandatario_geracao"].as_i64().unwrap_or(0),
                em_andamento,
                tem_pasta_trabalho: false,
                tem_plano,
                pendencias,
                atualizada_em: j["atualizada_em"].as_str().unwrap_or("").to_string(),
                companion_permitido,
                historico: false,
                em_aba: false,
                sessao_ligada: false,
                uuid,
            })
        })
        .collect()
}

/// Parte das sessões locais, inclusive de abas nos workspaces em segundo plano.
/// Ids (texto) das conversas que estão numa aba da tela do Desktop agora.
fn conversas_em_aba(caminho: &str) -> std::collections::HashSet<String> {
    crate::api::mesas_abertas_na_tela(caminho)
        .into_iter()
        .flat_map(|m| m.abas)
        .filter(|a| a.tipo == crate::api::TipoAbaTela::Conversa)
        .map(|a| a.ref_id)
        .collect()
}

fn ler_conversas_abertas(
    conn: &Connection,
    dev_local: &str,
    companion_permitido: bool,
    vivas: &HashMap<i64, EstadoVivaResumo>,
) -> Vec<ConversaParaListar> {
    let lista = vivas
        .iter()
        .filter(|(_, v)| v.sessao_ligada || v.trabalhando)
        .filter_map(|(&id, _)| crate::conversa::banco::ler(conn, id).ok())
        .map(|linha| linha.json())
        .collect();
    montar_conversas_para_listar(conn, dev_local, companion_permitido, Some(vivas), lista)
}

/// Abre a conexão da bancada em leitura (nunca escreve no banco da bancada ao listar).
pub fn abrir_leitura(workspace: &Path) -> Option<Connection> {
    let arq = crate::workspace::banco_da(&workspace.to_string_lossy());
    if !arq.exists() {
        return None;
    }
    let conn = Connection::open_with_flags(
        &arq,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(500));
    Some(conn)
}

/// `true` se `conn` tem a coluna/linha (usado só em testes de leitura).
#[doc(hidden)]
pub fn existe_conversa(conn: &Connection, uuid: &str) -> bool {
    conn.query_row("SELECT 1 FROM conversas WHERE uuid = ?1", [uuid], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

/// Codifica bytes em base64 padrão.
pub fn b64(bytes: &[u8]) -> String {
    BASE64_STD.encode(bytes)
}

/// SHA-256 hex dos bytes de um chunk.
pub fn sha256_chunk_hex(dados: &[u8]) -> String {
    sha256_hex_bytes(dados)
}

/// Id do evento de atenção de uma pendência de conversa (estável entre varreduras).
pub fn evento_id_pendencia(tipo: &str, workspace_id: &str, conversa_uuid: &str, evento: usize) -> String {
    format!("{tipo}:{workspace_id}:{conversa_uuid}:{evento}")
}

/// Lista de eventos abertos de uma conversa para o sinal de atenção.
/// `(tipo_pendencia, evento_idx, titulo, payload)`.
pub fn pendencias_de_conversa(
    eventos: &[Value],
    viva: bool,
    conversa_uuid: &str,
) -> Vec<(&'static str, usize, String, Value)> {
    let mut saida = Vec::new();
    for (i, e) in eventos.iter().enumerate() {
        if !e["resposta"].is_null() || e["ignorada"] == true || e["dispensada"] == true {
            continue;
        }
        match e["tipo"].as_str() {
            Some("pergunta") | Some("formulario") => {
                let titulo = e["titulo"]
                    .as_str()
                    .or_else(|| e["pergunta"].as_str())
                    .or_else(|| e["texto"].as_str())
                    .unwrap_or("O agente fez uma pergunta")
                    .chars()
                    .take(120)
                    .collect::<String>();
                // O card de pergunta do Companion precisa das opções e do detalhe no próprio sinal de atenção.
                let spec = &e["spec"];
                let opcoes: Vec<String> = spec["opcoes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|o| o.as_str().or_else(|| o["rotulo"].as_str()).or_else(|| o["nome"].as_str()))
                    .map(str::to_owned)
                    .collect();
                let texto_livre = spec["livre"].as_bool().unwrap_or(opcoes.is_empty());
                let mut payload = json!({
                    "conversa_uuid": conversa_uuid,
                    "evento": i,
                    "opcoes": opcoes,
                    "texto_livre": texto_livre,
                });
                if let Some(d) = spec["detalhe"].as_str().filter(|d| !d.trim().is_empty()) {
                    payload["detalhe"] = json!(d);
                }
                saida.push(("pergunta", i, titulo, payload));
            }
            Some("permissao") if viva => {
                let titulo = e["titulo"]
                    .as_str()
                    .unwrap_or("Pedido de permissão")
                    .chars()
                    .take(120)
                    .collect::<String>();
                let mut payload = json!({ "conversa_uuid": conversa_uuid, "evento": i });
                if let Some(cmd) = e["comando"].as_str() {
                    // O comando real vai junto: o card com biometria P-256 mostra o que o agente quer rodar.
                    payload["comando"] = json!(cmd);
                    payload["sha256_comando"] = json!(super::rpc::sha256_comando_hex(cmd));
                }
                if !e["expira_em"].is_null() {
                    payload["expira_em"] = e["expira_em"].clone();
                }
                saida.push(("permissao", i, titulo, payload));
            }
            _ => {}
        }
    }
    saida
}

// ---------- Histórico enxuto e paginado (`conversa_assinar` do Companion + `conversa_historico_*`) ----------

/// Orçamento de bytes de uma página de histórico (1,5 MB: cabe com folga em `LIMITE_FRAME_PADRAO` = 4 MiB, mesmo
/// com o envelope JSON do quadro).
pub const MAX_BYTES_PAGINA_COMPANION: usize = 1_500_000;
/// Mensagens visíveis da foto inicial de `conversa_assinar`.
pub const LIMITE_VISIVEIS_FOTO_COMPANION: usize = 12;
/// Mensagens visíveis de uma página de `conversa_historico_req` sem `limite`.
pub const LIMITE_VISIVEIS_HISTORICO_PADRAO: u32 = 15;
/// Teto de `limite` em `conversa_historico_req`.
pub const LIMITE_VISIVEIS_HISTORICO_MAX: u32 = 50;
/// Campo auxiliar (fora dos protegidos) acima disto é omitido do evento enviado ao Companion.
const MAX_BYTES_CAMPO_AUXILIAR: usize = 128 * 1024;
/// Campos que nunca são omitidos por tamanho (o app os usa para desenhar a mensagem).
const CAMPOS_PROTEGIDOS_COMPANION: [&str; 9] =
    ["texto", "spec", "resposta", "anexos", "dispensada", "ignorada", "nivel", "titulo", "comando"];

/// Teto rígido do JSON de qualquer quadro `conversa_streaming` enviado ao Companion (+1 byte da tag do transporte).
/// Fica bem abaixo de `LIMITE_FRAME_PADRAO` (4 MiB): um frame acima dele faz o transporte derrubar a conexão inteira.
pub const TETO_QUADRO_STREAMING_COMPANION: usize = 3_500_000;
/// Folga reservada ao envelope (`workspace_id`, `conversa_uuid`, geração, tag) quando só se conhece o `evento`.
pub const RESERVA_ENVELOPE_STREAMING_COMPANION: usize = 16 * 1024;
/// Teto de um único evento compactado (texto/saída/anexo gigante é cortado com marca, a estrutura é preservada).
pub const MAX_BYTES_EVENTO_COMPANION: usize = 1_000_000;
/// Orçamento das perguntas abertas antigas anexadas à foto inicial (ficam as mais recentes).
const MAX_BYTES_ABERTAS_COMPANION: usize = 600_000;
/// Chaves de conteúdo binário inline que nunca vão no histórico/snapshot do Companion (ele baixa por `caminho`).
const CAMPOS_BINARIOS_ANEXO: [&str; 2] = ["base64", "dados_b64"];

fn tamanho_json_companion(v: &Value) -> usize {
    serde_json::to_vec(v).map(|b| b.len()).unwrap_or(usize::MAX)
}

fn maior_string_json(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(maior_string_json).max().unwrap_or(0),
        Value::Object(m) => m.values().map(maior_string_json).max().unwrap_or(0),
        _ => 0,
    }
}

fn achar_string_mut(v: &mut Value, len: usize) -> Option<&mut String> {
    match v {
        Value::String(s) => (s.len() == len).then_some(s),
        Value::Array(a) => a.iter_mut().find_map(|x| achar_string_mut(x, len)),
        Value::Object(m) => m.values_mut().find_map(|x| achar_string_mut(x, len)),
        _ => None,
    }
}

/// Corta, da maior para a menor, as strings do JSON até a serialização caber em `max` bytes. Preserva a estrutura
/// (chaves, `tipo`, `seq`) e a fronteira UTF-8. `false` se nem assim coube (muitas strings pequenas).
fn reduzir_json_ao_teto(v: &mut Value, max: usize) -> bool {
    for _ in 0..512 {
        let tam = tamanho_json_companion(v);
        if tam <= max {
            return true;
        }
        let excesso = tam - max;
        let maior = maior_string_json(v);
        if maior <= 256 {
            return false;
        }
        let Some(s) = achar_string_mut(v, maior) else { return false };
        let novo = maior.saturating_sub(excesso + 32).max(128);
        *s = cortar_texto_companion(s, novo);
    }
    tamanho_json_companion(v) <= max
}

/// Garante que o `evento` de um quadro `conversa_streaming` serializa em no máximo `orcamento` bytes.
/// Num `op: "tudo"` tira primeiro os eventos mais antigos da página (mantém as perguntas abertas e os mais recentes,
/// ajustando `primeiro_seq` e `tem_mais`); depois corta as maiores strings. Devolve `true` se alterou algo.
pub fn limitar_evento_streaming_companion(evento: &mut Value, orcamento: usize) -> bool {
    let mut total = tamanho_json_companion(evento);
    if total <= orcamento {
        return false;
    }
    if evento["op"] == "tudo"
        && let Some(primeiro) = evento["primeiro_seq"].as_i64()
        && let Some(arr) = evento.get_mut("eventos").and_then(Value::as_array_mut)
    {
        let primeiro_idx = arr.iter().position(|e| e["seq"].as_i64().is_some_and(|q| q >= primeiro)).unwrap_or(arr.len());
        let mut remover = 0usize;
        // o fundo do vetor (mais novo) é o último a sair: sempre sobra ao menos 1 evento da página contínua
        while primeiro_idx + remover + 1 < arr.len() && total > orcamento {
            total = total.saturating_sub(tamanho_json_companion(&arr[primeiro_idx + remover]) + 1);
            remover += 1;
        }
        if remover > 0 {
            arr.drain(primeiro_idx..primeiro_idx + remover);
            let novo_primeiro = arr.get(primeiro_idx).and_then(|e| e["seq"].as_i64());
            if let Some(n) = novo_primeiro {
                evento["primeiro_seq"] = json!(n);
            }
            evento["tem_mais"] = json!(true);
        }
    }
    if reduzir_json_ao_teto(evento, orcamento) {
        return true;
    }
    if evento["op"] == "tudo" {
        evento["eventos"] = json!([]);
        evento["tem_mais"] = json!(true);
        if let Some(o) = evento.as_object_mut() {
            o.remove("primeiro_seq");
        }
        if reduzir_json_ao_teto(evento, orcamento) {
            return true;
        }
    }
    *evento = json!({ "op": "atrasou" });
    true
}

/// Junta as perguntas abertas antigas à frente da página, respeitando [`MAX_BYTES_ABERTAS_COMPANION`]
/// (se estourar, ficam as mais recentes).
fn anexar_abertas_companion(mut abertas: Vec<Value>, fatia: &mut Vec<Value>) {
    let mut bytes: usize = abertas.iter().map(|a| tamanho_json_companion(a) + 1).sum();
    while bytes > MAX_BYTES_ABERTAS_COMPANION && abertas.len() > 1 {
        bytes = bytes.saturating_sub(tamanho_json_companion(&abertas[0]) + 1);
        abertas.remove(0);
    }
    if !abertas.is_empty() {
        abertas.append(fatia);
        *fatia = abertas;
    }
}

/// Corta `s` em no máximo `max` bytes, sem partir um caractere, e marca o corte.
fn cortar_texto_companion(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut fim = max;
    while fim > 0 && !s.is_char_boundary(fim) {
        fim -= 1;
    }
    format!("{}… [cortado]", &s[..fim])
}

/// A versão leve de um evento da conversa para o Companion, com o `seq` (índice real no fio da conversa).
/// `None` para o que é bastidor (`pensamento`, `retorno`, `chamado`, `sugestao_assunto`, ferramenta oculta ou de tarefa filha).
/// Ferramenta fica só com o cabeçalho (sem `saida` nem conteúdo de diff): são elas que pesam megabytes.
pub fn compactar_evento_companion(seq: usize, ev: &Value) -> Option<Value> {
    let obj = ev.as_object()?;
    let tipo = ev["tipo"].as_str().unwrap_or("");
    if matches!(tipo, "pensamento" | "retorno" | "chamado" | "sugestao_assunto") {
        return None;
    }
    let mut saida = if tipo == "ferramenta" {
        if ev["oculta"] == true || !ev["pai"].is_null() {
            return None;
        }
        let mut m = serde_json::Map::new();
        for k in ["tipo", "id", "titulo", "kind", "nome", "status", "locais"] {
            if let Some(v) = obj.get(k) {
                m.insert(k.to_string(), v.clone());
            }
        }
        let diffs: Vec<Value> = ev["diffs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| json!({ "caminho": d["caminho"].clone() }))
            .collect();
        m.insert("diffs".to_string(), Value::Array(diffs));
        m
    } else {
        let mut m = obj.clone();
        m.retain(|k, v| {
            CAMPOS_PROTEGIDOS_COMPANION.contains(&k.as_str()) || match v {
                Value::String(t) => t.len() <= MAX_BYTES_CAMPO_AUXILIAR,
                Value::Array(_) | Value::Object(_) => v.to_string().len() <= MAX_BYTES_CAMPO_AUXILIAR,
                _ => true,
            }
        });
        if let Some(Value::Array(anexos)) = m.get_mut("anexos") {
            for a in anexos.iter_mut().filter_map(Value::as_object_mut) {
                for k in CAMPOS_BINARIOS_ANEXO {
                    a.remove(k);
                }
            }
        }
        m
    };
    saida.insert("seq".to_string(), json!(seq as i64));
    let mut compacto = Value::Object(saida);
    if !reduzir_json_ao_teto(&mut compacto, MAX_BYTES_EVENTO_COMPANION) {
        // pior caso (milhares de campos pequenos): fica só o esqueleto do evento
        let mut minimo = json!({ "tipo": tipo, "seq": seq as i64, "truncado": true });
        if let Some(t) = compacto["texto"].as_str() {
            minimo["texto"] = json!(cortar_texto_companion(t, 4096));
        }
        compacto = minimo;
    }
    Some(compacto)
}

/// Conta como "mensagem visível" na cota da página. Pergunta dispensada sem resposta
/// e divisor de assunto desfeito não contam.
fn evento_visivel_companion(compacto: &Value) -> bool {
    match compacto["tipo"].as_str() {
        Some("usuario" | "texto" | "permissao" | "aviso" | "troca") => true,
        Some("assunto") => compacto["desfeito"] != true,
        Some("pergunta") => !(compacto["dispensada"] == true && compacto["resposta"].is_null()),
        _ => false,
    }
}

fn pergunta_aberta_companion(ev: &Value) -> bool {
    ev["tipo"] == "pergunta" && ev["resposta"].is_null() && ev["dispensada"] != true && ev["ignorada"] != true
}

/// Uma página do histórico para o Companion: de trás para frente a partir de `antes_de` (exclusivo; `None` = o fim da
/// conversa), até `limite_visiveis` mensagens visíveis ou `max_bytes`. As ferramentas entre elas vão junto sem gastar
/// a cota. Devolve `(eventos em ordem de seq, tem_mais, primeiro_seq)`.
///
/// `primeiro_seq` é o `seq` do primeiro evento da página **contínua**: é o `antes_de` da próxima página. Na foto
/// inicial (`antes_de == None`) uma pergunta aberta mais antiga que a página também entra (para o cartão aparecer),
/// com o `seq` dela, fora desse cursor: o app tira a repetição pelo `seq` quando a página anterior chegar.
pub fn fatiar_pagina_companion(
    eventos: &[Value],
    antes_de: Option<i64>,
    limite_visiveis: usize,
    max_bytes: usize,
) -> (Vec<Value>, bool, Option<i64>) {
    fatiar_pagina_companion_com_base(eventos, 0, false, antes_de, limite_visiveis, max_bytes)
}

/// Variante de [`fatiar_pagina_companion`] quando `eventos` já é uma cauda deslocada a partir de `base_seq`
/// (por exemplo, um `op: "tudo"` paginado emitido pelo ator após `SyncAplicado`).
pub fn fatiar_pagina_companion_com_base(
    eventos: &[Value],
    base_seq: usize,
    tem_mais_antes: bool,
    antes_de: Option<i64>,
    limite_visiveis: usize,
    max_bytes: usize,
) -> (Vec<Value>, bool, Option<i64>) {
    let limite_sup = antes_de
        .map(|a| (a.max(0) as usize).saturating_sub(base_seq).min(eventos.len()))
        .unwrap_or(eventos.len());
    let mut fatia: Vec<Value> = Vec::new();
    let mut visiveis = 0usize;
    let mut bytes = 0usize;
    for idx in (0..limite_sup).rev() {
        let seq = base_seq + idx;
        let Some(mut c) = compactar_evento_companion(seq, &eventos[idx]) else { continue };
        let visivel = evento_visivel_companion(&c);
        if visivel && visiveis >= limite_visiveis {
            break;
        }
        let mut tam = c.to_string().len();
        if tam > max_bytes {
            // um evento sozinho maior que a página: corta o texto para caber
            for campo in ["texto", "comando"] {
                if let Some(t) = c[campo].as_str() {
                    c[campo] = json!(cortar_texto_companion(t, max_bytes / 2));
                }
            }
            tam = c.to_string().len();
        }
        if !fatia.is_empty() && bytes + tam > max_bytes {
            break;
        }
        bytes += tam;
        if visivel {
            visiveis += 1;
        }
        fatia.push(c);
    }
    fatia.reverse();
    let primeiro_seq = fatia.first().and_then(|e| e["seq"].as_i64());
    let corte_local = primeiro_seq
        .map(|p| (p.max(0) as usize).saturating_sub(base_seq))
        .unwrap_or(limite_sup);
    let tem_mais_local = (0..corte_local)
        .any(|i| compactar_evento_companion(base_seq + i, &eventos[i]).is_some_and(|c| evento_visivel_companion(&c)));
    let tem_mais = tem_mais_local || tem_mais_antes;
    if antes_de.is_none() {
        let abertas: Vec<Value> = (0..corte_local)
            .filter(|&i| pergunta_aberta_companion(&eventos[i]))
            .filter_map(|i| compactar_evento_companion(base_seq + i, &eventos[i]))
            .collect();
        anexar_abertas_companion(abertas, &mut fatia);
    }
    (fatia, tem_mais, primeiro_seq)
}

/// Pagina o histórico para o Companion lendo em lotes diretamente do SQLite (sem carregar a conversa inteira
/// quando ela não está em `VIVAS`), preservando 100% da semântica de [`fatiar_pagina_companion`].
fn fatiar_pagina_companion_sqlite(
    conn: &rusqlite::Connection,
    conv_id: i64,
    antes_de: Option<i64>,
    limite_visiveis: usize,
    max_bytes: usize,
) -> Result<(Vec<Value>, bool, Option<i64>), String> {
    let mut cursor = antes_de;
    let mut fatia: Vec<Value> = Vec::new();
    let mut visiveis = 0usize;
    let mut bytes = 0usize;
    let mut tem_mais = false;
    let mut primeiro_seq: Option<i64> = None;
    let tamanho_lote = (limite_visiveis * 4).clamp(64, 256);

    'outer: loop {
        let (lote, ha_mais_no_banco, _) = crate::conversa::banco::eventos_janela_com_seq(
            conn,
            conv_id,
            cursor,
            tamanho_lote,
            0,
        )
        .map_err(|e| e.to_string())?;
        if lote.is_empty() {
            break;
        }
        let menor_seq_lote = lote[0].0;
        for (seq, ev) in lote.into_iter().rev() {
            let Some(mut c) = compactar_evento_companion(seq as usize, &ev) else {
                continue;
            };
            let visivel = evento_visivel_companion(&c);
            if visivel && visiveis >= limite_visiveis {
                tem_mais = true;
                break 'outer;
            }
            let mut tam = c.to_string().len();
            if tam > max_bytes {
                for campo in ["texto", "comando"] {
                    if let Some(t) = c[campo].as_str() {
                        c[campo] = json!(cortar_texto_companion(t, max_bytes / 2));
                    }
                }
                tam = c.to_string().len();
            }
            if !fatia.is_empty() && bytes + tam > max_bytes {
                if visivel {
                    tem_mais = true;
                }
                break 'outer;
            }
            bytes += tam;
            if visivel {
                visiveis += 1;
            }
            primeiro_seq = Some(seq);
            fatia.push(c);
        }
        if !ha_mais_no_banco || menor_seq_lote <= 0 {
            break;
        }
        cursor = Some(menor_seq_lote);
    }

    fatia.reverse();
    let corte = primeiro_seq.or(antes_de).unwrap_or(0);
    if !tem_mais && corte > 0 && primeiro_seq.is_some() {
        let mut cur = Some(corte);
        loop {
            let (lote, mais, _) = crate::conversa::banco::eventos_janela_com_seq(conn, conv_id, cur, 64, 0)
                .map_err(|e| e.to_string())?;
            if lote.is_empty() {
                break;
            }
            let menor = lote[0].0;
            if lote.iter().rev().any(|(s, e)| {
                compactar_evento_companion(*s as usize, e).is_some_and(|c| evento_visivel_companion(&c))
            }) {
                tem_mais = true;
                break;
            }
            if !mais || menor <= 0 {
                break;
            }
            cur = Some(menor);
        }
    }
    if antes_de.is_none() && corte > 0 {
        let abertas_raw = crate::conversa::banco::perguntas_abertas_antes_de(conn, conv_id, corte)
            .map_err(|e| e.to_string())?;
        let abertas: Vec<Value> = abertas_raw
            .into_iter()
            .filter(|(_, ev)| pergunta_aberta_companion(ev))
            .filter_map(|(seq, ev)| compactar_evento_companion(seq as usize, &ev))
            .collect();
        anexar_abertas_companion(abertas, &mut fatia);
    }
    Ok((fatia, tem_mais, primeiro_seq))
}

fn agente_nao_vazio(valor: &Value) -> Option<&str> {
    valor.as_str().filter(|agente| !agente.trim().is_empty())
}

/// Mantém a fila visível ao celular sem os recados internos do atelier.
pub(super) fn filtrar_fila_para_companion(quadro: &mut Value) {
    if let Some(fila) = quadro.get_mut("fila").and_then(Value::as_array_mut) {
        fila.retain(|m| m["retorno"].is_null() && m["oculto"] != true);
    }
}

/// Preenche `foto` (`op: "tudo"`) diretamente a partir de um slice `&[Value]` de eventos sem clonar
/// o histórico inteiro, anotando `tem_mais` e `primeiro_seq`.
pub fn preencher_foto_para_companion(
    foto: &mut Value,
    eventos: &[Value],
    base_seq: usize,
    tem_mais_antes: bool,
) {
    filtrar_fila_para_companion(foto);
    if agente_nao_vazio(&foto["meta"]["agente"]).is_none()
        && let Some(agente) = agente_nao_vazio(&foto["conversa"]["agente"])
            .or_else(|| agente_nao_vazio(&foto["agente"]))
    {
        foto["meta"]["agente"] = json!(agente);
    }
    let (pagina, tem_mais, primeiro_seq) = fatiar_pagina_companion_com_base(
        eventos,
        base_seq,
        tem_mais_antes,
        None,
        LIMITE_VISIVEIS_FOTO_COMPANION,
        MAX_BYTES_PAGINA_COMPANION,
    );
    foto["op"] = json!("tudo");
    foto["eventos"] = json!(pagina);
    foto["tem_mais"] = json!(tem_mais);
    match primeiro_seq {
        Some(p) => foto["primeiro_seq"] = json!(p),
        None => {
            if let Some(o) = foto.as_object_mut() {
                o.remove("primeiro_seq");
            }
        }
    }
    // página + perguntas abertas + meta/fila nunca passam do teto (o envelope é coberto pela reserva)
    if limitar_evento_streaming_companion(
        foto,
        TETO_QUADRO_STREAMING_COMPANION - RESERVA_ENVELOPE_STREAMING_COMPANION,
    ) {
        eprintln!("atelier: companion snapshot 'tudo' reduzido para caber no teto de quadro");
    }
}

/// Troca os `eventos` de uma foto `op: "tudo"` pela última página leve e anota `tem_mais` e `primeiro_seq`
/// (campo ausente quando a página é vazia). Vale para a foto inicial de `conversa_assinar` e para qualquer `tudo`
/// que o ator emitir depois (sync aplicado, desfazer...): o Companion nunca recebe o histórico inteiro.
pub fn enxugar_foto_para_companion(foto: &mut Value) {
    let base_seq = foto["primeiro_seq"].as_u64().unwrap_or(0) as usize;
    let tem_mais_antes = foto["tem_mais"] == true;
    let bruto = foto.get_mut("eventos").map(Value::take).unwrap_or(Value::Null);
    let eventos: &[Value] = bruto.as_array().map(Vec::as_slice).unwrap_or(&[]);
    preencher_foto_para_companion(foto, eventos, base_seq, tem_mais_antes);
}

// ---------- Handlers no gerente (colagem em `gerente.rs`: `tratar_mensagem_rpc` chama `tratar_rpc_companion`) ----------

/// O que um handler precisa saber da sessão já autenticada e autorizada.
struct CtxCompanion {
    workspaces_autorizados: Vec<String>,
    caminho: String,
    dev: DeviceLocal,
    /// Opt-in local por conversa (`conversas_companion_permitidas`): só o Swarm (acordar agente) ainda o exige.
    companion_permitidas: Vec<String>,
    /// Escrita e permissões liberadas para este celular (padrão nas bancadas autorizadas; some em somente leitura).
    companion_permitido: bool,
    par_device_id: String,
    par_nome: String,
}

/// `(bancada_id, caminho)` das bancadas que este `Companion` enxerga: autorizada, habilitada aqui e nunca
/// privada (`rede_somente_local`) nem oculta.
type WorkspacesVisiveis = Vec<(String, String)>;

fn erro_interno(e: impl std::fmt::Display) -> ErroCompanion {
    ErroCompanion::novo("erro_interno", e.to_string())
}

mod ditado;
mod mesas;
pub mod uploads;

impl RedeGerente {
    /// Política anti-RCE (papel, kill-switch, bancada autorizada) para um RPC do Companion.
    fn politica_companion(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
    ) -> Result<(super::tipos::RegistroDispositivo, Vec<String>), ErroCompanion> {
        let (reg, bancs, bloqueado) = self
            .carregar_contexto_par_rpc_sync(&par_pub)
            .map_err(|e| match e {
                super::tipos::ErroRede::Banco(_) | super::tipos::ErroRede::Io(_) => {
                    ErroCompanion::novo("erro_interno", e.to_string())
                }
                _ => ErroCompanion::novo("nao_autorizado", e.to_string()),
            })?;
        let ctx = ContextoPoliticaRpc {
            papel_autenticado: reg.papel,
            par_pub_tls: par_pub,
            controle_remoto_bloqueado: bloqueado,
            workspaces_autorizados: &bancs,
            companion_permitido: false,
            agora_unix: agora_unix_secs(),
            sha256_comando_real: None,
            tipo_opcao_permissao: None,
            spec_pergunta_pendente: None,
            chave_p256_pinada: None,
        };
        validar_politica_rpc(&ctx, OperacaoPoliticaRpc::CompanionRpc { workspace_id })
            .map_err(|n| ErroCompanion::novo(n.codigo, n.motivo))?;
        Ok((reg, bancs))
    }

    fn workspaces_visiveis(&self, autorizadas: &[String]) -> WorkspacesVisiveis {
        self.workspaces_visiveis_nomeados(autorizadas)
            .into_iter()
            .map(|(id, caminho, _)| (id, caminho))
            .collect()
    }

    /// `(id, caminho, nome)` dos Workspaces autorizados que este PC serve, junto de um sinalizador
    /// indicando se algum workspace da configuração falhou por erro transitório de SQLite (`Busy`/`Locked`).
    fn workspaces_visiveis_nomeados_detalhado(
        &self,
        autorizadas: &[String],
    ) -> (Vec<(String, String, String)>, bool) {
        let workspaces_cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner()).workspaces.clone();
        let mut v = Vec::new();
        let mut teve_erro_transitorio = false;
        for b in workspaces_cfg {
            match ler_workspace_id_com_status(&b.caminho) {
                LeituraWorkspaceId::Encontrado(id) => {
                    if autorizadas.contains(&id)
                        && self.workspace_habilitado_localmente(&id)
                        && !eh_workspace_somente_local(&b.caminho)
                    {
                        v.push((id, b.caminho, b.nome));
                    }
                }
                LeituraWorkspaceId::Ausente => continue,
                LeituraWorkspaceId::ErroTransitorio(_) => {
                    teve_erro_transitorio = true;
                }
            }
        }
        (v, teve_erro_transitorio)
    }

    /// `(id, caminho, nome)` dos Workspaces autorizados que este PC serve; o nome é o `Workspace.nome` da configuração.
    fn workspaces_visiveis_nomeados(&self, autorizadas: &[String]) -> Vec<(String, String, String)> {
        self.workspaces_visiveis_nomeados_detalhado(autorizadas).0
    }

    /// Nomes humanos dos Workspaces visíveis (`escopos_detalhe`), na ordem da configuração.
    fn escopos_detalhe(&self, autorizadas: &[String]) -> Vec<EscopoCompanionWire> {
        self.workspaces_visiveis_nomeados(autorizadas)
            .into_iter()
            .map(|(id, _, nome)| EscopoCompanionWire { id, nome })
            .collect()
    }

    pub(super) fn validar_workspace_companion_sync(&self, par_pub: [u8; 32], workspace_id: &str) -> Result<(), ErroCompanion> {
        self.ctx_companion(par_pub, workspace_id).map(|_| ())
    }

    fn ctx_companion(&self, par_pub: [u8; 32], workspace_id: &str) -> Result<CtxCompanion, ErroCompanion> {
        let (reg, bancs) = self.politica_companion(par_pub, workspace_id)?;
        let (visiveis, teve_erro_transitorio) = self.workspaces_visiveis_nomeados_detalhado(&bancs);
        let Some((_, caminho, _)) = visiveis.into_iter().find(|(id, _, _)| id == workspace_id) else {
            if teve_erro_transitorio {
                return Err(ErroCompanion::novo(
                    "erro_interno",
                    "leitura temporariamente indisponível no banco do workspace",
                ));
            }
            return Err(ErroCompanion::novo(
                "bancada_nao_encontrada",
                "bancada indisponível para o companion",
            ));
        };
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier).map_err(erro_interno)?;
        let (companion_permitidas, companion_permitido) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                cfg.local.conversas_companion_permitidas.iter().cloned().collect(),
                !cfg.local.companions_somente_leitura.contains(&reg.device_id),
            )
        };
        Ok(CtxCompanion {
            workspaces_autorizados: bancs,
            caminho,
            dev,
            companion_permitidas,
            companion_permitido,
            par_device_id: reg.device_id,
            par_nome: reg.nome,
        })
    }

    /// Acha a conversa pelo uuid e confere que ela está sob mandato deste PC (e da raiz da árvore).
    fn conversa_sob_mandato(
        conn: &Connection,
        ctx: &CtxCompanion,
        conversa_uuid: &str,
    ) -> Result<(i64, crate::conversa::banco::Linha), ErroCompanion> {
        use crate::conversa::banco;
        let id = banco::conversa_id_por_uuid(conn, conversa_uuid)
            .map_err(erro_interno)?
            .ok_or_else(|| ErroCompanion::novo("conversa_nao_encontrada", "conversa não encontrada"))?;
        let linha = banco::ler(conn, id).map_err(erro_interno)?;
        let sem_mandato = || {
            ErroCompanion::novo(
                "nao_eh_mandatario",
                "este PC não detém o Bastão desta conversa",
            )
        };
        if !banco::eh_mandatario_local(&linha, &ctx.dev.device_id) {
            return Err(sem_mandato());
        }
        if let Ok(raiz_id) = banco::raiz_da_arvore(conn, id)
            && raiz_id != id
            && let Ok(raiz) = banco::ler(conn, raiz_id)
            && !banco::eh_mandatario_local(&raiz, &ctx.dev.device_id)
        {
            return Err(sem_mandato());
        }
        Ok((id, linha))
    }

    fn abrir_banco_leitura(ctx: &CtxCompanion) -> Result<Connection, ErroCompanion> {
        abrir_leitura(Path::new(&ctx.caminho))
            .ok_or_else(|| ErroCompanion::novo("bancada_nao_encontrada", "banco da bancada indisponível"))
    }

    // ----- Multi-PC: computadores da rede e estado empurrado -----

    /// Computadores `Par` ativos da Rede Pessoal com endereços, presença e as bancadas deste celular que cada um
    /// tem. `autorizadas` = bancadas liberadas ao celular; `visiveis_locais` = as que este PC realmente serve.
    pub(super) fn pares_rede_para_companion_sync(
        &self,
        device_id_local: &str,
        autorizadas: &[String],
        visiveis_locais: &[String],
    ) -> Vec<ParRedeCompanionWire> {
        let Ok(cat) = super::catalogo::CatalogoDono::abrir(&self.caminho_catalogo()) else {
            return Vec::new();
        };
        let Ok(estado) = cat.reconstruir_estado_atual() else {
            return Vec::new();
        };
        let (online, escuta, ws_por_par) = self.snapshot_conectividade_pares();
        let enderecos_cfg: BTreeMap<String, Vec<String>> = {
            let (cfg, _) = self.estado_cfg_atual();
            let mapa = cfg
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .preferencias
                .rede
                .enderecos_pares
                .clone();
            mapa
        };
        let nomes_locais: HashMap<String, String> = self
            .workspaces_visiveis_nomeados(autorizadas)
            .into_iter()
            .map(|(id, _, nome)| (id, nome))
            .collect();
        let proprios: Vec<String> = self.enderecos_ouvintes().iter().map(ToString::to_string).collect();
        let mut pares: Vec<ParRedeCompanionWire> = Vec::new();
        for (pk, reg) in &estado.dispositivos {
            if reg.papel != super::tipos::PapelDispositivo::Par
                || reg.status != super::tipos::EstadoDispositivo::Ativo
                || estado.revogados.contains(pk)
            {
                continue;
            }
            let local = reg.device_id == device_id_local;
            let mut enderecos: Vec<String> = Vec::new();
            let mut juntar = |e: String| {
                if !enderecos.contains(&e) && enderecos.len() < 8 {
                    enderecos.push(e);
                }
            };
            if local {
                proprios.iter().cloned().for_each(&mut juntar);
            } else {
                if let Some(a) = escuta.get(pk) {
                    juntar(a.to_string());
                }
                enderecos_cfg
                    .get(&reg.device_id)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .for_each(&mut juntar);
                reg.enderecos.iter().cloned().for_each(&mut juntar);
            }
            let mut escopos: Vec<String> = if local {
                visiveis_locais.to_vec()
            } else {
                ws_por_par
                    .get(pk)
                    .map(|ids| ids.iter().filter(|id| autorizadas.contains(id)).cloned().collect())
                    .unwrap_or_default()
            };
            escopos.sort();
            escopos.dedup();
            let escopos_detalhe = escopos
                .iter()
                .filter_map(|id| {
                    nomes_locais
                        .get(id)
                        .map(|nome| EscopoCompanionWire { id: id.clone(), nome: nome.clone() })
                })
                .collect();
            pares.push(ParRedeCompanionWire {
                device_id: reg.device_id.clone(),
                nome: reg.nome.clone(),
                enderecos,
                online: local || online.contains(pk),
                escopos,
                local,
                escopos_detalhe,
            });
        }
        pares.sort_by(|a, b| b.local.cmp(&a.local).then_with(|| a.nome.to_lowercase().cmp(&b.nome.to_lowercase())));
        pares
    }

    pub(super) fn workspaces_visiveis_companion_sync(&self, par_pub: [u8; 32]) -> Result<Vec<String>, ErroCompanion> {
        let (_, bancs) = self.politica_companion(par_pub, "")?;
        Ok(self.workspaces_visiveis(&bancs).into_iter().map(|(id, _)| id).collect())
    }

    /// Monta o `companion_estado_rede` deste celular, retornando também a lista autorizada no catálogo
    /// e se houve erro transitório de SQLite ao inspecionar algum workspace local.
    pub(super) fn montar_estado_rede_companion_detalhado_sync(
        &self,
        par_pub: [u8; 32],
    ) -> Result<(MensagemRpc, Vec<String>, bool), ErroCompanion> {
        let (reg, bancs) = self.politica_companion(par_pub, "")?;
        let (nomeados, teve_erro_transitorio) = self.workspaces_visiveis_nomeados_detalhado(&bancs);
        let escopos_detalhe: Vec<EscopoCompanionWire> = nomeados
            .into_iter()
            .map(|(id, _, nome)| EscopoCompanionWire { id, nome })
            .collect();
        let ids_visiveis: Vec<String> = escopos_detalhe.iter().map(|e| e.id.clone()).collect();
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier).map_err(erro_interno)?;
        let pares_rede = self.pares_rede_para_companion_sync(&dev.device_id, &bancs, &ids_visiveis);
        let (somente_leitura, tema_ativo) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            let tema = cfg.preferencias.tema.trim();
            (
                cfg.local.companions_somente_leitura.contains(&reg.device_id),
                (!tema.is_empty()).then(|| tema.to_owned()),
            )
        };
        Ok((
            MensagemRpc::CompanionEstadoRede {
                workspaces_autorizados: ids_visiveis,
                somente_leitura,
                pares_rede,
                tema_ativo,
                escopos_detalhe,
            },
            bancs,
            teve_erro_transitorio,
        ))
    }

    /// Monta o `companion_estado_rede` deste celular: bancadas autorizadas, somente leitura, computadores e tema.
    pub(super) fn montar_estado_rede_companion_sync(&self, par_pub: [u8; 32]) -> Result<MensagemRpc, ErroCompanion> {
        self.montar_estado_rede_companion_detalhado_sync(par_pub)
            .map(|(msg, _, _)| msg)
    }

    // ----- companion_hello -----

    fn hello_sync(&self, par_pub: [u8; 32], protocolo_versao: u32) -> Result<MensagemRpc, ErroCompanion> {
        let (_reg, bancs) = self.politica_companion(par_pub, "")?;
        if protocolo_versao != VERSAO_PROTOCOLO_COMPANION {
            return Err(ErroCompanion::novo(
                "protocolo_versao_nao_suportada",
                format!(
                    "versão {protocolo_versao} não suportada; este servidor fala a {VERSAO_PROTOCOLO_COMPANION}"
                ),
            ));
        }
        // M1: O Companion só envia `CompanionHello` depois de `abrirConexao` ter persistido o
        // estado atualizado no Keystore; só aqui elevamos `min_k_rede_versao` deste celular.
        if let Some(v_rede) = self.k_rede_versao_conexao_urgente(&par_pub)
            && v_rede > 0
            && let Ok(cat) = super::catalogo::CatalogoDono::abrir(&self.caminho_catalogo())
        {
            let _ = cat.registrar_versao_k_rede_confirmada(&par_pub, v_rede);
        }
        let escopos_detalhe = self.escopos_detalhe(&bancs);
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier).map_err(erro_interno)?;
        let ids_visiveis: Vec<String> = escopos_detalhe.iter().map(|e| e.id.clone()).collect();
        let pares_rede = self.pares_rede_para_companion_sync(&dev.device_id, &bancs, &ids_visiveis);
        let vigencia_ate = self.vigencia_do_par(&par_pub);
        let (cfg, _) = self.estado_cfg_atual();
        let tema_ativo = cfg.read().ok().and_then(|cfg| {
            let tema = cfg.preferencias.tema.trim();
            (!tema.is_empty()).then(|| tema.to_owned())
        });
        // O hello já entrega o estado de rede: o push seguinte só sai se algo mudar depois.
        if let Ok(estado) = self.montar_estado_rede_companion_sync(par_pub)
            && let Ok(bytes) = serde_json::to_vec(&estado)
        {
            self.companion.registrar_estado_rede_enviado(par_pub, &bytes);
        }
        Ok(MensagemRpc::CompanionHelloResp {
            ok: true,
            mandatario_device_id: dev.device_id,
            mandatario_nome: dev.nome,
            rota: self.rota_conexao_urgente(&par_pub).unwrap_or_default(),
            vigencia_ate,
            workspaces_autorizados: ids_visiveis,
            servidor_unix: agora_unix_secs(),
            erro: None,
            versao: VERSAO_PROTOCOLO_COMPANION,
            capacidades: CAPACIDADES_SERVIDOR.iter().map(|c| c.to_string()).collect(),
            tema_ativo,
            pares_rede,
            escopos_detalhe,
        })
    }

    // ----- conversa_listar -----

    fn ajudas_abertas_por_conversa(&self, visiveis: &WorkspacesVisiveis) -> HashMap<String, u32> {
        let acesso = self.sync_chat.lock().unwrap_or_else(|e| e.into_inner()).acesso();
        let r = acesso.com(|c| {
            let mut st = c.prepare(&format!(
                "SELECT m.canal, a.conversa_uuid FROM mensagens m JOIN agentes a ON a.id = m.autor WHERE {} AND m.apagado_em IS NULL",
                crate::conversa::chat::banco::AJUDA_ABERTA
            ))?;
            let linhas: Vec<(i64, String)> = st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .filter_map(Result::ok)
                .collect();
            let mut mapa: HashMap<String, u32> = HashMap::new();
            let mut cache: HashMap<i64, bool> = HashMap::new();
            for (canal, conv) in linhas {
                let ok = *cache
                    .entry(canal)
                    .or_insert_with(|| canal_visivel(c, canal, visiveis).unwrap_or(false));
                if ok && !conv.is_empty() {
                    *mapa.entry(conv).or_insert(0) += 1;
                }
            }
            Ok(mapa)
        });
        r.unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    fn listar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
        limite: Option<u32>,
        deslocamento: Option<u32>,
        incluir_historico: bool,
        busca: Option<&str>,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        let visiveis = self.workspaces_visiveis(&ctx.workspaces_autorizados);
        let conn = Self::abrir_banco_leitura(&ctx)?;
        let vivas = crate::conversa::estado_vivas_do_workspace(&ctx.caminho);
        let limite = limite_efetivo(limite);
        let desloc = deslocamento.unwrap_or(0) as usize;
        let (conversas, mais) = if incluir_historico {
            // Busca e paginação no SQL; o custo por conversa (estado, pasta de trabalho) só vale para a página.
            let em_aba = conversas_em_aba(&ctx.caminho);
            let lista = crate::conversa::banco::listar_pagina(&conn, &ctx.dev.device_id, busca, limite + 1, desloc)
                .map_err(erro_interno)?;
            let mut conversas =
                montar_conversas_para_listar(&conn, &ctx.dev.device_id, ctx.companion_permitido, None, lista);
            let mais = conversas.len() > limite;
            conversas.truncate(limite);
            for c in &mut conversas {
                c.historico = true;
                c.em_aba = em_aba.contains(&c.id.to_string());
                match vivas.get(&c.id).filter(|v| v.sessao_ligada || v.trabalhando) {
                    Some(v) => {
                        c.aberta = true;
                        c.sessao_ligada = true;
                        c.em_andamento = v.trabalhando;
                        c.pendencias = v.pendencias;
                    }
                    None => {
                        c.aberta = c.em_aba;
                        c.em_andamento = false;
                    }
                }
            }
            (conversas, mais)
        } else {
            (ler_conversas_abertas(&conn, &ctx.dev.device_id, ctx.companion_permitido, &vivas), false)
        };
        let mut conversas = conversas;
        let ajudas = self.ajudas_abertas_por_conversa(&visiveis);
        // Em histórico `conversas` já é só a página; sem ele, a lista é a das abertas (poucas).
        let resolver = |c: &mut ConversaParaListar| {
            c.tem_pasta_trabalho =
                resolver_pasta_trabalho(Path::new(&ctx.caminho), &conn, c.item_id, &c.uuid).is_ok();
            if let Some((perguntas, permissoes)) =
                crate::conversa::com_eventos_se_viva(&ctx.caminho, c.id, |_, eventos| {
                    contar_pendencias_eventos(eventos, true)
                })
            {
                c.pendencias = perguntas + permissoes;
            }
            c.pendencias += ajudas.get(&c.uuid).copied().unwrap_or(0);
        };
        conversas.iter_mut().for_each(resolver);
        let (mut pagina, proximo) = if incluir_historico {
            let (pagina, _) = cortar_pagina_conversas(conversas, limite, 0);
            (pagina, mais.then(|| (desloc + limite) as u32))
        } else {
            paginar_conversas(conversas, limite, desloc)
        };
        let mut docs = conn.prepare(
            "SELECT i.codigo, i.titulo FROM conversas c JOIN itens i ON i.id = c.item_id
             WHERE c.uuid = ?1 AND i.apagado_em IS NULL",
        ).map_err(erro_interno)?;
        for conversa in &mut pagina {
            let doc = docs.query_row([&conversa.conversa_uuid], |r| {
                Ok((r.get(0)?, r.get(1)?))
            }).optional().map_err(erro_interno)?;
            if let Some((codigo, titulo)) = doc {
                conversa.documento_codigo = codigo;
                conversa.documento_titulo = Some(titulo);
            }
        }
        if incluir_historico {
            let nomes: HashMap<String, String> = crate::db::listar_bancadas(&conn)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|b| b.nome.filter(|n| !n.trim().is_empty()).map(|n| (b.chave, n)))
                .collect();
            for conversa in &mut pagina {
                let chave = conversa.mesa_chave.as_deref().unwrap_or("geral");
                conversa.mesa_titulo = if chave == "geral" {
                    Some("Geral".to_string())
                } else {
                    nomes.get(chave).cloned().or_else(|| conversa.documento_titulo.clone())
                };
            }
        }
        Ok(MensagemRpc::ConversaListarResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            conversas: pagina,
            erro: None,
            proximo_deslocamento: proximo,
        })
    }

    // ----- conversa_explorar / conversa_arquivo_* -----

    /// Resolve `(sessão, raiz da pasta de trabalho, conversa, partes do caminho)` comum a explorar e abrir arquivo.
    #[allow(clippy::type_complexity)]
    fn preparar_pasta_trabalho(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        conversa_uuid: &str,
        geracao_esperada: Option<i64>,
        entrada_id: Option<&str>,
        caminho_relativo: &str,
    ) -> Result<
        (
            CtxCompanion,
            Connection,
            crate::conversa::banco::Linha,
            i64,
            PathBuf,
            SessaoPastaTrabalho,
            Vec<String>,
            bool,
        ),
        ErroCompanion,
    > {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        let conn = Self::abrir_banco_leitura(&ctx)?;
        let (conv_id, linha) = Self::conversa_sob_mandato(&conn, &ctx, conversa_uuid)?;
        if let Some(g) = geracao_esperada
            && g != linha.mandatario_geracao
        {
            return Err(ErroCompanion::novo(
                "geracao_divergente",
                format!("geração esperada {g} diverge da atual {}", linha.mandatario_geracao),
            ));
        }
        let raiz = resolver_pasta_trabalho(Path::new(&ctx.caminho), &conn, linha.item_id, &linha.uuid)?;
        let sessao = SessaoPastaTrabalho {
            device_pub: par_pub,
            workspace_id: workspace_id.to_string(),
            conversa_uuid: conversa_uuid.to_string(),
            geracao: linha.mandatario_geracao,
        };
        let (partes, pasta_da_entrada) = match entrada_id {
            Some(id) => self.companion.resolver_entrada(id, &sessao)?,
            None => (normalizar_caminho_pasta_trabalho(caminho_relativo)?, false),
        };
        Ok((ctx, conn, linha, conv_id, raiz, sessao, partes, pasta_da_entrada))
    }

    #[allow(clippy::too_many_arguments)]
    fn explorar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
        conversa_uuid: &str,
        caminho_relativo: &str,
        entrada_id: Option<&str>,
        geracao_esperada: Option<i64>,
        limite: Option<u32>,
        deslocamento: Option<u32>,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (ctx, _conn, _linha, conv_id, raiz, sessao, partes, _) = self.preparar_pasta_trabalho(
            par_pub,
            workspace_id,
            conversa_uuid,
            geracao_esperada,
            entrada_id,
            caminho_relativo,
        )?;
        let (dir_abs, meta) = resolver_confinado(&raiz, &partes)?;
        if !meta.is_dir() {
            return Err(ErroCompanion::novo("nao_eh_pasta", "o caminho não é uma pasta"));
        }
        let mut itens: Vec<(String, bool, u64)> = Vec::new();
        for ent in std::fs::read_dir(&dir_abs)
            .map_err(|_| ErroCompanion::novo("nao_encontrado", "pasta ilegível"))?
            .flatten()
        {
            let nome = ent.file_name().to_string_lossy().into_owned();
            if eh_componente_sensivel_companion(&nome)
                || parece_nome_curto_83(&nome)
                || nome.ends_with('.')
                || nome.ends_with(' ')
            {
                continue;
            }
            let Ok(m) = std::fs::symlink_metadata(ent.path()) else { continue };
            if eh_link_ou_reparse(&m) || !(m.is_dir() || m.is_file()) {
                continue;
            }
            if m.is_file() && tem_multiplos_links(&m) {
                continue;
            }
            itens.push((nome, m.is_dir(), if m.is_file() { m.len() } else { 0 }));
        }
        itens.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        let total = itens.len();
        let desloc = deslocamento.unwrap_or(0) as usize;
        let lim = limite_efetivo(limite);
        let mut entradas = Vec::new();
        for (nome, pasta, tamanho) in itens.into_iter().skip(desloc).take(lim) {
            let mut filho = partes.clone();
            filho.push(nome.clone());
            let id = self.companion.criar_entrada(&sessao, &filho, pasta);
            entradas.push(EntradaPastaTrabalhoWire {
                caminho: filho.join("/"),
                pasta,
                tamanho: if pasta { String::new() } else { formatar_tamanho(tamanho) },
                mime: (!pasta).then(|| {
                    mime_guess::from_path(&nome)
                        .first_or_octet_stream()
                        .essence_str()
                        .to_string()
                }),
                entrada_id: Some(id),
                tamanho_bytes: (!pasta).then_some(tamanho),
            });
        }
        let alterados = if partes.is_empty() {
            crate::conversa::com_eventos_se_viva(&ctx.caminho, conv_id, |_, ev| arquivos_alterados(ev, &raiz, 20))
                .or_else(|| {
                    crate::conversa::resumo_para_rpc(&ctx.caminho, conv_id)
                        .ok()
                        .map(|(_, ev)| arquivos_alterados(&ev, &raiz, 20))
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(MensagemRpc::ConversaExplorarResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            entradas,
            alterados,
            erro: None,
            codigo: None,
            proximo_deslocamento: (desloc + lim < total).then(|| (desloc + lim) as u32),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn abrir_arquivo_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
        conversa_uuid: &str,
        caminho_relativo: &str,
        entrada_id: Option<&str>,
        geracao_esperada: Option<i64>,
        incluir_diff: bool,
        origem: Option<&str>,
        caminho_citado: Option<&str>,
        aba_id: Option<&str>,
        documento_codigo: Option<&str>,
        inline_ate_bytes: Option<u64>,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        let origem_norm = origem.map(str::trim).filter(|s| !s.is_empty());
        let (conn_opt, linha_opt) = match origem_norm {
            Some("aba_bancada") => (None, None),
            Some("citado_no_documento") => {
                let conn = Self::abrir_banco_leitura(&ctx)?;
                (Some(conn), None)
            }
            _ => {
                let conn = Self::abrir_banco_leitura(&ctx)?;
                let (_, linha) = Self::conversa_sob_mandato(&conn, &ctx, conversa_uuid)?;
                if let Some(g) = geracao_esperada
                    && g != linha.mandatario_geracao
                {
                    return Err(ErroCompanion::novo(
                        "geracao_divergente",
                        format!("geração esperada {g} diverge da atual {}", linha.mandatario_geracao),
                    ));
                }
                (Some(conn), Some(linha))
            }
        };
        let (resp, tid) = executar_abrir_arquivo_companion(
            &self.companion,
            par_pub,
            request_uuid,
            workspace_id,
            &ctx.caminho,
            conn_opt.as_ref(),
            linha_opt.as_ref(),
            caminho_relativo,
            entrada_id,
            incluir_diff,
            origem_norm,
            caminho_citado,
            aba_id,
            documento_codigo,
            inline_ate_bytes,
        )?;
        // A leitura do arquivo pode ter demorado enquanto o Workspace era revogado.
        if let Err(e) = self.ctx_companion(par_pub, workspace_id) {
            self.companion
                .transferencias
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&tid);
            return Err(e);
        }
        Ok(resp)
    }

    fn chunk_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        transferencia_id: &str,
        indice: u64,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let t = self
            .companion
            .transferencia_do_par(transferencia_id, &par_pub)
            .ok_or_else(|| ErroCompanion::novo("transferencia_invalida", "transferência desconhecida"))?;
        // política + kill-switch + bancada autorizada/visível a cada chunk
        let ctx = self.ctx_companion(par_pub, &t.sessao.workspace_id)?;
        let ws_path = PathBuf::from(&ctx.caminho);
        let (dados, total) = match &t.destino {
            DestinoTransferencia::AbaBancada { aba_id, caminho_canon } => {
                let (atual_real, _) = resolver_caminho_aba_bancada(&ctx.caminho, aba_id)?;
                let atual_canon = atual_real
                    .canonicalize()
                    .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo da aba indisponível"))?;
                if &atual_canon != caminho_canon {
                    self.companion
                        .transferencias
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(transferencia_id);
                    return Err(ErroCompanion::novo(
                        "arquivo_alterado",
                        "a aba mudou de arquivo: abra de novo",
                    ));
                }
                self.companion.servir_chunk_com_abridor(
                    transferencia_id,
                    &par_pub,
                    indice,
                    None,
                    |_| abrir_arquivo_autorizado(&atual_real),
                )?
            }
            DestinoTransferencia::CitadoDocumento { documento_id, caminho_canon } => {
                let conn = Self::abrir_banco_leitura(&ctx)?;
                let existe: Option<i64> = conn
                    .query_row(
                        "SELECT id FROM itens WHERE id = ?1 AND apagado_em IS NULL",
                        [documento_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| ErroCompanion::novo("erro_interno", e.to_string()))?;
                if existe.is_none() {
                    return Err(ErroCompanion::novo(
                        "documento_nao_encontrado",
                        "documento não encontrado",
                    ));
                }
                self.companion.servir_chunk_com_abridor(
                    transferencia_id,
                    &par_pub,
                    indice,
                    None,
                    |_| abrir_arquivo_autorizado(caminho_canon),
                )?
            }
            _ => {
                let conn = Self::abrir_banco_leitura(&ctx)?;
                let (_, linha) = Self::conversa_sob_mandato(&conn, &ctx, &t.sessao.conversa_uuid)?;
                self.companion.servir_chunk_com_abridor(
                    transferencia_id,
                    &par_pub,
                    indice,
                    Some(linha.mandatario_geracao),
                    |destino| match destino {
                        DestinoTransferencia::PastaTrabalho { partes } => {
                            let raiz = resolver_pasta_trabalho(&ws_path, &conn, linha.item_id, &linha.uuid)?;
                            abrir_arquivo_confinado(&raiz, partes)
                        }
                        DestinoTransferencia::PastaCwd { partes } => {
                            let raiz = resolver_pasta_cwd_conversa(&ws_path, linha.cwd.as_deref())
                                .ok_or_else(|| {
                                    ErroCompanion::novo(
                                        "workspace_indisponivel",
                                        "esta conversa não tem pasta de trabalho",
                                    )
                                })?;
                            abrir_arquivo_confinado(&raiz, partes)
                        }
                        DestinoTransferencia::AnexosConversa { partes } => {
                            let raiz = resolver_pasta_conversa_estrita(&ws_path, &linha.uuid)?;
                            abrir_arquivo_confinado(&raiz, partes)
                        }
                        DestinoTransferencia::Citado { caminho_canon } => abrir_arquivo_autorizado(caminho_canon),
                        DestinoTransferencia::CitadoDocumento { .. }
                        | DestinoTransferencia::AbaBancada { .. } => unreachable!(),
                    },
                )?
            }
        };
        Ok(MensagemRpc::ConversaArquivoChunkResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            transferencia_id: transferencia_id.to_string(),
            indice,
            total_chunks: total,
            sha256_chunk: Some(sha256_chunk_hex(&dados)),
            dados_b64: Some(b64(&dados)),
            erro: None,
            codigo: None,
        })
    }

    // ----- conversa_plano -----

    /// `conversa_historico_req`: uma página leve do histórico (só leitura: vale mesmo com o celular em somente leitura).
    fn historico_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
        conversa_uuid: &str,
        antes_de: Option<i64>,
        limite: Option<u32>,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        let conn = Self::abrir_banco_leitura(&ctx)?;
        let (conv_id, _) = Self::conversa_sob_mandato(&conn, &ctx, conversa_uuid)?;
        let limite = limite
            .unwrap_or(LIMITE_VISIVEIS_HISTORICO_PADRAO)
            .clamp(1, LIMITE_VISIVEIS_HISTORICO_MAX) as usize;
        let (eventos, tem_mais, primeiro_seq) =
            match crate::conversa::com_eventos_se_viva(&ctx.caminho, conv_id, |_, evs| {
                fatiar_pagina_companion(evs, antes_de, limite, MAX_BYTES_PAGINA_COMPANION)
            }) {
                Some(pagina) => pagina,
                None => fatiar_pagina_companion_sqlite(
                    &conn,
                    conv_id,
                    antes_de,
                    limite,
                    MAX_BYTES_PAGINA_COMPANION,
                )
                .map_err(erro_interno)?,
            };
        Ok(MensagemRpc::ConversaHistoricoResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            erro: None,
            conversa_uuid: conversa_uuid.to_string(),
            eventos,
            tem_mais,
            primeiro_seq,
        })
    }

    fn plano_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
        conversa_uuid: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        let conn = Self::abrir_banco_leitura(&ctx)?;
        let (conv_id, linha) = Self::conversa_sob_mandato(&conn, &ctx, conversa_uuid)?;
        Ok(MensagemRpc::ConversaPlanoResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            plano: plano_do_estado(&linha.estado),
            tarefas: tarefas_da_conversa(&conn, conv_id),
            erro: None,
        })
    }

    // ----- swarm -----

    fn visiveis_do_companion(&self, par_pub: [u8; 32], workspace_id: &str) -> Result<(CtxCompanion, WorkspacesVisiveis), ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        let visiveis = self.workspaces_visiveis(&ctx.workspaces_autorizados);
        Ok((ctx, visiveis))
    }

    fn swarm_listar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (_ctx, visiveis) = self.visiveis_do_companion(par_pub, workspace_id)?;
        let acesso = self.sync_chat.lock().unwrap_or_else(|e| e.into_inner()).acesso();
        let canais = acesso
            .com(|c| {
                use crate::conversa::chat::banco as cb;
                let mut saida = Vec::new();
                let ids: Vec<i64> = c
                    .prepare("SELECT id FROM canais WHERE apagado_em IS NULL ORDER BY encerrado_em IS NOT NULL, id")?
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                for id in ids {
                    let k = cb::canal(c, id)?;
                    if k.encerrado_em.is_some() || !canal_visivel(c, id, &visiveis)? {
                        continue;
                    }
                    let uuid: String = c.query_row("SELECT uuid FROM canais WHERE id = ?1", [id], |r| r.get(0))?;
                    if uuid.is_empty() {
                        continue;
                    }
                    let novas: i64 = c.query_row(
                        "SELECT COUNT(*) FROM mensagens WHERE canal = ?1 AND autor IS NOT NULL AND id > ?2 AND especie <> 'aviso' AND apagado_em IS NULL",
                        [id, k.visto],
                        |r| r.get(0),
                    )?;
                    let trabalhando: i64 = c.query_row(
                        "SELECT COUNT(DISTINCT h.agente) FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE m.canal = ?1 AND h.estado = 'lendo'",
                        [id],
                        |r| r.get(0),
                    )?;
                    let nome = k.titulo().trim().to_string();
                    saida.push(CanalSwarmWire {
                        id: uuid,
                        nome: if nome.is_empty() { format!("Canal {id}") } else { nome },
                        direta: k.especie == "direta",
                        novas: novas.max(0) as u32,
                        trabalhando: trabalhando.max(0) as u32,
                    });
                }
                Ok(saida)
            })
            .map_err(erro_interno)?;
        Ok(MensagemRpc::SwarmCanaisListarResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            canais,
            erro: None,
        })
    }

    fn swarm_ler_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
        canal_id: &str,
        apos_seq: Option<i64>,
        limite: Option<u32>,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (_ctx, visiveis) = self.visiveis_do_companion(par_pub, workspace_id)?;
        let acesso = self.sync_chat.lock().unwrap_or_else(|e| e.into_inner()).acesso();
        let lim = limite_efetivo(limite) as i64;
        let apos = apos_seq.unwrap_or(0);
        let mensagens = acesso
            .com(|c| {
                let id = canal_por_uuid(c, canal_id)?;
                let Some(id) = id.filter(|id| canal_visivel(c, *id, &visiveis).unwrap_or(false)) else {
                    return Ok(None);
                };
                let mut st = c.prepare(
                    "SELECT m.id, m.especie, m.autor, m.texto, m.resposta, a.endereco, a.papel
                     FROM mensagens m LEFT JOIN agentes a ON a.id = m.autor
                     WHERE m.canal = ?1 AND m.id > ?2 AND m.apagado_em IS NULL ORDER BY m.id LIMIT ?3",
                )?;
                let l = st
                    .query_map(rusqlite::params![id, apos, lim], |r| {
                        let autor_id: Option<i64> = r.get(2)?;
                        let endereco: Option<String> = r.get(5)?;
                        let especie: String = r.get(1)?;
                        let resposta: Option<i64> = r.get(4)?;
                        Ok(MensagemSwarmWire {
                            canal: canal_id.to_string(),
                            autor: match (autor_id, &endereco) {
                                (None, _) => "paulo".to_string(),
                                (Some(_), Some(e)) => e.clone(),
                                (Some(_), None) => String::new(),
                            },
                            papel: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                            endereco: endereco.unwrap_or_default(),
                            texto: r.get(3)?,
                            ajuda: especie == "ajuda" && resposta.is_none(),
                            seq: Some(r.get(0)?),
                        })
                    })?
                    .filter_map(Result::ok)
                    .collect::<Vec<_>>();
                Ok(Some(l))
            })
            .map_err(erro_interno)?
            .ok_or_else(|| ErroCompanion::novo("canal_nao_encontrado", "canal não encontrado"))?;
        Ok(MensagemRpc::SwarmCanalLerResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            canal_id: canal_id.to_string(),
            mensagens,
            erro: None,
        })
    }

    fn swarm_responder_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
        canal_id: &str,
        texto: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (ctx, visiveis) = self.visiveis_do_companion(par_pub, workspace_id)?;
        if !ctx.companion_permitido {
            return Err(ErroCompanion::novo(
                "companion_sem_opt_in",
                "este celular está em modo somente leitura nas configurações do PC",
            ));
        }
        let texto = texto.trim();
        if texto.is_empty() || texto.len() > 4000 {
            return Err(ErroCompanion::novo("texto_invalido", "a resposta deve ter de 1 a 4000 caracteres"));
        }
        match self.companion.reservar_request_swarm(par_pub, request_uuid) {
            ReservaSwarmResponder::DuplicataConcluida => {
                return Ok(MensagemRpc::SwarmCanalResponderResp {
                    request_uuid: request_uuid.to_string(),
                    ok: true,
                    duplicata: true,
                    erro: None,
                });
            }
            ReservaSwarmResponder::EmAndamento => {
                return Err(ErroCompanion::novo(
                    "requisicao_em_andamento",
                    "esta requisição já está em processamento",
                ));
            }
            ReservaSwarmResponder::Reservado => {}
        }
        let resultado = (|| -> Result<(), ErroCompanion> {
            let acesso = self.sync_chat.lock().unwrap_or_else(|e| e.into_inner()).acesso();
            let canal = acesso
                .com(|c| {
                    let id = canal_por_uuid(c, canal_id)?;
                    let Some(id) = id.filter(|id| canal_visivel(c, *id, &visiveis).unwrap_or(false)) else {
                        return Ok(Err(("canal_nao_encontrado", "canal não encontrado")));
                    };
                    if crate::conversa::chat::banco::ajudas(c, id)?.is_empty() {
                        return Ok(Err(("sem_pedido_de_ajuda", "não há pedido de ajuda aberto neste canal")));
                    }
                    Ok(Ok(id))
                })
                .map_err(erro_interno)?
                .map_err(|(c, m)| ErroCompanion::novo(c, m))?;
            crate::conversa::chat::responder_ajuda_companion(
                &ctx.caminho,
                canal,
                texto,
                &ctx.dev.device_id,
                &ctx.companion_permitidas,
                &ctx.par_device_id,
                &ctx.par_nome,
            )
            .map_err(|e| ErroCompanion::novo("resposta_recusada", e.to_string()))?;
            Ok(())
        })();
        match resultado {
            Ok(()) => {
                self.companion.concluir_request_swarm(par_pub, request_uuid, true);
                Ok(MensagemRpc::SwarmCanalResponderResp {
                    request_uuid: request_uuid.to_string(),
                    ok: true,
                    duplicata: false,
                    erro: None,
                })
            }
            Err(e) => {
                self.companion.concluir_request_swarm(par_pub, request_uuid, false);
                Err(e)
            }
        }
    }

    // ----- despacho -----

    fn responder_rpc_companion_sync(&self, par_pub: [u8; 32], msg: MensagemRpc) -> Option<MensagemRpc> {
        Some(match msg {
            m @ (MensagemRpc::CompanionMesasListarReq { .. }
                | MensagemRpc::CompanionDocumentoLerReq { .. }
                | MensagemRpc::CompanionDocumentosListarReq(_)
                | MensagemRpc::CompanionTerminalListarReq { .. }
                | MensagemRpc::CompanionTerminalAbrirReq { .. }
                | MensagemRpc::CompanionTerminalEscreverReq { .. }
                | MensagemRpc::CompanionTerminalRedimensionar { .. }
                | MensagemRpc::CompanionTerminalFecharReq { .. }) => return self.responder_mesas_sync(par_pub, m),
            m @ (MensagemRpc::ConversaUploadIniciar { .. }
                | MensagemRpc::ConversaUploadChunk { .. }
                | MensagemRpc::ConversaUploadFinalizar { .. }
                | MensagemRpc::ConversaUploadCancelar { .. }) => return self.responder_upload_sync(par_pub, m),
            m @ (MensagemRpc::DitadoIniciar { .. }
                | MensagemRpc::DitadoAudio { .. }
                | MensagemRpc::DitadoFinalizar { .. }
                | MensagemRpc::DitadoCancelar { .. }) => return self.responder_ditado_sync(par_pub, m),
            MensagemRpc::CompanionHello { protocolo_versao, .. } => {
                self.hello_sync(par_pub, protocolo_versao).unwrap_or_else(|e| {
                    MensagemRpc::CompanionHelloResp {
                        ok: false,
                        mandatario_device_id: String::new(),
                        mandatario_nome: String::new(),
                        rota: String::new(),
                        vigencia_ate: 0,
                        workspaces_autorizados: Vec::new(),
                        servidor_unix: agora_unix_secs(),
                        erro: Some(e.texto()),
                        versao: 0,
                        capacidades: Vec::new(),
                        tema_ativo: None,
                        pares_rede: Vec::new(),
                        escopos_detalhe: Vec::new(),
                    }
                })
            }
            MensagemRpc::ConversaListarReq {
                request_uuid,
                workspace_id,
                limite,
                deslocamento,
                incluir_historico,
                busca,
            } => self
                .listar_sync(
                    par_pub,
                    &request_uuid,
                    &workspace_id,
                    limite,
                    deslocamento,
                    incluir_historico,
                    busca.as_deref(),
                )
                .unwrap_or_else(|e| MensagemRpc::ConversaListarResp {
                    request_uuid,
                    ok: false,
                    conversas: Vec::new(),
                    erro: Some(e.texto()),
                    proximo_deslocamento: None,
                }),
            MensagemRpc::ConversaExplorarReq {
                request_uuid,
                workspace_id,
                conversa_uuid,
                caminho_relativo,
                entrada_id,
                geracao_esperada,
                limite,
                deslocamento,
            } => self
                .explorar_sync(
                    par_pub,
                    &request_uuid,
                    &workspace_id,
                    &conversa_uuid,
                    &caminho_relativo,
                    entrada_id.as_deref(),
                    geracao_esperada,
                    limite,
                    deslocamento,
                )
                .unwrap_or_else(|e| MensagemRpc::ConversaExplorarResp {
                    request_uuid,
                    ok: false,
                    entradas: Vec::new(),
                    alterados: Vec::new(),
                    erro: Some(e.texto()),
                    codigo: Some(e.codigo.to_string()),
                    proximo_deslocamento: None,
                }),
            MensagemRpc::ConversaArquivoAbrirReq {
                request_uuid,
                workspace_id,
                conversa_uuid,
                caminho_relativo,
                incluir_diff,
                entrada_id,
                geracao_esperada,
                origem,
                caminho_citado,
                aba_id,
                documento_codigo,
                inline_ate_bytes,
            } => self
                .abrir_arquivo_sync(
                    par_pub,
                    &request_uuid,
                    &workspace_id,
                    &conversa_uuid,
                    &caminho_relativo,
                    entrada_id.as_deref(),
                    geracao_esperada,
                    incluir_diff,
                    origem.as_deref(),
                    caminho_citado.as_deref(),
                    aba_id.as_deref(),
                    documento_codigo.as_deref(),
                    inline_ate_bytes,
                )
                .unwrap_or_else(|e| MensagemRpc::ConversaArquivoAbrirResp {
                    request_uuid,
                    ok: false,
                    caminho_relativo,
                    tamanho: String::new(),
                    mime: None,
                    conteudo: None,
                    dados_b64: None,
                    diff: None,
                    erro: Some(e.texto()),
                    codigo: Some(e.codigo.to_string()),
                    transferencia_id: None,
                    tamanho_bytes: None,
                    sha256: None,
                    tamanho_chunk: None,
                    total_chunks: None,
                    expira_em: None,
                }),
            MensagemRpc::ConversaArquivoChunkPedido { request_uuid, transferencia_id, indice } => self
                .chunk_sync(par_pub, &request_uuid, &transferencia_id, indice)
                .unwrap_or_else(|e| MensagemRpc::ConversaArquivoChunkResp {
                    request_uuid,
                    ok: false,
                    transferencia_id,
                    indice,
                    total_chunks: 0,
                    dados_b64: None,
                    sha256_chunk: None,
                    erro: Some(e.texto()),
                    codigo: Some(e.codigo.to_string()),
                }),
            MensagemRpc::ConversaHistoricoReq { request_uuid, workspace_id, conversa_uuid, antes_de, limite } => self
                .historico_sync(par_pub, &request_uuid, &workspace_id, &conversa_uuid, antes_de, limite)
                .unwrap_or_else(|e| MensagemRpc::ConversaHistoricoResp {
                    request_uuid,
                    ok: false,
                    erro: Some(e.texto()),
                    conversa_uuid,
                    eventos: Vec::new(),
                    tem_mais: false,
                    primeiro_seq: None,
                }),
            MensagemRpc::ConversaPlanoReq { request_uuid, workspace_id, conversa_uuid } => self
                .plano_sync(par_pub, &request_uuid, &workspace_id, &conversa_uuid)
                .unwrap_or_else(|e| MensagemRpc::ConversaPlanoResp {
                    request_uuid,
                    ok: false,
                    plano: Vec::new(),
                    tarefas: Vec::new(),
                    erro: Some(e.texto()),
                }),
            MensagemRpc::SwarmCanaisListarReq { request_uuid, workspace_id } => self
                .swarm_listar_sync(par_pub, &request_uuid, &workspace_id)
                .unwrap_or_else(|e| MensagemRpc::SwarmCanaisListarResp {
                    request_uuid,
                    ok: false,
                    canais: Vec::new(),
                    erro: Some(e.texto()),
                }),
            MensagemRpc::SwarmCanalLerReq { request_uuid, workspace_id, canal_id, apos_seq, limite } => self
                .swarm_ler_sync(par_pub, &request_uuid, &workspace_id, &canal_id, apos_seq, limite)
                .unwrap_or_else(|e| MensagemRpc::SwarmCanalLerResp {
                    request_uuid,
                    ok: false,
                    canal_id,
                    mensagens: Vec::new(),
                    erro: Some(e.texto()),
                }),
            MensagemRpc::SwarmCanalResponderReq { request_uuid, workspace_id, canal_id, texto } => self
                .swarm_responder_sync(par_pub, &request_uuid, &workspace_id, &canal_id, &texto)
                .unwrap_or_else(|e| MensagemRpc::SwarmCanalResponderResp {
                    request_uuid,
                    ok: false,
                    duplicata: false,
                    erro: Some(e.texto()),
                }),
            _ => return None,
        })
    }

    /// Ponto de entrada de `tratar_mensagem_rpc` para os quadros do Companion.
    pub(super) async fn tratar_rpc_companion(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        msg: MensagemRpc,
        tx_out: &mpsc::Sender<Vec<u8>>,
    ) {
        match msg {
            MensagemRpc::SinalAtencaoAssinar { workspace_id, apos_cursor } => {
                self.assinar_atencao(par_pub, workspace_id, apos_cursor, tx_out).await;
                return;
            }
            MensagemRpc::SinalAtencaoAck { workspace_id, cursor } => {
                // o ack só vale com a política em dia (kill-switch/bancada), como qualquer RPC
                if self.politica_companion(par_pub, &workspace_id).is_ok() {
                    self.companion.registrar_ack(&par_pub, &workspace_id, cursor);
                }
                return;
            }
            _ => {}
        }
        // a época do ditado é lida aqui, antes do `spawn_blocking`: o `abort` da tarefa na queda/revogação não para um
        // bloqueante já em curso, e é a época que faz esse `ditado_iniciar` atrasado desistir (`companion_rpc/ditado.rs`)
        let epoca_ditado = matches!(msg, MensagemRpc::DitadoIniciar { .. }).then(|| self.companion.ditado.epoca(&par_pub));
        let g = Arc::clone(self);
        let resp = tokio::task::spawn_blocking(move || match (epoca_ditado, msg) {
            (Some(epoca), MensagemRpc::DitadoIniciar { request_uuid, idioma }) => {
                Some(g.responder_ditado_iniciar_sync(par_pub, request_uuid, idioma, epoca))
            }
            (_, msg) => g.responder_rpc_companion_sync(par_pub, msg),
        })
        .await;
        if let Ok(Some(r)) = resp {
            if let MensagemRpc::CompanionHelloResp { ok, rota, capacidades, workspaces_autorizados, erro, .. } = &r {
                // só metadados da sessão: nunca texto de mensagem, token ou segredo
                if *ok {
                    eprintln!(
                        "atelier: companion autenticado (par {}, rota {}, {} capacidades, {} bancadas)",
                        super::transporte::hex_minusculo(&par_pub[..4]),
                        if rota.is_empty() { "?" } else { rota.as_str() },
                        capacidades.len(),
                        workspaces_autorizados.len(),
                    );
                } else {
                    eprintln!(
                        "atelier: companion hello recusado (par {}): {}",
                        super::transporte::hex_minusculo(&par_pub[..4]),
                        erro.as_deref().unwrap_or("sem motivo"),
                    );
                }
            }
            if let Ok(bytes) = serde_json::to_vec(&r) {
                let _ = tx_out.send(bytes).await;
            }
        }
    }

    // ----- sinal de atenção -----

    /// Varre as bancadas assinadas e publica o que mudou (pergunta/permissão abertas, pedidos de ajuda do Swarm,
    /// e o que foi resolvido desde a última varredura).
    pub(super) fn varrer_atencao_sync(&self) {
        let bloqueado = self
            .cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .preferencias
            .rede
            .controle_remoto_bloqueado;
        if bloqueado {
            return;
        }
        let alvos: Vec<([u8; 32], String)> = self
            .companion
            .assinantes_atencao
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let mut vigentes: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut escopo: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut visiveis_assinantes: Vec<(String, WorkspacesVisiveis)> = Vec::new();
        let mut nomes_escopos: HashMap<String, Option<String>> = HashMap::new();
        let mut vistos = std::collections::HashSet::new();
        for (par_pub, bid) in alvos {
            // N2: valida o assinante ANTES de marcar `vistos`, para que um assinante revogado não
            // bloqueie outro assinante legítimo na mesma bancada.
            let Ok(ctx) = self.ctx_companion(par_pub, &bid) else { continue };
            escopo.insert(bid.clone());
            let nomeados = self.workspaces_visiveis_nomeados(&ctx.workspaces_autorizados);
            let nome_escopo = nomeados.iter().find(|(id, _, _)| *id == bid).map(|(_, _, n)| n.clone());
            nomes_escopos.insert(bid.clone(), nome_escopo.clone());
            visiveis_assinantes.push((
                bid.clone(),
                nomeados.into_iter().map(|(id, caminho, _)| (id, caminho)).collect(),
            ));
            if !vistos.insert(bid.clone()) {
                continue;
            }
            let Ok(conn) = Self::abrir_banco_leitura(&ctx) else { continue };
            // só conversa ligada neste PC gera sinal: a desligada (fora de `VIVAS`) nunca pede atenção
            let vivas = crate::conversa::estado_vivas_do_workspace(&ctx.caminho);
            let conversas =
                ler_conversas_para_listar(&conn, &ctx.dev.device_id, ctx.companion_permitido, Some(&vivas));
            for c in conversas {
                let viva = crate::conversa::na_memoria(&ctx.caminho, c.id);
                if c.pendencias == 0 && !viva {
                    continue;
                }
                let pends = match crate::conversa::com_eventos_se_viva(&ctx.caminho, c.id, |_, eventos| {
                    pendencias_de_conversa(eventos, true, &c.uuid)
                }) {
                    Some(p) => p,
                    None => {
                        let Ok((_, eventos)) = crate::conversa::resumo_para_rpc(&ctx.caminho, c.id) else {
                            continue;
                        };
                        pendencias_de_conversa(&eventos, viva, &c.uuid)
                    }
                };
                for (tipo, idx, titulo, payload) in pends {
                    let eid = evento_id_pendencia(tipo, &bid, &c.uuid, idx);
                    vigentes.insert(eid.clone());
                    self.companion.publicar_sinal_com_contexto(
                        &bid,
                        tipo,
                        &c.uuid,
                        &titulo,
                        &eid,
                        false,
                        Some(payload),
                        ContextoSinal {
                            mesa_chave: Some(mesas::chave_da_mesa(c.item_id)),
                            aba_id: Some(format!("conversa:{}", c.uuid)),
                            agente: c.agente.clone(),
                            escopo_nome: nomes_escopos.get(&bid).cloned().flatten(),
                        },
                    );
                }
            }
        }
        // M5: pedidos de ajuda do Swarm — descarta qualquer ajuda com `bancada_id` vazio e exige que
        // o canal seja visível para pelo menos um assinante daquela bancada (na entrega, cada assinante
        // ainda filtra pelo seu próprio conjunto `bancadas_visiveis` em `pode_entregar_sinal_para`).
        if !visiveis_assinantes.is_empty() {
            let acesso = self.sync_chat.lock().unwrap_or_else(|e| e.into_inner()).acesso();
            let ajudas = acesso.com(|c| {
                let mut st = c.prepare(&format!(
                    "SELECT m.uuid, m.canal, m.texto, a.bancada_id FROM mensagens m JOIN agentes a ON a.id = m.autor WHERE {} AND m.apagado_em IS NULL",
                    crate::conversa::chat::banco::AJUDA_ABERTA
                ))?;
                let l: Vec<(String, i64, String, String)> = st
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                    .filter_map(Result::ok)
                    .collect();
                let mut saida = Vec::new();
                for (muuid, canal, texto, bid) in l {
                    if muuid.is_empty() || bid.is_empty() || !escopo.contains(&bid) {
                        continue;
                    }
                    let algum_assinante_ve = visiveis_assinantes.iter().any(|(sub_bid, vis)| {
                        sub_bid == &bid && canal_visivel(c, canal, vis).unwrap_or(false)
                    });
                    if !algum_assinante_ve {
                        continue;
                    }
                    let cuuid: String = c.query_row("SELECT uuid FROM canais WHERE id = ?1", [canal], |r| r.get(0))?;
                    if cuuid.is_empty() {
                        continue;
                    }
                    saida.push((muuid, cuuid, texto, bid));
                }
                Ok(saida)
            });
            for (muuid, cuuid, texto, bid) in ajudas.unwrap_or_default() {
                let eid = format!("ajuda:{muuid}");
                vigentes.insert(eid.clone());
                let titulo: String = texto.chars().take(120).collect();
                self.companion.publicar_sinal_com_contexto(
                    &bid,
                    "ajuda",
                    &cuuid,
                    &titulo,
                    &eid,
                    false,
                    Some(json!({ "canal_id": cuuid, "mensagem_uuid": muuid })),
                    ContextoSinal {
                        escopo_nome: nomes_escopos.get(&bid).cloned().flatten(),
                        ..ContextoSinal::default()
                    },
                );
            }
        }
        for ant in self.companion.abertos_fora_de(&escopo, &vigentes) {
            self.companion.publicar_sinal_com_contexto(
                &ant.workspace_id,
                &ant.pendencia_tipo,
                &ant.destino,
                &ant.titulo,
                &ant.evento_id,
                true,
                ant.payload.clone(),
                ant.contexto.clone(),
            );
        }
    }

    /// Revalida autorização/kill-switch (M6) e isola pedidos de ajuda pelo conjunto `bancadas_visiveis`
    /// do assinante `(par_pub, bid_assinado)` (M5). `Err` indica revogação ou bloqueio → encerrar assinatura.
    fn pode_entregar_sinal_para(
        &self,
        par_pub: [u8; 32],
        bid_assinado: &str,
        item: &SinalAtencaoItem,
    ) -> Result<bool, ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, bid_assinado)?;
        if !(item.workspace_id == bid_assinado || item.workspace_id.is_empty()) {
            return Ok(false);
        }
        if item.pendencia_tipo == "ajuda" {
            if item.workspace_id.is_empty() {
                return Ok(false);
            }
            let visiveis = self.workspaces_visiveis(&ctx.workspaces_autorizados);
            let acesso = self.sync_chat.lock().unwrap_or_else(|e| e.into_inner()).acesso();
            let visivel = acesso
                .com(|c| {
                    let Some(cid) = canal_por_uuid(c, &item.destino)? else {
                        return Ok(false);
                    };
                    canal_visivel(c, cid, &visiveis)
                })
                .unwrap_or(false);
            if !visivel {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn garantir_poller_atencao(self: &Arc<Self>) {
        if self.companion.marcar_poller(true) {
            return;
        }
        let fraco = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(intervalo_poller()).await;
                let Some(g) = fraco.upgrade() else { break };
                if g.companion.assinantes_atencao_ativos() == 0 {
                    g.companion.marcar_poller(false);
                    // um assinante pode ter chegado entre a conferência e o `false`
                    if g.companion.assinantes_atencao_ativos() > 0 && !g.companion.marcar_poller(true) {
                        continue;
                    }
                    break;
                }
                let g2 = Arc::clone(&g);
                let _ = tokio::task::spawn_blocking(move || g2.varrer_atencao_sync()).await;
            }
        });
    }

    async fn assinar_atencao(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        workspace_id: String,
        apos_cursor: i64,
        tx_out: &mpsc::Sender<Vec<u8>>,
    ) {
        let g = Arc::clone(self);
        let bid = workspace_id.clone();
        let prep = tokio::task::spawn_blocking(move || -> Result<i64, ErroCompanion> {
            g.ctx_companion(par_pub, &bid)?;
            Ok(apos_cursor.max(g.companion.ultimo_ack(&par_pub, &bid)))
        })
        .await;
        let apos = match prep {
            Ok(Ok(a)) => a,
            Ok(Err(e)) => {
                if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                    mensagem: e.texto(),
                }) {
                    let _ = tx_out.send(b).await;
                }
                return;
            }
            Err(_) => return,
        };
        // assina o ao vivo ANTES do snapshot: nada se perde entre os dois (o cursor deduplica)
        let mut rx = self.companion.atencao_tx.subscribe();
        let sub_id = self.companion.prox_assinante.fetch_add(1, Ordering::Relaxed);
        let chave = (par_pub, workspace_id.clone());
        let tx_stream = tx_out.clone();
        let fraco = Arc::downgrade(self);
        let bid_task = workspace_id.clone();
        let (pronto_tx, pronto_rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            // Aguarda registro em `assinantes_atencao` + rechecagem de kill-switch (M6).
            if pronto_rx.await.is_err() {
                return;
            }
            let mut ultimo = apos;
            let enviar = |item: &SinalAtencaoItem| {
                serde_json::to_vec(&MensagemRpc::SinalAtencao {
                    cursor: item.cursor,
                    evento_id: item.evento_id.clone(),
                    workspace_id: item.workspace_id.clone(),
                    pendencia_tipo: item.pendencia_tipo.clone(),
                    destino: item.destino.clone(),
                    titulo: item.titulo.clone(),
                    resolvido: item.resolvido,
                    payload: item.payload.clone(),
                    mesa_chave: item.contexto.mesa_chave.clone(),
                    aba_id: item.contexto.aba_id.clone(),
                    agente: item.contexto.agente.clone(),
                    escopo_nome: item.contexto.escopo_nome.clone(),
                })
                .ok()
            };
            let mut vivo = true;
            // snapshot/replay
            let Some(g) = fraco.upgrade() else { return };
            // Revalida política antes do snapshot (erro transitório não derruba a assinatura)
            let g_chk = Arc::clone(&g);
            let bid_chk = bid_task.clone();
            match tokio::task::spawn_blocking(move || g_chk.ctx_companion(par_pub, &bid_chk)).await {
                Ok(Ok(_)) => {}
                Ok(Err(ref e)) if e.eh_transitorio() => {}
                Ok(Err(_)) | Err(_) => {
                    let mut m = g
                        .companion
                        .assinantes_atencao
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if m.get(&(par_pub, bid_task.clone())).is_some_and(|(id, _)| *id == sub_id) {
                        m.remove(&(par_pub, bid_task));
                    }
                    return;
                }
            }
            // varredura imediata para o snapshot refletir o que está aberto agora
            let g_v = Arc::clone(&g);
            let _ = tokio::task::spawn_blocking(move || g_v.varrer_atencao_sync()).await;
            for item in g.companion.sinais_desde(&bid_task, ultimo) {
                let g_f = Arc::clone(&g);
                let bid_f = bid_task.clone();
                let item_f = item.clone();
                match tokio::task::spawn_blocking(move || {
                    g_f.pode_entregar_sinal_para(par_pub, &bid_f, &item_f)
                })
                .await
                {
                    Ok(Ok(true)) => {
                        if let Some(b) = enviar(&item) {
                            if tx_stream.send(b).await.is_err() {
                                vivo = false;
                                break;
                            }
                            ultimo = ultimo.max(item.cursor);
                        }
                    }
                    Ok(Ok(false)) => continue,
                    Ok(Err(ref e)) if e.eh_transitorio() => continue,
                    Ok(Err(_)) | Err(_) => {
                        vivo = false;
                        break;
                    }
                }
            }
            drop(g);
            while vivo {
                match rx.recv().await {
                    Ok(item) => {
                        if item.cursor <= ultimo
                            || !(item.workspace_id == bid_task || item.workspace_id.is_empty())
                        {
                            continue;
                        }
                        let Some(g) = fraco.upgrade() else { break };
                        let bid_f = bid_task.clone();
                        let item_f = item.clone();
                        match tokio::task::spawn_blocking(move || {
                            g.pode_entregar_sinal_para(par_pub, &bid_f, &item_f)
                        })
                        .await
                        {
                            Ok(Ok(true)) => {
                                if let Some(b) = enviar(&item) {
                                    if tx_stream.send(b).await.is_err() {
                                        break;
                                    }
                                    ultimo = item.cursor;
                                }
                            }
                            Ok(Ok(false)) => continue,
                            Ok(Err(ref e)) if e.eh_transitorio() => continue,
                            Ok(Err(_)) | Err(_) => break,
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let Some(g) = fraco.upgrade() else { break };
                        for item in g.companion.sinais_desde(&bid_task, ultimo) {
                            let g_f = Arc::clone(&g);
                            let bid_f = bid_task.clone();
                            let item_f = item.clone();
                            match tokio::task::spawn_blocking(move || {
                                g_f.pode_entregar_sinal_para(par_pub, &bid_f, &item_f)
                            })
                            .await
                            {
                                Ok(Ok(true)) => {
                                    if let Some(b) = enviar(&item) {
                                        if tx_stream.send(b).await.is_err() {
                                            vivo = false;
                                            break;
                                        }
                                        ultimo = ultimo.max(item.cursor);
                                    }
                                }
                                Ok(Ok(false)) => continue,
                                Ok(Err(ref e)) if e.eh_transitorio() => continue,
                                Ok(Err(_)) | Err(_) => {
                                    vivo = false;
                                    break;
                                }
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            if let Some(g) = fraco.upgrade() {
                let mut m = g
                    .companion
                    .assinantes_atencao
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if m.get(&(par_pub, bid_task.clone())).is_some_and(|(id, _)| *id == sub_id) {
                    m.remove(&(par_pub, bid_task));
                }
            }
        });
        let antiga = self
            .companion
            .assinantes_atencao
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(chave.clone(), (sub_id, task.abort_handle()));
        if let Some((_, h)) = antiga {
            h.abort();
        }
        // M6: re-checa kill-switch e política imediatamente APÓS inserir no mapa de sessões, fechando
        // a janela de corrida com `encerrar_sessoes_companion`.
        let g_re = Arc::clone(self);
        let bid_re = workspace_id.clone();
        let recheck = tokio::task::spawn_blocking(move || g_re.ctx_companion(par_pub, &bid_re))
            .await;
        match recheck {
            Ok(Ok(_)) => {
                let _ = pronto_tx.send(());
                self.garantir_poller_atencao();
            }
            Ok(Err(e)) => {
                {
                    let mut m = self
                        .companion
                        .assinantes_atencao
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if m.get(&chave).is_some_and(|(id, _)| *id == sub_id) {
                        m.remove(&chave);
                    }
                }
                task.abort();
                if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                    mensagem: e.texto(),
                }) {
                    let _ = tx_out.send(b).await;
                }
            }
            Err(_) => {
                {
                    let mut m = self
                        .companion
                        .assinantes_atencao
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if m.get(&chave).is_some_and(|(id, _)| *id == sub_id) {
                        m.remove(&chave);
                    }
                }
                task.abort();
            }
        }
    }

    /// Kill-switch ligado: derruba na hora as assinaturas de streaming (`conversa_assinar`/`sinal_atencao_assinar`)
    /// e as transferências de arquivo e envios de anexo (`conversa_upload_*`) em andamento das sessões `Companion`.
    pub(super) fn encerrar_sessoes_companion(&self) {
        for pk in self.pares_companion_conectados() {
            self.cancelar_assinaturas_rpc_do_par(&pk);
        }
        self.companion.cancelar_assinantes_atencao(None);
        self.companion.cancelar_todas_transferencias();
        self.companion.descartar_todos_uploads();
        self.companion.ditado.descartar_todas();
    }
}

/// O canal do chat (`id` interno) é visível ao Companion? Nunca `privado_local` e nunca com membro de bancada que ele
/// não enxerga (não autorizada, oculta ou privada).
fn canal_visivel(c: &Connection, canal: i64, visiveis: &WorkspacesVisiveis) -> crate::db::Res<bool> {
    if crate::conversa::chat::canal_privado_local_para_rpc(c, canal)? {
        return Ok(false);
    }
    let membros = crate::conversa::chat::banco::membros_historicos(c, canal)?;
    for a in membros {
        let bid: String = c
            .query_row("SELECT bancada_id FROM agentes WHERE id = ?1", [a.id], |r| r.get(0))
            .unwrap_or_default();
        let ok = (!bid.is_empty() && visiveis.iter().any(|(id, _)| *id == bid))
            || visiveis.iter().any(|(_, cam)| crate::workspace::mesmo_caminho(cam, &a.workspace));
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

fn canal_por_uuid(c: &Connection, uuid: &str) -> crate::db::Res<Option<i64>> {
    if uuid.trim().is_empty() {
        return Ok(None);
    }
    Ok(c.query_row("SELECT id FROM canais WHERE uuid = ?1 AND apagado_em IS NULL", [uuid], |r| r.get(0))
        .optional()?)
}


#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn spki_p256_estrito() {
        let mut spki = PREFIXO_SPKI_P256.to_vec();
        let mut ponto = vec![0x04u8];
        ponto.extend_from_slice(&[7u8; 64]);
        spki.extend_from_slice(&ponto);
        assert_eq!(extrair_ponto_p256(&spki).unwrap().to_vec(), ponto);
        assert_eq!(extrair_ponto_p256(&ponto).unwrap().to_vec(), ponto);
        // OID diferente (P-384 secp384r1 → 0x22 no lugar de 0x07) é recusado
        let mut ruim = spki.clone();
        ruim[22] = 0x22;
        assert!(extrair_ponto_p256(&ruim).is_err());
        // tamanho errado e ponto comprimido
        assert!(extrair_ponto_p256(&spki[..90]).is_err());
        let mut comp = ponto.clone();
        comp[0] = 0x02;
        assert!(extrair_ponto_p256(&comp).is_err());
    }

    #[test]
    fn caminhos_da_pasta_trabalho() {
        assert!(normalizar_caminho_pasta_trabalho("").unwrap().is_empty());
        assert_eq!(normalizar_caminho_pasta_trabalho("a/b.txt").unwrap(), vec!["a", "b.txt"]);
        for ruim in [
            "..", "../x", "a/../b", "/etc/passwd", "a\\b", "C:/x", "a:b", "x\0y", "a//b", "a/",
            ".git/config", "node_modules/x", "Target/debug", ".atelier-versoes/x", "COFRE.DB",
            "cofre.db-wal", "a/.atelier-quarentena", "arq.", "arq ",
            "COFRE~1.DB", "ATELIE~1/x", "GIT~1", "sub/NODE_M~1/a.js",
        ] {
            assert!(normalizar_caminho_pasta_trabalho(ruim).is_err(), "deveria recusar {ruim:?}");
        }
    }

    #[test]
    fn n3_pins_p256_corrompido_falha_fechado_e_erro_escrita_propaga() {
        let dir = std::env::temp_dir().join(format!("atelier-n3-pins-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let est = EstadoCompanion::novo(&dir);
        let pk = [3u8; 32];
        // Sem arquivo ainda: Ok(None)
        assert_eq!(est.chave_p256_pinada(&pk).unwrap(), None);

        // Arquivo corrompido: falha fechado (Err, nunca Ok(None) reabrindo TOFU!)
        let arq = dir.join("companion_p256.json");
        std::fs::write(&arq, b"{corrompido").unwrap();
        assert!(est.chave_p256_pinada(&pk).is_err(), "JSON corrompido deve falhar fechado");
        let mut ponto = [0x04u8; 65];
        ponto[1..].fill(9);
        assert!(est.fixar_chave_p256(&pk, &ponto).is_err(), "não pode sobrescrever arquivo corrompido");

        // Remove arquivo corrompido → gravação normal funciona
        std::fs::remove_file(&arq).unwrap();
        assert_eq!(est.fixar_chave_p256(&pk, &ponto).unwrap(), true);
        assert_eq!(est.fixar_chave_p256(&pk, &ponto).unwrap(), false);
        assert_eq!(est.chave_p256_pinada(&pk).unwrap().as_deref(), Some(&ponto[..]));

        // Falha de gravação (pasta pai é na verdade um arquivo regular) propaga erro, nunca mente true
        let nao_dir = dir.join("arquivo_comum");
        std::fs::write(&nao_dir, b"x").unwrap();
        let est_ruim = EstadoCompanion::novo(&nao_dir);
        assert!(est_ruim.fixar_chave_p256(&pk, &ponto).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn n4_dedupe_atomico_por_dispositivo_e_request_uuid() {
        let est = EstadoCompanion::novo(&std::env::temp_dir());
        let d1 = [1u8; 32];
        let d2 = [2u8; 32];
        assert_eq!(est.reservar_request_swarm(d1, "req-1"), ReservaSwarmResponder::Reservado);
        // Mesmo dispositivo concorrente vê EmAndamento (nunca executa duas vezes)
        assert_eq!(est.reservar_request_swarm(d1, "req-1"), ReservaSwarmResponder::EmAndamento);
        // Outro dispositivo com mesmo request_uuid NÃO colide!
        assert_eq!(est.reservar_request_swarm(d2, "req-1"), ReservaSwarmResponder::Reservado);
        // Concluir com sucesso -> duplicata
        est.concluir_request_swarm(d1, "req-1", true);
        assert_eq!(est.reservar_request_swarm(d1, "req-1"), ReservaSwarmResponder::DuplicataConcluida);
        // Falha libera a reserva para retry
        est.concluir_request_swarm(d2, "req-1", false);
        assert_eq!(est.reservar_request_swarm(d2, "req-1"), ReservaSwarmResponder::Reservado);
    }

    #[test]
    fn n5_teto_entradas_por_dispositivo_nao_expulsa_outro_dispositivo() {
        let est = EstadoCompanion::novo(&std::env::temp_dir());
        let s_bom = SessaoPastaTrabalho {
            device_pub: [10u8; 32],
            workspace_id: "b1".into(),
            conversa_uuid: "c1".into(),
            geracao: 1,
        };
        let s_barulhento = SessaoPastaTrabalho {
            device_pub: [20u8; 32],
            workspace_id: "b1".into(),
            conversa_uuid: "c1".into(),
            geracao: 1,
        };
        let id_bom = est.criar_entrada(&s_bom, &["nota.txt".into()], false);
        for i in 0..(MAX_ENTRADAS_OPACAS_POR_DISPOSITIVO + 200) {
            let _ = est.criar_entrada(&s_barulhento, &[format!("f{i}.txt")], false);
        }
        assert!(
            est.resolver_entrada(&id_bom, &s_bom).is_ok(),
            "dispositivo barulhento jamais pode expulsar entradas de outro dispositivo"
        );
    }

    #[test]
    fn n2_sinal_rede_nao_vaza_detalhes_de_outros_dispositivos() {
        let est = EstadoCompanion::novo(&std::env::temp_dir());
        est.registrar_sinal_rede(&json!({
            "acao": "rede",
            "evento": "sinal_atencao",
            "device_id": "pc-secreto-123",
            "motivo": "fork detectado no dispositivo pc-secreto-123 da bancada confidencial",
        }));
        let sinais = est.sinais_desde("b1", 0);
        assert_eq!(sinais.len(), 1);
        assert!(!sinais[0].titulo.contains("pc-secreto-123"));
        assert!(!sinais[0].titulo.contains("confidencial"));
        assert_eq!(sinais[0].titulo, "Atenção na rede do Atelier");
    }

    #[test]
    fn bytes_canonicos_v2_batem_com_o_layout_do_kotlin() {
        let b = bytes_para_assinar_permissao_v2("r1", "c1", 5, "once", "AB", 9);
        let mut esperado = b"atelier-permissao-v2\0".to_vec();
        esperado.extend_from_slice(&[0, 0, 0, 2]);
        esperado.extend_from_slice(b"r1");
        esperado.extend_from_slice(&[0, 0, 0, 2]);
        esperado.extend_from_slice(b"c1");
        esperado.extend_from_slice(&5i64.to_be_bytes());
        esperado.extend_from_slice(&[0, 0, 0, 4]);
        esperado.extend_from_slice(b"once");
        esperado.extend_from_slice(&[0, 0, 0, 2]);
        esperado.extend_from_slice(b"ab");
        esperado.extend_from_slice(&9i64.to_be_bytes());
        assert_eq!(b, esperado);
    }

    #[test]
    fn fila_de_atencao_tem_cursor_monotonico_e_dedupe() {
        let est = EstadoCompanion::novo(&std::env::temp_dir());
        let a = est.publicar_sinal("b", "pergunta", "conv", "t", "e1", false, None).unwrap();
        assert_eq!(a.cursor, 1);
        assert!(est.publicar_sinal("b", "pergunta", "conv", "t", "e1", false, None).is_none());
        let r = est.publicar_sinal("b", "pergunta", "conv", "t", "e1", true, None).unwrap();
        assert_eq!(r.cursor, 2);
        assert!(r.resolvido);
        assert_eq!(est.sinais_desde("b", 1).len(), 1);
        assert_eq!(est.sinais_desde("b", 0).len(), 2);
        let pk = [1u8; 32];
        assert_eq!(est.registrar_ack(&pk, "b", 2), 2);
        assert_eq!(est.registrar_ack(&pk, "b", 1), 2, "cursor de ack nunca recua");
        assert_eq!(est.registrar_ack(&pk, "b", 99), 2, "ack acima do teto é limitado");
    }

    // ----- histórico enxuto -----

    fn usuario(t: &str) -> Value {
        json!({ "tipo": "usuario", "texto": t })
    }
    fn texto(t: &str) -> Value {
        json!({ "tipo": "texto", "texto": t })
    }
    fn ferramenta_pesada(id: &str, kb: usize) -> Value {
        json!({ "tipo": "ferramenta", "id": id, "titulo": "Edit", "kind": "edit", "nome": "Edit", "status": "completed",
                "locais": ["a.rs"], "agente": "claude", "saida": "x".repeat(kb * 1024),
                "diffs": [{ "caminho": "a.rs", "antes": "y".repeat(kb * 512), "depois": "z".repeat(kb * 512) }] })
    }

    /// Bytes do frame de transporte (JSON do quadro + 1 byte de tag) de um `conversa_streaming` com este evento.
    fn tamanho_frame_streaming(evento: Value) -> usize {
        let quadro = MensagemRpc::ConversaStreaming {
            workspace_id: "ws-123".to_string(),
            conversa_uuid: "11111111-2222-3333-4444-555555555555".to_string(),
            mandatario_geracao: 7,
            evento,
        };
        serde_json::to_vec(&quadro).unwrap().len() + 1
    }

    fn foto_com_eventos(eventos: Vec<Value>) -> Value {
        let mut foto = json!({
            "op": "tudo",
            "eventos": eventos,
            "meta": { "agente": "claude" },
            "conversa": { "agente": "claude", "mandatario_geracao": 7 },
            "fila": [],
        });
        enxugar_foto_para_companion(&mut foto);
        foto
    }

    #[test]
    fn quadro_tudo_com_anexo_base64_de_3_2_mb_cabe_no_teto_sem_base64_inline() {
        use super::super::transporte::LIMITE_FRAME_PADRAO;
        let b64 = "A".repeat(3_200_000);
        let ev = json!({ "tipo": "usuario", "texto": "olha isso", "anexos": [
            { "nome": "foto.png", "tipo": "imagem", "caminho": "anexos/foto.png", "tamanho": 2_400_000, "mime": "image/png", "base64": b64 }
        ] });
        let c = compactar_evento_companion(0, &ev).unwrap();
        let a = &c["anexos"][0];
        assert!(a.get("base64").is_none(), "o base64 inline nunca vai ao Companion");
        assert_eq!(a["nome"], json!("foto.png"));
        assert_eq!(a["tipo"], json!("imagem"));
        assert_eq!(a["caminho"], json!("anexos/foto.png"));

        let foto = foto_com_eventos(vec![ev]);
        let tam = tamanho_frame_streaming(foto.clone());
        assert!(tam <= TETO_QUADRO_STREAMING_COMPANION, "{tam}");
        assert!(tam < LIMITE_FRAME_PADRAO, "{tam}");
        assert!(!foto.to_string().contains("\"base64\""));
        assert_eq!(foto["eventos"][0]["anexos"][0]["caminho"], json!("anexos/foto.png"));
        assert_eq!(foto["eventos"][0]["seq"], json!(0));
    }

    #[test]
    fn quadro_tudo_com_texto_gigante_de_5_mb_cabe_no_teto_e_preserva_seq_e_tipo() {
        use super::super::transporte::LIMITE_FRAME_PADRAO;
        // acentos: o corte precisa respeitar a fronteira UTF-8
        let enorme = "ação ".repeat(1_100_000);
        assert!(enorme.len() > 5_000_000);
        let foto = foto_com_eventos(vec![texto(&enorme)]);
        let tam = tamanho_frame_streaming(foto.clone());
        assert!(tam <= TETO_QUADRO_STREAMING_COMPANION, "{tam}");
        assert!(tam < LIMITE_FRAME_PADRAO, "{tam}");
        let e = &foto["eventos"][0];
        assert_eq!(e["tipo"], json!("texto"));
        assert_eq!(e["seq"], json!(0));
        assert!(e["texto"].as_str().unwrap().ends_with("[cortado]"));
        // delta incremental (`op: "ev"`) tem o mesmo teto
        let c = compactar_evento_companion(3, &texto(&enorme)).unwrap();
        let delta = json!({ "op": "ev", "i": 3, "ev": c });
        assert!(tamanho_frame_streaming(delta) < LIMITE_FRAME_PADRAO);
    }

    #[test]
    fn quadro_tudo_com_perguntas_abertas_e_eventos_grandes_segue_abaixo_do_limite() {
        use super::super::transporte::LIMITE_FRAME_PADRAO;
        let mut eventos: Vec<Value> = Vec::new();
        // perguntas abertas antigas, cada uma com spec pesado
        for i in 0..6 {
            eventos.push(json!({ "tipo": "pergunta", "titulo": format!("p{i}"), "spec": { "texto": "q".repeat(400_000) },
                                 "resposta": null }));
        }
        // histórico recente: textos enormes (cada um estoura boa parte do orçamento da página)
        for i in 0..20 {
            eventos.push(usuario(&format!("pergunta {i}")));
            eventos.push(texto(&"r".repeat(900_000)));
        }
        let foto = foto_com_eventos(eventos);
        let tam = tamanho_frame_streaming(foto.clone());
        assert!(tam <= TETO_QUADRO_STREAMING_COMPANION, "{tam}");
        assert!(tam < LIMITE_FRAME_PADRAO, "{tam}");
        let pagina = foto["eventos"].as_array().unwrap();
        assert!(pagina.iter().any(|e| e["tipo"] == "pergunta"), "as perguntas abertas ficam");
        let ultimo = pagina.last().unwrap();
        assert_eq!(ultimo["seq"], json!(6 + 39), "o evento mais recente fica");
        let seqs: Vec<i64> = pagina.iter().map(|e| e["seq"].as_i64().unwrap()).collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
        assert_eq!(foto["tem_mais"], json!(true));
    }

    #[test]
    fn limitar_evento_tira_antigos_da_pagina_e_reajusta_primeiro_seq() {
        let mut foto = json!({
            "op": "tudo", "tem_mais": false, "primeiro_seq": 10,
            "eventos": [
                { "tipo": "pergunta", "seq": 2, "resposta": null },
                { "tipo": "texto", "seq": 10, "texto": "a".repeat(2_000) },
                { "tipo": "texto", "seq": 11, "texto": "b".repeat(2_000) },
                { "tipo": "texto", "seq": 12, "texto": "c".repeat(2_000) },
            ],
        });
        assert!(limitar_evento_streaming_companion(&mut foto, 2_800));
        let seqs: Vec<i64> = foto["eventos"].as_array().unwrap().iter().map(|e| e["seq"].as_i64().unwrap()).collect();
        assert_eq!(seqs, vec![2, 12], "fica a pergunta aberta e o mais novo");
        assert_eq!(foto["primeiro_seq"], json!(12));
        assert_eq!(foto["tem_mais"], json!(true));
        assert!(foto.to_string().len() <= 2_800);
        // dentro do orçamento: não mexe
        let mut pequeno = json!({ "op": "tudo", "eventos": [] });
        assert!(!limitar_evento_streaming_companion(&mut pequeno, 1_000));
    }

    #[test]
    fn compactar_tira_bastidor_e_enxuga_ferramenta() {
        for t in ["pensamento", "retorno", "chamado"] {
            assert!(compactar_evento_companion(0, &json!({ "tipo": t, "texto": "x" })).is_none(), "{t}");
        }
        assert!(compactar_evento_companion(0, &json!({ "tipo": "ferramenta", "oculta": true })).is_none());
        assert!(compactar_evento_companion(0, &json!({ "tipo": "ferramenta", "pai": "tarefa-1" })).is_none());
        assert!(compactar_evento_companion(0, &json!({ "tipo": "ferramenta", "pai": null })).is_some());

        let c = compactar_evento_companion(7, &ferramenta_pesada("t1", 64)).unwrap();
        assert_eq!(c["seq"], json!(7));
        assert_eq!(c["id"], json!("t1"));
        assert_eq!(c["locais"], json!(["a.rs"]));
        assert_eq!(c["diffs"], json!([{ "caminho": "a.rs" }]));
        for k in ["saida", "agente"] {
            assert!(c.get(k).is_none(), "{k} deveria sair: {c}");
        }
        assert!(c.to_string().len() < 400);
        // sem `locais` na origem, não inventa
        let sem = compactar_evento_companion(1, &json!({ "tipo": "ferramenta", "id": "t", "status": "pending" })).unwrap();
        assert!(sem.get("locais").is_none());
        assert_eq!(sem["diffs"], json!([]));
    }

    #[test]
    fn compactar_e_visibilidade_tratam_assunto_e_sugestao_assunto() {
        let ativo = json!({
            "tipo": "assunto",
            "nome": "Migração P2P",
            "hora": "2026-12-25T15:00:00Z",
            "desfeito": false
        });
        let desfeito = json!({
            "tipo": "assunto",
            "nome": "Antigo",
            "hora": "2026-12-25T15:01:00Z",
            "desfeito": true
        });
        let sugestao = json!({
            "tipo": "sugestao_assunto",
            "agente": "claude",
            "nome": "Outro tema",
            "motivo": "Mudança de assunto",
            "estado": "aberta",
            "hora": "2026-12-25T15:02:00Z"
        });

        let c_ativo = compactar_evento_companion(10, &ativo).expect("assunto ativo deve passar");
        assert_eq!(c_ativo["seq"], json!(10));
        assert!(evento_visivel_companion(&c_ativo), "assunto ativo deve ser visível");

        let c_desfeito = compactar_evento_companion(11, &desfeito).expect("assunto desfeito mantém seq");
        assert!(!evento_visivel_companion(&c_desfeito), "assunto desfeito não conta como visível");

        assert!(
            compactar_evento_companion(12, &sugestao).is_none(),
            "sugestao_assunto deve ser descartada para o Companion"
        );
        assert!(
            !evento_visivel_companion(&sugestao),
            "sugestao_assunto não conta como visível"
        );

        // Valida paginação: assunto ativo conta na cota de visíveis; sugestao_assunto é omitida
        let eventos = vec![usuario("oi"), ativo, sugestao, texto("olá")];
        let (pagina, tem_mais, primeiro) = fatiar_pagina_companion(&eventos, None, 2, 1_500_000);
        assert_eq!(seqs(&pagina), vec![1, 3], "apenas assunto ativo (1) e texto (3) entram na cota de 2 visíveis");
        assert_eq!(primeiro, Some(1));
        assert!(tem_mais);
    }

    #[test]
    fn compactar_mantem_mensagens_e_omite_campo_auxiliar_gigante() {
        let mut ev = json!({ "tipo": "permissao", "titulo": "Rodar?", "comando": "ls", "nivel": "alto", "hora": "h",
                             "resposta": null, "opcoes": [{ "id": "a" }] });
        ev["lixo_b64"] = json!("A".repeat(200 * 1024));
        let c = compactar_evento_companion(3, &ev).unwrap();
        assert_eq!(c["seq"], json!(3));
        for k in ["titulo", "comando", "nivel", "opcoes", "hora"] {
            assert_eq!(c[k], ev[k], "{k}");
        }
        assert!(c.get("lixo_b64").is_none());
        // `texto` nunca some por tamanho (é a mensagem)
        let grande = "t".repeat(300 * 1024);
        let c = compactar_evento_companion(0, &texto(&grande)).unwrap();
        assert_eq!(c["texto"].as_str().unwrap().len(), grande.len());
    }

    fn seqs(pagina: &[Value]) -> Vec<i64> {
        pagina.iter().map(|e| e["seq"].as_i64().unwrap()).collect()
    }

    /// 0 usuario, 1 pensamento, 2 ferramenta, 3 texto, 4 usuario, 5 ferramenta, 6 retorno, 7 texto
    fn conversa_curta() -> Vec<Value> {
        vec![
            usuario("a"),
            json!({ "tipo": "pensamento", "texto": "hm" }),
            ferramenta_pesada("t0", 4),
            texto("b"),
            usuario("c"),
            ferramenta_pesada("t1", 4),
            json!({ "tipo": "retorno", "texto": "r" }),
            texto("d"),
        ]
    }

    #[test]
    fn fatiar_ultima_pagina_guarda_o_seq_real_e_diz_se_tem_mais() {
        let ev = conversa_curta();
        let (p, mais, primeiro) = fatiar_pagina_companion(&ev, None, 2, 1_500_000);
        // 2 visíveis (texto d, ferramenta t1 junto, usuario c): a ferramenta 5 vem sem gastar cota
        assert_eq!(seqs(&p), vec![4, 5, 7]);
        assert_eq!(primeiro, Some(4));
        assert!(mais, "ainda há texto b e usuario a antes");

        let (p, mais, primeiro) = fatiar_pagina_companion(&ev, None, 50, 1_500_000);
        assert_eq!(seqs(&p), vec![0, 2, 3, 4, 5, 7], "pensamento e retorno ficam de fora");
        assert_eq!(primeiro, Some(0));
        assert!(!mais);
    }

    #[test]
    fn fatiar_pagina_anterior_continua_do_cursor_sem_buraco() {
        let ev = conversa_curta();
        let (p1, _, c1) = fatiar_pagina_companion(&ev, None, 2, 1_500_000);
        let (p2, mais2, c2) = fatiar_pagina_companion(&ev, c1, 2, 1_500_000);
        assert_eq!(seqs(&p2), vec![0, 2, 3]);
        assert_eq!(c2, Some(0));
        assert!(!mais2);
        let mut todos = seqs(&p2);
        todos.extend(seqs(&p1));
        assert_eq!(todos, vec![0, 2, 3, 4, 5, 7]);
        // antes_de além do fim ou negativo não quebra
        assert_eq!(seqs(&fatiar_pagina_companion(&ev, Some(999), 1, 1_500_000).0), vec![5, 7], "a ferramenta 5 vai com o texto 7");
        let (vazia, mais, primeiro) = fatiar_pagina_companion(&ev, Some(-5), 3, 1_500_000);
        assert!(vazia.is_empty() && !mais && primeiro.is_none());
        let (vazia, mais, primeiro) = fatiar_pagina_companion(&[], None, 3, 1_500_000);
        assert!(vazia.is_empty() && !mais && primeiro.is_none());
    }

    #[test]
    fn fatiar_respeita_o_orcamento_de_bytes_e_o_frame_do_canal() {
        // 40 trocas, cada uma com uma ferramenta de 600 KB: o JSON bruto passa de 24 MB
        let mut ev = Vec::new();
        for i in 0..40 {
            ev.push(usuario(&format!("pergunta {i}")));
            ev.push(ferramenta_pesada(&format!("t{i}"), 600));
            ev.push(texto(&format!("resposta {i}")));
        }
        let bruto = serde_json::to_vec(&ev).unwrap().len();
        assert!(bruto > 20_000_000, "{bruto}");
        let (p, mais, primeiro) = fatiar_pagina_companion(&ev, None, 12, 1_500_000);
        let tam = serde_json::to_vec(&json!({ "op": "tudo", "eventos": p, "tem_mais": mais, "primeiro_seq": primeiro }))
            .unwrap()
            .len();
        assert!(tam < 1_500_000 + 4096, "foto de {tam} bytes");
        assert!(tam * 2 < super::super::transporte::LIMITE_FRAME_PADRAO, "precisa caber com folga no frame de 4 MiB");
        assert!(mais);
        assert_eq!(seqs(&p).last().copied(), Some(119));
        // um orçamento minúsculo ainda devolve ao menos o último evento (cortado), nunca nada
        let (p, _, _) = fatiar_pagina_companion(&[texto(&"x".repeat(10_000))], None, 5, 1_000);
        assert_eq!(p.len(), 1);
        assert!(p[0]["texto"].as_str().unwrap().len() < 1_000);
    }

    #[test]
    fn fatiar_traz_a_pergunta_aberta_antiga_so_na_foto_inicial() {
        let mut ev = vec![json!({ "tipo": "pergunta", "titulo": "Qual cor?", "resposta": null })];
        for i in 0..6 {
            ev.push(usuario(&format!("u{i}")));
            ev.push(texto(&format!("t{i}")));
        }
        let (p, _, primeiro) = fatiar_pagina_companion(&ev, None, 3, 1_500_000);
        assert_eq!(seqs(&p), vec![0, 10, 11, 12]);
        assert_eq!(p[0]["tipo"], json!("pergunta"));
        // o cursor da próxima página é o da parte contínua, não o da pergunta (senão o miolo se perderia)
        assert_eq!(primeiro, Some(10));
        let (p2, _, _) = fatiar_pagina_companion(&ev, primeiro, 3, 1_500_000);
        assert_eq!(seqs(&p2), vec![7, 8, 9]);
        // página anterior (antes_de dado) nunca injeta a pergunta por conta própria
        let (p3, _, _) = fatiar_pagina_companion(&ev, Some(9), 1, 1_500_000);
        assert_eq!(seqs(&p3), vec![8]);
        // pergunta respondida, dispensada ou ignorada não entra à força
        for extra in [json!({ "resposta": { "valor": "x" } }), json!({ "dispensada": true }), json!({ "ignorada": true })] {
            let mut e2 = ev.clone();
            e2[0].as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let (p, _, _) = fatiar_pagina_companion(&e2, None, 3, 1_500_000);
            assert!(!seqs(&p).contains(&0), "{extra}: {:?}", seqs(&p));
        }
    }

    #[test]
    fn resumo_wire_aceita_json_legado_e_serializa_agente_e_aberta() {
        let legado = json!({
            "conversa_uuid": "c", "titulo": "Conversa", "mandatario_device_id": "d",
            "capacidades": {}
        });
        let mut resumo: ConversaResumoWire = serde_json::from_value(legado).unwrap();
        assert_eq!(resumo.agente, None);
        assert!(resumo.aberta);
        assert!(serde_json::to_value(&resumo).unwrap().get("agente").is_none());

        resumo.agente = Some("claude-code".into());
        resumo.aberta = false;
        let novo = serde_json::to_value(&resumo).unwrap();
        assert_eq!(novo["agente"], "claude-code");
        assert_eq!(novo["aberta"], false);
        assert_eq!(serde_json::from_value::<ConversaResumoWire>(novo).unwrap(), resumo);
    }

    #[test]
    fn enxugar_foto_preserva_ou_completa_meta_agente() {
        for (mut foto, esperado) in [
            (json!({ "meta": { "agente": "pi", "outro": true }, "conversa": { "agente": "codex" } }), "pi"),
            (json!({ "meta": { "outro": true }, "conversa": { "agente": "codex" } }), "codex"),
            (json!({ "meta": { "agente": "", "outro": true }, "agente": "opencode" }), "opencode"),
        ] {
            enxugar_foto_para_companion(&mut foto);
            assert_eq!(foto["meta"]["agente"], esperado);
            assert_eq!(foto["meta"]["outro"], true);
        }
    }

    #[test]
    fn enxugar_foto_troca_os_eventos_e_anota_a_paginacao() {
        let mut foto = json!({ "op": "tudo", "trabalhando": true, "conversa": { "id": 1 }, "eventos": conversa_curta() });
        enxugar_foto_para_companion(&mut foto);
        assert_eq!(foto["op"], json!("tudo"));
        assert_eq!(foto["trabalhando"], json!(true));
        assert_eq!(foto["conversa"]["id"], json!(1));
        assert_eq!(foto["tem_mais"], json!(false));
        assert_eq!(foto["primeiro_seq"], json!(0));
        assert!(foto["eventos"].as_array().unwrap().iter().all(|e| e.get("saida").is_none()));
        let mut vazia = json!({ "op": "tudo", "eventos": [], "primeiro_seq": 3 });
        enxugar_foto_para_companion(&mut vazia);
        assert!(vazia.get("primeiro_seq").is_none());
        assert_eq!(vazia["tem_mais"], json!(false));
    }

    #[test]
    fn pendencias_ignoram_pergunta_dispensada_e_ignorada() {
        let eventos = vec![
            json!({ "tipo": "pergunta", "titulo": "a", "resposta": null, "dispensada": true }),
            json!({ "tipo": "pergunta", "titulo": "b", "resposta": null, "ignorada": true }),
            json!({ "tipo": "pergunta", "titulo": "c", "resposta": null }),
        ];
        let p = pendencias_de_conversa(&eventos, true, "u");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].1, 2);
    }

    #[test]
    fn pendencias_levam_o_comando_real_e_o_card_completo_da_pergunta() {
        let eventos = vec![
            json!({ "tipo": "permissao", "titulo": "Rodar", "comando": "rm -rf /tmp/x", "resposta": null, "expira_em": 1_900_000_000 }),
            json!({ "tipo": "permissao", "titulo": "Sem prazo", "comando": "ls", "resposta": null }),
            json!({ "tipo": "pergunta", "titulo": "Qual?", "resposta": null,
                    "spec": { "pergunta": "Qual?", "opcoes": ["A", "B"], "detalhe": "contexto" } }),
            json!({ "tipo": "pergunta", "titulo": "Livre", "resposta": null, "spec": { "pergunta": "Livre" } }),
            json!({ "tipo": "pergunta", "titulo": "Com livre", "resposta": null,
                    "spec": { "opcoes": ["X"], "livre": true } }),
        ];
        let p = pendencias_de_conversa(&eventos, true, "u1");
        assert_eq!(p.len(), 5);
        let (_, _, _, perm) = &p[0];
        assert_eq!(perm["comando"], "rm -rf /tmp/x");
        assert_eq!(perm["sha256_comando"], super::super::rpc::sha256_comando_hex("rm -rf /tmp/x"));
        assert_eq!(perm["expira_em"], 1_900_000_000);
        assert_eq!((perm["conversa_uuid"].as_str(), perm["evento"].as_u64()), (Some("u1"), Some(0)));
        assert!(p[1].3.get("expira_em").is_none(), "{}", p[1].3);
        assert_eq!(p[1].3["comando"], "ls");
        let (_, _, _, q) = &p[2];
        assert_eq!(q["opcoes"], json!(["A", "B"]));
        assert_eq!(q["texto_livre"], false);
        assert_eq!(q["detalhe"], "contexto");
        assert_eq!(p[3].3["opcoes"], json!([]));
        assert_eq!(p[3].3["texto_livre"], true, "sem opções a pergunta é de texto livre");
        assert!(p[3].3.get("detalhe").is_none());
        assert_eq!(p[4].3["opcoes"], json!(["X"]));
        assert_eq!(p[4].3["texto_livre"], true, "`livre` explícito vale");
    }

    #[test]
    fn contrato_json_do_historico() {
        let req: MensagemRpc = serde_json::from_str(
            r#"{"tipo":"conversa_historico_req","request_uuid":"r","bancada_id":"b","conversa_uuid":"c"}"#,
        )
        .unwrap();
        assert!(matches!(req, MensagemRpc::ConversaHistoricoReq { antes_de: None, limite: None, .. }));
        let req: MensagemRpc = serde_json::from_str(
            r#"{"tipo":"conversa_historico_req","request_uuid":"r","bancada_id":"b","conversa_uuid":"c","antes_de":40,"limite":15}"#,
        )
        .unwrap();
        assert!(matches!(req, MensagemRpc::ConversaHistoricoReq { antes_de: Some(40), limite: Some(15), .. }));
        let resp = serde_json::to_value(MensagemRpc::ConversaHistoricoResp {
            request_uuid: "r".into(),
            ok: true,
            erro: None,
            conversa_uuid: "c".into(),
            eventos: vec![json!({ "seq": 3 })],
            tem_mais: true,
            primeiro_seq: Some(3),
        })
        .unwrap();
        assert_eq!(
            resp,
            json!({ "tipo": "conversa_historico_resp", "request_uuid": "r", "ok": true, "conversa_uuid": "c",
                    "eventos": [{ "seq": 3 }], "tem_mais": true, "primeiro_seq": 3 })
        );
    }

    #[test]
    fn listar_so_com_conversa_ligada_e_em_andamento_da_memoria() {
        use crate::conversa::banco as cb;
        let conn = crate::db::abrir_em_memoria();
        const DEV: &str = "teste-memoria"; // o device que `abrir_em_memoria` grava como mandatário
        let mk = |t: &str| cb::criar(&conn, None, "claude", None, t, &json!({})).unwrap();
        let (ligada, trabalhando, desligada, fora) = (mk("ligada"), mk("trabalhando"), mk("desligada"), mk("fora"));
        // o banco diz "executando" em todas (o estado preso de uma conversa desligada)
        conn.execute("UPDATE conversas SET mandatario_turno_ativo = 'executando'", []).unwrap();
        let mut vivas = HashMap::new();
        vivas.insert(ligada, EstadoVivaResumo { sessao_ligada: true, trabalhando: false, pendencias: 2 });
        vivas.insert(trabalhando, EstadoVivaResumo { sessao_ligada: true, trabalhando: true, pendencias: 0 });
        vivas.insert(desligada, EstadoVivaResumo { sessao_ligada: false, trabalhando: false, pendencias: 5 });
        let l = ler_conversas_para_listar(&conn, DEV, true, Some(&vivas));
        let por_id = |id| l.iter().find(|c| c.id == id);
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(por_id(desligada).is_none() && por_id(fora).is_none());
        assert!(!por_id(ligada).unwrap().em_andamento, "o `executando` do banco não vale");
        assert_eq!(por_id(ligada).unwrap().pendencias, 2);
        assert!(por_id(trabalhando).unwrap().em_andamento);
        assert!(l.iter().all(|c| c.companion_permitido));
        // o retrato do banco só existe sem `vivas`
        let todas = ler_conversas_para_listar(&conn, DEV, false, None);
        assert_eq!(todas.len(), 4);
        assert!(todas.iter().all(|c| c.em_andamento && !c.companion_permitido));
    }

    #[test]
    fn listar_inclui_aba_aberta_fora_do_limite_do_historico() {
        let conn = crate::db::abrir_em_memoria();
        let aba = crate::conversa::banco::criar(&conn, None, "antigravity", None, "Aba antiga", &json!({})).unwrap();
        conn.execute("UPDATE conversas SET atualizada_em = '2000-01-01' WHERE id = ?1", [aba]).unwrap();
        for _ in 0..300 {
            crate::conversa::banco::criar(&conn, None, "codex", None, "Histórico", &json!({})).unwrap();
        }
        assert!(!crate::conversa::banco::listar(&conn, None, false, false).unwrap().iter().any(|j| j["id"] == aba));

        let vivas = HashMap::from([(aba, EstadoVivaResumo { sessao_ligada: true, ..Default::default() })]);
        let (lista, _) = paginar_conversas(ler_conversas_abertas(&conn, "teste-memoria", true, &vivas), 10, 0);
        assert_eq!(lista.len(), 1);
        assert_eq!(lista[0].agente.as_deref(), Some("antigravity"));
        assert!(lista[0].aberta);
        assert!(!lista[0].em_andamento);
    }

    #[test]
    fn contrato_aditivo_v2_nao_muda_o_fio_antigo() {
        use serde_json::from_value;
        // pedido antigo de mesas: sem `versao`, e ela só sai do fio quando existe
        let antigo: MensagemRpc =
            from_value(json!({"tipo": "companion_mesas_listar_req", "request_uuid": "r", "bancada_id": "b"})).unwrap();
        assert!(matches!(&antigo, MensagemRpc::CompanionMesasListarReq { versao: None, .. }));
        assert!(serde_json::to_value(&antigo).unwrap().get("versao").is_none());
        let v2: MensagemRpc = from_value(
            json!({"tipo": "companion_mesas_listar_req", "request_uuid": "r", "bancada_id": "b", "versao": 2}),
        )
        .unwrap();
        assert!(matches!(&v2, MensagemRpc::CompanionMesasListarReq { versao: Some(2), .. }));

        // conversa_listar antigo: sem histórico, e os campos novos não saem do fio quando vazios
        let antigo: MensagemRpc =
            from_value(json!({"tipo": "conversa_listar_req", "request_uuid": "r", "bancada_id": "b"})).unwrap();
        assert!(matches!(
            &antigo,
            MensagemRpc::ConversaListarReq { incluir_historico: false, busca: None, .. }
        ));
        let fio = serde_json::to_value(&antigo).unwrap();
        assert!(fio.get("incluir_historico").is_none() && fio.get("busca").is_none());

        // documentos: o tipo do fio, o `bancada_id` congelado e os padrões
        let req: MensagemRpc = from_value(
            json!({"tipo": "companion_documentos_listar", "request_uuid": "r", "bancada_id": "b"}),
        )
        .unwrap();
        match &req {
            MensagemRpc::CompanionDocumentosListarReq(r) => {
                assert_eq!(r.workspace_id, "b");
                assert_eq!((r.busca.as_deref(), r.visao_id, r.somente_favoritos, r.limite, r.deslocamento), (None, None, false, None, None));
            }
            o => panic!("{o:?}"),
        }
        let resp = MensagemRpc::CompanionDocumentosListarResp(CompanionDocumentosListarResp {
            request_uuid: "r".into(),
            workspace_id: "b".into(),
            ok: true,
            ..Default::default()
        });
        let fio = serde_json::to_value(&resp).unwrap();
        assert_eq!(fio["tipo"], "companion_documentos_listar_resp");
        assert_eq!(fio["bancada_id"], "b");
        assert!(fio.get("workspace_id").is_none() && fio.get("erro").is_none());
        assert_eq!((fio["visoes"].clone(), fio["documentos"].clone()), (json!([]), json!([])));
        assert_eq!(from_value::<MensagemRpc>(fio).unwrap(), resp);

        // mesa e aba do APK antigo continuam lendo e escrevendo o mesmo JSON
        let mesa: MesaResumoWire = from_value(json!({
            "chave": "geral", "titulo": "Geral", "documento_codigo": null, "documento_tipo": null, "aberta": false,
            "ativa": false, "conversas_ativas": 0, "total_conversas": 0, "pendencias": 0, "terminais_ativos": 0,
            "abas": [{"tipo": "visao", "titulo": "V", "ref_id": "1", "ativa": true}],
        }))
        .unwrap();
        assert_eq!(mesa.abas_fonte, None);
        assert!(mesa.conversas_ligadas.is_empty() && mesa.terminais.is_empty());
        let fio = serde_json::to_value(&mesa).unwrap();
        for k in ["abas_fonte", "abas_em", "conversas_ligadas", "terminais"] {
            assert!(fio.get(k).is_none(), "{k}");
        }
        assert_eq!(fio["abas"][0], json!({"tipo": "visao", "titulo": "V", "ref_id": "1", "ativa": true}));

        // as capacidades novas estão anunciadas
        for c in [
            "escopos_detalhe", "mesas_v2", "documento_listar", "conversa_historico", "conversa_upload_anexo",
            "companion_ditado_nativo", "conversa_arquivo_midia",
        ] {
            assert!(CAPACIDADES_SERVIDOR.contains(&c), "{c}");
        }
        assert_eq!(CAPACIDADES_SERVIDOR.len(), 14);
    }

    #[test]
    fn sinal_atencao_so_leva_o_contexto_quando_existe() {
        let sem = serde_json::to_value(MensagemRpc::SinalAtencao {
            cursor: 1,
            evento_id: "e".into(),
            workspace_id: "b".into(),
            pendencia_tipo: "pergunta".into(),
            destino: "d".into(),
            titulo: "t".into(),
            resolvido: false,
            payload: None,
            mesa_chave: None,
            aba_id: None,
            agente: None,
            escopo_nome: None,
        })
        .unwrap();
        for k in ["mesa_chave", "aba_id", "agente", "escopo_nome"] {
            assert!(sem.get(k).is_none(), "{k}");
        }
        let com: MensagemRpc = serde_json::from_value(json!({
            "tipo": "sinal_atencao", "cursor": 1, "evento_id": "e", "bancada_id": "b", "pendencia_tipo": "pergunta",
            "destino": "d", "titulo": "t", "mesa_chave": "item:3", "aba_id": "conversa:u", "agente": "claude",
            "escopo_nome": "Principal",
        }))
        .unwrap();
        assert!(matches!(com, MensagemRpc::SinalAtencao { mesa_chave: Some(m), escopo_nome: Some(e), .. } if m == "item:3" && e == "Principal"));
    }

    #[test]
    fn paginacao_do_historico_ordena_so_pela_atualizacao() {
        let mk = |u: &str, p: u32, t: &str| ConversaParaListar {
            id: 0,
            item_id: None,
            uuid: u.into(),
            titulo: u.into(),
            agente: None,
            aberta: false,
            mandatario_device_id: "d".into(),
            mandatario_geracao: 1,
            em_andamento: false,
            tem_pasta_trabalho: false,
            tem_plano: false,
            pendencias: p,
            atualizada_em: t.into(),
            companion_permitido: false,
            historico: true,
            em_aba: u == "c",
            sessao_ligada: false,
        };
        let (pag, prox) = paginar_conversas_por_recencia(
            vec![mk("a", 0, "2026-01-03"), mk("b", 9, "2026-01-01"), mk("c", 1, "2026-01-02")],
            2,
            0,
        );
        assert_eq!(pag.iter().map(|c| c.conversa_uuid.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!(prox, Some(2));
        assert_eq!(pag[0].atualizada_em.as_deref(), Some("2026-01-03"));
        assert!(pag[1].em_aba && !pag[0].em_aba);
    }

    #[test]
    fn paginacao_prioriza_pendencias() {
        let mk = |u: &str, p: u32, t: &str| ConversaParaListar {
            id: 0,
            item_id: None,
            uuid: u.into(),
            titulo: u.into(),
            agente: None,
            aberta: true,
            mandatario_device_id: "d".into(),
            mandatario_geracao: 1,
            em_andamento: false,
            tem_pasta_trabalho: false,
            tem_plano: false,
            pendencias: p,
            atualizada_em: t.into(),
            companion_permitido: false,
            historico: false,
            em_aba: false,
            sessao_ligada: false,
        };
        let (pag, prox) = paginar_conversas(
            vec![mk("a", 0, "2026-01-03"), mk("b", 2, "2026-01-01"), mk("c", 1, "2026-01-02")],
            2,
            0,
        );
        assert_eq!(pag.iter().map(|c| c.conversa_uuid.as_str()).collect::<Vec<_>>(), ["b", "c"]);
        assert_eq!(prox, Some(2));
    }

    #[test]
    fn fatiar_pagina_companion_sqlite_tem_paridade_com_slice_e_preserva_pergunta_antiga() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrar(&conn).unwrap();
        let cid = crate::conversa::banco::criar(&conn, None, "claude", None, "Comp", &json!({})).unwrap();

        let mut eventos = Vec::new();
        // seq 0: pergunta aberta antiga
        eventos.push(json!({ "tipo": "pergunta", "spec": { "pergunta": "Qual?" }, "resposta": null, "hora": "h" }));
        for i in 1..=35 {
            if i % 3 == 0 {
                // bastidor (pensamento) não conta como visível
                eventos.push(json!({ "tipo": "pensamento", "texto": format!("p-{i}"), "hora": "h" }));
            } else {
                eventos.push(json!({ "tipo": "texto", "texto": format!("m-{i}"), "hora": "h" }));
            }
        }
        for (seq, ev) in eventos.iter().enumerate() {
            crate::conversa::banco::gravar_evento(&conn, cid, seq, ev).unwrap();
        }

        // Foto inicial (antes_de = None): inclui a pergunta aberta antiga no topo + últimas 10 visíveis
        let esperado_0 = fatiar_pagina_companion(&eventos, None, 10, MAX_BYTES_PAGINA_COMPANION);
        let obtido_0 = fatiar_pagina_companion_sqlite(&conn, cid, None, 10, MAX_BYTES_PAGINA_COMPANION).unwrap();
        assert_eq!(obtido_0, esperado_0);
        assert_eq!(obtido_0.0[0]["seq"], 0);
        assert!(obtido_0.1, "deve haver mais eventos anteriores");

        // Página anterior (antes_de = primeiro_seq): não repete pergunta antiga fora do cursor
        let cursor = obtido_0.2;
        let esperado_1 = fatiar_pagina_companion(&eventos, cursor, 10, MAX_BYTES_PAGINA_COMPANION);
        let obtido_1 = fatiar_pagina_companion_sqlite(&conn, cid, cursor, 10, MAX_BYTES_PAGINA_COMPANION).unwrap();
        assert_eq!(obtido_1, esperado_1);

        // Última página até o começo
        let esperado_2 = fatiar_pagina_companion(&eventos, obtido_1.2, 50, MAX_BYTES_PAGINA_COMPANION);
        let obtido_2 = fatiar_pagina_companion_sqlite(&conn, cid, obtido_1.2, 50, MAX_BYTES_PAGINA_COMPANION).unwrap();
        assert_eq!(obtido_2, esperado_2);
        assert!(!obtido_2.1, "chegou ao início");
    }

    #[test]
    fn enxugar_foto_para_companion_preserva_seq_absoluto_de_foto_desktop_paginada() {
        let mut foto = json!({
            "op": "tudo",
            "conversa": { "id": 1, "agente": "claude" },
            "primeiro_seq": 500,
            "tem_mais": true,
            "total_eventos": 503,
            "eventos": [
                { "tipo": "usuario", "texto": "oi" },
                { "tipo": "texto", "texto": "olá" },
                { "tipo": "texto", "texto": "fim" },
            ],
        });
        enxugar_foto_para_companion(&mut foto);
        let evs = foto["eventos"].as_array().unwrap();
        assert_eq!(evs.len(), 3);
        assert_eq!(evs[0]["seq"], 500);
        assert_eq!(evs[1]["seq"], 501);
        assert_eq!(evs[2]["seq"], 502);
        assert_eq!(foto["primeiro_seq"], 500);
        assert_eq!(foto["tem_mais"], true);
    }

    // ---------- Testes v0.9.2-rc.9: conversa_arquivo_midia, origens e segurança anti-LFI ----------

    fn criar_ambiente_arquivo_teste(prefixo: &str) -> (PathBuf, Connection, crate::conversa::banco::Linha, EstadoCompanion) {
        let dir = std::env::temp_dir().join(format!("atelier-rc9-{prefixo}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = crate::db::abrir_em_memoria();
        let cid = crate::conversa::banco::criar(&conn, None, "claude", None, "Conv Teste", &json!({})).unwrap();
        let uuid = crate::conversa::banco::uuid_da_conversa(&conn, cid).unwrap();
        std::fs::create_dir_all(dir.join("conversas").join(&uuid)).unwrap();
        let linha = crate::conversa::banco::ler(&conn, cid).unwrap();
        let est = EstadoCompanion::novo(&dir);
        (dir, conn, linha, est)
    }

    #[test]
    fn inline_ate_bytes_entrega_png_200kib_e_md_150kib_e_mantem_64kib_para_cliente_antigo() {
        let (dir, conn, linha, est) = criar_ambiente_arquivo_teste("inline");
        let pasta_conv = dir.join("conversas").join(&linha.uuid);
        let ws_str = dir.to_string_lossy().into_owned();
        let pk = [7u8; 32];

        // PNG binário de 200 KiB
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.resize(200 * 1024, 0xAB);
        std::fs::write(pasta_conv.join("diagrama.png"), &png).unwrap();

        // Markdown UTF-8 de 150 KiB
        let md = format!("# Título\n{}", "linha de texto markdown\n".repeat(6400));
        assert!(md.len() >= 150 * 1024 && md.len() < 200 * 1024);
        std::fs::write(pasta_conv.join("guia.md"), &md).unwrap();

        // SVG UTF-8 de 100 KiB
        let svg = format!("<svg>{}</svg>", "<!-- x -->".repeat(10_000));
        std::fs::write(pasta_conv.join("icone.svg"), &svg).unwrap();

        // 1) Cliente novo com inline_ate_bytes = 2 MiB: PNG de 200 KiB vai em dados_b64 (conteudo = None)
        let (resp_png, _) = executar_abrir_arquivo_companion(
            &est, pk, "r1", "ws1", &ws_str, Some(&conn), Some(&linha),
            "diagrama.png", None, false, None, None, None, None, Some(2 * 1024 * 1024),
        ).unwrap();
        match resp_png {
            MensagemRpc::ConversaArquivoAbrirResp { ok, mime, conteudo, dados_b64, tamanho_bytes, .. } => {
                assert!(ok);
                assert_eq!(mime.as_deref(), Some("image/png"));
                assert!(conteudo.is_none(), "imagem binária nunca vai em conteudo");
                let dec = BASE64_STD.decode(dados_b64.expect("dados_b64 esperado")).unwrap();
                assert_eq!(dec, png);
                assert_eq!(tamanho_bytes, Some(png.len() as u64));
            }
            o => panic!("{o:?}"),
        }

        // 2) Cliente novo com inline_ate_bytes = 2 MiB: .md de 150 KiB vai em conteudo (dados_b64 = None)
        let (resp_md, _) = executar_abrir_arquivo_companion(
            &est, pk, "r2", "ws1", &ws_str, Some(&conn), Some(&linha),
            "guia.md", None, false, None, None, None, None, Some(2 * 1024 * 1024),
        ).unwrap();
        match resp_md {
            MensagemRpc::ConversaArquivoAbrirResp { ok, mime, conteudo, dados_b64, .. } => {
                assert!(ok);
                assert_eq!(mime.as_deref(), Some("text/markdown"));
                assert_eq!(conteudo.as_deref(), Some(md.as_str()));
                assert!(dados_b64.is_none());
            }
            o => panic!("{o:?}"),
        }

        // 3) SVG UTF-8 vai em conteudo com image/svg+xml
        let (resp_svg, _) = executar_abrir_arquivo_companion(
            &est, pk, "r3", "ws1", &ws_str, Some(&conn), Some(&linha),
            "icone.svg", None, false, None, None, None, None, Some(2 * 1024 * 1024),
        ).unwrap();
        match resp_svg {
            MensagemRpc::ConversaArquivoAbrirResp { ok, mime, conteudo, dados_b64, .. } => {
                assert!(ok);
                assert_eq!(mime.as_deref(), Some("image/svg+xml"));
                assert_eq!(conteudo.as_deref(), Some(svg.as_str()));
                assert!(dados_b64.is_none());
            }
            o => panic!("{o:?}"),
        }

        // 4) Cliente antigo (inline_ate_bytes = None): respeita LIMITE_INLINE_BYTES (64 KiB)
        let (resp_antigo_png, _) = executar_abrir_arquivo_companion(
            &est, pk, "r4", "ws1", &ws_str, Some(&conn), Some(&linha),
            "diagrama.png", None, false, None, None, None, None, None,
        ).unwrap();
        match resp_antigo_png {
            MensagemRpc::ConversaArquivoAbrirResp { ok, conteudo, dados_b64, transferencia_id, .. } => {
                assert!(ok);
                assert!(conteudo.is_none() && dados_b64.is_none(), "cliente antigo limita em 64 KiB");
                assert!(transferencia_id.is_some());
            }
            o => panic!("{o:?}"),
        }
        let (resp_antigo_md, _) = executar_abrir_arquivo_companion(
            &est, pk, "r5", "ws1", &ws_str, Some(&conn), Some(&linha),
            "guia.md", None, false, None, None, None, None, None,
        ).unwrap();
        match resp_antigo_md {
            MensagemRpc::ConversaArquivoAbrirResp { ok, conteudo, dados_b64, transferencia_id, .. } => {
                assert!(ok);
                assert!(conteudo.is_none() && dados_b64.is_none(), "cliente antigo limita em 64 KiB");
                assert!(transferencia_id.is_some());
            }
            o => panic!("{o:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arquivo_2_5_mib_retorna_sem_inline_e_transferencia_p0_funcional() {
        let (dir, conn, linha, est) = criar_ambiente_arquivo_teste("grande");
        let pasta_conv = dir.join("conversas").join(&linha.uuid);
        let ws_str = dir.to_string_lossy().into_owned();
        let pk = [8u8; 32];

        // 2,5 MiB (5 chunks de 512 KiB)
        let tam = 2 * 1024 * 1024 + 512 * 1024;
        let dados: Vec<u8> = (0..tam).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
        std::fs::write(pasta_conv.join("foto_grande.png"), &dados).unwrap();

        // Mesmo pedindo inline_ate_bytes = 5 MiB, o servidor capa em 2 MiB e devolve transferência P0
        let (resp, tid) = executar_abrir_arquivo_companion(
            &est, pk, "r1", "ws1", &ws_str, Some(&conn), Some(&linha),
            "foto_grande.png", None, false, None, None, None, None, Some(5 * 1024 * 1024),
        ).unwrap();
        let (sha_esperado, total_chunks) = match resp {
            MensagemRpc::ConversaArquivoAbrirResp {
                ok, conteudo, dados_b64, transferencia_id, tamanho_bytes, sha256, total_chunks, tamanho_chunk, ..
            } => {
                assert!(ok);
                assert!(conteudo.is_none() && dados_b64.is_none(), "2,5 MiB não pode vir inline");
                assert_eq!(transferencia_id.as_deref(), Some(tid.as_str()));
                assert_eq!(tamanho_bytes, Some(tam as u64));
                assert_eq!(tamanho_chunk, Some(TAMANHO_CHUNK_COMPANION));
                assert_eq!(total_chunks, Some(5));
                (sha256.unwrap(), total_chunks.unwrap())
            }
            o => panic!("{o:?}"),
        };

        // Remonta todos os 5 chunks via transferência P0 e confere SHA-256
        let raiz_canon = pasta_conv.canonicalize().unwrap();
        let mut montado = Vec::new();
        for idx in 0..total_chunks {
            let (chunk, tot) = est
                .servir_chunk(&tid, &pk, idx, linha.mandatario_geracao, &raiz_canon)
                .unwrap();
            assert_eq!(tot, total_chunks);
            montado.extend_from_slice(&chunk);
        }
        assert_eq!(montado.len(), dados.len());
        assert_eq!(sha256_chunk_hex(&montado), sha_esperado);
        assert_eq!(montado, dados);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn origem_anexos_conversa_abre_mesmo_com_item_pasta_em_itens_doc() {
        let (dir, conn, _, est) = criar_ambiente_arquivo_teste("anexos");
        let ws_str = dir.to_string_lossy().into_owned();
        let pk = [9u8; 32];

        // Cria documento com pasta `<ws>/itens/doc-projeto` e vincula a conversa a esse documento
        let pasta_item = dir.join("itens").join("doc-projeto");
        std::fs::create_dir_all(&pasta_item).unwrap();
        let tipo_id: i64 = conn.query_row("SELECT id FROM tipos LIMIT 1", [], |r| r.get(0)).unwrap();
        let item_id = crate::db::criar_item(&conn, &json!({ "titulo": "Doc", "tipo_id": tipo_id })).unwrap();
        conn.execute(
            "UPDATE itens SET pasta = ?1 WHERE id = ?2",
            rusqlite::params![pasta_item.to_string_lossy().as_ref(), item_id],
        ).unwrap();
        let cid = crate::conversa::banco::criar(&conn, Some(item_id), "claude", None, "Conv Doc", &json!({})).unwrap();
        let uuid = crate::conversa::banco::uuid_da_conversa(&conn, cid).unwrap();
        let linha = crate::conversa::banco::ler(&conn, cid).unwrap();

        // Grava anexos em `<ws>/conversas/<uuid>/anexos/` e `imagem-*` na raiz da conversa
        let pasta_anexos = dir.join("conversas").join(&uuid).join("anexos");
        std::fs::create_dir_all(&pasta_anexos).unwrap();
        let foto = b"\x89PNG\r\n\x1a\nANEXO_OK";
        std::fs::write(pasta_anexos.join("captura.png"), foto).unwrap();
        let img_agente = b"\x89PNG\r\n\x1a\nIMG_AGENTE";
        std::fs::write(dir.join("conversas").join(&uuid).join("imagem-0123456789abcdef.png"), img_agente).unwrap();
        // Arquivo fora de `anexos/` que NÃO é `imagem-*` (ex.: `ferramentas/saida.txt`)
        let pasta_ferr = dir.join("conversas").join(&uuid).join("ferramentas");
        std::fs::create_dir_all(&pasta_ferr).unwrap();
        std::fs::write(pasta_ferr.join("saida.txt"), b"privado").unwrap();
        // Arquivo sensível dentro de `anexos/`
        std::fs::write(pasta_anexos.join(".env"), b"SECRET=1").unwrap();

        // Pela origem padrão (`pasta_trabalho`), a raiz é `<ws>/itens/doc-projeto`, então `anexos/captura.png` falha
        let err_padrao = executar_abrir_arquivo_companion(
            &est, pk, "r0", "ws1", &ws_str, Some(&conn), Some(&linha),
            "anexos/captura.png", None, false, None, None, None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap_err();
        assert_eq!(err_padrao.codigo, "nao_encontrado");

        // Pela origem `anexos_conversa`, abre tanto por relativo (`anexos/captura.png` e `captura.png`) quanto por caminho absoluto
        for cam in [
            "anexos/captura.png".to_string(),
            "captura.png".to_string(),
            pasta_anexos.join("captura.png").to_string_lossy().into_owned(),
        ] {
            let (resp, _) = executar_abrir_arquivo_companion(
                &est, pk, "r1", "ws1", &ws_str, Some(&conn), Some(&linha),
                &cam, None, false, Some("anexos_conversa"), None, None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap();
            match resp {
                MensagemRpc::ConversaArquivoAbrirResp { ok, mime, dados_b64, conteudo, .. } => {
                    assert!(ok);
                    assert_eq!(mime.as_deref(), Some("image/png"));
                    assert!(conteudo.is_none());
                    assert_eq!(BASE64_STD.decode(dados_b64.unwrap()).unwrap(), foto);
                }
                o => panic!("{o:?}"),
            }
        }

        // Também aceita `imagem-*` criado por `guardar_imagem`
        let (resp_img, _) = executar_abrir_arquivo_companion(
            &est, pk, "r2", "ws1", &ws_str, Some(&conn), Some(&linha),
            "imagem-0123456789abcdef.png", None, false, Some("anexos_conversa"), None, None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        match resp_img {
            MensagemRpc::ConversaArquivoAbrirResp { ok, dados_b64, .. } => {
                assert!(ok);
                assert_eq!(BASE64_STD.decode(dados_b64.unwrap()).unwrap(), img_agente);
            }
            o => panic!("{o:?}"),
        }

        // Recusa arquivo sensível e tentativa de escape
        assert_eq!(
            executar_abrir_arquivo_companion(
                &est, pk, "r3", "ws1", &ws_str, Some(&conn), Some(&linha),
                "anexos/.env", None, false, Some("anexos_conversa"), None, None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err().codigo,
            "caminho_proibido"
        );
        assert!(
            executar_abrir_arquivo_companion(
                &est, pk, "r4", "ws1", &ws_str, Some(&conn), Some(&linha),
                "ferramentas/saida.txt", None, false, Some("anexos_conversa"), None, None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).is_err()
        );
        assert!(
            executar_abrir_arquivo_companion(
                &est, pk, "r5", "ws1", &ws_str, Some(&conn), Some(&linha),
                "../cofre.db", None, false, Some("anexos_conversa"), None, None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).is_err()
        );

        // M2: com `item.pasta`, `citado_na_conversa` NÃO expõe `ferramentas/*` de `<ws>/conversas/<uuid>` sem citação explícita
        let ferr_abs = pasta_ferr.join("saida.txt").to_string_lossy().into_owned();
        assert_eq!(
            executar_abrir_arquivo_companion(
                &est, pk, "r6", "ws1", &ws_str, Some(&conn), Some(&linha),
                "", None, false, Some("citado_na_conversa"), Some(&ferr_abs), None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err().codigo,
            "nao_autorizado"
        );
        assert_eq!(
            executar_abrir_arquivo_companion(
                &est, pk, "r7", "ws1", &ws_str, Some(&conn), Some(&linha),
                "", None, false, Some("citado_na_conversa"), Some("ferramentas/saida.txt"), None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err().codigo,
            "nao_encontrado"
        );
        // Mas `anexos/captura.png` e `imagem-*` continuam abrindo por `citado_na_conversa`!
        let (resp_anx_cit, _) = executar_abrir_arquivo_companion(
            &est, pk, "r8", "ws1", &ws_str, Some(&conn), Some(&linha),
            "", None, false, Some("citado_na_conversa"), Some("anexos/captura.png"), None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        assert!(matches!(resp_anx_cit, MensagemRpc::ConversaArquivoAbrirResp { ok: true, .. }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn origem_citado_na_conversa_abre_citados_e_recusa_nao_citados_sensiveis_e_symlinks() {
        let (dir, conn, linha, est) = criar_ambiente_arquivo_teste("citado");
        let ws_str = dir.to_string_lossy().into_owned();
        let pk = [10u8; 32];

        // Pasta externa (tipo /tmp/... ou artifact dir) fora do workspace
        let dir_ext = std::env::temp_dir().join(format!("atelier-rc9-ext-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir_ext).unwrap();
        let fig_citada = dir_ext.join("meu diagrama.png");
        let md_citado = dir_ext.join("relatorio.md");
        let nao_citado = dir_ext.join("outro_segredo.txt");
        let env_citado = dir_ext.join(".env");
        let key_citada = dir_ext.join("privada.key");
        let cofre_falso = dir_ext.join("cofre.db");
        let chat_db = dir_ext.join("chat.db");
        let atelier_db = dir_ext.join("atelier.db");
        let p256_json = dir_ext.join("companion_p256.json");
        let ecdsa_key = dir_ext.join("id_ecdsa");
        let pensamento_arq = dir_ext.join("so_no_pensamento.txt");
        std::fs::write(&fig_citada, b"\x89PNG\r\n\x1a\nFIGURA_EXT").unwrap();
        std::fs::write(&md_citado, "# Relatório Externo\nConteúdo ok").unwrap();
        std::fs::write(&nao_citado, "NAO PODE VAZAR").unwrap();
        std::fs::write(&env_citado, "API_KEY=segredo").unwrap();
        std::fs::write(&key_citada, "PRIVATE KEY").unwrap();
        std::fs::write(&cofre_falso, "COFRE").unwrap();
        std::fs::write(&chat_db, "SQLITE_CHAT").unwrap();
        std::fs::write(&atelier_db, "SQLITE_ATELIER").unwrap();
        std::fs::write(&p256_json, "{}").unwrap();
        std::fs::write(&ecdsa_key, "ECDSA").unwrap();
        std::fs::write(&pensamento_arq, "INTERNO").unwrap();

        // Grava eventos citando fig_citada (via file:// com %20 e âncora #L10), md_citado (via markdown),
        // e até tentando citar .env / privada.key / cofre.db / chat.db / atelier.db (que NUNCA podem abrir mesmo se citados!)
        let url_fig = format!(
            "file://{}#L10-L20",
            fig_citada.to_string_lossy().replace(' ', "%20")
        );
        crate::conversa::banco::gravar_evento(
            &conn,
            linha.id,
            0,
            &json!({
                "tipo": "texto",
                "texto": format!(
                    "Veja o [diagrama]({url_fig}) e o ![rel]({}) e {} e {} e {}",
                    md_citado.to_string_lossy(),
                    env_citado.to_string_lossy(),
                    chat_db.to_string_lossy(),
                    atelier_db.to_string_lossy(),
                ),
            }),
        ).unwrap();
        crate::conversa::banco::gravar_evento(
            &conn,
            linha.id,
            1,
            &json!({
                "tipo": "ferramenta",
                "entrada": { "path": key_citada.to_string_lossy() },
                "saida": format!("citou {} {} {}", cofre_falso.to_string_lossy(), p256_json.to_string_lossy(), ecdsa_key.to_string_lossy()),
            }),
        ).unwrap();
        // M3: evento `pensamento` é ignorado na allowlist de citados
        crate::conversa::banco::gravar_evento(
            &conn,
            linha.id,
            2,
            &json!({
                "tipo": "pensamento",
                "texto": format!("talvez ler [arq](file://{})", pensamento_arq.to_string_lossy()),
            }),
        ).unwrap();

        // 1) Abre a figura citada via URL file:// com %20 e #L10-L20
        let (resp_fig, _) = executar_abrir_arquivo_companion(
            &est, pk, "c1", "ws1", &ws_str, Some(&conn), Some(&linha),
            "", None, false, Some("citado_na_conversa"), Some(&url_fig), None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        match resp_fig {
            MensagemRpc::ConversaArquivoAbrirResp { ok, mime, dados_b64, conteudo, .. } => {
                assert!(ok);
                assert_eq!(mime.as_deref(), Some("image/png"));
                assert!(conteudo.is_none());
                assert_eq!(BASE64_STD.decode(dados_b64.unwrap()).unwrap(), b"\x89PNG\r\n\x1a\nFIGURA_EXT");
            }
            o => panic!("{o:?}"),
        }

        // 2) Abre o .md citado
        let (resp_md, _) = executar_abrir_arquivo_companion(
            &est, pk, "c2", "ws1", &ws_str, Some(&conn), Some(&linha),
            "", None, false, Some("citado_na_conversa"), Some(&md_citado.to_string_lossy()), None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        match resp_md {
            MensagemRpc::ConversaArquivoAbrirResp { ok, mime, conteudo, .. } => {
                assert!(ok);
                assert_eq!(mime.as_deref(), Some("text/markdown"));
                assert_eq!(conteudo.as_deref(), Some("# Relatório Externo\nConteúdo ok"));
            }
            o => panic!("{o:?}"),
        }

        // 3) RECUSA arquivo existente E inexistente não citados com `nao_autorizado` uniforme (sem oráculo de filesystem - M2)
        let err_nao_citado = executar_abrir_arquivo_companion(
            &est, pk, "c3", "ws1", &ws_str, Some(&conn), Some(&linha),
            "", None, false, Some("citado_na_conversa"), Some(&nao_citado.to_string_lossy()), None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap_err();
        assert_eq!(err_nao_citado.codigo, "nao_autorizado");

        let inexistente_ext = dir_ext.join("absolutamente_nao_existe_999.txt");
        let err_inex_ext = executar_abrir_arquivo_companion(
            &est, pk, "c3b", "ws1", &ws_str, Some(&conn), Some(&linha),
            "", None, false, Some("citado_na_conversa"), Some(&inexistente_ext.to_string_lossy()), None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap_err();
        assert_eq!(err_inex_ext.codigo, "nao_autorizado", "deve devolver nao_autorizado uniforme sem oráculo de existência");

        // M3: citado apenas em `pensamento` NÃO autoriza
        let err_pensamento = executar_abrir_arquivo_companion(
            &est, pk, "c3c", "ws1", &ws_str, Some(&conn), Some(&linha),
            "", None, false, Some("citado_na_conversa"), Some(&pensamento_arq.to_string_lossy()), None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap_err();
        assert_eq!(err_pensamento.codigo, "nao_autorizado");

        // 4) RECUSA sensíveis mesmo quando citados ou pedidos diretamente (M1)
        for sensivel in [
            "/etc/passwd".to_string(),
            "/home/user/.ssh/id_ed25519".to_string(),
            "/home/user/.ssh/id_ecdsa".to_string(),
            env_citado.to_string_lossy().into_owned(),
            key_citada.to_string_lossy().into_owned(),
            cofre_falso.to_string_lossy().into_owned(),
            chat_db.to_string_lossy().into_owned(),
            atelier_db.to_string_lossy().into_owned(),
            p256_json.to_string_lossy().into_owned(),
            ecdsa_key.to_string_lossy().into_owned(),
            dir_ext.join("catalogo_dono.db").to_string_lossy().into_owned(),
            dir_ext.join("ATELIER.DB-WAL").to_string_lossy().into_owned(),
            dir_ext.join("CHAT.DB-SHM").to_string_lossy().into_owned(),
        ] {
            let err = executar_abrir_arquivo_companion(
                &est, pk, "c4", "ws1", &ws_str, Some(&conn), Some(&linha),
                "", None, false, Some("citado_na_conversa"), Some(&sensivel), None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err();
            assert_eq!(err.codigo, "caminho_proibido", "deveria recusar sensível: {sensivel}");
        }

        // 5) RECUSA symlinks (mesmo que o symlink esteja citado no evento ou dentro da pasta de trabalho!)
        #[cfg(unix)]
        {
            let link_arq = dir.join("conversas").join(&linha.uuid).join("link_fora.txt");
            std::os::unix::fs::symlink(&nao_citado, &link_arq).unwrap();
            crate::conversa::banco::gravar_evento(
                &conn,
                linha.id,
                3,
                &json!({ "tipo": "texto", "texto": format!("[link](file://{})", link_arq.to_string_lossy()) }),
            ).unwrap();
            let err_link = executar_abrir_arquivo_companion(
                &est, pk, "c5", "ws1", &ws_str, Some(&conn), Some(&linha),
                "", None, false, Some("citado_na_conversa"), Some(&link_arq.to_string_lossy()), None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err();
            assert_eq!(err_link.codigo, "caminho_proibido");

            // Symlink de diretório apontando para fora:
            // - se NÃO citado: devolve `nao_autorizado` uniforme (sem oráculo de symlink)
            let link_dir = dir_ext.join("dir_link");
            std::os::unix::fs::symlink(&dir_ext, &link_dir).unwrap();
            let via_dir_link = link_dir.join("outro_segredo.txt");
            let err_dir_link_nao_citado = executar_abrir_arquivo_companion(
                &est, pk, "c6a", "ws1", &ws_str, Some(&conn), Some(&linha),
                "", None, false, Some("citado_na_conversa"), Some(&via_dir_link.to_string_lossy()), None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err();
            assert_eq!(err_dir_link_nao_citado.codigo, "nao_autorizado");

            // - mesmo se CITADO, `abrir_arquivo_autorizado` bloqueia o symlink de diretório pai com `caminho_proibido`
            crate::conversa::banco::gravar_evento(
                &conn,
                linha.id,
                4,
                &json!({ "tipo": "texto", "texto": format!("[via](file://{})", via_dir_link.to_string_lossy()) }),
            ).unwrap();
            let err_dir_link = executar_abrir_arquivo_companion(
                &est, pk, "c6b", "ws1", &ws_str, Some(&conn), Some(&linha),
                "", None, false, Some("citado_na_conversa"), Some(&via_dir_link.to_string_lossy()), None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err();
            assert_eq!(err_dir_link.codigo, "caminho_proibido");
        }

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir_ext);
    }

    #[test]
    fn origem_aba_bancada_abre_arquivo_de_mesas_v2_e_recusa_inexistente_ou_sensivel() {
        let (dir, conn, _linha, est) = criar_ambiente_arquivo_teste("aba");
        let ws_str = dir.to_string_lossy().into_owned();
        let pk = [11u8; 32];

        let docs_dir = dir.join("docs");
        std::fs::create_dir_all(&docs_dir).unwrap();
        let arq_md = docs_dir.join("arquitetura.md");
        let arq_env = docs_dir.join(".env");
        std::fs::write(&arq_md, "# Arquitetura\nTudo ok").unwrap();
        std::fs::write(&arq_env, "SECRET=nao_vazar").unwrap();

        let mesa = crate::api::MesaAbertaTela {
            chave: "geral".into(),
            titulo: "Geral".into(),
            doc_codigo: None,
            ativa: true,
            abas: vec![
                crate::api::AbaAbertaTela {
                    tipo: crate::api::TipoAbaTela::Arquivo,
                    titulo: "arquitetura.md".into(),
                    ref_id: "j_ok".into(),
                    ativa: true,
                    aba_id: None,
                    doc_codigo: None,
                    conversa_uuid: None,
                    terminal_id: None,
                    agente: None,
                    em_andamento: false,
                    pendencias: 0,
                    arquivo_caminho: Some("docs/arquitetura.md".into()),
                    arquivo_legivel: Some(true),
                    arquivo_real: Some(arq_md.to_string_lossy().into_owned()),
                },
                crate::api::AbaAbertaTela {
                    tipo: crate::api::TipoAbaTela::Arquivo,
                    titulo: ".env".into(),
                    ref_id: "j_env".into(),
                    ativa: false,
                    aba_id: None,
                    doc_codigo: None,
                    conversa_uuid: None,
                    terminal_id: None,
                    agente: None,
                    em_andamento: false,
                    pendencias: 0,
                    arquivo_caminho: Some("docs/.env".into()),
                    arquivo_legivel: Some(true),
                    arquivo_real: Some(arq_env.to_string_lossy().into_owned()),
                },
                crate::api::AbaAbertaTela {
                    tipo: crate::api::TipoAbaTela::Arquivo,
                    titulo: "Pasta do projeto".into(),
                    ref_id: "j_pasta".into(),
                    ativa: false,
                    aba_id: None,
                    doc_codigo: None,
                    conversa_uuid: None,
                    terminal_id: None,
                    agente: None,
                    em_andamento: false,
                    pendencias: 0,
                    arquivo_caminho: None,
                    arquivo_legivel: None,
                    arquivo_real: None,
                },
            ],
        };
        crate::api::registrar_foto_tela_para_teste(&ws_str, vec![mesa]);

        // 1) `mesas_v2` marca a aba legível com `arquivo_legivel = Some(true)`, omite `arquivo_real` do fio
        //    e marca `.env` e abas de pasta (sem arquivo) com `arquivo_legivel = Some(false)` (M4)!
        let mesas = mesas::listar_mesas_v2_para_teste(&conn, &ws_str).unwrap();
        let geral = mesas.iter().find(|m| m.chave == "geral").unwrap();
        let aba_ok = geral.abas.iter().find(|a| a.ref_id == "j_ok").unwrap();
        assert_eq!(aba_ok.aba_id.as_deref(), Some("arquivo:j_ok"));
        assert_eq!(aba_ok.arquivo_caminho.as_deref(), Some("docs/arquitetura.md"));
        assert_eq!(aba_ok.arquivo_legivel, Some(true));
        let fio_ok = serde_json::to_value(aba_ok).unwrap();
        assert!(fio_ok.get("arquivo_real").is_none(), "arquivo_real jamais pode ir para o fio");

        let aba_env = geral.abas.iter().find(|a| a.ref_id == "j_env").unwrap();
        assert_eq!(aba_env.arquivo_legivel, Some(false));
        assert_eq!(aba_env.arquivo_caminho, None);

        let aba_pasta = geral.abas.iter().find(|a| a.ref_id == "j_pasta").unwrap();
        assert_eq!(aba_pasta.arquivo_legivel, Some(false));

        // 2) `origem = "aba_bancada"` com `conversa_uuid = ""` (sem conversa/conn) abre `arquivo:j_ok`
        let (resp, _) = executar_abrir_arquivo_companion(
            &est, pk, "a1", "ws1", &ws_str, None, None,
            "/etc/passwd", // ignorado propositalmente: origem aba_bancada nunca usa caminho do cliente!
            None, false, Some("aba_bancada"), Some("/etc/passwd"), Some("arquivo:j_ok"), None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        match resp {
            MensagemRpc::ConversaArquivoAbrirResp { ok, caminho_relativo, mime, conteudo, .. } => {
                assert!(ok);
                assert_eq!(caminho_relativo, "docs/arquitetura.md");
                assert_eq!(mime.as_deref(), Some("text/markdown"));
                assert_eq!(conteudo.as_deref(), Some("# Arquitetura\nTudo ok"));
            }
            o => panic!("{o:?}"),
        }

        // 3) Recusa `aba_id` inexistente
        let err_inex = executar_abrir_arquivo_companion(
            &est, pk, "a2", "ws1", &ws_str, None, None,
            "", None, false, Some("aba_bancada"), None, Some("arquivo:nao_existe"), None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap_err();
        assert_eq!(err_inex.codigo, "nao_encontrado");

        // 4) Recusa aba apontando para arquivo sensível (`.env`)
        let err_env = executar_abrir_arquivo_companion(
            &est, pk, "a3", "ws1", &ws_str, None, None,
            "", None, false, Some("aba_bancada"), None, Some("arquivo:j_env"), None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap_err();
        assert_eq!(err_env.codigo, "caminho_proibido");

        crate::api::esquecer_foto_da_tela(&ws_str);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c1_arquivo_utf8_cheio_de_escapes_json_e_diff_grande_respeitam_teto_do_quadro() {
        let (dir, conn, linha, est) = criar_ambiente_arquivo_teste("c1-teto");
        let pasta_conv = dir.join("conversas").join(&linha.uuid);
        let ws_str = dir.to_string_lossy().into_owned();
        let pk = [12u8; 32];

        // 1) Arquivo UTF-8 de ~1,8 MiB cheio de escapes JSON (`"`, `\`, `\x1b`):
        //    em JSON, `\x1b` expande 6x (`\u001b`), passando facilmente de 3,5 MiB (e até de 4 MiB)!
        let padrao = "\"\\\x1b"; // 3 bytes UTF-8 → 10 bytes em JSON
        let repeticoes = (1_800_000 / padrao.len()) + 1;
        let texto_escapes = padrao.repeat(repeticoes);
        assert!(texto_escapes.len() >= 1_800_000 && texto_escapes.len() < LIMITE_INLINE_MAX_BYTES as usize);
        std::fs::write(pasta_conv.join("escapes.txt"), &texto_escapes).unwrap();

        let (resp, tid) = executar_abrir_arquivo_companion(
            &est, pk, "c1-1", "ws1", &ws_str, Some(&conn), Some(&linha),
            "escapes.txt", None, false, None, None, None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        let serializado = serde_json::to_vec(&resp).unwrap();
        assert!(
            serializado.len() <= TETO_QUADRO_STREAMING_COMPANION,
            "quadro serializado excedeu teto: {} bytes",
            serializado.len()
        );
        match resp {
            MensagemRpc::ConversaArquivoAbrirResp {
                ok, conteudo, dados_b64, transferencia_id, tamanho_bytes, ..
            } => {
                assert!(ok);
                assert!(conteudo.is_none(), "conteudo deve ser zerado quando JSON estoura o teto");
                assert!(dados_b64.is_none());
                assert_eq!(transferencia_id.as_deref(), Some(tid.as_str()));
                assert_eq!(tamanho_bytes, Some(texto_escapes.len() as u64));
            }
            o => panic!("{o:?}"),
        }

        // 2) Arquivo pequeno com diff gigantesco (> 3,5 MiB) no banco em disco também deve respeitar o teto zerando diff
        let dir_diff = std::env::temp_dir().join(format!("atelier-rc9-c1-diff-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir_diff).unwrap();
        let conn_disco = crate::db::abrir(&dir_diff.join("atelier.db")).unwrap();
        let cid_d = crate::conversa::banco::criar(&conn_disco, None, "claude", None, "Conv Diff", &json!({})).unwrap();
        let uuid_d = crate::conversa::banco::uuid_da_conversa(&conn_disco, cid_d).unwrap();
        let linha_d = crate::conversa::banco::ler(&conn_disco, cid_d).unwrap();
        let pasta_conv_d = dir_diff.join("conversas").join(&uuid_d);
        std::fs::create_dir_all(&pasta_conv_d).unwrap();
        let ws_diff_str = dir_diff.to_string_lossy().into_owned();
        let est_d = EstadoCompanion::novo(&dir_diff);

        let arq_diff = pasta_conv_d.join("grande_diff.txt");
        std::fs::write(&arq_diff, "novo\n").unwrap();
        let antes_enorme = "linha_antiga_enorme_para_estourar_teto_json_1234567890\n".repeat(75_000);
        crate::conversa::banco::gravar_evento(
            &conn_disco,
            linha_d.id,
            0,
            &json!({
                "tipo": "ferramenta",
                "diffs": [{
                    "caminho": arq_diff.to_string_lossy(),
                    "antes": antes_enorme,
                    "depois": "novo\n",
                }],
            }),
        ).unwrap();
        let (resp_diff, tid_diff) = executar_abrir_arquivo_companion(
            &est_d, pk, "c1-2", "ws1", &ws_diff_str, Some(&conn_disco), Some(&linha_d),
            "grande_diff.txt", None, true, None, None, None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        let serializado_diff = serde_json::to_vec(&resp_diff).unwrap();
        assert!(
            serializado_diff.len() <= TETO_QUADRO_STREAMING_COMPANION,
            "quadro com diff grande excedeu teto: {} bytes",
            serializado_diff.len()
        );
        match resp_diff {
            MensagemRpc::ConversaArquivoAbrirResp {
                ok, conteudo, diff, transferencia_id, ..
            } => {
                assert!(ok);
                assert!(conteudo.is_none());
                assert!(diff.is_none(), "diff gigante deve ser zerado se ainda exceder o teto");
                assert_eq!(transferencia_id.as_deref(), Some(tid_diff.as_str()));
            }
            o => panic!("{o:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir_diff);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m5_origem_citado_no_documento_abre_sem_conversa_e_valida_corpo_notas_e_pasta() {
        let (dir, conn, _linha, est) = criar_ambiente_arquivo_teste("doc-citado");
        let ws_str = dir.to_string_lossy().into_owned();
        let pk = [13u8; 32];

        let dir_ext = std::env::temp_dir().join(format!("atelier-rc9-docext-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir_ext).unwrap();
        let arq_corpo = dir_ext.join("plano_ext.md");
        let arq_nota = dir_ext.join("nota_fig.png");
        let arq_nao_citado = dir_ext.join("segredo.txt");
        let arq_chat_db = dir_ext.join("chat.db");
        std::fs::write(&arq_corpo, "# Plano externo").unwrap();
        std::fs::write(&arq_nota, b"\x89PNG\r\n\x1a\nNOTA").unwrap();
        std::fs::write(&arq_nao_citado, "NAO CITADO").unwrap();
        std::fs::write(&arq_chat_db, "DB").unwrap();

        let pasta_item = dir.join("itens").join("doc-99");
        std::fs::create_dir_all(pasta_item.join("artefatos")).unwrap();
        std::fs::write(pasta_item.join("artefatos").join("local.md"), "Conteudo local").unwrap();
        let docs_ws = dir.join("docs");
        std::fs::create_dir_all(&docs_ws).unwrap();
        std::fs::write(docs_ws.join("guia.md"), "Guia do workspace").unwrap();

        let tipo_id: i64 = conn.query_row("SELECT id FROM tipos LIMIT 1", [], |r| r.get(0)).unwrap();
        let item_id = crate::db::criar_item(&conn, &json!({
            "titulo": "Doc Revisao",
            "tipo_id": tipo_id,
            "corpo": format!(
                "Veja [plano](file://{}) e [guia](@bancada/docs/guia.md) e {}",
                arq_corpo.to_string_lossy(),
                arq_chat_db.to_string_lossy()
            ),
        })).unwrap();
        conn.execute(
            "UPDATE itens SET pasta = ?1 WHERE id = ?2",
            rusqlite::params![pasta_item.to_string_lossy().as_ref(), item_id],
        ).unwrap();
        let doc_codigo: String = conn
            .query_row("SELECT codigo FROM itens WHERE id = ?1", [item_id], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO notas (item_id, texto, autor, criado_em) VALUES (?1, ?2, 'paulo', '2026-01-01T00:00:00Z')",
            rusqlite::params![item_id, format!("Anexo na nota: ![fig]({})", arq_nota.to_string_lossy())],
        ).unwrap();

        // 1) Abre arquivo citado no corpo (sem conversa = linha None!)
        let (r1, _) = executar_abrir_arquivo_companion(
            &est, pk, "d1", "ws1", &ws_str, Some(&conn), None,
            "", None, false, Some("citado_no_documento"), Some(&arq_corpo.to_string_lossy()), None, Some(&doc_codigo), Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        assert!(matches!(r1, MensagemRpc::ConversaArquivoAbrirResp { ok: true, ref conteudo, .. } if conteudo.as_deref() == Some("# Plano externo")));

        // 2) Abre arquivo citado em nota do documento
        let (r2, _) = executar_abrir_arquivo_companion(
            &est, pk, "d2", "ws1", &ws_str, Some(&conn), None,
            "", None, false, Some("citado_no_documento"), Some(&arq_nota.to_string_lossy()), None, Some(&doc_codigo), Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        assert!(matches!(r2, MensagemRpc::ConversaArquivoAbrirResp { ok: true, dados_b64: Some(_), .. }));

        // 3) Abre relativo com prefixo `./` em `itens.pasta`
        let (r3, _) = executar_abrir_arquivo_companion(
            &est, pk, "d3", "ws1", &ws_str, Some(&conn), None,
            "", None, false, Some("citado_no_documento"), Some("./artefatos/local.md"), None, Some(&doc_codigo), Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        assert!(matches!(r3, MensagemRpc::ConversaArquivoAbrirResp { ok: true, ref conteudo, .. } if conteudo.as_deref() == Some("Conteudo local")));

        // 4) Abre `@bancada/docs/guia.md` citado no corpo
        let (r4, _) = executar_abrir_arquivo_companion(
            &est, pk, "d4", "ws1", &ws_str, Some(&conn), None,
            "", None, false, Some("citado_no_documento"), Some("@bancada/docs/guia.md"), None, Some(&doc_codigo), Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        assert!(matches!(r4, MensagemRpc::ConversaArquivoAbrirResp { ok: true, ref conteudo, .. } if conteudo.as_deref() == Some("Guia do workspace")));

        // 5) Recusa arquivo não citado (uniforme para existente e inexistente)
        assert_eq!(
            executar_abrir_arquivo_companion(
                &est, pk, "d5", "ws1", &ws_str, Some(&conn), None,
                "", None, false, Some("citado_no_documento"), Some(&arq_nao_citado.to_string_lossy()), None, Some(&doc_codigo), Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err().codigo,
            "nao_autorizado"
        );
        assert_eq!(
            executar_abrir_arquivo_companion(
                &est, pk, "d6", "ws1", &ws_str, Some(&conn), None,
                "", None, false, Some("citado_no_documento"), Some(&dir_ext.join("nao_existe.txt").to_string_lossy()), None, Some(&doc_codigo), Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err().codigo,
            "nao_autorizado"
        );

        // 6) Recusa sensível (`chat.db`) mesmo citado no corpo
        assert_eq!(
            executar_abrir_arquivo_companion(
                &est, pk, "d7", "ws1", &ws_str, Some(&conn), None,
                "", None, false, Some("citado_no_documento"), Some(&arq_chat_db.to_string_lossy()), None, Some(&doc_codigo), Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err().codigo,
            "caminho_proibido"
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir_ext);
    }

    #[test]
    fn m6_m1_m2_limpar_caminhos_windows_null_req_e_relativos_bancada() {
        // M6: file://C:/... e file://C:\... além de file:///C:/...
        assert_eq!(
            limpar_caminho_citado("file://C:/Users/paulo/fig.png#L1").as_deref(),
            Some("C:/Users/paulo/fig.png")
        );
        assert_eq!(
            limpar_caminho_citado(r"file://C:\Users\paulo\fig.png").as_deref(),
            Some(r"C:\Users\paulo\fig.png")
        );
        assert_eq!(
            limpar_caminho_citado("file:///C:/Users/paulo/meu%20doc.md").as_deref(),
            Some("C:/Users/paulo/meu doc.md")
        );
        // UNC / host remoto continua recusado
        assert!(limpar_caminho_citado("file://servidor/compartilhado/x.txt").is_none());

        // m1: ConversaArquivoAbrirReq aceita `null` e omissão em `conversa_uuid` e `caminho_relativo`
        let req_null: MensagemRpc = serde_json::from_str(
            r#"{"tipo":"conversa_arquivo_abrir_req","request_uuid":"r-null","bancada_id":"ws1","conversa_uuid":null,"caminho_relativo":null,"origem":"citado_no_documento","documento_codigo":"DOC-1"}"#
        ).unwrap();
        match req_null {
            MensagemRpc::ConversaArquivoAbrirReq {
                conversa_uuid, caminho_relativo, origem, documento_codigo, ..
            } => {
                assert_eq!(conversa_uuid, "");
                assert_eq!(caminho_relativo, "");
                assert_eq!(origem.as_deref(), Some("citado_no_documento"));
                assert_eq!(documento_codigo.as_deref(), Some("DOC-1"));
            }
            o => panic!("{o:?}"),
        }

        // m2: `./` e `@bancada/<rel>` em `citado_na_conversa`
        let (dir, conn, linha, est) = criar_ambiente_arquivo_teste("m2-rel");
        let ws_str = dir.to_string_lossy().into_owned();
        let pk = [14u8; 32];
        let pasta_conv = dir.join("conversas").join(&linha.uuid);
        std::fs::create_dir_all(pasta_conv.join("sub")).unwrap();
        std::fs::write(pasta_conv.join("sub").join("a.md"), "Rel ok").unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs").join("ws.md"), "Ws ok").unwrap();
        crate::conversa::banco::gravar_evento(
            &conn,
            linha.id,
            0,
            &json!({ "tipo": "texto", "texto": "Veja [ws](@bancada/docs/ws.md)" }),
        ).unwrap();

        let (r_ponto, _) = executar_abrir_arquivo_companion(
            &est, pk, "m2-1", "ws1", &ws_str, Some(&conn), Some(&linha),
            "", None, false, Some("citado_na_conversa"), Some("./sub/a.md"), None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        assert!(matches!(r_ponto, MensagemRpc::ConversaArquivoAbrirResp { ok: true, ref conteudo, .. } if conteudo.as_deref() == Some("Rel ok")));

        let (r_banc, _) = executar_abrir_arquivo_companion(
            &est, pk, "m2-2", "ws1", &ws_str, Some(&conn), Some(&linha),
            "", None, false, Some("citado_na_conversa"), Some("@bancada/docs/ws.md"), None, None, Some(LIMITE_INLINE_MAX_BYTES),
        ).unwrap();
        assert!(matches!(r_banc, MensagemRpc::ConversaArquivoAbrirResp { ok: true, ref conteudo, .. } if conteudo.as_deref() == Some("Ws ok")));

        assert_eq!(
            executar_abrir_arquivo_companion(
                &est, pk, "m2-3", "ws1", &ws_str, Some(&conn), Some(&linha),
                "", None, false, Some("citado_na_conversa"), Some("@bancada/atelier.db"), None, None, Some(LIMITE_INLINE_MAX_BYTES),
            ).unwrap_err().codigo,
            "caminho_proibido"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
