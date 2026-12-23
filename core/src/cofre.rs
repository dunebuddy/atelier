//! Cofre de segredos da bancada: `<bancada>/cofre.db`, um SQLite criptografado inteiro (SQLite3 Multiple Ciphers,
//! cifra ChaCha20-Poly1305; veja `vendor/README.md`). Quem copiar o disco não lê nada, nem o nome dos segredos.
//!
//! ## Separação estrita de chaves e chaveiro por `bancada_id`
//!
//! - A chave local do SQLite3MC (cifra em repouso em disco) é **100% separada** de `K_cofre_sync` (chaves de rede).
//! - No cofre do sistema (`atelier-cofre`), a chave local é indexada por `"bancada:<bancada_id>"`, lido em modo
//!   somente leitura (`SQLITE_OPEN_READ_ONLY`) de `<bancada>/atelier.db` (`sync_meta['bancada_id']`), com migração
//!   transparente da conta legada por caminho normalizado para preservar cofres existentes e permitir mover/renomear
//!   a pasta da bancada sem perder acesso.
//! - Todo o estado de sincronização do cofre (`cofre_sync_meta`, `cofre_sync_ops`, `cofre_sync_tombstones` e
//!   `cofre_sync_watermarks`) vive **exclusivamente dentro do próprio `<bancada>/cofre.db` cifrado** — jamais em
//!   `atelier.db` ou `sync_ops`.
//!
//! Cada segredo tem nome (descritivo), descrição, chave (o identificador, ex.: `client_secret`), valor e o documento
//! que o gerou (código). O valor só sai por `valor()`: listar nunca traz o valor e nenhuma mensagem de erro inclui
//! o valor de um segredo.

use crate::chaveiro_so::{Disjuntor, ErroSo, MSG_TRANCADO};
#[cfg(not(test))]
use crate::chaveiro_so::{ChaveiroSo, ChaveiroSoGlobal};
use crate::db::{Erro, Res};
use crate::sync::identidade::{
    Autor, DeviceLocal, Hlc, agora_ms, comparar_lww, validar_hlc_remoto,
};
use crate::sync::log::calcular_objeto_tag;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{self, AtomicU64};
#[cfg(not(test))]
use std::sync::LazyLock;
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

pub const ARQUIVO: &str = "cofre.db";
#[cfg(not(test))]
const SERVICO: &str = crate::contratos_v1::CHAVEIRO_COFRE_SERVICO;
const VERSAO_SCHEMA_COFRE: i64 = 1;
const PREFIXO_META_PEER_ENCARNACAO: &str = "wm_peer_encarnacao:";
const PREFIXO_META_TX_SEQ: &str = "wm_tx_seq:";

#[derive(Serialize, Clone, Debug)]
pub struct Segredo {
    pub id: i64,
    pub uuid: String,
    pub nome: String,
    pub descricao: String,
    pub chave: String,
    /// código do documento que gerou o segredo (sem #)
    pub documento: Option<String>,
    pub criado_em: String,
    pub atualizado_em: String,
}

/// Operação registrada no log cifrado `cofre_sync_ops` dentro de `<bancada>/cofre.db`.
///
/// Implementa [`fmt::Debug`] manualmente ocultando `payload_json` para jamais vazar o valor
/// de um segredo em logs ou mensagens de diagnóstico.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct OpCofre {
    pub seq: i64,
    pub op_id: String,
    pub hlc: String,
    pub device_id: String,
    pub entidade_uuid: String,
    pub objeto_tag: Vec<u8>,
    pub tipo_op: String,
    pub payload_json: String,
    pub autor_json: String,
    pub origem: String,
    pub assinatura: Option<Vec<u8>>,
    pub criado_em: String,
}

impl fmt::Debug for OpCofre {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpCofre")
            .field("seq", &self.seq)
            .field("op_id", &self.op_id)
            .field("hlc", &self.hlc)
            .field("device_id", &self.device_id)
            .field("entidade_uuid", &self.entidade_uuid)
            .field("tipo_op", &self.tipo_op)
            .field("origem", &self.origem)
            .field("payload_json", &"<oculto>")
            .finish()
    }
}

/// Metadados de sincronização persistidos em `cofre_sync_meta` dentro de `<bancada>/cofre.db`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MetaSyncCofre {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub ultimo_hlc: String,
    pub poda_epoca: i64,
    pub poda_cutoff_hlc: String,
    pub encarnacao_id: String,
}

/// Watermark de recebimento do cofre por dispositivo par (`cofre_sync_watermarks`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WatermarkCofre {
    pub par_device_id: String,
    pub ultimo_seq_recebido: i64,
    pub ultimo_hlc: String,
    pub atualizado_em: String,
}

/// Resultado determinístico da aplicação de uma [`OpCofre`] remota.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultadoAplicacaoCofre {
    Aplicada { id_local: Option<i64> },
    IgnoradaDuplicata,
    IgnoradaAntigaOuTombstone,
}

fn erro(e: impl fmt::Display) -> Erro {
    Erro::Invalido(format!("cofre: {e}"))
}

// ---------- chave zerável em RAM + cache ----------

/// Wrapper de chave de 256 bits zerada com escrita volátil + barreira de memória no `Drop`.
/// Funciona sem depender da crate opcional `zeroize` (mantendo `atelier-mcp` 100% sem `rede`).
struct ChaveEmRam([u8; 32]);

impl ChaveEmRam {
    fn nova(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    fn de_slice(bytes: &[u8]) -> Res<Self> {
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| erro("a chave do cofre deve ter 32 bytes"))?;
        Ok(Self(arr))
    }

    fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn clonar(&self) -> Self {
        Self(self.0)
    }
}

impl Drop for ChaveEmRam {
    fn drop(&mut self) {
        for b in &mut self.0 {
            // SAFETY: `b` é referência mutável válida para um `u8` dentro de `self.0`.
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        atomic::compiler_fence(atomic::Ordering::SeqCst);
    }
}

impl fmt::Debug for ChaveEmRam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChaveEmRam(<oculto>)")
    }
}

static CACHE_CHAVES: OnceLock<Mutex<HashMap<String, ChaveEmRam>>> = OnceLock::new();

fn cache_chaves() -> &'static Mutex<HashMap<String, ChaveEmRam>> {
    CACHE_CHAVES.get_or_init(|| Mutex::new(HashMap::new()))
}

static PASTAS_ISOLADAS: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
static STORE_CHAVES_ISOLADAS: OnceLock<Mutex<HashMap<(PathBuf, String), ChaveEmRam>>> =
    OnceLock::new();

fn store_chaves_isoladas() -> &'static Mutex<HashMap<(PathBuf, String), ChaveEmRam>> {
    STORE_CHAVES_ISOLADAS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Registra uma pasta temporária isolada (uso exclusivo em testes de integração E2E):
/// qualquer bancada sob `pasta` usa chaves SQLite3MC em memória isoladas por `(pasta, conta)`
/// e `DeviceLocal::carregar_ou_criar_em(pasta)`, sem jamais tocar no chaveiro do sistema,
/// em `~/atelier` nem em `ATELIER_HOME`.
pub fn registrar_pasta_isolada(pasta: &Path) {
    let lista = PASTAS_ISOLADAS.get_or_init(|| Mutex::new(Vec::new()));
    let mut g = lista.lock().unwrap_or_else(|e| e.into_inner());
    let alvo = pasta.to_path_buf();
    if !g.iter().any(|p| p == &alvo) {
        g.push(alvo);
    }
}

/// Remove uma pasta isolada registrada e zera da RAM todas as suas chaves do cofre.
pub fn desregistrar_pasta_isolada(pasta: &Path) {
    if let Some(lista) = PASTAS_ISOLADAS.get() {
        let mut g = lista.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|p| p != pasta);
    }
    if let Some(store) = STORE_CHAVES_ISOLADAS.get() {
        let mut s = store.lock().unwrap_or_else(|e| e.into_inner());
        s.retain(|(p, _), _| p != pasta);
    }
}

fn encontrar_pasta_isolada(workspace: &str) -> Option<PathBuf> {
    let lista = PASTAS_ISOLADAS.get()?;
    let caminho = Path::new(workspace);
    let g = lista.lock().unwrap_or_else(|e| e.into_inner());
    g.iter()
        .filter(|base| caminho.starts_with(base))
        .max_by_key(|base| base.as_os_str().len())
        .cloned()
}

fn chave_no_store_isolado(pasta: &Path, primaria: &str, legada: &str) -> Res<ChaveEmRam> {
    let mut store = store_chaves_isoladas()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let k_prim = (pasta.to_path_buf(), primaria.to_string());
    if let Some(k) = store.get(&k_prim) {
        return Ok(k.clonar());
    }
    if primaria != legada {
        let k_leg_key = (pasta.to_path_buf(), legada.to_string());
        if let Some(k_leg) = store.get(&k_leg_key).map(ChaveEmRam::clonar) {
            store.insert(k_prim, k_leg.clonar());
            return Ok(k_leg);
        }
    }
    let k = nova_chave()?;
    store.insert(k_prim, k.clonar());
    Ok(k)
}

#[cfg(test)]
static STORE_CHAVES_TESTE: OnceLock<Mutex<HashMap<String, ChaveEmRam>>> = OnceLock::new();

#[cfg(test)]
fn store_chaves_teste() -> &'static Mutex<HashMap<String, ChaveEmRam>> {
    STORE_CHAVES_TESTE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Remove do cache em RAM a chave local do cofre desta bancada (chamada em `importar_chave`).
pub fn invalidar_cache_chave(workspace: &str) {
    let primaria = conta_primaria(workspace);
    let legada = conta(workspace);
    let mut guarda = cache_chaves().lock().unwrap_or_else(|e| e.into_inner());
    guarda.remove(&primaria);
    guarda.remove(&legada);
}

/// Remove e zera todas as chaves em cache na RAM (útil em testes e bloqueio de sessão).
pub fn limpar_cache_chaves() {
    let mut guarda = cache_chaves().lock().unwrap_or_else(|e| e.into_inner());
    guarda.clear();
}

// ---------- resolução de conta e armazenamento da chave local ----------

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Conta legada da chave no cofre do sistema: caminho da bancada normalizado.
fn conta(workspace: &str) -> String {
    workspace
        .trim()
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_lowercase()
}

/// Lê `sync_meta['bancada_id']` diretamente de `<bancada>/atelier.db` em modo `SQLITE_OPEN_READ_ONLY`,
/// sem nunca criar nem migrar `atelier.db`. Retorna `None` se o banco não existir ou ainda não tiver `bancada_id`.
fn ler_workspace_id_somente_leitura(workspace: &str) -> Option<String> {
    let arq = Path::new(workspace).join(crate::workspace::ARQUIVO_BANCO);
    if !arq.exists() {
        return None;
    }
    let conn = Connection::open_with_flags(
        &arq,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let val: Option<String> = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = ?1",
            [crate::contratos_v1::META_CHAVE_WORKSPACE_ID_SQL],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Conta primária no serviço `atelier-cofre`: `"bancada:<bancada_id>"` quando `atelier.db`
/// possui `bancada_id`, com fallback para o cálculo legado por caminho normalizado.
fn conta_primaria(workspace: &str) -> String {
    match ler_workspace_id_somente_leitura(workspace) {
        Some(bid) => crate::contratos_v1::conta_chaveiro_cofre(&bid),
        None => conta(workspace),
    }
}

fn arquivo_da_conta_em(pasta_atelier: &Path, conta_str: &str) -> PathBuf {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in conta_str.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    pasta_atelier
        .join("cofre-chaves")
        .join(format!("{h:016x}.chave"))
}

fn nova_chave() -> Res<ChaveEmRam> {
    let mut k = [0u8; 32];
    getrandom::getrandom(&mut k).map_err(erro)?;
    Ok(ChaveEmRam::nova(k))
}

#[cfg(test)]
fn gravar_arquivo_chave(p: &Path, k: &ChaveEmRam) -> Res<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(erro)?;
    }
    std::fs::write(p, k.as_bytes()).map_err(erro)
}

/// Lê somente-leitura um arquivo legado pré-existente em `<pasta_atelier>/cofre-chaves/<fnv64>.chave`.
/// Jamais cria diretórios nem grava arquivos em disco.
fn ler_arquivo_legado_existente(pasta_atelier: &Path, conta_str: &str) -> Res<Option<ChaveEmRam>> {
    let p = arquivo_da_conta_em(pasta_atelier, conta_str);
    match std::fs::read(&p) {
        Ok(b) if b.len() == 32 => Ok(Some(ChaveEmRam::de_slice(&b)?)),
        Ok(_) => Err(erro(format!(
            "o arquivo de chave legado {} não tem 32 bytes",
            p.display()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(erro(e)),
    }
}

enum ResChaveiro {
    Encontrado(Vec<u8>),
    NaoEncontrado,
    Erro(String),
}

trait BackendChaveiroLocal {
    fn ler(&self, conta: &str) -> ResChaveiro;
    fn gravar(&self, conta: &str, segredo: &[u8]) -> Result<(), String>;
}

const MSG_CHAVEIRO_INDISPONIVEL: &str =
    "chaveiro do sistema indisponível; não é seguro gravar a chave do cofre em arquivo";

/// Resolve a chave local do cofre exclusivamente no chaveiro do sistema:
/// - Erro diferente de `NoEntry` → falha explícita sem fallback silencioso em arquivo;
/// - `NoEntry` em `"bancada:<bancada_id>"` → tenta promover conta legada no chaveiro ou
///   arquivo legado pré-existente (`cofre-chaves/<fnv64>.chave`, migração única `<= v0.4.8`)
///   diretamente para `"bancada:<bancada_id>"` no chaveiro nativo;
/// - Somente quando não existe nem no chaveiro nem em arquivo legado pré-existente gera chave nova
///   e grava no chaveiro nativo.
fn resolver_chave_no_chaveiro(
    backend: &dyn BackendChaveiroLocal,
    primaria: &str,
    legada: &str,
    pasta_atelier: &Path,
) -> Res<ChaveEmRam> {
    match backend.ler(primaria) {
        ResChaveiro::Encontrado(b) if b.len() == 32 => return ChaveEmRam::de_slice(&b),
        ResChaveiro::Encontrado(_) => {
            return Err(erro("a chave guardada no chaveiro não tem 32 bytes"));
        }
        ResChaveiro::NaoEncontrado => {}
        ResChaveiro::Erro(e) => {
            return Err(erro(format!("{MSG_CHAVEIRO_INDISPONIVEL} ({e})")));
        }
    }

    if primaria != legada {
        match backend.ler(legada) {
            ResChaveiro::Encontrado(b) if b.len() == 32 => {
                let k = ChaveEmRam::de_slice(&b)?;
                backend
                    .gravar(primaria, k.as_bytes())
                    .map_err(|e| erro(format!("{MSG_CHAVEIRO_INDISPONIVEL} ({e})")))?;
                return Ok(k);
            }
            ResChaveiro::Encontrado(_) => {
                return Err(erro("a chave legada guardada no chaveiro não tem 32 bytes"));
            }
            ResChaveiro::NaoEncontrado => {}
            ResChaveiro::Erro(e) => {
                return Err(erro(format!("{MSG_CHAVEIRO_INDISPONIVEL} ({e})")));
            }
        }
    }

    // Migração única (somente leitura) de arquivo legado pré-existente (`<= v0.4.8`)
    // para o chaveiro nativo em `"bancada:<bancada_id>"` — sem jamais criar novos arquivos.
    if let Some(k) = ler_arquivo_legado_existente(pasta_atelier, primaria)? {
        backend
            .gravar(primaria, k.as_bytes())
            .map_err(|e| erro(format!("{MSG_CHAVEIRO_INDISPONIVEL} ({e})")))?;
        return Ok(k);
    }
    if primaria != legada
        && let Some(k) = ler_arquivo_legado_existente(pasta_atelier, legada)?
    {
        backend
            .gravar(primaria, k.as_bytes())
            .map_err(|e| erro(format!("{MSG_CHAVEIRO_INDISPONIVEL} ({e})")))?;
        return Ok(k);
    }

    let k = nova_chave()?;
    backend
        .gravar(primaria, k.as_bytes())
        .map_err(|e| erro(format!("{MSG_CHAVEIRO_INDISPONIVEL} ({e})")))?;
    Ok(k)
}

#[cfg(test)]
/// Lê ou cria a chave em `<pasta_atelier>/cofre-chaves/` apenas em builds de teste.
fn chave_do_arquivo_em(
    pasta_atelier: &Path,
    primaria: &str,
    legada: &str,
) -> Res<ChaveEmRam> {
    if let Some(k) = ler_arquivo_legado_existente(pasta_atelier, primaria)? {
        return Ok(k);
    }
    if primaria != legada
        && let Some(k) = ler_arquivo_legado_existente(pasta_atelier, legada)?
    {
        let p_prim = arquivo_da_conta_em(pasta_atelier, primaria);
        gravar_arquivo_chave(&p_prim, &k)?;
        return Ok(k);
    }
    let k = nova_chave()?;
    let p_prim = arquivo_da_conta_em(pasta_atelier, primaria);
    gravar_arquivo_chave(&p_prim, &k)?;
    Ok(k)
}

/// Cache negativo do chaveiro do SO para o cofre: depois de uma falha (trancado/indisponível) bloqueia novas
/// consultas por 30s, 60s, 120s e 300s, para `abrir_com_device`, sync de cofre e `librarian_cliente` nunca
/// martelarem o chaveiro.
#[cfg(not(test))]
static DISJUNTOR_COFRE: LazyLock<Disjuntor> = LazyLock::new(Disjuntor::novo);

/// Single-flight: no máximo uma resolução de chave no chaveiro por vez; as demais esperam e reaproveitam
/// a chave que entrou no cache em RAM (ou o erro que abriu o disjuntor).
#[cfg(not(test))]
static VOO_UNICO_COFRE: Mutex<()> = Mutex::new(());

/// Abre/escala o disjuntor: chaveiro só trancado (`MSG_TRANCADO` na mensagem) fica com teto de 60s; qualquer
/// outra falha segue 30s → 60s → 120s → 300s.
fn registrar_falha_chaveiro(disjuntor: &Disjuntor, msg: String) {
    if msg.contains(MSG_TRANCADO) {
        disjuntor.registrar_falha_de(&ErroSo::Trancado, msg);
    } else {
        disjuntor.registrar_falha(msg);
    }
}

/// Libera o cache negativo do chaveiro do cofre (ação explícita do usuário: "tentar de novo").
pub fn liberar_disjuntor_chaveiro() {
    #[cfg(not(test))]
    DISJUNTOR_COFRE.resetar();
}

#[cfg(not(test))]
struct ChaveiroNativoLocal;

#[cfg(not(test))]
impl BackendChaveiroLocal for ChaveiroNativoLocal {
    fn ler(&self, conta: &str) -> ResChaveiro {
        match ChaveiroSoGlobal.ler(SERVICO, conta) {
            Ok(Some(b)) => ResChaveiro::Encontrado(b),
            Ok(None) => ResChaveiro::NaoEncontrado,
            Err(e) => ResChaveiro::Erro(e.to_string()),
        }
    }

    fn gravar(&self, conta: &str, segredo: &[u8]) -> Result<(), String> {
        ChaveiroSoGlobal
            .gravar(SERVICO, conta, segredo)
            .map_err(|e| e.to_string())
    }
}

/// Resolve a chave com cache negativo e single-flight por cima do chaveiro:
/// 1. disjuntor aberto → devolve o erro cacheado sem tocar o backend;
/// 2. toma o voo único e reconfere cache em RAM e disjuntor (quem chegou depois não repete a consulta);
/// 3. resolve; falha do chaveiro abre/escala o disjuntor, sucesso fecha.
fn resolver_chave_protegida(
    disjuntor: &Disjuntor,
    voo_unico: &Mutex<()>,
    em_cache: &dyn Fn() -> Option<ChaveEmRam>,
    guardar_em_cache: &dyn Fn(&ChaveEmRam),
    backend: &dyn BackendChaveiroLocal,
    primaria: &str,
    legada: &str,
    pasta_atelier: &Path,
) -> Res<ChaveEmRam> {
    if let Some(msg) = disjuntor.bloqueio() {
        return Err(erro(msg));
    }
    let _voo = voo_unico.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = em_cache() {
        return Ok(k);
    }
    if let Some(msg) = disjuntor.bloqueio() {
        return Err(erro(msg));
    }
    match resolver_chave_no_chaveiro(backend, primaria, legada, pasta_atelier) {
        Ok(k) => {
            guardar_em_cache(&k);
            disjuntor.registrar_sucesso();
            Ok(k)
        }
        Err(e) => {
            let msg = e.to_string();
            if msg.contains(MSG_CHAVEIRO_INDISPONIVEL) {
                registrar_falha_chaveiro(disjuntor, msg);
            }
            Err(e)
        }
    }
}

#[cfg(not(test))]
fn chave_do_sistema(
    primaria: String,
    legada: String,
    pasta_atelier: PathBuf,
) -> Res<ChaveEmRam> {
    // Sem thread por chamada: o chaveiro do SO tem uma thread dedicada (`atelier-chaveiro`) com fila limitada.
    let em_cache = || {
        cache_chaves()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&primaria)
            .map(ChaveEmRam::clonar)
    };
    let guardar_em_cache = |k: &ChaveEmRam| {
        cache_chaves()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(primaria.clone(), k.clonar());
    };
    resolver_chave_protegida(
        &DISJUNTOR_COFRE,
        &VOO_UNICO_COFRE,
        &em_cache,
        &guardar_em_cache,
        &ChaveiroNativoLocal,
        &primaria,
        &legada,
        &pasta_atelier,
    )
}

#[cfg(test)]
fn chave_no_store_teste(primaria: &str, legada: &str) -> Res<ChaveEmRam> {
    let mut store = store_chaves_teste().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = store.get(primaria) {
        return Ok(k.clonar());
    }
    if primaria != legada
        && let Some(k_leg) = store.get(legada).map(ChaveEmRam::clonar)
    {
        store.insert(primaria.to_string(), k_leg.clonar());
        return Ok(k_leg);
    }
    let k = nova_chave()?;
    store.insert(primaria.to_string(), k.clonar());
    Ok(k)
}

/// A chave local SQLite3MC do cofre desta bancada (cria na primeira vez; usa cache RAM zerável).
fn chave(workspace: &str) -> Res<ChaveEmRam> {
    let primaria = conta_primaria(workspace);
    let legada = conta(workspace);

    if let Some(pasta_iso) = encontrar_pasta_isolada(workspace) {
        return chave_no_store_isolado(&pasta_iso, &primaria, &legada);
    }

    {
        let guarda = cache_chaves().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = guarda.get(&primaria) {
            return Ok(k.clonar());
        }
    }

    let k = {
        #[cfg(test)]
        {
            // Em testes unitários, `ATELIER_COFRE_CHAVE=arquivo` fica restrito a `#[cfg(test)]`;
            // por padrão usa store em memória sem tocar o chaveiro real nem `~/atelier`.
            if std::env::var("ATELIER_COFRE_CHAVE").is_ok_and(|v| v == "arquivo") {
                let pasta_atelier = crate::workspace::pasta_atelier();
                chave_do_arquivo_em(&pasta_atelier, &primaria, &legada)?
            } else {
                chave_no_store_teste(&primaria, &legada)?
            }
        }
        #[cfg(not(test))]
        {
            // Em produção: zero fallback silencioso em arquivo e `ATELIER_COFRE_CHAVE=arquivo` ignorado.
            let pasta_atelier = crate::workspace::pasta_atelier();
            chave_do_sistema(primaria.clone(), legada.clone(), pasta_atelier)?
        }
    };

    let mut guarda = cache_chaves().lock().unwrap_or_else(|e| e.into_inner());
    guarda.insert(primaria, k.clonar());
    Ok(k)
}

/// Grava a chave local SQLite3MC desta bancada sob a conta primária (`"bancada:<bancada_id>"` ou legada)
/// e invalida o cache em RAM.
fn guardar_chave(workspace: &str, k: &ChaveEmRam) -> Res<()> {
    let primaria = conta_primaria(workspace);

    if let Some(pasta_iso) = encontrar_pasta_isolada(workspace) {
        let mut store = store_chaves_isoladas()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        store.insert((pasta_iso, primaria), k.clonar());
        return Ok(());
    }

    #[cfg(test)]
    {
        if std::env::var("ATELIER_COFRE_CHAVE").is_ok_and(|v| v == "arquivo") {
            let pasta_atelier = crate::workspace::pasta_atelier();
            let p = arquivo_da_conta_em(&pasta_atelier, &primaria);
            gravar_arquivo_chave(&p, k)?;
        } else {
            let mut store = store_chaves_teste().lock().unwrap_or_else(|e| e.into_inner());
            store.insert(primaria, k.clonar());
        }
        invalidar_cache_chave(workspace);
        return Ok(());
    }

    #[cfg(not(test))]
    {
        if let Some(msg) = DISJUNTOR_COFRE.bloqueio() {
            return Err(erro(msg));
        }
        let _voo = VOO_UNICO_COFRE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(msg) = DISJUNTOR_COFRE.bloqueio() {
            return Err(erro(msg));
        }
        match ChaveiroNativoLocal.gravar(&primaria, k.as_bytes()) {
            Ok(()) => DISJUNTOR_COFRE.registrar_sucesso(),
            Err(e) => {
                let msg = format!("{MSG_CHAVEIRO_INDISPONIVEL} ({e})");
                registrar_falha_chaveiro(&DISJUNTOR_COFRE, msg.clone());
                return Err(erro(msg));
            }
        }
        invalidar_cache_chave(workspace);
        Ok(())
    }
}

// ---------- levar a chave para outro computador ----------
//
// O arquivo exportado é ele mesmo um SQLite do SQLite3 Multiple Ciphers, criptografado com a SENHA (a biblioteca
// deriva a chave da senha com PBKDF2-SHA256, `kdf_iter` rodadas): dentro, só a chave do cofre em hex. Sem a senha,
// o arquivo não diz nada; com o arquivo e a senha, o cofre da bancada abre em qualquer máquina.

const RODADAS_DA_SENHA: u32 = 256_000;

fn zerar_string(s: &mut String) {
    // SAFETY: sobrescreve os bytes do buffer com 0 e esvazia o `Vec` antes de soltar,
    // preservando invariante UTF-8 da `String` (vazia).
    unsafe {
        let vec = s.as_mut_vec();
        for b in vec.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
        atomic::compiler_fence(atomic::Ordering::SeqCst);
        vec.clear();
    }
}

fn abrir_com_senha(arquivo: &Path, senha: &str) -> Res<Connection> {
    let conn = Connection::open(arquivo)?;
    let mut pragma = format!(
        "PRAGMA cipher = 'chacha20'; PRAGMA kdf_iter = {RODADAS_DA_SENHA}; PRAGMA key = '{}'; PRAGMA busy_timeout = 10000;",
        senha.replace('\'', "''")
    );
    let res = conn.execute_batch(&pragma);
    zerar_string(&mut pragma);
    res?;
    Ok(conn)
}

/// Grava a chave do cofre desta bancada em `destino`, protegida por `senha`.
pub fn exportar_chave(workspace: &str, senha: &str, destino: &Path) -> Res<()> {
    if senha.chars().count() < 8 {
        return Err(erro("a senha precisa de pelo menos 8 caracteres"));
    }
    abrir(workspace)?; // confere que a chave desta máquina abre o cofre antes de levar ela embora
    let k = chave(workspace)?;
    let _ = std::fs::remove_file(destino);
    let conn = abrir_com_senha(destino, senha)?;
    conn.execute_batch("CREATE TABLE chave (hex TEXT NOT NULL, exportada_em TEXT NOT NULL);")?;
    conn.execute(
        "INSERT INTO chave VALUES (?, ?)",
        params![hex(k.as_bytes()), crate::db::agora()],
    )?;
    Ok(())
}

/// Lê a chave exportada (com a senha) e passa a usar ela no cofre desta bancada. Recusa se ela não abre o cofre que
/// já está aqui: assim uma chave errada nunca toma o lugar da certa.
pub fn importar_chave(workspace: &str, senha: &str, origem: &Path) -> Res<()> {
    let h: String = abrir_com_senha(origem, senha)?
        .query_row("SELECT hex FROM chave", [], |r| r.get(0))
        .map_err(|_| erro("senha errada, ou o arquivo não é uma chave do cofre do atelier"))?;
    let k_vec: Vec<u8> = (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(h.get(i..i + 2).unwrap_or("zz"), 16))
        .collect::<Result<_, _>>()
        .map_err(|_| erro("a chave do arquivo está estragada"))?;
    let k = ChaveEmRam::de_slice(&k_vec).map_err(|_| erro("a chave do arquivo está estragada"))?;
    if Path::new(workspace).join(ARQUIVO).exists() {
        let device = device_local_cofre_para(workspace)?;
        abrir_com(workspace, &k, &device).map_err(|_| {
            erro("essa chave não abre o cofre desta bancada (é a chave de outra bancada?)")
        })?;
    }
    guardar_chave(workspace, &k)?;
    invalidar_cache_chave(workspace);
    Ok(())
}

// ---------- identidade local e HLC no cofre ----------

fn device_local_cofre() -> Res<DeviceLocal> {
    #[cfg(test)]
    {
        Ok(DeviceLocal::para_teste(
            "cofre-teste-local",
            crate::sync::identidade::os_normalizado(),
        ))
    }
    #[cfg(not(test))]
    {
        DeviceLocal::carregar_ou_criar()
    }
}

fn device_local_cofre_para(workspace: &str) -> Res<DeviceLocal> {
    if let Some(pasta_iso) = encontrar_pasta_isolada(workspace) {
        return DeviceLocal::carregar_ou_criar_em(&pasta_iso);
    }
    device_local_cofre()
}

fn ler_ultimo_hlc_cofre(conn: &Connection) -> Res<Option<Hlc>> {
    let valor: Option<String> = conn
        .query_row(
            "SELECT valor FROM cofre_sync_meta WHERE chave = 'ultimo_hlc'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    match valor {
        Some(s) if !s.trim().is_empty() => Ok(Hlc::from_str(&s).ok()),
        _ => Ok(None),
    }
}

fn gravar_ultimo_hlc_cofre(conn: &Connection, hlc: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO cofre_sync_meta (chave, valor) VALUES ('ultimo_hlc', ?1) \
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        params![hlc],
    )?;
    Ok(())
}

fn avancar_hlc_cofre(conn: &Connection, device_id: &str, agora_ms_val: u64) -> Res<String> {
    if device_id.trim().is_empty() {
        return Err(erro("device_id vazio ao avançar HLC"));
    }
    let anterior = ler_ultimo_hlc_cofre(conn)?;
    let (wall_ms, logical) = match anterior {
        Some(prev) if agora_ms_val > prev.wall_ms => (agora_ms_val, 0),
        Some(prev) => match prev.logical.checked_add(1) {
            Some(next) => (prev.wall_ms, next),
            None => (prev.wall_ms.saturating_add(1), 0),
        },
        None => (agora_ms_val, 0),
    };
    let texto = Hlc {
        wall_ms,
        logical,
        device_id: device_id.to_string(),
    }
    .to_string();
    gravar_ultimo_hlc_cofre(conn, &texto)?;
    Ok(texto)
}

fn mesclar_hlc_remoto_cofre(
    conn: &Connection,
    local_device_id: &str,
    hlc_remoto: &str,
    agora_ms_val: u64,
) -> Res<String> {
    if local_device_id.trim().is_empty() {
        return Err(erro("device_id local vazio ao mesclar HLC"));
    }
    let remoto = validar_hlc_remoto(hlc_remoto, agora_ms_val).map_err(erro)?;
    let local = ler_ultimo_hlc_cofre(conn)?;
    let local_wall = local.as_ref().map(|h| h.wall_ms).unwrap_or(0);
    let max_wall = agora_ms_val.max(remoto.wall_ms).max(local_wall);

    let (wall_ms, logical) = match local {
        Some(prev) if max_wall == prev.wall_ms && max_wall == remoto.wall_ms => {
            match prev.logical.max(remoto.logical).checked_add(1) {
                Some(next) => (max_wall, next),
                None => (max_wall.saturating_add(1), 0),
            }
        }
        Some(prev) if max_wall == prev.wall_ms => match prev.logical.checked_add(1) {
            Some(next) => (max_wall, next),
            None => (max_wall.saturating_add(1), 0),
        },
        _ if max_wall == remoto.wall_ms => match remoto.logical.checked_add(1) {
            Some(next) => (max_wall, next),
            None => (max_wall.saturating_add(1), 0),
        },
        _ => (max_wall, 0),
    };

    let texto = Hlc {
        wall_ms,
        logical,
        device_id: local_device_id.to_string(),
    }
    .to_string();
    gravar_ultimo_hlc_cofre(conn, &texto)?;
    Ok(texto)
}

fn chave_tag_local_cofre(conn: &Connection) -> Res<[u8; 32]> {
    let bid: Option<String> = conn
        .query_row(
            "SELECT valor FROM cofre_sync_meta WHERE chave = ?1",
            [crate::contratos_v1::META_CHAVE_WORKSPACE_ID_SQL],
            |r| r.get(0),
        )
        .optional()?;
    let id = bid
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| erro("bancada_id ausente em cofre_sync_meta"))?;
    Ok(*blake3::hash(format!("cofre:{id}").as_bytes()).as_bytes())
}

// ---------- abertura e migração v0 -> v1 ----------

/// Abre (e cria/migra na primeira vez) o cofre da bancada.
pub fn abrir(workspace: &str) -> Res<Connection> {
    let device = device_local_cofre_para(workspace)?;
    abrir_com_device(workspace, &device)
}

/// Abre o cofre da bancada passando explicitamente o [`DeviceLocal`] usado na migração v0→v1.
pub fn abrir_com_device(workspace: &str, device: &DeviceLocal) -> Res<Connection> {
    let k = chave(workspace)?;
    abrir_com(workspace, &k, device)
}

fn abrir_com(workspace: &str, k: &ChaveEmRam, device: &DeviceLocal) -> Res<Connection> {
    let mut conn = Connection::open(Path::new(workspace).join(ARQUIVO))?;
    // A cifra antes da chave, e a chave antes de qualquer leitura.
    let mut hex_k = hex(k.as_bytes());
    let mut pragma = format!(
        "PRAGMA cipher = 'chacha20'; PRAGMA kdf_iter = 1; PRAGMA hexkey = '{hex_k}';"
    );
    let res_pragma = conn.execute_batch(&pragma);
    // Zera tanto o buffer do PRAGMA quanto a cópia hex imediatamente após passar ao SQLite3MC.
    zerar_string(&mut pragma);
    zerar_string(&mut hex_k);
    res_pragma?;

    conn.execute_batch("PRAGMA busy_timeout = 10000;")?;
    // Chave errada: a primeira leitura falha com "file is not a database".
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .map_err(|_| {
        erro("não consegui abrir o cofre com a chave desta máquina (o cofre veio de outro computador ou usuário?)")
    })?;

    migrar_se_preciso(&mut conn, workspace, device)?;
    Ok(conn)
}

fn colunas_tabela(conn: &Connection, tabela: &str) -> Res<HashSet<String>> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({tabela})"))?;
    let cols = st
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(cols)
}

fn migrar_se_preciso(conn: &mut Connection, workspace: &str, device: &DeviceLocal) -> Res<()> {
    let versao: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if versao >= VERSAO_SCHEMA_COFRE {
        return Ok(());
    }

    let workspace_id = ler_workspace_id_somente_leitura(workspace)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let autor_local_json = serde_json::to_string(&Autor::humano_local(device))
        .map_err(|_| erro("falha ao serializar autor local"))?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let versao_tx: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if versao_tx < 1 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS segredos (
                id INTEGER PRIMARY KEY,
                nome TEXT NOT NULL,
                descricao TEXT NOT NULL DEFAULT '',
                chave TEXT NOT NULL DEFAULT '',
                valor TEXT NOT NULL,
                documento TEXT,
                criado_em TEXT NOT NULL,
                atualizado_em TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS segredos_documento ON segredos(documento);",
        )?;

        let cols = colunas_tabela(&tx, "segredos")?;
        if !cols.contains("uuid") {
            tx.execute_batch("ALTER TABLE segredos ADD COLUMN uuid TEXT;")?;
        }
        if !cols.contains("hlc") {
            tx.execute_batch("ALTER TABLE segredos ADD COLUMN hlc TEXT NOT NULL DEFAULT '';")?;
        }
        if !cols.contains("device_id") {
            tx.execute_batch("ALTER TABLE segredos ADD COLUMN device_id TEXT NOT NULL DEFAULT '';")?;
        }
        if !cols.contains("autor_json") {
            tx.execute_batch(
                "ALTER TABLE segredos ADD COLUMN autor_json TEXT NOT NULL DEFAULT '{}';",
            )?;
        }
        tx.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS segredos_uuid_idx ON segredos(uuid);

            CREATE TABLE IF NOT EXISTS cofre_sync_meta (
                chave TEXT PRIMARY KEY,
                valor TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS cofre_sync_ops (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                op_id TEXT NOT NULL UNIQUE,
                hlc TEXT NOT NULL,
                device_id TEXT NOT NULL,
                entidade_uuid TEXT NOT NULL,
                objeto_tag BLOB NOT NULL,
                tipo_op TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                autor_json TEXT NOT NULL,
                origem TEXT NOT NULL,
                assinatura BLOB,
                criado_em TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS cofre_sync_ops_hlc ON cofre_sync_ops(hlc);
            CREATE INDEX IF NOT EXISTS cofre_sync_ops_entidade ON cofre_sync_ops(entidade_uuid);

            CREATE TABLE IF NOT EXISTS cofre_sync_tombstones (
                entidade_uuid TEXT PRIMARY KEY,
                apagado_hlc TEXT NOT NULL,
                apagado_device_id TEXT NOT NULL,
                apagado_em TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS cofre_sync_watermarks (
                par_device_id TEXT PRIMARY KEY,
                ultimo_seq_recebido INTEGER NOT NULL DEFAULT 0,
                ultimo_hlc TEXT NOT NULL DEFAULT '',
                atualizado_em TEXT NOT NULL
            );",
        )?;

        let encarnacao_id = Uuid::new_v4().to_string();
        for (chave_m, valor_m) in [
            ("bancada_id", workspace_id.as_str()),
            ("ultimo_hlc", ""),
            ("poda_epoca", "0"),
            ("poda_cutoff_hlc", ""),
            ("encarnacao_id", encarnacao_id.as_str()),
        ] {
            tx.execute(
                "INSERT OR IGNORE INTO cofre_sync_meta (chave, valor) VALUES (?1, ?2)",
                params![chave_m, valor_m],
            )?;
        }

        // Backfill determinístico das linhas legadas de `segredos` (em ordem `id ASC`).
        let legadas: Vec<(i64, Option<String>, String, String, String)> = {
            let mut st = tx.prepare(
                "SELECT id, uuid, hlc, device_id, autor_json
                 FROM segredos
                 WHERE uuid IS NULL OR TRIM(uuid) = '' OR TRIM(hlc) = ''
                    OR TRIM(device_id) = '' OR TRIM(autor_json) IN ('', '{}')
                 ORDER BY id ASC",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };

        let agora_base = agora_ms();
        for (id, uuid_opt, hlc_atual, dev_atual, autor_atual) in legadas {
            let uuid_final = uuid_opt
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let hlc_final = if hlc_atual.trim().is_empty() {
                avancar_hlc_cofre(&tx, &device.device_id, agora_base)?
            } else {
                hlc_atual
            };
            let dev_final = if dev_atual.trim().is_empty() {
                device.device_id.clone()
            } else {
                dev_atual
            };
            let autor_final = if autor_atual.trim().is_empty() || autor_atual.trim() == "{}" {
                autor_local_json.clone()
            } else {
                autor_atual
            };
            tx.execute(
                "UPDATE segredos SET uuid = ?1, hlc = ?2, device_id = ?3, autor_json = ?4 WHERE id = ?5",
                params![uuid_final, hlc_final, dev_final, autor_final, id],
            )?;
        }

        tx.execute_batch("PRAGMA user_version = 1;")?;
    }
    tx.commit()?;
    Ok(())
}

// ---------- CRUD público ----------

fn de_linha(r: &rusqlite::Row) -> rusqlite::Result<Segredo> {
    Ok(Segredo {
        id: r.get(0)?,
        uuid: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        nome: r.get(2)?,
        descricao: r.get(3)?,
        chave: r.get(4)?,
        documento: r.get(5)?,
        criado_em: r.get(6)?,
        atualizado_em: r.get(7)?,
    })
}

const COLUNAS: &str = "id, uuid, nome, descricao, chave, documento, criado_em, atualizado_em";

fn normalizar_ref_cofre(referencia: &str) -> &str {
    let t = referencia.trim();
    if t.len() >= 6 && t[..6].eq_ignore_ascii_case("cofre:") {
        t[6..].trim()
    } else {
        t
    }
}

/// Lê um segredo por referência portável (`"cofre:<uuid>"`, `"<uuid>"`) ou legada (`"cofre:<id>"`, `"<id>"`).
/// Se a referência (após remover eventual prefixo `cofre:`) for inteiro positivo, busca por `id = ?1`
/// (100% retrocompatível com checklists antigos); caso contrário, busca por `uuid = ?1`.
pub fn ler_por_ref(conn: &Connection, referencia: &str) -> Res<Option<Segredo>> {
    let limpa = normalizar_ref_cofre(referencia);
    if limpa.is_empty() {
        return Ok(None);
    }
    if let Ok(id) = limpa.parse::<i64>()
        && id > 0
    {
        return Ok(conn
            .query_row(
                &format!("SELECT {COLUNAS} FROM segredos WHERE id = ?1"),
                [id],
                de_linha,
            )
            .optional()?);
    }
    Ok(conn
        .query_row(
            &format!("SELECT {COLUNAS} FROM segredos WHERE uuid = ?1"),
            [limpa],
            de_linha,
        )
        .optional()?)
}

/// Resolve uma referência (`"cofre:<uuid>"`, `"<uuid>"`, `"cofre:<id>"`, `"<id>"`) para o `id` inteiro local.
pub fn resolver_id_por_ref(conn: &Connection, referencia: &str) -> Res<i64> {
    ler_por_ref(conn, referencia)?
        .map(|s| s.id)
        .ok_or_else(|| Erro::NaoEncontrado(format!("segredo {referencia}")))
}

/// Lê um segredo na bancada por referência (`cofre:<uuid>`, `<uuid>`, `cofre:<id>` ou `<id>`).
pub fn ler_ref(workspace: &str, referencia: &str) -> Res<Segredo> {
    let conn = abrir(workspace)?;
    ler_por_ref(&conn, referencia)?
        .ok_or_else(|| Erro::NaoEncontrado(format!("segredo {referencia}")))
}

/// Lê o valor de um segredo por referência (`cofre:<uuid>`, `<uuid>`, `cofre:<id>` ou `<id>`).
pub fn valor_ref(workspace: &str, referencia: &str) -> Res<String> {
    let conn = abrir(workspace)?;
    let id = resolver_id_por_ref(&conn, referencia)?;
    conn.query_row("SELECT valor FROM segredos WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado(format!("segredo {referencia}")))
}

/// Atualiza um segredo por referência (`cofre:<uuid>`, `<uuid>`, `cofre:<id>` ou `<id>`).
pub fn atualizar_ref(workspace: &str, referencia: &str, d: &Value) -> Res<()> {
    let id = {
        let conn = abrir(workspace)?;
        resolver_id_por_ref(&conn, referencia)?
    };
    atualizar(workspace, id, d)
}

/// Apaga um segredo por referência (`cofre:<uuid>`, `<uuid>`, `cofre:<id>` ou `<id>`).
pub fn apagar_ref(workspace: &str, referencia: &str) -> Res<()> {
    let id = {
        let conn = abrir(workspace)?;
        resolver_id_por_ref(&conn, referencia)?
    };
    apagar(workspace, id)
}

fn codigo(c: &str) -> String {
    c.trim().trim_start_matches('#').to_lowercase()
}

/// Os segredos (sem o valor). `documentos`: só os destes documentos; `q`: no nome, descrição, chave ou documento.
pub fn listar(workspace: &str, documentos: Option<&[String]>, q: Option<&str>) -> Res<Vec<Segredo>> {
    let conn = abrir(workspace)?;
    let mut st = conn.prepare(&format!("SELECT {COLUNAS} FROM segredos ORDER BY lower(nome)"))?;
    let todos: Vec<Segredo> = st.query_map([], de_linha)?.collect::<Result<_, _>>()?;
    let docs: Option<Vec<String>> = documentos.map(|d| d.iter().map(|c| codigo(c)).collect());
    let q = q.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
    Ok(todos
        .into_iter()
        .filter(|s| {
            docs.as_ref()
                .is_none_or(|d| s.documento.as_ref().is_some_and(|x| d.contains(x)))
        })
        .filter(|s| {
            q.as_ref().is_none_or(|q| {
                let q = q.trim_start_matches('#');
                [&s.nome, &s.descricao, &s.chave]
                    .iter()
                    .any(|x| x.to_lowercase().contains(q))
                    || s.documento.as_deref() == Some(q)
            })
        })
        .collect())
}

pub fn ler(workspace: &str, id: i64) -> Res<Segredo> {
    abrir(workspace)?
        .query_row(
            &format!("SELECT {COLUNAS} FROM segredos WHERE id = ?"),
            [id],
            de_linha,
        )
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado(format!("segredo {id}")))
}

/// Acha por referência (`cofre:<uuid>`, `<uuid>`, `cofre:<id>`, `<id>`), pelo nome (sem diferenciar maiúsculas),
/// ou pela chave se só um tiver aquela chave.
pub fn achar(workspace: &str, id_ou_nome: &str) -> Res<Segredo> {
    let t = id_ou_nome.trim();
    {
        let conn = abrir(workspace)?;
        if let Some(s) = ler_por_ref(&conn, t)? {
            return Ok(s);
        }
    }
    let todos = listar(workspace, None, None)?;
    if let Some(s) = todos.iter().find(|s| s.nome.eq_ignore_ascii_case(t)) {
        return Ok(s.clone());
    }
    let pela_chave: Vec<_> = todos
        .iter()
        .filter(|s| s.chave.eq_ignore_ascii_case(t))
        .collect();
    match pela_chave.as_slice() {
        [s] => Ok((*s).clone()),
        [] => Err(Erro::NaoEncontrado(format!("segredo \"{t}\""))),
        _ => Err(Erro::Invalido(format!(
            "há {} segredos com a chave \"{t}\": diga o nome ou o id",
            pela_chave.len()
        ))),
    }
}

/// O valor (só por aqui o valor sai do cofre).
pub fn valor(workspace: &str, id: i64) -> Res<String> {
    abrir(workspace)?
        .query_row("SELECT valor FROM segredos WHERE id = ?", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| Erro::NaoEncontrado(format!("segredo {id}")))
}

#[allow(clippy::too_many_arguments)]
fn montar_payload_upsert(
    uuid: &str,
    nome: &str,
    descricao: &str,
    chave_campo: &str,
    valor_segredo: &str,
    documento: Option<&str>,
    criado_em: &str,
    atualizado_em: &str,
    hlc: &str,
    device_id: &str,
    autor_json_str: &str,
) -> Res<String> {
    let autor_val: Value = serde_json::from_str(autor_json_str).unwrap_or_else(|_| json!({}));
    let payload = json!({
        "uuid": uuid,
        "nome": nome,
        "descricao": descricao,
        "chave": chave_campo,
        "valor": valor_segredo,
        "documento": documento,
        "criado_em": criado_em,
        "atualizado_em": atualizado_em,
        "hlc": hlc,
        "device_id": device_id,
        "autor_json": autor_val,
    });
    serde_json::to_string(&payload).map_err(|_| erro("falha ao serializar operação do cofre"))
}

fn montar_payload_delete(
    uuid: &str,
    apagado_hlc: &str,
    apagado_device_id: &str,
    apagado_em: &str,
) -> Res<String> {
    let payload = json!({
        "uuid": uuid,
        "apagado_hlc": apagado_hlc,
        "apagado_device_id": apagado_device_id,
        "apagado_em": apagado_em,
    });
    serde_json::to_string(&payload).map_err(|_| erro("falha ao serializar remoção do cofre"))
}

pub fn criar(
    workspace: &str,
    nome: &str,
    descricao: &str,
    chave_campo: &str,
    valor_segredo: &str,
    documento: Option<&str>,
) -> Res<i64> {
    let device = device_local_cofre_para(workspace)?;
    criar_com_device(workspace, nome, descricao, chave_campo, valor_segredo, documento, &device)
}

/// Variante de [`criar`] com [`DeviceLocal`] explícito (usada em testes e sincronização).
pub fn criar_com_device(
    workspace: &str,
    nome: &str,
    descricao: &str,
    chave_campo: &str,
    valor_segredo: &str,
    documento: Option<&str>,
    device: &DeviceLocal,
) -> Res<i64> {
    let nome_limpo = nome.trim();
    if nome_limpo.is_empty() {
        return Err(Erro::Invalido("o segredo precisa de um nome".into()));
    }
    let mut conn = abrir_com_device(workspace, device)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let agora = crate::db::agora();
    let uuid = Uuid::new_v4().to_string();
    let hlc = avancar_hlc_cofre(&tx, &device.device_id, agora_ms())?;
    let autor_json = serde_json::to_string(&Autor::humano_local(device))
        .map_err(|_| erro("falha ao serializar autor do segredo"))?;
    let doc_norm = documento.map(codigo).filter(|c| !c.is_empty());
    let desc_limpa = descricao.trim();
    let chave_limpa = chave_campo.trim();

    tx.execute(
        "INSERT INTO segredos
            (nome, descricao, chave, valor, documento, criado_em, atualizado_em, uuid, hlc, device_id, autor_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            nome_limpo,
            desc_limpa,
            chave_limpa,
            valor_segredo,
            doc_norm,
            agora,
            agora,
            uuid,
            hlc,
            device.device_id,
            autor_json
        ],
    )?;
    let id = tx.last_insert_rowid();

    let payload_json = montar_payload_upsert(
        &uuid,
        nome_limpo,
        desc_limpa,
        chave_limpa,
        valor_segredo,
        doc_norm.as_deref(),
        &agora,
        &agora,
        &hlc,
        &device.device_id,
        &autor_json,
    )?;
    let chave_tag = chave_tag_local_cofre(&tx)?;
    let objeto_tag = calcular_objeto_tag(&chave_tag, "segredos", &uuid);
    let op_id = Uuid::new_v4().to_string();

    tx.execute(
        "INSERT INTO cofre_sync_ops
            (op_id, hlc, device_id, entidade_uuid, objeto_tag, tipo_op, payload_json, autor_json, origem, assinatura, criado_em)
         VALUES (?1, ?2, ?3, ?4, ?5, 'upsert', ?6, ?7, 'local', NULL, ?8)",
        params![
            op_id,
            hlc,
            device.device_id,
            uuid,
            objeto_tag.as_slice(),
            payload_json,
            autor_json,
            agora
        ],
    )?;

    tx.commit()?;
    Ok(id)
}

/// Muda só o que vier: nome, descricao, chave, valor, documento (vazio tira o documento).
pub fn atualizar(workspace: &str, id: i64, d: &Value) -> Res<()> {
    let device = device_local_cofre_para(workspace)?;
    atualizar_com_device(workspace, id, d, &device)
}

/// Variante de [`atualizar`] com [`DeviceLocal`] explícito.
pub fn atualizar_com_device(workspace: &str, id: i64, d: &Value, device: &DeviceLocal) -> Res<()> {
    let mut conn = abrir_com_device(workspace, device)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let atual: Option<(
        String,
        String,
        String,
        String,
        Option<String>,
        String,
        Option<String>,
    )> = tx
        .query_row(
            "SELECT nome, descricao, chave, valor, documento, criado_em, uuid FROM segredos WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;

    let (mut nome, mut descricao, mut chave_campo, mut valor_segredo, mut documento, criado_em, uuid_opt) =
        atual.ok_or_else(|| Erro::NaoEncontrado(format!("segredo {id}")))?;

    let txt = |k: &str| d.get(k).and_then(|v| v.as_str());
    if let Some(v) = txt("nome") {
        if v.trim().is_empty() {
            return Err(Erro::Invalido("o segredo precisa de um nome".into()));
        }
        nome = v.trim().to_string();
    }
    if let Some(v) = txt("descricao") {
        descricao = v.trim().to_string();
    }
    if let Some(v) = txt("chave") {
        chave_campo = v.trim().to_string();
    }
    if let Some(v) = txt("valor") {
        valor_segredo = v.to_string();
    }
    if let Some(v) = d.get("documento") {
        documento = v.as_str().map(codigo).filter(|c| !c.is_empty());
    }

    let uuid = uuid_opt
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let agora = crate::db::agora();
    let hlc = avancar_hlc_cofre(&tx, &device.device_id, agora_ms())?;
    let autor_json = serde_json::to_string(&Autor::humano_local(device))
        .map_err(|_| erro("falha ao serializar autor do segredo"))?;

    tx.execute(
        "UPDATE segredos
         SET nome = ?1, descricao = ?2, chave = ?3, valor = ?4, documento = ?5,
             atualizado_em = ?6, uuid = ?7, hlc = ?8, device_id = ?9, autor_json = ?10
         WHERE id = ?11",
        params![
            nome,
            descricao,
            chave_campo,
            valor_segredo,
            documento,
            agora,
            uuid,
            hlc,
            device.device_id,
            autor_json,
            id
        ],
    )?;

    let payload_json = montar_payload_upsert(
        &uuid,
        &nome,
        &descricao,
        &chave_campo,
        &valor_segredo,
        documento.as_deref(),
        &criado_em,
        &agora,
        &hlc,
        &device.device_id,
        &autor_json,
    )?;
    let chave_tag = chave_tag_local_cofre(&tx)?;
    let objeto_tag = calcular_objeto_tag(&chave_tag, "segredos", &uuid);
    let op_id = Uuid::new_v4().to_string();

    tx.execute(
        "INSERT INTO cofre_sync_ops
            (op_id, hlc, device_id, entidade_uuid, objeto_tag, tipo_op, payload_json, autor_json, origem, assinatura, criado_em)
         VALUES (?1, ?2, ?3, ?4, ?5, 'upsert', ?6, ?7, 'local', NULL, ?8)",
        params![
            op_id,
            hlc,
            device.device_id,
            uuid,
            objeto_tag.as_slice(),
            payload_json,
            autor_json,
            agora
        ],
    )?;

    tx.commit()?;
    Ok(())
}

pub fn apagar(workspace: &str, id: i64) -> Res<()> {
    let device = device_local_cofre_para(workspace)?;
    apagar_com_device(workspace, id, &device)
}

/// Variante de [`apagar`] com [`DeviceLocal`] explícito.
pub fn apagar_com_device(workspace: &str, id: i64, device: &DeviceLocal) -> Res<()> {
    let mut conn = abrir_com_device(workspace, device)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let uuid_opt: Option<Option<String>> = tx
        .query_row("SELECT uuid FROM segredos WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    let uuid = match uuid_opt {
        Some(Some(u)) if !u.trim().is_empty() => u,
        Some(_) => Uuid::new_v4().to_string(),
        None => return Err(Erro::NaoEncontrado(format!("segredo {id}"))),
    };

    let agora = crate::db::agora();
    let hlc = avancar_hlc_cofre(&tx, &device.device_id, agora_ms())?;
    let autor_json = serde_json::to_string(&Autor::humano_local(device))
        .map_err(|_| erro("falha ao serializar autor da remoção"))?;

    tx.execute("DELETE FROM segredos WHERE id = ?1", [id])?;
    tx.execute(
        "INSERT INTO cofre_sync_tombstones (entidade_uuid, apagado_hlc, apagado_device_id, apagado_em)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(entidade_uuid) DO UPDATE SET
             apagado_hlc = excluded.apagado_hlc,
             apagado_device_id = excluded.apagado_device_id,
             apagado_em = excluded.apagado_em
         WHERE excluded.apagado_hlc > cofre_sync_tombstones.apagado_hlc
            OR (excluded.apagado_hlc = cofre_sync_tombstones.apagado_hlc
                AND excluded.apagado_device_id >= cofre_sync_tombstones.apagado_device_id)",
        params![uuid, hlc, device.device_id, agora],
    )?;

    let payload_json = montar_payload_delete(&uuid, &hlc, &device.device_id, &agora)?;
    let chave_tag = chave_tag_local_cofre(&tx)?;
    let objeto_tag = calcular_objeto_tag(&chave_tag, "segredos", &uuid);
    let op_id = Uuid::new_v4().to_string();

    tx.execute(
        "INSERT INTO cofre_sync_ops
            (op_id, hlc, device_id, entidade_uuid, objeto_tag, tipo_op, payload_json, autor_json, origem, assinatura, criado_em)
         VALUES (?1, ?2, ?3, ?4, ?5, 'delete', ?6, ?7, 'local', NULL, ?8)",
        params![
            op_id,
            hlc,
            device.device_id,
            uuid,
            objeto_tag.as_slice(),
            payload_json,
            autor_json,
            agora
        ],
    )?;

    tx.commit()?;
    Ok(())
}

// ---------- API de sincronização do cofre (compila SEM feature = "rede") ----------

static SAVEPOINT_SEQ: AtomicU64 = AtomicU64::new(1);

struct SavepointGuard<'a> {
    conn: &'a Connection,
    nome: String,
    liberado: bool,
}

impl<'a> SavepointGuard<'a> {
    fn iniciar(conn: &'a Connection, prefixo: &str) -> Res<Self> {
        let n = SAVEPOINT_SEQ.fetch_add(1, atomic::Ordering::Relaxed);
        let nome = format!("sp_{prefixo}_{n}");
        conn.execute_batch(&format!("SAVEPOINT {nome};"))?;
        Ok(Self {
            conn,
            nome,
            liberado: false,
        })
    }

    fn commit(mut self) -> Res<()> {
        self.conn.execute_batch(&format!("RELEASE SAVEPOINT {};", self.nome))?;
        self.liberado = true;
        Ok(())
    }
}

impl Drop for SavepointGuard<'_> {
    fn drop(&mut self) {
        if !self.liberado {
            let _ = self.conn.execute_batch(&format!(
                "ROLLBACK TO SAVEPOINT {0}; RELEASE SAVEPOINT {0};",
                self.nome
            ));
        }
    }
}

fn op_de_linha(r: &rusqlite::Row) -> rusqlite::Result<OpCofre> {
    Ok(OpCofre {
        seq: r.get(0)?,
        op_id: r.get(1)?,
        hlc: r.get(2)?,
        device_id: r.get(3)?,
        entidade_uuid: r.get(4)?,
        objeto_tag: r.get(5)?,
        tipo_op: r.get(6)?,
        payload_json: r.get(7)?,
        autor_json: r.get(8)?,
        origem: r.get(9)?,
        assinatura: r.get(10)?,
        criado_em: r.get(11)?,
    })
}

/// Lê operações de `cofre_sync_ops` com `seq > apos_seq`, em ordem crescente de `seq`.
pub fn ler_ops_cofre_desde(conn: &Connection, apos_seq: i64, limite: usize) -> Res<Vec<OpCofre>> {
    if limite == 0 {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare(
        "SELECT seq, op_id, hlc, device_id, entidade_uuid, objeto_tag, tipo_op,
                payload_json, autor_json, origem, assinatura, criado_em
         FROM cofre_sync_ops
         WHERE seq > ?1
         ORDER BY seq ASC
         LIMIT ?2",
    )?;
    let ops = st
        .query_map(params![apos_seq.max(0), limite as i64], op_de_linha)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ops)
}

/// Lê operações de `cofre_sync_ops` elegíveis para envio a `par_device_id`
/// (`seq > apos_seq AND device_id != par_device_id`).
pub fn ler_ops_cofre_para_peer(
    conn: &Connection,
    par_device_id: &str,
    apos_seq: i64,
    limite: usize,
) -> Res<Vec<OpCofre>> {
    if limite == 0 {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare(
        "SELECT seq, op_id, hlc, device_id, entidade_uuid, objeto_tag, tipo_op,
                payload_json, autor_json, origem, assinatura, criado_em
         FROM cofre_sync_ops
         WHERE seq > ?1 AND device_id != ?2
         ORDER BY seq ASC
         LIMIT ?3",
    )?;
    let ops = st
        .query_map(
            params![apos_seq.max(0), par_device_id, limite as i64],
            op_de_linha,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ops)
}

/// Retorna o maior `seq` presente em `cofre_sync_ops` (ou `0` se vazio).
pub fn max_seq_cofre(conn: &Connection) -> Res<i64> {
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM cofre_sync_ops",
        [],
        |r| r.get(0),
    )?;
    Ok(seq.max(0))
}

/// Retorna o maior `seq` em `cofre_sync_ops` elegível para envio a `par_device_id`.
pub fn max_seq_cofre_para_peer(conn: &Connection, par_device_id: &str) -> Res<i64> {
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM cofre_sync_ops WHERE device_id != ?1",
        [par_device_id],
        |r| r.get(0),
    )?;
    Ok(seq.max(0))
}

/// Lê os metadados de sincronização em `cofre_sync_meta`.
pub fn ler_meta_cofre(conn: &Connection) -> Res<MetaSyncCofre> {
    let ler = |k: &str| -> Res<String> {
        Ok(conn
            .query_row(
                "SELECT valor FROM cofre_sync_meta WHERE chave = ?1",
                [k],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default())
    };
    let poda_epoca = ler("poda_epoca")?.trim().parse::<i64>().unwrap_or(0);
    Ok(MetaSyncCofre {
        workspace_id: ler("bancada_id")?,
        ultimo_hlc: ler("ultimo_hlc")?,
        poda_epoca,
        poda_cutoff_hlc: ler("poda_cutoff_hlc")?,
        encarnacao_id: ler("encarnacao_id")?,
    })
}

/// Lê o watermark de recebimento do cofre para `par_device_id`.
pub fn ler_watermark_cofre(conn: &Connection, par_device_id: &str) -> Res<WatermarkCofre> {
    let row = conn
        .query_row(
            "SELECT par_device_id, ultimo_seq_recebido, ultimo_hlc, atualizado_em
             FROM cofre_sync_watermarks
             WHERE par_device_id = ?1",
            [par_device_id],
            |r| {
                Ok(WatermarkCofre {
                    par_device_id: r.get(0)?,
                    ultimo_seq_recebido: r.get(1)?,
                    ultimo_hlc: r.get(2)?,
                    atualizado_em: r.get(3)?,
                })
            },
        )
        .optional()?;
    Ok(row.unwrap_or_else(|| WatermarkCofre {
        par_device_id: par_device_id.to_string(),
        ultimo_seq_recebido: 0,
        ultimo_hlc: String::new(),
        atualizado_em: String::new(),
    }))
}

/// Atualiza monotonicamente o watermark de recebimento em `cofre_sync_watermarks`.
pub fn atualizar_watermark_cofre(
    conn: &Connection,
    par_device_id: &str,
    ultimo_seq_recebido: i64,
    ultimo_hlc: &str,
) -> Res<()> {
    if par_device_id.trim().is_empty() {
        return Err(erro("par_device_id vazio ao atualizar watermark do cofre"));
    }
    let agora = crate::db::agora();
    conn.execute(
        "INSERT INTO cofre_sync_watermarks (par_device_id, ultimo_seq_recebido, ultimo_hlc, atualizado_em)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(par_device_id) DO UPDATE SET
             ultimo_seq_recebido = MAX(cofre_sync_watermarks.ultimo_seq_recebido, excluded.ultimo_seq_recebido),
             ultimo_hlc = CASE
                 WHEN excluded.ultimo_hlc > cofre_sync_watermarks.ultimo_hlc
                 THEN excluded.ultimo_hlc
                 ELSE cofre_sync_watermarks.ultimo_hlc
             END,
             atualizado_em = excluded.atualizado_em",
        params![par_device_id, ultimo_seq_recebido.max(0), ultimo_hlc, agora],
    )?;
    Ok(())
}

/// Lê o maior `seq` local do cofre confirmado por `CofreAck` para `par_device_id`.
pub fn ler_ultimo_seq_enviado_cofre(conn: &Connection, par_device_id: &str) -> Res<i64> {
    let chave = format!("{PREFIXO_META_TX_SEQ}{par_device_id}");
    let val: Option<String> = conn
        .query_row("SELECT valor FROM cofre_sync_meta WHERE chave = ?1", [&chave], |r| r.get(0))
        .optional()?;
    Ok(val
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(0))
}

/// Avança monotonicamente o maior `seq` local do cofre confirmado para `par_device_id`.
pub fn registrar_ultimo_seq_enviado_cofre(
    conn: &Connection,
    par_device_id: &str,
    ate_seq: i64,
) -> Res<()> {
    if par_device_id.trim().is_empty() || ate_seq <= 0 {
        return Ok(());
    }
    let atual = ler_ultimo_seq_enviado_cofre(conn, par_device_id)?;
    let novo = atual.max(ate_seq);
    if novo > atual {
        let chave = format!("{PREFIXO_META_TX_SEQ}{par_device_id}");
        conn.execute(
            "INSERT INTO cofre_sync_meta (chave, valor) VALUES (?1, ?2)
             ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
            params![chave, novo.to_string()],
        )?;
    }
    Ok(())
}

/// Persiste `autor_json` (e opcionalmente `payload_json`) + `assinatura` Ed25519 numa op local já gravada.
pub fn atualizar_assinatura_op_cofre(
    conn: &Connection,
    seq: i64,
    autor_json: &str,
    payload_json: Option<&str>,
    assinatura: &[u8],
) -> Res<()> {
    if let Some(pay) = payload_json {
        conn.execute(
            "UPDATE cofre_sync_ops SET autor_json = ?1, payload_json = ?2, assinatura = ?3 WHERE seq = ?4",
            params![autor_json, pay, assinatura, seq],
        )?;
    } else {
        conn.execute(
            "UPDATE cofre_sync_ops SET autor_json = ?1, assinatura = ?2 WHERE seq = ?3",
            params![autor_json, assinatura, seq],
        )?;
    }
    Ok(())
}

/// Verifica se `encarnacao_remota` de `par_device_id` mudou; se o cofre remoto foi recriado,
/// zera o watermark e o cursor de envio para re-sincronizar desde `seq 1`.
pub fn verificar_e_atualizar_encarnacao_peer_cofre(
    conn: &Connection,
    par_device_id: &str,
    encarnacao_remota: &str,
) -> Res<bool> {
    let nova = encarnacao_remota.trim();
    if nova.is_empty() || par_device_id.trim().is_empty() {
        return Ok(false);
    }
    let chave_enc = format!("{PREFIXO_META_PEER_ENCARNACAO}{par_device_id}");
    let anterior: Option<String> = conn
        .query_row(
            "SELECT valor FROM cofre_sync_meta WHERE chave = ?1",
            [&chave_enc],
            |r| r.get(0),
        )
        .optional()?
        .map(|s: String| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if anterior.as_deref() == Some(nova) {
        return Ok(false);
    }

    let mudou = anterior.is_some();
    if mudou {
        let agora = crate::db::agora();
        conn.execute(
            "UPDATE cofre_sync_watermarks
             SET ultimo_seq_recebido = 0, ultimo_hlc = '', atualizado_em = ?2
             WHERE par_device_id = ?1",
            params![par_device_id, agora],
        )?;
        let chave_tx = format!("{PREFIXO_META_TX_SEQ}{par_device_id}");
        conn.execute("DELETE FROM cofre_sync_meta WHERE chave = ?1", [&chave_tx])?;
    }

    conn.execute(
        "INSERT INTO cofre_sync_meta (chave, valor) VALUES (?1, ?2)
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        params![chave_enc, nova],
    )?;
    Ok(mudou)
}

/// Semeia operações `upsert` iniciais em `cofre_sync_ops` para segredos pré-existentes
/// (ex.: cofres migrados de v0 → v1 antes da rede ser ligada) que ainda não possuam nenhuma op.
/// É idempotente: segredos já presentes em `cofre_sync_ops` não são duplicados.
pub fn semear_ops_cofre_iniciais(conn: &Connection) -> Res<usize> {
    let device = device_local_cofre()?;
    semear_ops_cofre_iniciais_com_device(conn, &device)
}

/// Variante de [`semear_ops_cofre_iniciais`] com [`DeviceLocal`] explícito.
///
/// Usa guarda `cofre_sync_meta['semeado_v1'] = '1'` sob `BEGIN IMMEDIATE` (ou savepoint se já em
/// transação) para jamais re-varrer `segredos` a cada rodada após a semeadura inicial.
pub fn semear_ops_cofre_iniciais_com_device(
    conn: &Connection,
    device: &DeviceLocal,
) -> Res<usize> {
    // Fast-path somente-leitura: evita abrir transação de escrita em toda rodada de sync.
    let ja_semeado: Option<String> = conn
        .query_row(
            "SELECT valor FROM cofre_sync_meta WHERE chave = 'semeado_v1'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if ja_semeado.as_deref() == Some("1") {
        return Ok(0);
    }

    if conn.is_autocommit() {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let semeadas = semear_ops_cofre_iniciais_na_tx(&tx, device)?;
        tx.commit()?;
        Ok(semeadas)
    } else {
        let sp = SavepointGuard::iniciar(conn, "semear_cofre")?;
        let semeadas = semear_ops_cofre_iniciais_na_tx(conn, device)?;
        sp.commit()?;
        Ok(semeadas)
    }
}

fn semear_ops_cofre_iniciais_na_tx(conn: &Connection, device: &DeviceLocal) -> Res<usize> {
    let ja_semeado_tx: Option<String> = conn
        .query_row(
            "SELECT valor FROM cofre_sync_meta WHERE chave = 'semeado_v1'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if ja_semeado_tx.as_deref() == Some("1") {
        return Ok(0);
    }

    let chave_tag = chave_tag_local_cofre(conn)?;
    let autor_local_json = serde_json::to_string(&Autor::humano_local(device))
        .map_err(|_| erro("falha ao serializar autor local"))?;

    let pendentes: Vec<(
        i64,
        Option<String>,
        String,
        String,
        String,
        String,
        Option<String>,
        String,
        String,
        String,
        String,
        String,
    )> = {
        let mut st = conn.prepare(
            "SELECT id, uuid, nome, descricao, chave, valor, documento,
                    criado_em, atualizado_em, hlc, device_id, autor_json
             FROM segredos
             WHERE uuid IS NULL
                OR NOT EXISTS (
                    SELECT 1 FROM cofre_sync_ops o WHERE o.entidade_uuid = segredos.uuid
                )
             ORDER BY id ASC",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };

    let agora_iso = crate::db::agora();
    let agora_base = agora_ms();
    let mut semeadas = 0usize;

    for (
        id,
        uuid_opt,
        nome,
        descricao,
        chave_campo,
        valor_segredo,
        documento,
        criado_em,
        atualizado_em,
        hlc_atual,
        dev_atual,
        autor_atual,
    ) in pendentes
    {
        let mut precisa_atualizar = false;
        let uuid = match uuid_opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            Some(u) => u,
            None => {
                precisa_atualizar = true;
                Uuid::new_v4().to_string()
            }
        };
        let hlc = if hlc_atual.trim().is_empty() {
            precisa_atualizar = true;
            avancar_hlc_cofre(conn, &device.device_id, agora_base)?
        } else {
            hlc_atual
        };
        let dev_id = if dev_atual.trim().is_empty() {
            precisa_atualizar = true;
            device.device_id.clone()
        } else {
            dev_atual
        };
        let autor_json = if autor_atual.trim().is_empty() || autor_atual.trim() == "{}" {
            precisa_atualizar = true;
            autor_local_json.clone()
        } else {
            autor_atual
        };

        if precisa_atualizar {
            conn.execute(
                "UPDATE segredos SET uuid = ?1, hlc = ?2, device_id = ?3, autor_json = ?4 WHERE id = ?5",
                params![uuid, hlc, dev_id, autor_json, id],
            )?;
        }

        let payload_json = montar_payload_upsert(
            &uuid,
            &nome,
            &descricao,
            &chave_campo,
            &valor_segredo,
            documento.as_deref(),
            &criado_em,
            &atualizado_em,
            &hlc,
            &dev_id,
            &autor_json,
        )?;
        let objeto_tag = calcular_objeto_tag(&chave_tag, "segredos", &uuid);
        let op_id = Uuid::new_v4().to_string();

        conn.execute(
            "INSERT INTO cofre_sync_ops
                (op_id, hlc, device_id, entidade_uuid, objeto_tag, tipo_op, payload_json, autor_json, origem, assinatura, criado_em)
             VALUES (?1, ?2, ?3, ?4, ?5, 'upsert', ?6, ?7, 'local', NULL, ?8)",
            params![
                op_id,
                hlc,
                dev_id,
                uuid,
                objeto_tag.as_slice(),
                payload_json,
                autor_json,
                agora_iso
            ],
        )?;
        semeadas += 1;
    }

    conn.execute(
        "INSERT INTO cofre_sync_meta (chave, valor) VALUES ('semeado_v1', '1')
         ON CONFLICT(chave) DO UPDATE SET valor = '1'",
        [],
    )?;

    Ok(semeadas)
}

/// Aplica uma [`OpCofre`] remota no `<bancada>/cofre.db` cifrado com:
/// - idempotência por `op_id`;
/// - LWW determinístico por `(hlc DESC, device_id DESC)`;
/// - anti-ressurreição contra `cofre_sync_tombstones` e `poda_cutoff_hlc`;
/// - `INSERT ... ON CONFLICT(uuid) DO UPDATE` preservando o `id` inteiro local (nunca `INSERT OR REPLACE`);
/// - gravação em `cofre_sync_ops` com `origem = 'remota'` e `assinatura` preservada para relay A → B → C;
/// - zero vazamento do valor do segredo em mensagens de erro.
pub fn aplicar_op_remota_cofre(conn: &Connection, op: &OpCofre) -> Res<ResultadoAplicacaoCofre> {
    let device = device_local_cofre()?;
    aplicar_op_remota_cofre_com_device(conn, op, &device, agora_ms())
}

/// Variante determinística de [`aplicar_op_remota_cofre`] com [`DeviceLocal`] e `agora_ms` explícitos.
pub fn aplicar_op_remota_cofre_com_device(
    conn: &Connection,
    op: &OpCofre,
    local_device: &DeviceLocal,
    agora_ms_val: u64,
) -> Res<ResultadoAplicacaoCofre> {
    if op.op_id.trim().is_empty()
        || op.hlc.trim().is_empty()
        || op.device_id.trim().is_empty()
        || op.entidade_uuid.trim().is_empty()
    {
        return Err(erro("operação remota do cofre com metadados obrigatórios vazios"));
    }

    let sp = SavepointGuard::iniciar(conn, "op_cofre")?;

    // 1. Idempotência por `op_id`.
    let ja_existe: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM cofre_sync_ops WHERE op_id = ?1",
            [&op.op_id],
            |r| r.get(0),
        )
        .optional()?;
    if ja_existe.is_some() {
        sp.commit()?;
        return Ok(ResultadoAplicacaoCofre::IgnoradaDuplicata);
    }

    // 2. Valida e mescla HLC remoto (+5 min máximo de deriva futura).
    mesclar_hlc_remoto_cofre(conn, &local_device.device_id, &op.hlc, agora_ms_val)?;

    let meta = ler_meta_cofre(conn)?;
    let tombstone: Option<(String, String)> = conn
        .query_row(
            "SELECT apagado_hlc, apagado_device_id FROM cofre_sync_tombstones WHERE entidade_uuid = ?1",
            [&op.entidade_uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let atual: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, hlc, device_id FROM segredos WHERE uuid = ?1",
            [&op.entidade_uuid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;

    let objeto_tag_gravar: Vec<u8> = if op.objeto_tag.is_empty() {
        let chave_tag = chave_tag_local_cofre(conn)?;
        calcular_objeto_tag(&chave_tag, "segredos", &op.entidade_uuid).to_vec()
    } else {
        op.objeto_tag.clone()
    };
    let criado_em_op = if op.criado_em.trim().is_empty() {
        crate::db::agora()
    } else {
        op.criado_em.clone()
    };

    let resultado = match op.tipo_op.as_str() {
        "upsert" => {
            // Anti-ressurreição contra `poda_cutoff_hlc` para entidades ausentes.
            if atual.is_none()
                && !meta.poda_cutoff_hlc.trim().is_empty()
                && op.hlc.as_str() <= meta.poda_cutoff_hlc.as_str()
            {
                sp.commit()?;
                return Ok(ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone);
            }
            // Anti-ressurreição contra tombstone conhecido.
            if let Some((ref t_hlc, ref t_dev)) = tombstone
                && comparar_lww(&op.hlc, &op.device_id, t_hlc, t_dev) != Ordering::Greater
            {
                sp.commit()?;
                return Ok(ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone);
            }
            // LWW determinístico contra versão viva existente.
            if let Some((_, ref a_hlc, ref a_dev)) = atual
                && !a_hlc.trim().is_empty()
                && comparar_lww(&op.hlc, &op.device_id, a_hlc, a_dev) != Ordering::Greater
            {
                sp.commit()?;
                return Ok(ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone);
            }

            // Parse seguro do payload (JAMAIS incluir erro/valor do segredo na mensagem).
            let payload_val: Value = serde_json::from_str(&op.payload_json).map_err(|_| {
                erro(format!("payload JSON inválido na op remota '{}'", op.op_id))
            })?;
            let nome = payload_val
                .get("nome")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    erro(format!("campo 'nome' ausente ou vazio na op remota '{}'", op.op_id))
                })?;
            let valor_segredo = payload_val
                .get("valor")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    erro(format!("campo 'valor' ausente na op remota '{}'", op.op_id))
                })?;
            let descricao = payload_val
                .get("descricao")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let chave_campo = payload_val
                .get("chave")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let documento = payload_val
                .get("documento")
                .and_then(Value::as_str)
                .map(codigo)
                .filter(|c| !c.is_empty());
            let agora = crate::db::agora();
            let criado_em = payload_val
                .get("criado_em")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&agora);
            let atualizado_em = payload_val
                .get("atualizado_em")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&agora);

            // NUNCA usar `INSERT OR REPLACE`: preserva `id` inteiro local (referências `cofre:<id>`).
            conn.execute(
                "INSERT INTO segredos
                    (nome, descricao, chave, valor, documento, criado_em, atualizado_em, uuid, hlc, device_id, autor_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(uuid) DO UPDATE SET
                    nome = excluded.nome,
                    descricao = excluded.descricao,
                    chave = excluded.chave,
                    valor = excluded.valor,
                    documento = excluded.documento,
                    atualizado_em = excluded.atualizado_em,
                    hlc = excluded.hlc,
                    device_id = excluded.device_id,
                    autor_json = excluded.autor_json",
                params![
                    nome,
                    descricao,
                    chave_campo,
                    valor_segredo,
                    documento,
                    criado_em,
                    atualizado_em,
                    op.entidade_uuid,
                    op.hlc,
                    op.device_id,
                    op.autor_json
                ],
            )?;

            if tombstone.is_some() {
                conn.execute(
                    "DELETE FROM cofre_sync_tombstones WHERE entidade_uuid = ?1",
                    [&op.entidade_uuid],
                )?;
            }

            let id_local: i64 = conn.query_row(
                "SELECT id FROM segredos WHERE uuid = ?1",
                [&op.entidade_uuid],
                |r| r.get(0),
            )?;

            conn.execute(
                "INSERT INTO cofre_sync_ops
                    (op_id, hlc, device_id, entidade_uuid, objeto_tag, tipo_op, payload_json, autor_json, origem, assinatura, criado_em)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'upsert', ?6, ?7, 'remota', ?8, ?9)",
                params![
                    op.op_id,
                    op.hlc,
                    op.device_id,
                    op.entidade_uuid,
                    objeto_tag_gravar,
                    op.payload_json,
                    op.autor_json,
                    op.assinatura,
                    criado_em_op
                ],
            )?;

            ResultadoAplicacaoCofre::Aplicada {
                id_local: Some(id_local),
            }
        }
        "delete" | "tombstone" => {
            // Se há uma versão viva estritamente mais nova que este delete, o delete perde.
            if let Some((_, ref a_hlc, ref a_dev)) = atual
                && !a_hlc.trim().is_empty()
                && comparar_lww(&op.hlc, &op.device_id, a_hlc, a_dev) == Ordering::Less
            {
                sp.commit()?;
                return Ok(ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone);
            }
            // Se já não existe linha viva e há tombstone mais novo ou igual, ignora.
            if atual.is_none()
                && let Some((ref t_hlc, ref t_dev)) = tombstone
                && comparar_lww(&op.hlc, &op.device_id, t_hlc, t_dev) != Ordering::Greater
            {
                sp.commit()?;
                return Ok(ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone);
            }

            let apagado_em = serde_json::from_str::<Value>(&op.payload_json)
                .ok()
                .and_then(|v| v.get("apagado_em").and_then(Value::as_str).map(str::to_string))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| criado_em_op.clone());

            conn.execute(
                "DELETE FROM segredos WHERE uuid = ?1",
                [&op.entidade_uuid],
            )?;
            conn.execute(
                "INSERT INTO cofre_sync_tombstones (entidade_uuid, apagado_hlc, apagado_device_id, apagado_em)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(entidade_uuid) DO UPDATE SET
                     apagado_hlc = excluded.apagado_hlc,
                     apagado_device_id = excluded.apagado_device_id,
                     apagado_em = excluded.apagado_em",
                params![op.entidade_uuid, op.hlc, op.device_id, apagado_em],
            )?;
            conn.execute(
                "INSERT INTO cofre_sync_ops
                    (op_id, hlc, device_id, entidade_uuid, objeto_tag, tipo_op, payload_json, autor_json, origem, assinatura, criado_em)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'remota', ?9, ?10)",
                params![
                    op.op_id,
                    op.hlc,
                    op.device_id,
                    op.entidade_uuid,
                    objeto_tag_gravar,
                    op.tipo_op,
                    op.payload_json,
                    op.autor_json,
                    op.assinatura,
                    criado_em_op
                ],
            )?;

            ResultadoAplicacaoCofre::Aplicada { id_local: None }
        }
        outro => {
            return Err(erro(format!(
                "tipo_op desconhecido '{}' na op remota '{}'",
                outro, op.op_id
            )));
        }
    };

    sp.commit()?;
    Ok(resultado)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn kat_v075_contas_do_chaveiro_do_cofre() {
        // legado por caminho normalizado (sem `bancada_id`): minúsculas, `\` e sem barra final
        assert_eq!(conta("/home/Paulo/Atelier/Bancadas/Trabalho/"), "\\home\\paulo\\atelier\\bancadas\\trabalho");
        assert_eq!(conta("C:\\Users\\Paulo\\atelier\\bancadas\\X\\"), "c:\\users\\paulo\\atelier\\bancadas\\x");
        // sem `atelier.db`, a conta primária cai no legado
        assert_eq!(conta_primaria("/nao/existe/Trabalho"), "\\nao\\existe\\trabalho");
        assert_eq!(
            crate::contratos_v1::conta_chaveiro_cofre("7d2f6a5e-3b1c-4e8a-9f00-112233445566"),
            "bancada:7d2f6a5e-3b1c-4e8a-9f00-112233445566"
        );
    }
    use std::sync::Arc;
    use std::time::Duration;

    fn dir_temp(nome: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "atelier-cofre-{nome}-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn criar_atelier_db_com_workspace_id(pasta: &Path, workspace_id: &str) {
        let conn = Connection::open(pasta.join(crate::workspace::ARQUIVO_BANCO)).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sync_meta (chave TEXT PRIMARY KEY, valor TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS sync_ops (seq INTEGER PRIMARY KEY AUTOINCREMENT, payload TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1)",
            [workspace_id],
        )
        .unwrap();
    }

    #[test]
    fn guarda_criptografado_e_so_o_valor_sai_por_valor() {
        let dir = dir_temp("basico");
        let b = dir.to_string_lossy().to_string();
        let id = criar(
            &b,
            "Secret do app DEV",
            "o André passou",
            "client_secret",
            "s3nh@-super",
            Some("#ACE0B7A"),
        )
        .unwrap();
        criar(&b, "Senha do Oracle", "", "senha", "outra", None).unwrap();

        let l = listar(&b, Some(&["ace0b7a".to_string()]), None).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].documento.as_deref(), Some("ace0b7a"));
        assert!(
            !serde_json::to_string(&l).unwrap().contains("s3nh@"),
            "listar nunca traz o valor"
        );
        assert_eq!(valor(&b, id).unwrap(), "s3nh@-super");
        assert_eq!(achar(&b, "secret do app dev").unwrap().id, id);
        assert_eq!(achar(&b, "client_secret").unwrap().id, id);
        assert_eq!(listar(&b, None, Some("oracle")).unwrap().len(), 1);

        atualizar(&b, id, &json!({ "valor": "trocado", "documento": "" })).unwrap();
        assert_eq!(valor(&b, id).unwrap(), "trocado");
        assert_eq!(ler(&b, id).unwrap().documento, None);

        // O arquivo no disco não tem nada legível: nem o nome, nem o valor.
        let bytes = std::fs::read(dir.join(ARQUIVO)).unwrap();
        let texto = String::from_utf8_lossy(&bytes);
        assert!(
            !texto.contains("Oracle")
                && !texto.contains("trocado")
                && !texto.contains("SQLite format")
        );

        apagar(&b, id).unwrap();
        assert!(valor(&b, id).is_err());

        // Verifica que `cofre_sync_ops` registrou criar + atualizar + apagar dentro de `cofre.db`.
        let conn = abrir(&b).unwrap();
        let ops = ler_ops_cofre_desde(&conn, 0, 100).unwrap();
        assert_eq!(ops.len(), 4); // 2 creates + 1 update + 1 delete
        assert_eq!(ops[3].tipo_op, "delete");
        assert!(!format!("{:?}", ops[0]).contains("s3nh@"), "Debug de OpCofre nunca vaza valor");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chave_exportada_so_abre_com_a_senha() {
        let dir = dir_temp("chave");
        let b = dir.to_string_lossy().to_string();
        criar(&b, "Token", "", "", "abc", None).unwrap();
        let k_atual = chave(&b).unwrap();
        let arq = dir.join("cofre.chave-atelier");

        assert!(exportar_chave(&b, "curta", &arq).is_err(), "senha curta");
        exportar_chave(&b, "uma senha boa", &arq).unwrap();
        let bytes = std::fs::read(&arq).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(&hex(k_atual.as_bytes())),
            "a chave não fica legível no arquivo"
        );

        assert!(importar_chave(&b, "senha errada!", &arq).is_err());
        importar_chave(&b, "uma senha boa", &arq).unwrap();

        // Uma chave que não abre o cofre que já existe é recusada.
        let outro = dir.join("outra.chave-atelier");
        let c = abrir_com_senha(&outro, "uma senha boa").unwrap();
        c.execute_batch(&format!(
            "CREATE TABLE chave (hex TEXT, exportada_em TEXT); INSERT INTO chave VALUES ('{}', '');",
            hex(&[9; 32])
        ))
        .unwrap();
        drop(c);
        assert!(importar_chave(&b, "uma senha boa", &outro).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migracao_v0_para_v1_faz_backfill_e_semeia_ops_sem_tocar_atelier_db() {
        let dir = dir_temp("mig-v0-v1");
        let bid = Uuid::new_v4().to_string();
        criar_atelier_db_com_workspace_id(&dir, &bid);
        let b = dir.to_string_lossy().to_string();

        // Cria manualmente um cofre.db legado (v0: sem uuid/hlc/device_id/autor_json, user_version = 0).
        let k_legada = ChaveEmRam::nova([0x5A; 32]);
        {
            // Coloca a chave na conta legada (por caminho) no store de teste para testar promoção!
            let mut store = store_chaves_teste().lock().unwrap();
            store.insert(conta(&b), k_legada.clonar());
        }
        invalidar_cache_chave(&b);
        {
            let c = Connection::open(dir.join(ARQUIVO)).unwrap();
            c.execute_batch(&format!(
                "PRAGMA cipher = 'chacha20'; PRAGMA kdf_iter = 1; PRAGMA hexkey = '{}';
                 CREATE TABLE segredos (
                     id INTEGER PRIMARY KEY,
                     nome TEXT NOT NULL,
                     descricao TEXT NOT NULL DEFAULT '',
                     chave TEXT NOT NULL DEFAULT '',
                     valor TEXT NOT NULL,
                     documento TEXT,
                     criado_em TEXT NOT NULL,
                     atualizado_em TEXT NOT NULL
                 );
                 INSERT INTO segredos (nome, descricao, chave, valor, documento, criado_em, atualizado_em)
                 VALUES ('Legado 1', 'desc', 'k1', 'SEGREDO-LEGADO-XYZ', 'doc1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                 INSERT INTO segredos (nome, descricao, chave, valor, documento, criado_em, atualizado_em)
                 VALUES ('Legado 2', '', 'k2', 'OUTRO-VALOR-999', NULL, '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z');",
                hex(k_legada.as_bytes())
            ))
            .unwrap();
        }

        // Ao abrir pela API normal, promove a chave legada para `"bancada:<bid>"` e migra v0 -> v1!
        let dev = DeviceLocal::para_teste("dev-mig", "linux");
        let conn = abrir_com_device(&b, &dev).unwrap();

        let uv: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(uv, 1);

        // Chave foi promovida para `"bancada:<bid>"`.
        {
            let store = store_chaves_teste().lock().unwrap();
            let k_prom = store
                .get(&format!("bancada:{bid}"))
                .expect("chave legada deve ser promovida para bancada:<bancada_id>");
            assert_eq!(k_prom.as_bytes(), k_legada.as_bytes());
        }

        // Metadados preenchidos com o `bancada_id` lido de `atelier.db`.
        let meta = ler_meta_cofre(&conn).unwrap();
        assert_eq!(meta.workspace_id, bid);
        assert_eq!(meta.poda_epoca, 0);
        assert_eq!(meta.poda_cutoff_hlc, "");
        assert!(!meta.encarnacao_id.is_empty());
        assert!(!meta.ultimo_hlc.is_empty());

        // Backfill determinístico: ambos os segredos receberam uuid, hlc monotônico, device_id e autor_json.
        let mut st = conn
            .prepare("SELECT id, uuid, hlc, device_id, autor_json FROM segredos ORDER BY id ASC")
            .unwrap();
        let linhas: Vec<(i64, String, String, String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(linhas.len(), 2);
        assert!(!linhas[0].1.is_empty() && !linhas[1].1.is_empty() && linhas[0].1 != linhas[1].1);
        assert!(linhas[0].2 < linhas[1].2, "HLC do backfill deve ser monotônico");
        assert_eq!(linhas[0].3, "dev-mig");
        assert!(linhas[0].4.contains("\"tipo\":\"humano\""));

        // Semeadura inicial idempotente para cofres migrados.
        assert_eq!(max_seq_cofre(&conn).unwrap(), 0);
        assert_eq!(semear_ops_cofre_iniciais_com_device(&conn, &dev).unwrap(), 2);
        assert_eq!(semear_ops_cofre_iniciais_com_device(&conn, &dev).unwrap(), 0);
        assert_eq!(max_seq_cofre(&conn).unwrap(), 2);

        // REGRA DE OURO: nenhum segredo, valor ou `cofre_sync_ops` em `atelier.db`!
        let atelier_bytes = std::fs::read(dir.join(crate::workspace::ARQUIVO_BANCO)).unwrap();
        let atelier_txt = String::from_utf8_lossy(&atelier_bytes);
        assert!(!atelier_txt.contains("SEGREDO-LEGADO-XYZ"));
        assert!(!atelier_txt.contains("OUTRO-VALOR-999"));
        assert!(!atelier_txt.contains("cofre_sync_ops"));
        let conn_at = Connection::open(dir.join(crate::workspace::ARQUIVO_BANCO)).unwrap();
        let qtd_sync_ops: i64 = conn_at
            .query_row("SELECT COUNT(*) FROM sync_ops", [], |r| r.get(0))
            .unwrap();
        assert_eq!(qtd_sync_ops, 0, "sync_ops de atelier.db jamais recebe operações do cofre");

        // Mover a pasta da bancada continua abrindo o mesmo cofre graças à chave por `bancada_id`!
        drop(st);
        drop(conn);
        drop(conn_at);
        let dir_movido = dir_temp("mig-movido");
        std::fs::remove_dir_all(&dir_movido).unwrap();
        std::fs::rename(&dir, &dir_movido).unwrap();
        invalidar_cache_chave(&b);
        let b_movido = dir_movido.to_string_lossy().to_string();
        assert_eq!(valor(&b_movido, 1).unwrap(), "SEGREDO-LEGADO-XYZ");
        assert_eq!(valor(&b_movido, 2).unwrap(), "OUTRO-VALOR-999");

        let _ = std::fs::remove_dir_all(&dir_movido);
    }

    #[test]
    fn chave_arquivo_promove_legada_para_workspace_id_em_pasta_isolada() {
        let pasta_home = dir_temp("home-arq");
        let primaria = format!("bancada:{}", Uuid::new_v4());
        let legada = "c:\\antigo\\caminho\\bancada";

        // Grava uma chave legada no arquivo FNV-1a antigo.
        let k_antiga = ChaveEmRam::nova([0x3C; 32]);
        let arq_leg = arquivo_da_conta_em(&pasta_home, legada);
        gravar_arquivo_chave(&arq_leg, &k_antiga).unwrap();

        // Buscar pela primária deve promover automaticamente para o novo arquivo por `bancada_id`.
        let lida = chave_do_arquivo_em(&pasta_home, &primaria, legada).unwrap();
        assert_eq!(lida.as_bytes(), k_antiga.as_bytes());
        let arq_prim = arquivo_da_conta_em(&pasta_home, &primaria);
        assert!(arq_prim.exists());
        assert_eq!(std::fs::read(&arq_prim).unwrap(), k_antiga.as_bytes());

        let _ = std::fs::remove_dir_all(&pasta_home);
    }

    #[test]
    fn aplicar_op_remota_lww_anti_ressurreicao_e_preserva_id_local() {
        let dir = dir_temp("lww-remoto");
        let bid = Uuid::new_v4().to_string();
        criar_atelier_db_com_workspace_id(&dir, &bid);
        let b = dir.to_string_lossy().to_string();

        let dev_a = DeviceLocal::para_teste("dev-a", "linux");
        let dev_b = DeviceLocal::para_teste("dev-b", "windows");
        let id_local = criar_com_device(&b, "API Key", "inicial", "api_key", "v1", Some("doc1"), &dev_a).unwrap();

        let conn = abrir_com_device(&b, &dev_a).unwrap();
        let (uuid_s, hlc_v1): (String, String) = conn
            .query_row("SELECT uuid, hlc FROM segredos WHERE id = ?1", [id_local], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let hlc_parsed = Hlc::from_str(&hlc_v1).unwrap();
        let agora_t = hlc_parsed.wall_ms + 1_000;

        // 1. Op remota mais antiga perde (LWW).
        let hlc_velho = Hlc {
            wall_ms: hlc_parsed.wall_ms.saturating_sub(500),
            logical: 0,
            device_id: "dev-b".into(),
        }
        .to_string();
        let op_velha = OpCofre {
            seq: 1,
            op_id: "op-velha".into(),
            hlc: hlc_velho.clone(),
            device_id: "dev-b".into(),
            entidade_uuid: uuid_s.clone(),
            objeto_tag: vec![1; 32],
            tipo_op: "upsert".into(),
            payload_json: montar_payload_upsert(
                &uuid_s,
                "API Key Velha",
                "",
                "api_key",
                "v0",
                None,
                "2026-01-01T00:00:00Z",
                "2026-01-01T00:00:00Z",
                &hlc_velho,
                "dev-b",
                "{}",
            )
            .unwrap(),
            autor_json: serde_json::to_string(&Autor::humano_local(&dev_b)).unwrap(),
            origem: "local".into(),
            assinatura: Some(vec![0xAA; 64]),
            criado_em: crate::db::agora(),
        };
        assert_eq!(
            aplicar_op_remota_cofre_com_device(&conn, &op_velha, &dev_a, agora_t).unwrap(),
            ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone
        );
        assert_eq!(valor(&b, id_local).unwrap(), "v1");

        // 2. Op remota mais nova vence e PRESERVA o `id` inteiro local!
        let hlc_v2 = Hlc {
            wall_ms: hlc_parsed.wall_ms + 100,
            logical: 0,
            device_id: "dev-b".into(),
        }
        .to_string();
        let op_v2 = OpCofre {
            seq: 2,
            op_id: "op-v2".into(),
            hlc: hlc_v2.clone(),
            device_id: "dev-b".into(),
            entidade_uuid: uuid_s.clone(),
            objeto_tag: vec![2; 32],
            tipo_op: "upsert".into(),
            payload_json: montar_payload_upsert(
                &uuid_s,
                "API Key Nova",
                "atualizada",
                "api_key",
                "v2-secreto",
                Some("doc2"),
                "2026-01-01T00:00:00Z",
                "2026-01-02T00:00:00Z",
                &hlc_v2,
                "dev-b",
                "{}",
            )
            .unwrap(),
            autor_json: serde_json::to_string(&Autor::humano_local(&dev_b)).unwrap(),
            origem: "local".into(),
            assinatura: Some(vec![0xBB; 64]),
            criado_em: crate::db::agora(),
        };
        assert_eq!(
            aplicar_op_remota_cofre_com_device(&conn, &op_v2, &dev_a, agora_t).unwrap(),
            ResultadoAplicacaoCofre::Aplicada {
                id_local: Some(id_local)
            }
        );
        assert_eq!(ler(&b, id_local).unwrap().nome, "API Key Nova");
        assert_eq!(valor(&b, id_local).unwrap(), "v2-secreto");

        // Reaplicar a mesma `op_id` é idempotente.
        assert_eq!(
            aplicar_op_remota_cofre_com_device(&conn, &op_v2, &dev_a, agora_t).unwrap(),
            ResultadoAplicacaoCofre::IgnoradaDuplicata
        );

        // A assinatura e `origem = 'remota'` foram preservadas em `cofre_sync_ops` para relay.
        let (origem_gravada, ass_gravada): (String, Option<Vec<u8>>) = conn
            .query_row(
                "SELECT origem, assinatura FROM cofre_sync_ops WHERE op_id = 'op-v2'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(origem_gravada, "remota");
        assert_eq!(ass_gravada.as_deref(), Some([0xBB; 64].as_slice()));

        // 3. Delete mais novo remove o segredo e grava tombstone; upsert anterior ao tombstone NÃO ressuscita!
        let hlc_del = Hlc {
            wall_ms: hlc_parsed.wall_ms + 300,
            logical: 0,
            device_id: "dev-b".into(),
        }
        .to_string();
        let op_del = OpCofre {
            seq: 3,
            op_id: "op-del".into(),
            hlc: hlc_del.clone(),
            device_id: "dev-b".into(),
            entidade_uuid: uuid_s.clone(),
            objeto_tag: vec![2; 32],
            tipo_op: "delete".into(),
            payload_json: montar_payload_delete(&uuid_s, &hlc_del, "dev-b", "2026-01-03T00:00:00Z")
                .unwrap(),
            autor_json: serde_json::to_string(&Autor::humano_local(&dev_b)).unwrap(),
            origem: "local".into(),
            assinatura: Some(vec![0xCC; 64]),
            criado_em: crate::db::agora(),
        };
        assert_eq!(
            aplicar_op_remota_cofre_com_device(&conn, &op_del, &dev_a, agora_t).unwrap(),
            ResultadoAplicacaoCofre::Aplicada { id_local: None }
        );
        assert!(valor(&b, id_local).is_err());

        // Tentativa de ressurreição com HLC anterior ao tombstone é ignorada!
        let hlc_zumbi = Hlc {
            wall_ms: hlc_parsed.wall_ms + 200,
            logical: 0,
            device_id: "dev-c".into(),
        }
        .to_string();
        let op_zumbi = OpCofre {
            seq: 4,
            op_id: "op-zumbi".into(),
            hlc: hlc_zumbi.clone(),
            device_id: "dev-c".into(),
            entidade_uuid: uuid_s.clone(),
            objeto_tag: vec![2; 32],
            tipo_op: "upsert".into(),
            payload_json: montar_payload_upsert(
                &uuid_s,
                "Zumbi",
                "",
                "k",
                "v-zumbi",
                None,
                "2026-01-01T00:00:00Z",
                "2026-01-02T00:00:00Z",
                &hlc_zumbi,
                "dev-c",
                "{}",
            )
            .unwrap(),
            autor_json: serde_json::to_string(&Autor::humano_local(&dev_b)).unwrap(),
            origem: "local".into(),
            assinatura: None,
            criado_em: crate::db::agora(),
        };
        assert_eq!(
            aplicar_op_remota_cofre_com_device(&conn, &op_zumbi, &dev_a, agora_t).unwrap(),
            ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone
        );
        assert!(listar(&b, None, None).unwrap().is_empty());

        // 4. Anti-ressurreição contra `poda_cutoff_hlc` para UUID nunca visto.
        let cutoff = Hlc {
            wall_ms: hlc_parsed.wall_ms + 500,
            logical: 0,
            device_id: "dev-a".into(),
        }
        .to_string();
        conn.execute(
            "UPDATE cofre_sync_meta SET valor = ?1 WHERE chave = 'poda_cutoff_hlc'",
            [&cutoff],
        )
        .unwrap();
        let uuid_podado = Uuid::new_v4().to_string();
        let op_podada = OpCofre {
            seq: 5,
            op_id: "op-podada".into(),
            hlc: hlc_zumbi.clone(),
            device_id: "dev-c".into(),
            entidade_uuid: uuid_podado.clone(),
            objeto_tag: vec![3; 32],
            tipo_op: "upsert".into(),
            payload_json: montar_payload_upsert(
                &uuid_podado,
                "Podado",
                "",
                "k",
                "v-podado",
                None,
                "2026-01-01T00:00:00Z",
                "2026-01-01T00:00:00Z",
                &hlc_zumbi,
                "dev-c",
                "{}",
            )
            .unwrap(),
            autor_json: serde_json::to_string(&Autor::humano_local(&dev_b)).unwrap(),
            origem: "local".into(),
            assinatura: None,
            criado_em: crate::db::agora(),
        };
        assert_eq!(
            aplicar_op_remota_cofre_com_device(&conn, &op_podada, &dev_a, agora_t).unwrap(),
            ResultadoAplicacaoCofre::IgnoradaAntigaOuTombstone
        );

        // 5. Erro de payload inválido NUNCA vaza o valor do segredo na mensagem!
        let op_quebrada = OpCofre {
            seq: 6,
            op_id: "op-quebrada".into(),
            hlc: Hlc {
                wall_ms: hlc_parsed.wall_ms + 700,
                logical: 0,
                device_id: "dev-b".into(),
            }
            .to_string(),
            device_id: "dev-b".into(),
            entidade_uuid: Uuid::new_v4().to_string(),
            objeto_tag: vec![4; 32],
            tipo_op: "upsert".into(),
            payload_json: "{\"valor\":\"SEGREDO-NAO-VAZAR-123\"".into(), // JSON malformado
            autor_json: "{}".into(),
            origem: "local".into(),
            assinatura: None,
            criado_em: crate::db::agora(),
        };
        let err = aplicar_op_remota_cofre_com_device(&conn, &op_quebrada, &dev_a, agora_t)
            .unwrap_err()
            .to_string();
        assert!(!err.contains("SEGREDO-NAO-VAZAR-123"));

        // 6. Watermarks monotônicos.
        let wm0 = ler_watermark_cofre(&conn, "dev-b").unwrap();
        assert_eq!(wm0.ultimo_seq_recebido, 0);
        atualizar_watermark_cofre(&conn, "dev-b", 10, &hlc_del).unwrap();
        atualizar_watermark_cofre(&conn, "dev-b", 5, &hlc_v2).unwrap();
        let wm1 = ler_watermark_cofre(&conn, "dev-b").unwrap();
        assert_eq!(wm1.ultimo_seq_recebido, 10);
        assert_eq!(wm1.ultimo_hlc, hlc_del);

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct ChaveiroMock {
        erro_leitura: Option<String>,
        erro_escrita: Option<String>,
        itens: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl ChaveiroMock {
        fn vazio() -> Self {
            Self {
                erro_leitura: None,
                erro_escrita: None,
                itens: Mutex::new(HashMap::new()),
            }
        }

        fn falhando(msg: &str) -> Self {
            Self {
                erro_leitura: Some(msg.to_string()),
                erro_escrita: Some(msg.to_string()),
                itens: Mutex::new(HashMap::new()),
            }
        }
    }

    impl BackendChaveiroLocal for ChaveiroMock {
        fn ler(&self, conta: &str) -> ResChaveiro {
            if let Some(ref e) = self.erro_leitura {
                return ResChaveiro::Erro(e.clone());
            }
            match self.itens.lock().unwrap().get(conta) {
                Some(b) => ResChaveiro::Encontrado(b.clone()),
                None => ResChaveiro::NaoEncontrado,
            }
        }

        fn gravar(&self, conta: &str, segredo: &[u8]) -> Result<(), String> {
            if let Some(ref e) = self.erro_escrita {
                return Err(e.clone());
            }
            self.itens
                .lock()
                .unwrap()
                .insert(conta.to_string(), segredo.to_vec());
            Ok(())
        }
    }

    #[test]
    fn chaveiro_indisponivel_falha_sem_criar_arquivo_e_promove_legado_existente() {
        // 1. Falha do chaveiro (erro != NoEntry): retorna erro explícito e NÃO cria arquivo em disco!
        let pasta_sem_fallback = dir_temp("chaveiro-falha");
        let primaria = format!("bancada:{}", Uuid::new_v4());
        let legada = "c:\\bancada\\prod";
        let mock_off = ChaveiroMock::falhando("Secret Service indisponível");
        let err = resolver_chave_no_chaveiro(&mock_off, &primaria, legada, &pasta_sem_fallback)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("chaveiro do sistema indisponível")
                && err.contains("não é seguro gravar a chave do cofre em arquivo"),
            "erro explícito esperado, veio: {err}"
        );
        assert!(
            !pasta_sem_fallback.join("cofre-chaves").exists(),
            "falha do chaveiro JAMAIS pode criar cofre-chaves/ em disco"
        );
        let _ = std::fs::remove_dir_all(&pasta_sem_fallback);

        // 2. Migração única de arquivo legado pré-existente (`<= v0.4.8`):
        //    NoEntry no chaveiro -> lê arquivo legado e promove imediatamente para `"bancada:<bid>"`
        //    no chaveiro nativo, sem gerar chave nova e sem criar arquivo novo em disco!
        let pasta_mig = dir_temp("chaveiro-mig-legado");
        let k_leg = ChaveEmRam::nova([0x7B; 32]);
        let arq_leg = arquivo_da_conta_em(&pasta_mig, legada);
        gravar_arquivo_chave(&arq_leg, &k_leg).unwrap();
        let arq_prim = arquivo_da_conta_em(&pasta_mig, &primaria);
        assert!(!arq_prim.exists());

        let mock_ok = ChaveiroMock::vazio();
        let promovida = resolver_chave_no_chaveiro(&mock_ok, &primaria, legada, &pasta_mig).unwrap();
        assert_eq!(promovida.as_bytes(), k_leg.as_bytes());
        assert_eq!(
            mock_ok.itens.lock().unwrap().get(&primaria).map(Vec::as_slice),
            Some(k_leg.as_bytes().as_slice()),
            "chave legada deve ser promovida para 'bancada:<bancada_id>' no chaveiro nativo"
        );
        assert!(
            !arq_prim.exists(),
            "migração para o chaveiro NÃO pode criar novo arquivo em cofre-chaves/"
        );

        // Removido o arquivo legado, a leitura seguinte continua funcionando direto pelo chaveiro.
        std::fs::remove_file(&arq_leg).unwrap();
        let do_chaveiro = resolver_chave_no_chaveiro(&mock_ok, &primaria, legada, &pasta_mig).unwrap();
        assert_eq!(do_chaveiro.as_bytes(), k_leg.as_bytes());

        let _ = std::fs::remove_dir_all(&pasta_mig);
    }

    /// Backend do cofre que conta chamadas, atrasa e pode simular chaveiro trancado.
    struct ChaveiroContador {
        trancado: bool,
        atraso: Duration,
        leituras: std::sync::atomic::AtomicUsize,
        itens: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl ChaveiroContador {
        fn novo(trancado: bool, atraso_ms: u64) -> Self {
            Self {
                trancado,
                atraso: Duration::from_millis(atraso_ms),
                leituras: std::sync::atomic::AtomicUsize::new(0),
                itens: Mutex::new(HashMap::new()),
            }
        }
        fn chamadas(&self) -> usize {
            self.leituras.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl BackendChaveiroLocal for ChaveiroContador {
        fn ler(&self, conta: &str) -> ResChaveiro {
            self.leituras.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(self.atraso);
            if self.trancado {
                return ResChaveiro::Erro("chaveiro do sistema trancado".into());
            }
            match self.itens.lock().unwrap().get(conta) {
                Some(b) => ResChaveiro::Encontrado(b.clone()),
                None => ResChaveiro::NaoEncontrado,
            }
        }

        fn gravar(&self, conta: &str, segredo: &[u8]) -> Result<(), String> {
            if self.trancado {
                return Err("chaveiro do sistema trancado".into());
            }
            self.itens.lock().unwrap().insert(conta.to_string(), segredo.to_vec());
            Ok(())
        }
    }

    #[test]
    fn cofre_chaveiro_trancado_vinte_threads_fazem_uma_unica_consulta_e_o_disjuntor_segura() {
        let pasta = dir_temp("cofre-disjuntor");
        let primaria = format!("bancada:{}", Uuid::new_v4());
        let legada = "c:\\bancada\\trancada";
        let backend = Arc::new(ChaveiroContador::novo(true, 60));
        let disjuntor = Arc::new(Disjuntor::novo());
        let voo = Arc::new(Mutex::new(()));

        let hs: Vec<_> = (0..20)
            .map(|_| {
                let (b, d, v, p, pr) = (
                    Arc::clone(&backend),
                    Arc::clone(&disjuntor),
                    Arc::clone(&voo),
                    pasta.clone(),
                    primaria.clone(),
                );
                std::thread::spawn(move || {
                    resolver_chave_protegida(&d, &v, &|| None, &|_| {}, b.as_ref(), &pr, legada, &p)
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                })
            })
            .collect();
        for h in hs {
            let e = h.join().unwrap().unwrap_err();
            assert!(e.contains("chaveiro do sistema indisponível"), "{e}");
        }
        // 1 consulta da chave primária (a leitura da legada nem chega a acontecer: falhou na primeira)
        assert_eq!(backend.chamadas(), 1, "single-flight + cache negativo: uma única chamada ao backend");

        // dentro da janela de backoff: zero chamadas novas
        for _ in 0..20 {
            assert!(
                resolver_chave_protegida(&disjuntor, &voo, &|| None, &|_| {}, backend.as_ref(), &primaria, legada, &pasta)
                    .is_err()
            );
        }
        assert_eq!(backend.chamadas(), 1);
        assert!(disjuntor.restante().is_some());

        // liberar (ação explícita do usuário) permite nova tentativa
        disjuntor.resetar();
        assert!(
            resolver_chave_protegida(&disjuntor, &voo, &|| None, &|_| {}, backend.as_ref(), &primaria, legada, &pasta).is_err()
        );
        assert_eq!(backend.chamadas(), 2);
        let _ = std::fs::remove_dir_all(&pasta);
    }

    #[test]
    fn cofre_chaveiro_trancado_tem_teto_de_60s_e_falha_grave_vai_a_300s() {
        let tranc = format!("{MSG_CHAVEIRO_INDISPONIVEL} ({MSG_TRANCADO})");
        let d = Disjuntor::novo();
        for _ in 0..4 {
            registrar_falha_chaveiro(&d, tranc.clone());
            assert!(d.restante().unwrap().as_secs() <= 60, "trancado nunca passa de 60s");
            d.resetar_janela_para_teste();
        }
        let d = Disjuntor::novo();
        let grave = format!("{MSG_CHAVEIRO_INDISPONIVEL} (timeout)");
        for _ in 0..4 {
            registrar_falha_chaveiro(&d, grave.clone());
            d.resetar_janela_para_teste();
        }
        registrar_falha_chaveiro(&d, grave);
        let r = d.restante().unwrap().as_secs();
        assert!((298..=300).contains(&r), "falha grave segue até 300s, veio {r}s");
    }

    #[test]
    fn cofre_single_flight_reaproveita_a_chave_que_o_primeiro_colocou_em_cache() {
        let pasta = dir_temp("cofre-voo-unico");
        let primaria = format!("bancada:{}", Uuid::new_v4());
        let legada = primaria.clone();
        let backend = Arc::new(ChaveiroContador::novo(false, 40));
        let disjuntor = Arc::new(Disjuntor::novo());
        let voo = Arc::new(Mutex::new(()));
        let cache: Arc<Mutex<Option<ChaveEmRam>>> = Arc::new(Mutex::new(None));

        let hs: Vec<_> = (0..20)
            .map(|_| {
                let (b, d, v, c, p, pr, lg) = (
                    Arc::clone(&backend),
                    Arc::clone(&disjuntor),
                    Arc::clone(&voo),
                    Arc::clone(&cache),
                    pasta.clone(),
                    primaria.clone(),
                    legada.clone(),
                );
                std::thread::spawn(move || {
                    let em_cache = || c.lock().unwrap().as_ref().map(ChaveEmRam::clonar);
                    let guardar = |k: &ChaveEmRam| {
                        *c.lock().unwrap() = Some(k.clonar());
                    };
                    let k = resolver_chave_protegida(&d, &v, &em_cache, &guardar, b.as_ref(), &pr, &lg, &p).unwrap();
                    k.as_bytes().to_vec()
                })
            })
            .collect();
        let chaves: Vec<Vec<u8>> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        assert!(chaves.windows(2).all(|w| w[0] == w[1]), "todos recebem a mesma chave");
        assert_eq!(backend.chamadas(), 1, "uma única leitura no chaveiro para 20 chamadas paralelas");
        assert!(disjuntor.bloqueio().is_none(), "sucesso mantém o disjuntor fechado");
        let _ = std::fs::remove_dir_all(&pasta);
    }

    #[test]
    fn cofre_com_arquivo_de_teste_nunca_toca_o_chaveiro_do_so() {
        // `ATELIER_COFRE_CHAVE=arquivo` (e o store em memória dos testes) resolvem sem passar por
        // `resolver_chave_protegida`/chaveiro: nenhum disjuntor é consultado e o cofre abre normalmente.
        let dir = dir_temp("cofre-sem-chaveiro");
        let b = dir.to_string_lossy().to_string();
        let id = criar(&b, "Token", "desc", "tok", "valor-secreto", None).unwrap();
        assert_eq!(valor(&b, id).unwrap(), "valor-secreto");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolver_referencias_cofre_uuid_e_id_legado_e_guarda_semeado_v1() {
        let dir = dir_temp("refs-e-indice");
        let bid = Uuid::new_v4().to_string();
        criar_atelier_db_com_workspace_id(&dir, &bid);
        let b = dir.to_string_lossy().to_string();

        let id1 = criar(&b, "Token Alfa", "desc", "alfa", "val-alfa", None).unwrap();
        let s1 = ler(&b, id1).unwrap();
        assert!(!s1.uuid.is_empty());

        let conn = abrir(&b).unwrap();
        // Índice cofre_sync_ops_entidade criado na migração v1.
        let tem_idx: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'cofre_sync_ops_entidade')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(tem_idx, "índice cofre_sync_ops_entidade deve existir na migração v1");

        // Referências aceitas: cofre:<uuid>, <uuid>, cofre:<id>, <id>.
        for r in [
            format!("cofre:{}", s1.uuid),
            s1.uuid.clone(),
            format!("cofre:{id1}"),
            id1.to_string(),
        ] {
            let achado = ler_por_ref(&conn, &r).unwrap().expect("deve achar");
            assert_eq!(achado.id, id1);
            assert_eq!(achado.uuid, s1.uuid);
            assert_eq!(resolver_id_por_ref(&conn, &r).unwrap(), id1);
            assert_eq!(valor_ref(&b, &r).unwrap(), "val-alfa");
            assert_eq!(achar(&b, &r).unwrap().uuid, s1.uuid);
        }

        atualizar_ref(&b, &format!("cofre:{}", s1.uuid), &json!({ "valor": "val-novo" })).unwrap();
        assert_eq!(valor_ref(&b, &s1.uuid).unwrap(), "val-novo");

        // Guarda semeado_v1 gravada em cofre_sync_meta.
        let dev = DeviceLocal::para_teste("dev-sem", "linux");
        assert_eq!(semear_ops_cofre_iniciais_com_device(&conn, &dev).unwrap(), 0);
        let flag: String = conn
            .query_row(
                "SELECT valor FROM cofre_sync_meta WHERE chave = 'semeado_v1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(flag, "1");

        apagar_ref(&b, &format!("cofre:{}", s1.uuid)).unwrap();
        assert!(ler_ref(&b, &s1.uuid).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
