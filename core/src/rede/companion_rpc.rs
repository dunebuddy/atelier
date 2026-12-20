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
//! - **Confinamento do workspace** (explorar/abrir arquivo): `entrada_id` opacos com TTL, sem `..`,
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
    MensagemControleRede, RedeGerente, agora_unix_secs, eh_bancada_somente_local, ler_bancada_id_existente,
};
use crate::sync::identidade::DeviceLocal;
use super::rpc::{ContextoPoliticaRpc, MensagemRpc, OperacaoPoliticaRpc, validar_politica_rpc};


// ---------- Constantes do protocolo ----------

/// Versão do protocolo Companion negociada em `companion_hello`.
pub const VERSAO_PROTOCOLO_COMPANION: u32 = 1;

/// Capacidades que este servidor anuncia em `companion_hello_resp`.
pub const CAPACIDADES_SERVIDOR: [&str; 7] = [
    "conversa_listar",
    "conversa_explorar",
    "conversa_arquivo_p0",
    "conversa_plano",
    "swarm_leitura",
    "sinal_atencao",
    "permissao_p256_v2",
];

/// Tamanho do chunk de uma transferência de arquivo do Companion (512 KiB).
pub const TAMANHO_CHUNK_COMPANION: u64 = 512 * 1024;
/// Teto de um arquivo servido ao Companion (64 MiB).
pub const MAX_BYTES_ARQUIVO_COMPANION: u64 = 64 * 1024 * 1024;
/// Até este tamanho o `conversa_arquivo_abrir_resp` já leva o conteúdo (`conteudo`/`dados_b64`).
pub const LIMITE_INLINE_BYTES: u64 = 64 * 1024;
/// Validade de uma sessão de transferência.
pub const TTL_TRANSFERENCIA_SEGS: i64 = 600;
/// Validade de um `entrada_id` opaco.
pub const TTL_ENTRADA_SEGS: i64 = 900;
/// Página padrão e máxima de listagens (conversas, entradas de pasta, mensagens).
pub const LIMITE_PAGINA_PADRAO: u32 = 100;
pub const LIMITE_PAGINA_MAX: u32 = 100;
/// Máximo de `entrada_id` guardados ao mesmo tempo (descarta os mais antigos).
const MAX_ENTRADAS_OPACAS: usize = 8192;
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
    pub listar_workspace: bool,
    #[serde(default)]
    pub exportar_arquivo: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConversaResumoWire {
    pub conversa_uuid: String,
    pub titulo: String,
    pub mandatario_device_id: String,
    #[serde(default)]
    pub mandatario_geracao: i64,
    pub capacidades: CapacidadesConversaWire,
    #[serde(default)]
    pub em_andamento: bool,
    #[serde(default)]
    pub tem_workspace: bool,
    #[serde(default)]
    pub tem_plano: bool,
    /// Pendências abertas (permissão + pergunta + ajuda); as conversas com mais pendências vêm primeiro.
    #[serde(default)]
    pub pendencias: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EntradaWorkspaceWire {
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

// ---------- Confinamento do workspace ----------

/// Erro tipado de uma operação de workspace: `codigo` estável + mensagem para o app.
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
}

/// O nome é proibido no workspace do Companion (`.git`, `node_modules`, `cofre.db*`, versões, quarentena…)?
pub fn nome_excluido(nome: &str) -> bool {
    let baixo = nome.to_lowercase();
    NOMES_EXCLUIDOS.contains(&baixo.as_str()) || baixo.starts_with("cofre.db")
}

/// Valida e normaliza um caminho relativo ao workspace (`""` = a raiz): separador `/`, nada de `.`/`..`,
/// caminho absoluto, `\`, UNC, drive/ADS (`:`), byte nulo, nome terminado em ponto/espaço nem nome excluído.
pub fn normalizar_caminho_workspace(rel: &str) -> Result<Vec<String>, ErroCompanion> {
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
        if nome_excluido(seg) {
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

/// Resolve `partes` (já normalizadas) sob `raiz`, componente por componente, recusando symlink/reparse point
/// em qualquer nível e conferindo a canonicalização. Devolve o caminho absoluto e o metadado do alvo.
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
                "symlinks e pontos de reanálise são proibidos no workspace remoto",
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
    if !alvo_canon.starts_with(&raiz_canon) {
        return Err(ErroCompanion::novo(
            "caminho_proibido",
            "caminho escapa da pasta de trabalho da conversa",
        ));
    }
    Ok((atual, meta))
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

/// SHA-256 hex de um arquivo, lido em blocos (sem seguir link: o chamador já validou o caminho).
pub fn sha256_arquivo(caminho: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(caminho)?;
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

/// Resolve a pasta de trabalho (workspace) de uma conversa dentro da bancada:
/// - com documento vinculado e `pasta` válida **dentro da bancada**: a pasta do documento;
/// - senão `<bancada>/conversas/<uuid>` (se existir como pasta real);
/// - senão `workspace_indisponivel`.
pub fn resolver_workspace(
    bancada: &Path,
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
    let bancada_canon = bancada.canonicalize().map_err(|_| indisponivel())?;
    if let Some(iid) = item_id
        && let Ok(item) = crate::db::ler_item(conn, iid)
        && let Some(pasta) = item.pasta.as_deref().map(str::trim).filter(|p| !p.is_empty())
    {
        let p = PathBuf::from(pasta);
        if let Ok(meta) = std::fs::symlink_metadata(&p)
            && !eh_link_ou_reparse(&meta)
            && meta.is_dir()
            && let Ok(canon) = p.canonicalize()
            && canon.starts_with(&bancada_canon)
            && canon != bancada_canon
        {
            return Ok(canon);
        }
    }
    let seg = conversa_uuid.trim();
    if seg.is_empty()
        || seg == "."
        || seg == ".."
        || seg.contains(['/', '\\', ':', '\0'])
    {
        return Err(indisponivel());
    }
    let base = bancada.join("conversas");
    let pasta = base.join(seg);
    let meta = std::fs::symlink_metadata(&pasta).map_err(|_| indisponivel())?;
    if eh_link_ou_reparse(&meta) || !meta.is_dir() {
        return Err(indisponivel());
    }
    let base_canon = base.canonicalize().map_err(|_| indisponivel())?;
    let canon = pasta.canonicalize().map_err(|_| indisponivel())?;
    if !canon.starts_with(&base_canon) || canon == base_canon {
        return Err(indisponivel());
    }
    Ok(canon)
}

// ---------- Estado em memória: entradas opacas, transferências, sinais de atenção, chaves P-256 ----------

/// Contexto da sessão a que um `entrada_id`/`transferencia_id` está preso.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessaoWorkspace {
    pub device_pub: [u8; 32],
    pub bancada_id: String,
    pub conversa_uuid: String,
    pub geracao: i64,
}

#[derive(Clone, Debug)]
struct EntradaOpaca {
    sessao: SessaoWorkspace,
    partes: Vec<String>,
    pasta: bool,
    expira_em: i64,
    criada_seq: u64,
}

#[derive(Clone, Debug)]
struct Transferencia {
    sessao: SessaoWorkspace,
    partes: Vec<String>,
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
    pub bancada_id: String,
    pub pendencia_tipo: String,
    pub destino: String,
    pub titulo: String,
    pub resolvido: bool,
    pub payload: Option<Value>,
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

/// Estado do Companion no gerente (uma instância por [`RedeGerente`](super::gerente::RedeGerente)).
pub struct EstadoCompanion {
    pasta_atelier: PathBuf,
    pins_p256: Mutex<Option<BTreeMap<String, String>>>,
    entradas: Mutex<(u64, HashMap<String, EntradaOpaca>)>,
    transferencias: Mutex<HashMap<String, Transferencia>>,
    fila: Mutex<FilaAtencao>,
    pub(super) atencao_tx: broadcast::Sender<SinalAtencaoItem>,
    pub(super) poller_ativo: AtomicBool,
    /// Assinaturas `sinal_atencao_assinar` ativas: (dispositivo, bancada) → tarefa de entrega.
    pub(super) assinantes_atencao: Mutex<HashMap<([u8; 32], String), (u64, tokio::task::AbortHandle)>>,
    pub(super) prox_assinante: std::sync::atomic::AtomicU64,
    /// `request_uuid` já aplicados (dedupe de `swarm_canal_responder`), mais recentes no fim.
    requisicoes_vistas: Mutex<std::collections::VecDeque<String>>,
}

impl EstadoCompanion {
    pub fn novo(pasta_atelier: &Path) -> Self {
        let (atencao_tx, _) = broadcast::channel(256);
        Self {
            pasta_atelier: pasta_atelier.to_path_buf(),
            pins_p256: Mutex::new(None),
            entradas: Mutex::new((0, HashMap::new())),
            transferencias: Mutex::new(HashMap::new()),
            fila: Mutex::new(FilaAtencao::default()),
            atencao_tx,
            poller_ativo: AtomicBool::new(false),
            assinantes_atencao: Mutex::new(HashMap::new()),
            prox_assinante: std::sync::atomic::AtomicU64::new(1),
            requisicoes_vistas: Mutex::new(std::collections::VecDeque::new()),
        }
    }

    // ----- chaves P-256 fixadas (primeiro uso) -----

    fn arquivo_pins(&self) -> PathBuf {
        self.pasta_atelier.join("companion_p256.json")
    }

    fn com_pins<T>(&self, f: impl FnOnce(&mut BTreeMap<String, String>) -> T) -> T {
        let mut g = self.pins_p256.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            let lidos = std::fs::read_to_string(self.arquivo_pins())
                .ok()
                .and_then(|t| serde_json::from_str::<BTreeMap<String, String>>(&t).ok())
                .unwrap_or_default();
            *g = Some(lidos);
        }
        f(g.as_mut().expect("pins carregados"))
    }

    /// Chave P-256 (ponto de 65 bytes) fixada para o dispositivo, se houver.
    pub fn chave_p256_pinada(&self, device_pub: &[u8; 32]) -> Option<Vec<u8>> {
        let k = hex(device_pub);
        self.com_pins(|m| m.get(&k).cloned())
            .and_then(|h| decodificar_hex(&h))
    }

    /// Fixa (se ainda não houver) a chave P-256 do dispositivo; devolve `true` se gravou agora.
    pub fn fixar_chave_p256(&self, device_pub: &[u8; 32], ponto: &[u8; 65]) -> bool {
        let k = hex(device_pub);
        let gravou = self.com_pins(|m| {
            if m.contains_key(&k) {
                return None;
            }
            m.insert(k, hex(ponto));
            serde_json::to_string_pretty(m).ok()
        });
        match gravou {
            Some(json) => {
                let arq = self.arquivo_pins();
                let tmp = arq.with_extension("json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(&tmp, &arq);
                }
                true
            }
            None => false,
        }
    }

    // ----- entradas opacas -----

    /// Cria um `entrada_id` opaco preso à `sessao`.
    pub fn criar_entrada(&self, sessao: &SessaoWorkspace, partes: &[String], pasta: bool) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let agora = agora_unix();
        let mut g = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        g.0 += 1;
        let seq = g.0;
        if g.1.len() >= MAX_ENTRADAS_OPACAS {
            g.1.retain(|_, e| e.expira_em > agora);
            if g.1.len() >= MAX_ENTRADAS_OPACAS {
                let mut ordem: Vec<(u64, String)> =
                    g.1.iter().map(|(k, e)| (e.criada_seq, k.clone())).collect();
                ordem.sort();
                for (_, k) in ordem.into_iter().take(MAX_ENTRADAS_OPACAS / 4) {
                    g.1.remove(&k);
                }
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
        sessao: &SessaoWorkspace,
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

    /// Abre uma sessão de transferência de arquivo e devolve `(transferencia_id, expira_em)`.
    #[allow(clippy::too_many_arguments)]
    pub fn abrir_transferencia(
        &self,
        sessao: &SessaoWorkspace,
        partes: &[String],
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
                partes: partes.to_vec(),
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
        if t.sessao.geracao != geracao_atual {
            self.transferencias.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            return Err(ErroCompanion::novo(
                "geracao_divergente",
                "o Bastão da conversa mudou: abra o arquivo de novo",
            ));
        }
        if indice >= t.total_chunks {
            return Err(ErroCompanion::novo("indice_invalido", "índice de chunk fora do arquivo"));
        }
        let (abs, meta) = resolver_confinado(raiz, &t.partes)?;
        if !meta.file_type().is_file() {
            return Err(ErroCompanion::novo("arquivo_invalido", "o alvo não é mais um arquivo regular"));
        }
        if meta.len() != t.tamanho || meta.modified().ok() != t.modificado {
            self.transferencias.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            return Err(ErroCompanion::novo(
                "arquivo_alterado",
                "o arquivo mudou durante a transferência: abra de novo",
            ));
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&abs)
            .map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo indisponível"))?;
        let inicio = indice * TAMANHO_CHUNK_COMPANION;
        let n = (t.tamanho.saturating_sub(inicio)).min(TAMANHO_CHUNK_COMPANION) as usize;
        let mut buf = vec![0u8; n];
        f.seek(SeekFrom::Start(inicio))
            .and_then(|_| f.read_exact(&mut buf))
            .map_err(|_| ErroCompanion::novo("erro_interno", "falha ao ler o arquivo"))?;
        Ok((buf, t.total_chunks))
    }

    /// SHA-256 total prometido na abertura (para o teste conferir o que o servidor anunciou).
    pub fn sha256_da_transferencia(&self, id: &str) -> Option<String> {
        self.transferencias
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|t| t.sha256.clone())
    }


    // ----- dedupe de requisições com efeito -----

    pub fn ja_visto_request(&self, request_uuid: &str) -> bool {
        self.requisicoes_vistas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|r| r == request_uuid)
    }

    pub fn registrar_request(&self, request_uuid: &str) {
        let mut g = self.requisicoes_vistas.lock().unwrap_or_else(|e| e.into_inner());
        g.push_back(request_uuid.to_string());
        while g.len() > 512 {
            g.pop_front();
        }
    }

    /// Sessão (dispositivo/bancada/conversa/geração) a que a transferência pertence, só se for do `device_pub`.
    pub fn sessao_da_transferencia(&self, id: &str, device_pub: &[u8; 32]) -> Option<SessaoWorkspace> {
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
        bancada_id: &str,
        pendencia_tipo: &str,
        destino: &str,
        titulo: &str,
        evento_id: &str,
        resolvido: bool,
        payload: Option<Value>,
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
                bancada_id: bancada_id.to_string(),
                pendencia_tipo: pendencia_tipo.to_string(),
                destino: destino.to_string(),
                titulo: titulo.to_string(),
                resolvido,
                payload,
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
    pub fn sinais_desde(&self, bancada_id: &str, apos: i64) -> Vec<SinalAtencaoItem> {
        let f = self.fila.lock().unwrap_or_else(|e| e.into_inner());
        f.itens
            .iter()
            .filter(|s| s.cursor > apos && (s.bancada_id == bancada_id || s.bancada_id.is_empty()))
            .cloned()
            .collect()
    }

    /// Registra o `ack` (cursor monotônico: nunca recua). Devolve o cursor efetivo.
    pub fn registrar_ack(&self, device_pub: &[u8; 32], bancada_id: &str, cursor: i64) -> i64 {
        let mut f = self.fila.lock().unwrap_or_else(|e| e.into_inner());
        let teto = f.proximo_cursor;
        let e = f.acks.entry((*device_pub, bancada_id.to_string())).or_insert(0);
        *e = (*e).max(cursor.min(teto));
        *e
    }

    pub fn ultimo_ack(&self, device_pub: &[u8; 32], bancada_id: &str) -> i64 {
        let f = self.fila.lock().unwrap_or_else(|e| e.into_inner());
        f.acks
            .get(&(*device_pub, bancada_id.to_string()))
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
                    && escopo.contains(&i.bancada_id)
                    && !vigentes.contains(&i.evento_id)
            })
            .cloned()
            .collect()
    }

    /// Sinais de segurança de rede (`evento == "sinal_atencao"` na tela) viram atenção para o app, para todas as
    /// bancadas. O contrato do app só tem `permissao|pergunta|ajuda`: vão como `pergunta` com `destino:"rede"`.
    pub fn registrar_sinal_rede(&self, ev: &Value) {
        if ev["evento"] != "sinal_atencao" {
            return;
        }
        let motivo = ev["motivo"].as_str().unwrap_or("Atenção na rede do Atelier");
        let titulo: String = motivo.chars().take(120).collect();
        let eid = format!("rede:{}", uuid::Uuid::new_v4().simple());
        self.publicar_sinal("", "pergunta", "rede", &titulo, &eid, false, Some(json!({ "origem": "rede" })));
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
/// no workspace e passam pelo confinamento. `(caminho relativo, adicoes, remocoes, horario)`.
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
            let Some(rel) = caminho_relativo_ao_workspace(c, raiz, raiz_canon.as_deref()) else {
                continue;
            };
            let Ok(partes) = normalizar_caminho_workspace(&rel) else { continue };
            if partes.is_empty() {
                continue;
            }
            let Ok((_, meta)) = resolver_confinado(raiz, &partes) else { continue };
            if !meta.is_file() {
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

fn caminho_relativo_ao_workspace(c: &str, raiz: &Path, raiz_canon: Option<&Path>) -> Option<String> {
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
            if caminho_relativo_ao_workspace(c, raiz, raiz_canon.as_deref()).as_deref() != Some(rel) {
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
    pub mandatario_device_id: String,
    pub mandatario_geracao: i64,
    pub em_andamento: bool,
    pub tem_workspace: bool,
    pub tem_plano: bool,
    pub pendencias: u32,
    pub atualizada_em: String,
    pub companion_permitido: bool,
}

/// Capacidades efetivas de uma conversa para o Companion (`companion_permitido` é o opt-in local por conversa).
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
        listar_workspace: c.tem_workspace,
        exportar_arquivo: c.tem_workspace,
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
    });
    let total = todas.len();
    let pagina: Vec<ConversaResumoWire> = todas
        .into_iter()
        .skip(deslocamento)
        .take(limite)
        .map(|c| ConversaResumoWire {
            capacidades: capacidades_da_conversa(&c),
            conversa_uuid: c.uuid,
            titulo: c.titulo,
            mandatario_device_id: c.mandatario_device_id,
            mandatario_geracao: c.mandatario_geracao,
            em_andamento: c.em_andamento,
            tem_workspace: c.tem_workspace,
            tem_plano: c.tem_plano,
            pendencias: c.pendencias,
        })
        .collect();
    let proximo = (deslocamento + pagina.len() < total).then(|| (deslocamento + pagina.len()) as u32);
    (pagina, proximo)
}

/// Lê o `conversas.estado` bruto (JSON) para saber o plano; barato (sem eventos).
pub fn ler_conversas_para_listar(
    conn: &Connection,
    dev_local: &str,
    companion_permitidas: &[String],
) -> Vec<ConversaParaListar> {
    let Ok(lista) = crate::conversa::banco::listar(conn, None, false, false) else {
        return Vec::new();
    };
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
            let estado: Value = conn
                .query_row("SELECT estado FROM conversas WHERE id = ?1", [id], |r| r.get::<_, String>(0))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(|| json!({}));
            let tem_plano = !plano_do_estado(&estado).is_empty();
            Some(ConversaParaListar {
                id,
                item_id: j["item_id"].as_i64(),
                titulo: j["titulo"].as_str().unwrap_or("").to_string(),
                mandatario_device_id: if mand.is_empty() { dev_local.to_string() } else { mand },
                mandatario_geracao: j["mandatario_geracao"].as_i64().unwrap_or(0),
                em_andamento: j["mandatario_turno_ativo"].as_str().unwrap_or("ocioso") != "ocioso",
                tem_workspace: false,
                tem_plano,
                pendencias: j["pendencias"].as_u64().unwrap_or(0) as u32,
                atualizada_em: j["atualizada_em"].as_str().unwrap_or("").to_string(),
                companion_permitido: companion_permitidas.contains(&uuid),
                uuid,
            })
        })
        .collect()
}

/// Abre a conexão da bancada em leitura (nunca escreve no banco da bancada ao listar).
pub fn abrir_leitura(bancada: &Path) -> Option<Connection> {
    let arq = crate::bancada::banco_da(&bancada.to_string_lossy());
    if !arq.exists() {
        return None;
    }
    Connection::open_with_flags(
        &arq,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()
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
pub fn evento_id_pendencia(tipo: &str, bancada_id: &str, conversa_uuid: &str, evento: usize) -> String {
    format!("{tipo}:{bancada_id}:{conversa_uuid}:{evento}")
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
        if !e["resposta"].is_null() || e["ignorada"] == true {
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
                saida.push((
                    "pergunta",
                    i,
                    titulo,
                    json!({ "conversa_uuid": conversa_uuid, "evento": i }),
                ));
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
                    payload["sha256_comando"] = json!(super::rpc::sha256_comando_hex(cmd));
                }
                saida.push(("permissao", i, titulo, payload));
            }
            _ => {}
        }
    }
    saida
}

// ---------- Handlers no gerente (colagem em `gerente.rs`: `tratar_mensagem_rpc` chama `tratar_rpc_companion`) ----------

/// O que um handler precisa saber da sessão já autenticada e autorizada.
struct CtxCompanion {
    bancadas_autorizadas: Vec<String>,
    caminho: String,
    dev: DeviceLocal,
    companion_permitidas: Vec<String>,
}

/// `(bancada_id, caminho)` das bancadas que este `Companion` enxerga: autorizada, habilitada aqui e nunca
/// privada (`rede_somente_local`) nem oculta.
type BancadasVisiveis = Vec<(String, String)>;

fn erro_interno(e: impl std::fmt::Display) -> ErroCompanion {
    ErroCompanion::novo("erro_interno", e.to_string())
}

impl RedeGerente {
    /// Política anti-RCE (papel, kill-switch, bancada autorizada) para um RPC do Companion.
    fn politica_companion(
        &self,
        par_pub: [u8; 32],
        bancada_id: &str,
    ) -> Result<Vec<String>, ErroCompanion> {
        let (reg, bancs, bloqueado) = self
            .carregar_contexto_par_rpc_sync(&par_pub)
            .map_err(|e| ErroCompanion::novo("nao_autorizado", e.to_string()))?;
        let ctx = ContextoPoliticaRpc {
            papel_autenticado: reg.papel,
            par_pub_tls: par_pub,
            controle_remoto_bloqueado: bloqueado,
            bancadas_autorizadas: &bancs,
            companion_permitido: false,
            agora_unix: agora_unix_secs(),
            sha256_comando_real: None,
            tipo_opcao_permissao: None,
            spec_pergunta_pendente: None,
            chave_p256_pinada: None,
        };
        validar_politica_rpc(&ctx, OperacaoPoliticaRpc::CompanionRpc { bancada_id })
            .map_err(|n| ErroCompanion::novo(n.codigo, n.motivo))?;
        Ok(bancs)
    }

    fn bancadas_visiveis(&self, autorizadas: &[String]) -> BancadasVisiveis {
        let bancadas_cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner()).bancadas.clone();
        let mut v = Vec::new();
        for b in bancadas_cfg {
            let Some(id) = ler_bancada_id_existente(&b.caminho) else { continue };
            if autorizadas.contains(&id)
                && self.bancada_habilitada_localmente(&id)
                && !eh_bancada_somente_local(&b.caminho)
            {
                v.push((id, b.caminho));
            }
        }
        v
    }

    fn ctx_companion(&self, par_pub: [u8; 32], bancada_id: &str) -> Result<CtxCompanion, ErroCompanion> {
        let bancs = self.politica_companion(par_pub, bancada_id)?;
        let visiveis = self.bancadas_visiveis(&bancs);
        let Some((_, caminho)) = visiveis.into_iter().find(|(id, _)| id == bancada_id) else {
            return Err(ErroCompanion::novo(
                "bancada_nao_encontrada",
                "bancada indisponível para o companion",
            ));
        };
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier).map_err(erro_interno)?;
        let companion_permitidas = self
            .cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .local
            .conversas_companion_permitidas
            .iter()
            .cloned()
            .collect();
        Ok(CtxCompanion {
            bancadas_autorizadas: bancs,
            caminho,
            dev,
            companion_permitidas,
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

    // ----- companion_hello -----

    fn hello_sync(&self, par_pub: [u8; 32], protocolo_versao: u32) -> Result<MensagemRpc, ErroCompanion> {
        let bancs = self.politica_companion(par_pub, "")?;
        if protocolo_versao != VERSAO_PROTOCOLO_COMPANION {
            return Err(ErroCompanion::novo(
                "protocolo_versao_nao_suportada",
                format!(
                    "versão {protocolo_versao} não suportada; este servidor fala a {VERSAO_PROTOCOLO_COMPANION}"
                ),
            ));
        }
        let visiveis = self.bancadas_visiveis(&bancs);
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier).map_err(erro_interno)?;
        let vigencia_ate = self.vigencia_do_par(&par_pub);
        Ok(MensagemRpc::CompanionHelloResp {
            ok: true,
            mandatario_device_id: dev.device_id,
            mandatario_nome: dev.nome,
            rota: self.rota_conexao_urgente(&par_pub).unwrap_or_default(),
            vigencia_ate,
            bancadas_autorizadas: visiveis.into_iter().map(|(id, _)| id).collect(),
            servidor_unix: agora_unix_secs(),
            erro: None,
            versao: VERSAO_PROTOCOLO_COMPANION,
            capacidades: CAPACIDADES_SERVIDOR.iter().map(|c| c.to_string()).collect(),
        })
    }

    // ----- conversa_listar -----

    fn ajudas_abertas_por_conversa(&self, visiveis: &BancadasVisiveis) -> HashMap<String, u32> {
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

    fn listar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        bancada_id: &str,
        limite: Option<u32>,
        deslocamento: Option<u32>,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, bancada_id)?;
        let visiveis = self.bancadas_visiveis(&ctx.bancadas_autorizadas);
        let conn = Self::abrir_banco_leitura(&ctx)?;
        let mut conversas =
            ler_conversas_para_listar(&conn, &ctx.dev.device_id, &ctx.companion_permitidas);
        let ajudas = self.ajudas_abertas_por_conversa(&visiveis);
        for c in &mut conversas {
            c.tem_workspace =
                resolver_workspace(Path::new(&ctx.caminho), &conn, c.item_id, &c.uuid).is_ok();
            if crate::conversa::na_memoria(&ctx.caminho, c.id)
                && let Ok((_, eventos)) = crate::conversa::resumo_para_rpc(&ctx.caminho, c.id)
            {
                let (perguntas, permissoes) = contar_pendencias_eventos(&eventos, true);
                c.pendencias = perguntas + permissoes;
            }
            c.pendencias += ajudas.get(&c.uuid).copied().unwrap_or(0);
        }
        let (pagina, proximo) = paginar_conversas(
            conversas,
            limite_efetivo(limite),
            deslocamento.unwrap_or(0) as usize,
        );
        Ok(MensagemRpc::ConversaListarResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            conversas: pagina,
            erro: None,
            proximo_deslocamento: proximo,
        })
    }

    // ----- conversa_explorar / conversa_arquivo_* -----

    /// Resolve `(sessão, raiz do workspace, conversa, partes do caminho)` comum a explorar e abrir arquivo.
    #[allow(clippy::type_complexity)]
    fn preparar_workspace(
        &self,
        par_pub: [u8; 32],
        bancada_id: &str,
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
            SessaoWorkspace,
            Vec<String>,
            bool,
        ),
        ErroCompanion,
    > {
        let ctx = self.ctx_companion(par_pub, bancada_id)?;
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
        let raiz = resolver_workspace(Path::new(&ctx.caminho), &conn, linha.item_id, &linha.uuid)?;
        let sessao = SessaoWorkspace {
            device_pub: par_pub,
            bancada_id: bancada_id.to_string(),
            conversa_uuid: conversa_uuid.to_string(),
            geracao: linha.mandatario_geracao,
        };
        let (partes, pasta_da_entrada) = match entrada_id {
            Some(id) => self.companion.resolver_entrada(id, &sessao)?,
            None => (normalizar_caminho_workspace(caminho_relativo)?, false),
        };
        Ok((ctx, conn, linha, conv_id, raiz, sessao, partes, pasta_da_entrada))
    }

    #[allow(clippy::too_many_arguments)]
    fn explorar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        bancada_id: &str,
        conversa_uuid: &str,
        caminho_relativo: &str,
        entrada_id: Option<&str>,
        geracao_esperada: Option<i64>,
        limite: Option<u32>,
        deslocamento: Option<u32>,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (ctx, _conn, _linha, conv_id, raiz, sessao, partes, _) = self.preparar_workspace(
            par_pub,
            bancada_id,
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
            if nome_excluido(&nome) || nome.ends_with('.') || nome.ends_with(' ') {
                continue;
            }
            let Ok(m) = std::fs::symlink_metadata(ent.path()) else { continue };
            if eh_link_ou_reparse(&m) || !(m.is_dir() || m.is_file()) {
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
            entradas.push(EntradaWorkspaceWire {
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
            crate::conversa::resumo_para_rpc(&ctx.caminho, conv_id)
                .map(|(_, ev)| arquivos_alterados(&ev, &raiz, 20))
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
        bancada_id: &str,
        conversa_uuid: &str,
        caminho_relativo: &str,
        entrada_id: Option<&str>,
        geracao_esperada: Option<i64>,
        incluir_diff: bool,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (ctx, _conn, _linha, conv_id, raiz, sessao, partes, _) = self.preparar_workspace(
            par_pub,
            bancada_id,
            conversa_uuid,
            geracao_esperada,
            entrada_id,
            caminho_relativo,
        )?;
        if partes.is_empty() {
            return Err(ErroCompanion::novo("nao_eh_arquivo", "o caminho não é um arquivo"));
        }
        let (abs, meta) = resolver_confinado(&raiz, &partes)?;
        if !meta.file_type().is_file() {
            return Err(ErroCompanion::novo("nao_eh_arquivo", "o alvo não é um arquivo regular"));
        }
        if meta.len() > MAX_BYTES_ARQUIVO_COMPANION {
            return Err(ErroCompanion::novo(
                "arquivo_grande",
                format!("arquivo acima do limite de {} MiB", MAX_BYTES_ARQUIVO_COMPANION / (1024 * 1024)),
            ));
        }
        let sha = sha256_arquivo(&abs).map_err(|_| ErroCompanion::novo("nao_encontrado", "arquivo ilegível"))?;
        let (tid, expira_em, total) = self.companion.abrir_transferencia(
            &sessao,
            &partes,
            meta.len(),
            &sha,
            meta.modified().ok(),
        )?;
        let rel = partes.join("/");
        let mime = mime_guess::from_path(&abs).first_or_octet_stream().essence_str().to_string();
        let (mut conteudo, mut dados_b64) = (None, None);
        if meta.len() <= LIMITE_INLINE_BYTES
            && let Ok(bytes) = std::fs::read(&abs)
            && bytes.len() as u64 == meta.len()
        {
            match String::from_utf8(bytes) {
                Ok(t) => conteudo = Some(t),
                Err(e) => dados_b64 = Some(b64(e.as_bytes())),
            }
        }
        let diff = if incluir_diff {
            crate::conversa::resumo_para_rpc(&ctx.caminho, conv_id)
                .ok()
                .and_then(|(_, ev)| diff_do_arquivo(&ev, &rel, &raiz))
        } else {
            None
        };
        Ok(MensagemRpc::ConversaArquivoAbrirResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            caminho_relativo: rel,
            tamanho: formatar_tamanho(meta.len()),
            mime: Some(mime),
            conteudo,
            dados_b64,
            diff,
            erro: None,
            codigo: None,
            transferencia_id: Some(tid),
            tamanho_bytes: Some(meta.len()),
            sha256: Some(sha),
            tamanho_chunk: Some(TAMANHO_CHUNK_COMPANION),
            total_chunks: Some(total),
            expira_em: Some(expira_em),
        })
    }

    fn chunk_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        transferencia_id: &str,
        indice: u64,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let sessao = self
            .companion
            .sessao_da_transferencia(transferencia_id, &par_pub)
            .ok_or_else(|| ErroCompanion::novo("transferencia_invalida", "transferência desconhecida"))?;
        // política + kill-switch + bancada autorizada/visível a cada chunk
        let ctx = self.ctx_companion(par_pub, &sessao.bancada_id)?;
        let conn = Self::abrir_banco_leitura(&ctx)?;
        let (_, linha) = Self::conversa_sob_mandato(&conn, &ctx, &sessao.conversa_uuid)?;
        let raiz = resolver_workspace(Path::new(&ctx.caminho), &conn, linha.item_id, &linha.uuid)?;
        let (dados, total) = self.companion.servir_chunk(
            transferencia_id,
            &par_pub,
            indice,
            linha.mandatario_geracao,
            &raiz,
        )?;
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

    fn plano_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        bancada_id: &str,
        conversa_uuid: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, bancada_id)?;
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

    fn visiveis_do_companion(&self, par_pub: [u8; 32], bancada_id: &str) -> Result<(CtxCompanion, BancadasVisiveis), ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, bancada_id)?;
        let visiveis = self.bancadas_visiveis(&ctx.bancadas_autorizadas);
        Ok((ctx, visiveis))
    }

    fn swarm_listar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        bancada_id: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (_ctx, visiveis) = self.visiveis_do_companion(par_pub, bancada_id)?;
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
        bancada_id: &str,
        canal_id: &str,
        apos_seq: Option<i64>,
        limite: Option<u32>,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (_ctx, visiveis) = self.visiveis_do_companion(par_pub, bancada_id)?;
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
        bancada_id: &str,
        canal_id: &str,
        texto: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (ctx, visiveis) = self.visiveis_do_companion(par_pub, bancada_id)?;
        let texto = texto.trim();
        if texto.is_empty() || texto.len() > 4000 {
            return Err(ErroCompanion::novo("texto_invalido", "a resposta deve ter de 1 a 4000 caracteres"));
        }
        if self.companion.ja_visto_request(request_uuid) {
            return Ok(MensagemRpc::SwarmCanalResponderResp {
                request_uuid: request_uuid.to_string(),
                ok: true,
                duplicata: true,
                erro: None,
            });
        }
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
        crate::conversa::chat::responder_ajudas_para_rpc(&ctx.caminho, canal, texto)
            .map_err(|e| ErroCompanion::novo("resposta_recusada", e.to_string()))?;
        self.companion.registrar_request(request_uuid);
        Ok(MensagemRpc::SwarmCanalResponderResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            duplicata: false,
            erro: None,
        })
    }

    // ----- despacho -----

    fn responder_rpc_companion_sync(&self, par_pub: [u8; 32], msg: MensagemRpc) -> Option<MensagemRpc> {
        Some(match msg {
            MensagemRpc::CompanionHello { protocolo_versao, .. } => {
                self.hello_sync(par_pub, protocolo_versao).unwrap_or_else(|e| {
                    MensagemRpc::CompanionHelloResp {
                        ok: false,
                        mandatario_device_id: String::new(),
                        mandatario_nome: String::new(),
                        rota: String::new(),
                        vigencia_ate: 0,
                        bancadas_autorizadas: Vec::new(),
                        servidor_unix: agora_unix_secs(),
                        erro: Some(e.texto()),
                        versao: 0,
                        capacidades: Vec::new(),
                    }
                })
            }
            MensagemRpc::ConversaListarReq { request_uuid, bancada_id, limite, deslocamento } => self
                .listar_sync(par_pub, &request_uuid, &bancada_id, limite, deslocamento)
                .unwrap_or_else(|e| MensagemRpc::ConversaListarResp {
                    request_uuid,
                    ok: false,
                    conversas: Vec::new(),
                    erro: Some(e.texto()),
                    proximo_deslocamento: None,
                }),
            MensagemRpc::ConversaExplorarReq {
                request_uuid,
                bancada_id,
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
                    &bancada_id,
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
                bancada_id,
                conversa_uuid,
                caminho_relativo,
                incluir_diff,
                entrada_id,
                geracao_esperada,
            } => self
                .abrir_arquivo_sync(
                    par_pub,
                    &request_uuid,
                    &bancada_id,
                    &conversa_uuid,
                    &caminho_relativo,
                    entrada_id.as_deref(),
                    geracao_esperada,
                    incluir_diff,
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
            MensagemRpc::ConversaPlanoReq { request_uuid, bancada_id, conversa_uuid } => self
                .plano_sync(par_pub, &request_uuid, &bancada_id, &conversa_uuid)
                .unwrap_or_else(|e| MensagemRpc::ConversaPlanoResp {
                    request_uuid,
                    ok: false,
                    plano: Vec::new(),
                    tarefas: Vec::new(),
                    erro: Some(e.texto()),
                }),
            MensagemRpc::SwarmCanaisListarReq { request_uuid, bancada_id } => self
                .swarm_listar_sync(par_pub, &request_uuid, &bancada_id)
                .unwrap_or_else(|e| MensagemRpc::SwarmCanaisListarResp {
                    request_uuid,
                    ok: false,
                    canais: Vec::new(),
                    erro: Some(e.texto()),
                }),
            MensagemRpc::SwarmCanalLerReq { request_uuid, bancada_id, canal_id, apos_seq, limite } => self
                .swarm_ler_sync(par_pub, &request_uuid, &bancada_id, &canal_id, apos_seq, limite)
                .unwrap_or_else(|e| MensagemRpc::SwarmCanalLerResp {
                    request_uuid,
                    ok: false,
                    canal_id,
                    mensagens: Vec::new(),
                    erro: Some(e.texto()),
                }),
            MensagemRpc::SwarmCanalResponderReq { request_uuid, bancada_id, canal_id, texto } => self
                .swarm_responder_sync(par_pub, &request_uuid, &bancada_id, &canal_id, &texto)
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
            MensagemRpc::SinalAtencaoAssinar { bancada_id, apos_cursor } => {
                self.assinar_atencao(par_pub, bancada_id, apos_cursor, tx_out).await;
                return;
            }
            MensagemRpc::SinalAtencaoAck { bancada_id, cursor } => {
                // o ack só vale com a política em dia (kill-switch/bancada), como qualquer RPC
                if self.politica_companion(par_pub, &bancada_id).is_ok() {
                    self.companion.registrar_ack(&par_pub, &bancada_id, cursor);
                }
                return;
            }
            _ => {}
        }
        let g = Arc::clone(self);
        let resp = tokio::task::spawn_blocking(move || g.responder_rpc_companion_sync(par_pub, msg)).await;
        if let Ok(Some(r)) = resp
            && let Ok(bytes) = serde_json::to_vec(&r)
        {
            let _ = tx_out.send(bytes).await;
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
        let mut visiveis_por_bancada: HashMap<String, BancadasVisiveis> = HashMap::new();
        let mut vistos = std::collections::HashSet::new();
        for (par_pub, bid) in alvos {
            if !vistos.insert(bid.clone()) {
                continue;
            }
            let Ok(ctx) = self.ctx_companion(par_pub, &bid) else { continue };
            escopo.insert(bid.clone());
            visiveis_por_bancada.insert(bid.clone(), self.bancadas_visiveis(&ctx.bancadas_autorizadas));
            let Ok(conn) = Self::abrir_banco_leitura(&ctx) else { continue };
            let conversas = ler_conversas_para_listar(&conn, &ctx.dev.device_id, &ctx.companion_permitidas);
            for c in conversas {
                let viva = crate::conversa::na_memoria(&ctx.caminho, c.id);
                if c.pendencias == 0 && !viva {
                    continue;
                }
                let Ok((_, eventos)) = crate::conversa::resumo_para_rpc(&ctx.caminho, c.id) else {
                    continue;
                };
                for (tipo, idx, titulo, payload) in pendencias_de_conversa(&eventos, viva, &c.uuid) {
                    let eid = evento_id_pendencia(tipo, &bid, &c.uuid, idx);
                    vigentes.insert(eid.clone());
                    self.companion
                        .publicar_sinal(&bid, tipo, &c.uuid, &titulo, &eid, false, Some(payload));
                }
            }
        }
        // pedidos de ajuda do Swarm (um por mensagem), atribuídos à bancada de quem pediu
        let acesso = self.sync_chat.lock().unwrap_or_else(|e| e.into_inner()).acesso();
        let todas: Vec<(String, BancadasVisiveis)> = visiveis_por_bancada.into_iter().collect();
        if let Some((_, visiveis)) = todas.first() {
            let visiveis = visiveis.clone();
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
                    if muuid.is_empty() || !canal_visivel(c, canal, &visiveis).unwrap_or(false) {
                        continue;
                    }
                    let cuuid: String = c.query_row("SELECT uuid FROM canais WHERE id = ?1", [canal], |r| r.get(0))?;
                    saida.push((muuid, cuuid, texto, bid));
                }
                Ok(saida)
            });
            for (muuid, cuuid, texto, bid) in ajudas.unwrap_or_default() {
                let bid = if bid.is_empty() { todas[0].0.clone() } else { bid };
                if !escopo.contains(&bid) {
                    continue;
                }
                let eid = format!("ajuda:{muuid}");
                vigentes.insert(eid.clone());
                let titulo: String = texto.chars().take(120).collect();
                self.companion.publicar_sinal(
                    &bid,
                    "ajuda",
                    &cuuid,
                    &titulo,
                    &eid,
                    false,
                    Some(json!({ "canal_id": cuuid, "mensagem_uuid": muuid })),
                );
            }
        }
        for ant in self.companion.abertos_fora_de(&escopo, &vigentes) {
            self.companion.publicar_sinal(
                &ant.bancada_id,
                &ant.pendencia_tipo,
                &ant.destino,
                &ant.titulo,
                &ant.evento_id,
                true,
                ant.payload.clone(),
            );
        }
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
        bancada_id: String,
        apos_cursor: i64,
        tx_out: &mpsc::Sender<Vec<u8>>,
    ) {
        let g = Arc::clone(self);
        let bid = bancada_id.clone();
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
        let chave = (par_pub, bancada_id.clone());
        let tx_stream = tx_out.clone();
        let fraco = Arc::downgrade(self);
        let bid_task = bancada_id.clone();
        let task = tokio::spawn(async move {
            let mut ultimo = apos;
            let enviar = |item: &SinalAtencaoItem| {
                serde_json::to_vec(&MensagemRpc::SinalAtencao {
                    cursor: item.cursor,
                    evento_id: item.evento_id.clone(),
                    bancada_id: item.bancada_id.clone(),
                    pendencia_tipo: item.pendencia_tipo.clone(),
                    destino: item.destino.clone(),
                    titulo: item.titulo.clone(),
                    resolvido: item.resolvido,
                    payload: item.payload.clone(),
                })
                .ok()
            };
            let mut vivo = true;
            // snapshot/replay
            let Some(g) = fraco.upgrade() else { return };
            // varredura imediata para o snapshot refletir o que está aberto agora
            let g_v = Arc::clone(&g);
            let _ = tokio::task::spawn_blocking(move || g_v.varrer_atencao_sync()).await;
            for item in g.companion.sinais_desde(&bid_task, ultimo) {
                if let Some(b) = enviar(&item) {
                    if tx_stream.send(b).await.is_err() {
                        vivo = false;
                        break;
                    }
                    ultimo = ultimo.max(item.cursor);
                }
            }
            drop(g);
            while vivo {
                match rx.recv().await {
                    Ok(item) => {
                        if item.cursor <= ultimo
                            || !(item.bancada_id == bid_task || item.bancada_id.is_empty())
                        {
                            continue;
                        }
                        if let Some(b) = enviar(&item) {
                            if tx_stream.send(b).await.is_err() {
                                break;
                            }
                            ultimo = item.cursor;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let Some(g) = fraco.upgrade() else { break };
                        for item in g.companion.sinais_desde(&bid_task, ultimo) {
                            if let Some(b) = enviar(&item) {
                                if tx_stream.send(b).await.is_err() {
                                    return;
                                }
                                ultimo = ultimo.max(item.cursor);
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
            .insert(chave, (sub_id, task.abort_handle()));
        if let Some((_, h)) = antiga {
            h.abort();
        }
        self.garantir_poller_atencao();
    }

    /// Kill-switch ligado: derruba na hora as assinaturas de streaming (`conversa_assinar`/`sinal_atencao_assinar`)
    /// e as transferências de arquivo em andamento das sessões `Companion`.
    pub(super) fn encerrar_sessoes_companion(&self) {
        for pk in self.pares_companion_conectados() {
            self.cancelar_assinaturas_rpc_do_par(&pk);
        }
        self.companion.cancelar_assinantes_atencao(None);
        self.companion.cancelar_todas_transferencias();
    }
}

/// O canal do chat (`id` interno) é visível ao Companion? Nunca `privado_local` e nunca com membro de bancada que ele
/// não enxerga (não autorizada, oculta ou privada).
fn canal_visivel(c: &Connection, canal: i64, visiveis: &BancadasVisiveis) -> crate::db::Res<bool> {
    if crate::conversa::chat::canal_privado_local_para_rpc(c, canal)? {
        return Ok(false);
    }
    let membros = crate::conversa::chat::banco::membros_historicos(c, canal)?;
    for a in membros {
        let bid: String = c
            .query_row("SELECT bancada_id FROM agentes WHERE id = ?1", [a.id], |r| r.get(0))
            .unwrap_or_default();
        let ok = (!bid.is_empty() && visiveis.iter().any(|(id, _)| *id == bid))
            || visiveis.iter().any(|(_, cam)| crate::bancada::mesmo_caminho(cam, &a.bancada));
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
    fn caminhos_do_workspace() {
        assert!(normalizar_caminho_workspace("").unwrap().is_empty());
        assert_eq!(normalizar_caminho_workspace("a/b.txt").unwrap(), vec!["a", "b.txt"]);
        for ruim in [
            "..", "../x", "a/../b", "/etc/passwd", "a\\b", "C:/x", "a:b", "x\0y", "a//b", "a/",
            ".git/config", "node_modules/x", "Target/debug", ".atelier-versoes/x", "COFRE.DB",
            "cofre.db-wal", "a/.atelier-quarentena", "arq.", "arq ",
        ] {
            assert!(normalizar_caminho_workspace(ruim).is_err(), "deveria recusar {ruim:?}");
        }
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

    #[test]
    fn paginacao_prioriza_pendencias() {
        let mk = |u: &str, p: u32, t: &str| ConversaParaListar {
            id: 0,
            item_id: None,
            uuid: u.into(),
            titulo: u.into(),
            mandatario_device_id: "d".into(),
            mandatario_geracao: 1,
            em_andamento: false,
            tem_workspace: false,
            tem_plano: false,
            pendencias: p,
            atualizada_em: t.into(),
            companion_permitido: false,
        };
        let (pag, prox) = paginar_conversas(
            vec![mk("a", 0, "2026-01-03"), mk("b", 2, "2026-01-01"), mk("c", 1, "2026-01-02")],
            2,
            0,
        );
        assert_eq!(pag.iter().map(|c| c.conversa_uuid.as_str()).collect::<Vec<_>>(), ["b", "c"]);
        assert_eq!(prox, Some(2));
    }
}
