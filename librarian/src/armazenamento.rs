//! Armazenamento Zero-Knowledge do Librarian, isolado por `dono_id`.
//!
//! Por dono, em `<dados>/donos/<dono_id>/`:
//!
//! ```text
//! indice.db        SQLite (WAL, foreign_keys=ON): objetos_compactados, log_dispositivos,
//!                  envelopes_opacos, chunks_cifrados, aposentados_cifrados
//! chunks/<hh>/<hash>        chunks cifrados (com padding em faixas)
//! aposentados/<id>.cifrado  aposentados/*.zip cifrados (com padding em faixas)
//! ```
//!
//! **Nada aqui decifra coisa alguma**: não existe campo de chave simétrica nem de plaintext.
//! O Librarian só enxerga ciphertext, o cabeçalho autenticado do envelope (`objeto_tag`,
//! `chave_versao`, `key_id`, `compressao`), `id_objeto` opaco e envelopes X25519 opacos.
//! A compactação mantém só a versão mais recente de cada `(escopo_id, objeto_tag)`.

use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use atelier_core::rede::cripto::{TAMANHO_CABECALHO, desserializar_cabecalho};
use atelier_core::rede::log_dispositivos::{EstadoConfianca, EventoLogDispositivos, reconstruir_estado};
use atelier_core::rede::semente::verificar_assinatura_ed25519;
use atelier_core::rede::{
    CabecaLog, Compressao, EnvelopeChave, ErroRede, EstadoDispositivo, PapelDispositivo, ResRede, TipoChave,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::config::{
    COTA_PADRAO_BYTES_POR_DONO, preparar_diretorio_privado, raiz_pub_de_dono_id, validar_dono_id,
};
use crate::protocolo::{
    AposentadoInfo, CabecalhoIngestao, EscopoInfo, MAX_APOSENTADO, MAX_CHUNK_CIFRADO, MAX_ENVELOPE_OBJETO,
    MAX_ITENS_PAGINA, MAX_PARTE_APOSENTADO, ORCAMENTO_PAGINA_BYTES, ObjetoIngestao, ObjetoServido,
};

pub use crate::padding::{aplicar_padding_faixa, remover_padding_faixa};

const PREFIXO_ARQUIVO_PADDING: u64 = 8;
const TOLERANCIA_HLC_FUTURO_MS: u64 = 5 * 60 * 1000;
/// Máximo de uploads `.parcial` de aposentados simultâneos por dono.
pub const MAX_PARCIAIS_SIMULTANEOS_POR_DONO: usize = 16;
/// Tempo máximo de inatividade de um arquivo `.parcial` antes de ser coletado como órfão (24 h).
pub const TTL_PARCIAL_SEGS: u64 = 24 * 60 * 60;

/// Resultado da ingestão de um objeto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultadoIngestao {
    /// Primeira versão deste `(escopo_id, objeto_tag)`.
    Gravado,
    /// Substituiu uma versão mais antiga (a antiga foi compactada, sem decifrar).
    GravadoCompactando,
    /// A mesma `op_id` já estava guardada.
    Duplicado,
    /// Já existe uma versão mais nova (inclusive tombstone): a recebida é descartada.
    Obsoleto,
}

/// Progresso de um upload de `aposentado.zip` cifrado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressoAposentado {
    pub recebido: u64,
    pub concluido: bool,
}

/// Contagens do namespace de um dono.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct EstatisticasDono {
    pub escopos: u64,
    pub objetos: u64,
    pub versoes_compactadas: u64,
    pub eventos_log: u64,
    pub envelopes: u64,
    pub chunks: u64,
    pub aposentados: u64,
}

/// Gerenciador dos namespaces de todos os donos (um diretório e um SQLite por dono).
pub struct ArmazenamentoLibrarian {
    raiz: PathBuf,
    permitidos: Option<BTreeSet<String>>,
    cota_bytes_por_dono: u64,
    abertos: Mutex<HashMap<String, Arc<ArmazenoDono>>>,
}

impl ArmazenamentoLibrarian {
    /// Abre o volume com cota padrão por dono (`COTA_PADRAO_BYTES_POR_DONO`).
    /// `permitidos = None` aceita qualquer `dono_id` válido; `Some` aplica ACL.
    pub fn abrir(dados: &Path, permitidos: Option<BTreeSet<String>>) -> ResRede<Self> {
        Self::abrir_com_cota(dados, permitidos, COTA_PADRAO_BYTES_POR_DONO)
    }

    /// Abre o volume definindo a cota máxima (em bytes) por dono e limpa `.parcial` expirados no boot.
    pub fn abrir_com_cota(
        dados: &Path,
        permitidos: Option<BTreeSet<String>>,
        cota_bytes_por_dono: u64,
    ) -> ResRede<Self> {
        if cota_bytes_por_dono == 0 {
            return Err(ErroRede::Invalido("cota_bytes_por_dono deve ser maior que zero".into()));
        }
        preparar_diretorio_privado(dados)?;
        preparar_diretorio_privado(&dados.join("donos"))?;
        let instancia = Self {
            raiz: dados.to_path_buf(),
            permitidos,
            cota_bytes_por_dono,
            abertos: Mutex::new(HashMap::new()),
        };
        // Limpa arquivos `.parcial` órfãos/expirados já existentes no boot.
        let _ = instancia.limpar_parciais_expirados_todos(Duration::from_secs(TTL_PARCIAL_SEGS));
        Ok(instancia)
    }

    pub fn raiz(&self) -> &Path {
        &self.raiz
    }

    pub fn cota_bytes_por_dono(&self) -> u64 {
        self.cota_bytes_por_dono
    }

    /// Diretório do namespace de um dono (`<dados>/donos/<dono_id>`).
    pub fn diretorio_do_dono(&self, dono_id: &str) -> PathBuf {
        self.raiz.join("donos").join(dono_id)
    }

    /// Namespace de um dono (criado na primeira vez). Recusa `dono_id` inválido ou fora da ACL.
    pub fn dono(&self, dono_id: &str) -> ResRede<Arc<ArmazenoDono>> {
        validar_dono_id(dono_id)?;
        if let Some(p) = &self.permitidos
            && !p.contains(dono_id)
        {
            return Err(ErroRede::NaoAutorizado(format!("dono_id '{dono_id}' fora da lista de permitidos")));
        }
        let mut abertos = self.abertos.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(a) = abertos.get(dono_id) {
            return Ok(Arc::clone(a));
        }
        let novo = Arc::new(ArmazenoDono::abrir_com_cota(
            &self.diretorio_do_dono(dono_id),
            dono_id,
            self.cota_bytes_por_dono,
        )?);
        abertos.insert(dono_id.to_string(), Arc::clone(&novo));
        Ok(novo)
    }

    /// `dono_id`s que já têm namespace em disco.
    pub fn donos_existentes(&self) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(self.raiz.join("donos")) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| validar_dono_id(n).is_ok())
            .collect();
        ids.sort();
        ids
    }

    /// Remove arquivos `.parcial` expirados de todos os donos (abertos ou em disco).
    pub fn limpar_parciais_expirados_todos(&self, ttl: Duration) -> usize {
        let mut removidos = 0usize;
        let abertos_snapshot: HashMap<String, Arc<ArmazenoDono>> = {
            let g = self.abertos.lock().unwrap_or_else(|e| e.into_inner());
            g.clone()
        };
        for dono in abertos_snapshot.values() {
            if let Ok(n) = dono.limpar_parciais_expirados(ttl) {
                removidos += n;
            }
        }
        for id in self.donos_existentes() {
            if abertos_snapshot.contains_key(&id) {
                continue;
            }
            let dir_ap = self.diretorio_do_dono(&id).join("aposentados");
            if let Ok((n, _bytes)) = limpar_parciais_em_dir(&dir_ap, ttl, None) {
                removidos += n;
            }
        }
        removidos
    }

    /// Encerramento limpo: checkpoint do WAL e fechamento de todos os bancos.
    pub fn fechar(&self) {
        let mut abertos = self.abertos.lock().unwrap_or_else(|e| e.into_inner());
        for (_, dono) in abertos.drain() {
            dono.fechar();
        }
    }
}

/// Namespace de um dono: índice SQLite + blobs cifrados.
pub struct ArmazenoDono {
    dono_id: String,
    raiz_pub: [u8; 32],
    dir: PathBuf,
    cota_bytes: u64,
    uso_bytes: AtomicU64,
    conn: Mutex<Option<Connection>>,
    estado_cache: Mutex<Option<(CabecaLog, Arc<EstadoConfianca>)>>,
    aposentados_em_curso: Mutex<BTreeSet<String>>,
    chunks_em_curso: Mutex<BTreeSet<[u8; 32]>>,
}

struct GuardaAposentado<'a> {
    em_curso: &'a Mutex<BTreeSet<String>>,
    id: String,
}

impl Drop for GuardaAposentado<'_> {
    fn drop(&mut self) {
        self.em_curso.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
    }
}

struct GuardaChunk<'a> {
    em_curso: &'a Mutex<BTreeSet<[u8; 32]>>,
    hash: [u8; 32],
}

impl Drop for GuardaChunk<'_> {
    fn drop(&mut self) {
        self.em_curso.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.hash);
    }
}

fn agora_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn banco(e: rusqlite::Error) -> ErroRede {
    ErroRede::Banco(e.to_string())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `catalogo_dono`, `preferencias`, `rede` (só envelopes), `bancada:<id>`, `cofre:<id>`, `canal:<id>`.
pub fn validar_escopo_id(escopo: &str, permite_rede: bool) -> ResRede<()> {
    let ok = match escopo {
        "catalogo_dono" | "preferencias" => true,
        "rede" => permite_rede,
        outro => ["bancada:", "cofre:", "canal:"].iter().any(|p| {
            outro.strip_prefix(p).is_some_and(|resto| {
                !resto.is_empty()
                    && resto.len() <= 128
                    && resto.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
        }),
    };
    if ok {
        Ok(())
    } else {
        Err(ErroRede::FormatoInvalido(format!("escopo_id inválido: '{escopo}'")))
    }
}

fn validar_hlc(hlc: &str, agora_ms: u64) -> ResRede<()> {
    let mut partes = hlc.splitn(3, '-');
    let (Some(wall), Some(logico), Some(dispositivo)) = (partes.next(), partes.next(), partes.next()) else {
        return Err(ErroRede::FormatoInvalido(format!("HLC malformado: '{hlc}'")));
    };
    let eh_hex = |t: &str, n: usize| t.len() == n && t.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !eh_hex(wall, 16) || !eh_hex(logico, 4) || dispositivo.is_empty() || dispositivo.len() > 128 {
        return Err(ErroRede::FormatoInvalido(format!("HLC malformado: '{hlc}'")));
    }
    let wall_ms = u64::from_str_radix(wall, 16).unwrap_or(u64::MAX);
    if wall_ms > agora_ms.saturating_add(TOLERANCIA_HLC_FUTURO_MS) {
        return Err(ErroRede::FormatoInvalido("HLC além do teto de +5 min no futuro".into()));
    }
    Ok(())
}

fn validar_id_aposentado(id: &str) -> ResRede<()> {
    let ok = !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && !id.contains("..")
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(ErroRede::FormatoInvalido(format!("id de aposentado inválido: '{id}'")))
    }
}

fn tipo_chave_para_texto(t: TipoChave) -> String {
    serde_json::to_value(t)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn tipo_chave_de_texto(t: &str) -> ResRede<TipoChave> {
    serde_json::from_value(serde_json::Value::String(t.to_string()))
        .map_err(|_| ErroRede::FormatoInvalido(format!("tipo_chave desconhecido no banco: '{t}'")))
}

fn compressao_para_texto(c: Compressao) -> &'static str {
    match c {
        Compressao::Nenhuma => "nenhuma",
        Compressao::Deflate => "deflate",
        Compressao::Lz4 => "lz4",
        Compressao::Zstd => "zstd",
    }
}

fn compressao_de_texto(t: &str) -> ResRede<Compressao> {
    Ok(match t {
        "nenhuma" => Compressao::Nenhuma,
        "deflate" => Compressao::Deflate,
        "lz4" => Compressao::Lz4,
        "zstd" => Compressao::Zstd,
        outro => return Err(ErroRede::FormatoInvalido(format!("compressão desconhecida no banco: '{outro}'"))),
    })
}

fn arr32(b: Vec<u8>) -> ResRede<[u8; 32]> {
    b.try_into().map_err(|_| ErroRede::FormatoInvalido("campo de 32 bytes corrompido no banco".into()))
}

fn arr8(b: Vec<u8>) -> ResRede<[u8; 8]> {
    b.try_into().map_err(|_| ErroRede::FormatoInvalido("campo de 8 bytes corrompido no banco".into()))
}

fn limite_pagina(limite: u32) -> i64 {
    i64::from(limite.clamp(1, MAX_ITENS_PAGINA))
}

#[cfg(unix)]
fn permissao_0600(caminho: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(caminho, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn permissao_0600(_caminho: &Path) {}

#[cfg(unix)]
pub(crate) fn fsync_diretorio(dir: &Path) -> ResRede<()> {
    let f = std::fs::File::open(dir)?;
    f.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn fsync_diretorio(_dir: &Path) -> ResRede<()> {
    Ok(())
}

/// Grava de forma atômica usando arquivo temporário aleatório exclusivo (`O_EXCL` / `create_new`),
/// modo `0o600` na criação, `sync_all`, `rename` e `fsync` do diretório pai.
pub(crate) fn escrever_atomico(destino: &Path, bytes: &[u8]) -> ResRede<()> {
    let pai = destino.parent().ok_or_else(|| ErroRede::Io("destino sem diretório pai".into()))?;
    std::fs::create_dir_all(pai)?;
    let nome_base = destino
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("arquivo");
    let mut rnd = [0u8; 16];
    getrandom::getrandom(&mut rnd).map_err(|e| ErroRede::Cripto(format!("CSPRNG indisponível: {e}")))?;
    let tmp = pai.join(format!(".{nome_base}.{}.tmp", hex(&rnd)));
    let mut opcoes = std::fs::OpenOptions::new();
    opcoes.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opcoes.mode(0o600);
    }
    let mut f = opcoes.open(&tmp)?;
    if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, destino) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    fsync_diretorio(pai)?;
    Ok(())
}

fn somar_bytes_arvore(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in rd.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_dir() {
                total = total.saturating_add(somar_bytes_arvore(&p));
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn contar_parciais_em_dir(dir_aposentados: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir_aposentados) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("parcial"))
        .count()
}

fn limpar_parciais_em_dir(
    dir_aposentados: &Path,
    ttl: Duration,
    em_curso: Option<&BTreeSet<String>>,
) -> ResRede<(usize, u64)> {
    let Ok(rd) = std::fs::read_dir(dir_aposentados) else {
        return Ok((0, 0));
    };
    let agora = SystemTime::now();
    let mut removidos = 0usize;
    let mut bytes_liberados = 0u64;
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("parcial") {
            continue;
        }
        if let Some(ativos) = em_curso
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && ativos.contains(stem)
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let expirado = match meta.modified() {
            Ok(mod_time) => agora.duration_since(mod_time).unwrap_or(Duration::ZERO) >= ttl,
            Err(_) => true,
        };
        if expirado && std::fs::remove_file(&path).is_ok() {
            removidos += 1;
            bytes_liberados = bytes_liberados.saturating_add(meta.len());
        }
    }
    Ok((removidos, bytes_liberados))
}

fn garantir_coluna_blake3_chunks(conn: &Connection) -> ResRede<()> {
    let mut st = conn.prepare("PRAGMA table_info(chunks_cifrados)").map_err(banco)?;
    let colunas: Vec<String> = st
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(banco)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(banco)?;
    if !colunas.iter().any(|c| c == "blake3_ciphertext") {
        conn.execute("ALTER TABLE chunks_cifrados ADD COLUMN blake3_ciphertext BLOB", [])
            .map_err(banco)?;
    }
    Ok(())
}

impl ArmazenoDono {
    fn abrir_com_cota(dir: &Path, dono_id: &str, cota_bytes: u64) -> ResRede<Self> {
        let raiz_pub = raiz_pub_de_dono_id(dono_id)?;
        preparar_diretorio_privado(dir)?;
        preparar_diretorio_privado(&dir.join("chunks"))?;
        preparar_diretorio_privado(&dir.join("aposentados"))?;
        let _ = limpar_parciais_em_dir(&dir.join("aposentados"), Duration::from_secs(TTL_PARCIAL_SEGS), None);
        let caminho_db = dir.join("indice.db");
        let conn = Connection::open(&caminho_db).map_err(banco)?;
        permissao_0600(&caminho_db);
        conn.pragma_update(None, "journal_mode", "WAL").map_err(banco)?;
        conn.pragma_update(None, "foreign_keys", "ON").map_err(banco)?;
        conn.pragma_update(None, "synchronous", "FULL").map_err(banco)?;
        conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(banco)?;
        conn.execute_batch(ESQUEMA).map_err(banco)?;
        garantir_coluna_blake3_chunks(&conn)?;
        conn.execute(
            "INSERT OR IGNORE INTO meta(chave, valor) VALUES('dono_id', ?1)",
            params![dono_id],
        )
        .map_err(banco)?;
        let gravado: String = conn
            .query_row("SELECT valor FROM meta WHERE chave='dono_id'", [], |r| r.get(0))
            .map_err(banco)?;
        if gravado != dono_id {
            return Err(ErroRede::Invalido(format!(
                "namespace '{}' pertence a outro dono_id ({gravado})",
                dir.display()
            )));
        }
        let uso_sql: i64 = conn
            .query_row(
                "SELECT COALESCE((SELECT SUM(length(envelope_cifrado)) FROM objetos_compactados), 0)
                      + COALESCE((SELECT SUM(length(ciphertext)) FROM envelopes_opacos), 0)",
                [],
                |r| r.get(0),
            )
            .map_err(banco)?;
        let uso_inicial = u64::try_from(uso_sql.max(0))
            .unwrap_or(0)
            .saturating_add(somar_bytes_arvore(&dir.join("chunks")))
            .saturating_add(somar_bytes_arvore(&dir.join("aposentados")));
        Ok(Self {
            dono_id: dono_id.to_string(),
            raiz_pub,
            dir: dir.to_path_buf(),
            cota_bytes,
            uso_bytes: AtomicU64::new(uso_inicial),
            conn: Mutex::new(Some(conn)),
            estado_cache: Mutex::new(None),
            aposentados_em_curso: Mutex::new(BTreeSet::new()),
            chunks_em_curso: Mutex::new(BTreeSet::new()),
        })
    }

    pub fn dono_id(&self) -> &str {
        &self.dono_id
    }

    pub fn raiz_pub(&self) -> [u8; 32] {
        self.raiz_pub
    }

    pub fn diretorio(&self) -> &Path {
        &self.dir
    }

    pub fn uso_bytes(&self) -> u64 {
        self.uso_bytes.load(Ordering::Relaxed)
    }

    pub fn cota_bytes(&self) -> u64 {
        self.cota_bytes
    }

    fn verificar_cota(&self, acrescimo: u64) -> ResRede<()> {
        let atual = self.uso_bytes.load(Ordering::Relaxed);
        let projetado = atual.checked_add(acrescimo).unwrap_or(u64::MAX);
        if projetado > self.cota_bytes {
            return Err(ErroRede::Invalido(format!(
                "cota de armazenamento do dono excedida ({projetado} > {} bytes)",
                self.cota_bytes
            )));
        }
        Ok(())
    }

    fn contabilizar_acrescimo(&self, bytes: u64) {
        self.uso_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    fn contabilizar_reducao(&self, bytes: u64) {
        let _ = self.uso_bytes.try_update(Ordering::Relaxed, Ordering::Relaxed, |atual| {
            Some(atual.saturating_sub(bytes))
        });
    }

    /// Remove arquivos `.parcial` cujo tempo desde a última modificação excedeu `ttl`.
    pub fn limpar_parciais_expirados(&self, ttl: Duration) -> ResRede<usize> {
        let em_curso = self.aposentados_em_curso.lock().unwrap_or_else(|e| e.into_inner());
        let (removidos, bytes) = limpar_parciais_em_dir(&self.dir.join("aposentados"), ttl, Some(&em_curso))?;
        drop(em_curso);
        if bytes > 0 {
            self.contabilizar_reducao(bytes);
        }
        Ok(removidos)
    }

    /// Piso mínimo de `seq` exigido ao semear um log ainda vazio (anti-rollback).
    pub fn piso_seq_log(&self) -> ResRede<i64> {
        self.com_conn(|c| {
            let v: Option<String> = c
                .query_row("SELECT valor FROM meta WHERE chave='piso_seq_log'", [], |r| r.get(0))
                .optional()
                .map_err(banco)?;
            Ok(v.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0).max(0))
        })
    }

    /// Eleva monotonicamente o piso mínimo de `seq` do log (nunca reduz).
    pub fn definir_piso_seq_log(&self, piso: i64) -> ResRede<()> {
        if piso <= 0 {
            return Ok(());
        }
        self.com_conn(|c| {
            let atual: i64 = c
                .query_row("SELECT valor FROM meta WHERE chave='piso_seq_log'", [], |r| r.get::<_, String>(0))
                .optional()
                .map_err(banco)?
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            if piso > atual {
                c.execute(
                    "INSERT INTO meta(chave, valor) VALUES('piso_seq_log', ?1)
                     ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                    params![piso.to_string()],
                )
                .map_err(banco)?;
            }
            Ok(())
        })
    }

    fn com_conn<T>(&self, f: impl FnOnce(&mut Connection) -> ResRede<T>) -> ResRede<T> {
        let mut guarda = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guarda
            .as_mut()
            .ok_or_else(|| ErroRede::Banco("armazenamento já foi fechado".into()))?;
        f(conn)
    }

    /// Checkpoint do WAL e fechamento do banco (remove `-wal`/`-shm`).
    pub fn fechar(&self) {
        let mut guarda = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(conn) = guarda.take() {
            let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            let _ = conn.close();
        }
    }

    // ------------------------------------------------------------------ log de dispositivos

    /// Cabeça atual do log (`seq = 0` e hash zero quando vazio).
    pub fn cabeca_log(&self) -> ResRede<CabecaLog> {
        self.com_conn(|c| cabeca_do_banco(c))
    }

    fn ler_eventos_desde(&self, apos_seq: i64, limite: Option<i64>) -> ResRede<Vec<EventoLogDispositivos>> {
        self.com_conn(|c| {
            let mut st = c
                .prepare("SELECT evento_json FROM log_dispositivos WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2")
                .map_err(banco)?;
            let linhas = st
                .query_map(params![apos_seq, limite.unwrap_or(i64::MAX)], |r| r.get::<_, String>(0))
                .map_err(banco)?;
            let mut out = Vec::new();
            for l in linhas {
                let json = l.map_err(banco)?;
                out.push(
                    serde_json::from_str::<EventoLogDispositivos>(&json)
                        .map_err(|e| ErroRede::FormatoInvalido(format!("evento do log corrompido: {e}")))?,
                );
            }
            Ok(out)
        })
    }

    /// Anexa eventos ao log append-only. Valida a cadeia **inteira** (encadeamento por
    /// `hash_anterior`, assinaturas Ed25519, gênese pela raiz e regras de delegação) com o
    /// mesmo `reconstruir_estado` dos pares: um Librarian não aceita log forjado.
    /// Retorna `(novos, duplicados)`.
    pub fn anexar_eventos_log(&self, eventos: &[EventoLogDispositivos]) -> ResRede<(u32, u32)> {
        let existentes = self.ler_eventos_desde(0, None)?;
        let mut todos = existentes.clone();
        let (mut novos, mut duplicados) = (Vec::new(), 0u32);
        for ev in eventos {
            if ev.seq < 1 {
                return Err(ErroRede::FormatoInvalido(format!(
                    "seq inválido no log de dispositivos: {} (mínimo 1)",
                    ev.seq
                )));
            }
            let cabeca_seq = i64::try_from(todos.len())
                .map_err(|_| ErroRede::FormatoInvalido("log de dispositivos excede limite suportado".into()))?;
            if ev.seq <= cabeca_seq {
                let idx_i64 = ev
                    .seq
                    .checked_sub(1)
                    .ok_or_else(|| ErroRede::FormatoInvalido("seq inválido no log de dispositivos".into()))?;
                let idx = usize::try_from(idx_i64)
                    .map_err(|_| ErroRede::FormatoInvalido("índice de seq fora de faixa".into()))?;
                let guardado = todos
                    .get(idx)
                    .ok_or_else(|| ErroRede::FormatoInvalido("índice de seq fora dos limites do log".into()))?;
                if guardado.hash == ev.hash {
                    duplicados += 1;
                    continue;
                }
                return Err(ErroRede::ConflitoLog(format!(
                    "fork no log de dispositivos: seq={} já existe com outro hash",
                    ev.seq
                )));
            }
            todos.push(ev.clone());
            novos.push(ev.clone());
        }
        if novos.is_empty() {
            return Ok((0, duplicados));
        }
        // Piso anti-rollback: quando o log ainda está vazio, exige que o lote alcance pelo menos `piso_seq_log`.
        if existentes.is_empty() {
            let piso = self.piso_seq_log()?;
            let nova_cabeca_seq = i64::try_from(todos.len())
                .map_err(|_| ErroRede::FormatoInvalido("log de dispositivos excede limite suportado".into()))?;
            if piso > 0 && nova_cabeca_seq < piso {
                return Err(ErroRede::ConflitoLog(format!(
                    "rollback de log recusado: cabeça {nova_cabeca_seq} abaixo do piso conhecido {piso}"
                )));
            }
        }
        // Valida a cadeia completa (inclusive o que já estava guardado).
        reconstruir_estado(&self.raiz_pub, &todos)?;
        self.com_conn(|c| {
            let tx = c.transaction().map_err(banco)?;
            for ev in &novos {
                let json = serde_json::to_string(ev)
                    .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando evento: {e}")))?;
                tx.execute(
                    "INSERT INTO log_dispositivos(seq, hash, hash_anterior, tipo, evento_json) VALUES(?1,?2,?3,?4,?5)",
                    params![ev.seq, ev.hash.to_vec(), ev.hash_anterior.to_vec(), ev.tipo.as_str(), json],
                )
                .map_err(banco)?;
            }
            tx.commit().map_err(banco)?;
            Ok(())
        })?;
        *self.estado_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok((novos.len() as u32, duplicados))
    }

    /// Página do log (`seq > apos_seq`), mais um indicador de que há mais.
    pub fn ler_log_pagina(&self, apos_seq: i64, limite: u32) -> ResRede<(Vec<EventoLogDispositivos>, bool)> {
        let lim = limite_pagina(limite);
        let mut eventos = self.ler_eventos_desde(apos_seq, Some(lim + 1))?;
        let mais = eventos.len() as i64 > lim;
        eventos.truncate(lim as usize);
        Ok((eventos, mais))
    }

    /// Estado de confiança derivado do log guardado (em cache enquanto a cabeça não muda).
    pub fn estado_confianca(&self) -> ResRede<Arc<EstadoConfianca>> {
        let cabeca = self.cabeca_log()?;
        {
            let cache = self.estado_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((c, estado)) = cache.as_ref()
                && *c == cabeca
            {
                return Ok(Arc::clone(estado));
            }
        }
        let eventos = self.ler_eventos_desde(0, None)?;
        let estado = Arc::new(reconstruir_estado(&self.raiz_pub, &eventos)?);
        *self.estado_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((cabeca, Arc::clone(&estado)));
        Ok(estado)
    }

    // ------------------------------------------------------------------ envelopes opacos

    /// Guarda um envelope opaco (HPKE/X25519) sem abri-lo. Retorna `true` se era novo.
    pub fn guardar_envelope(&self, env: &EnvelopeChave) -> ResRede<bool> {
        validar_escopo_id(&env.escopo_id, true)?;
        if env.ciphertext.len() < 32 + 24 + 16 || env.ciphertext.len() > 4096 {
            return Err(ErroRede::FormatoInvalido("envelope opaco com tamanho fora do esperado".into()));
        }
        if *blake3::hash(&env.ciphertext).as_bytes() != env.hash_blake3 {
            return Err(ErroRede::Cripto("hash BLAKE3 do envelope não confere com o ciphertext".into()));
        }
        if env.destinatario_pub == [0u8; 32] {
            return Err(ErroRede::FormatoInvalido("destinatário do envelope é o ponto nulo".into()));
        }
        let padded = aplicar_padding_faixa(&env.ciphertext);
        let tam_padded = padded.len() as u64;
        self.verificar_cota(tam_padded)?;
        let inserido = self.com_conn(|c| {
            let n = c
                .execute(
                    "INSERT OR IGNORE INTO envelopes_opacos
                     (escopo_id, chave_versao, tipo_chave, destinatario_pub, ciphertext, hash_blake3, criado_em)
                     VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    params![
                        env.escopo_id,
                        env.chave_versao,
                        tipo_chave_para_texto(env.tipo_chave),
                        env.destinatario_pub.to_vec(),
                        padded,
                        env.hash_blake3.to_vec(),
                        env.criado_em
                    ],
                )
                .map_err(banco)?;
            Ok(n > 0)
        })?;
        if inserido {
            self.contabilizar_acrescimo(tam_padded);
        }
        Ok(inserido)
    }

    /// Página de envelopes (opcionalmente só os de um destinatário, p.ex. `R_pub`).
    pub fn ler_envelopes_pagina(
        &self,
        destinatario: Option<[u8; 32]>,
        apos_id: i64,
        limite: u32,
    ) -> ResRede<(Vec<EnvelopeChave>, i64, bool)> {
        let lim = limite_pagina(limite);
        self.com_conn(|c| {
            let mut st = c
                .prepare(
                    "SELECT id, escopo_id, chave_versao, tipo_chave, destinatario_pub, ciphertext, hash_blake3, criado_em
                     FROM envelopes_opacos
                     WHERE id > ?1 AND (?2 IS NULL OR destinatario_pub = ?2)
                     ORDER BY id ASC LIMIT ?3",
                )
                .map_err(banco)?;
            let filtro = destinatario.map(|d| d.to_vec());
            let linhas = st
                .query_map(params![apos_id, filtro, lim + 1], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, u32>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Vec<u8>>(4)?,
                        r.get::<_, Vec<u8>>(5)?,
                        r.get::<_, Vec<u8>>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                })
                .map_err(banco)?;
            let mut out = Vec::new();
            let mut ultimo = apos_id;
            let mut mais = false;
            for l in linhas {
                let (id, escopo_id, chave_versao, tipo, dest, padded, hash, criado_em) = l.map_err(banco)?;
                if out.len() as i64 >= lim {
                    mais = true;
                    break;
                }
                ultimo = id;
                out.push(EnvelopeChave {
                    escopo_id,
                    chave_versao,
                    tipo_chave: tipo_chave_de_texto(&tipo)?,
                    destinatario_pub: arr32(dest)?,
                    ciphertext: remover_padding_faixa(&padded)?,
                    hash_blake3: arr32(hash)?,
                    criado_em,
                });
            }
            Ok((out, ultimo, mais))
        })
    }

    /// Quantos envelopes opacos existem para `destinatario`.
    pub fn contar_envelopes_para(&self, destinatario: &[u8; 32]) -> ResRede<u64> {
        self.com_conn(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM envelopes_opacos WHERE destinatario_pub = ?1",
                params![destinatario.to_vec()],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as u64)
            .map_err(banco)
        })
    }

    // ------------------------------------------------------------------ objetos compactados

    /// Ingere um objeto cifrado e compacta por `(escopo_id, objeto_tag)` **sem decifrar**.
    ///
    /// Confere: escopo, cabeçalho do envelope contra o cabeçalho externo, hash do envelope,
    /// proibição de compressão no cofre, HLC, e a assinatura Ed25519 do remetente (que precisa
    /// ser um `par` ativo no log). Vence a versão de maior `(hlc, device_pub)` (LWW); um
    /// tombstone mais novo bloqueia a ressurreição por uma atualização mais antiga.
    pub fn ingerir_objeto(&self, obj: &ObjetoIngestao) -> ResRede<ResultadoIngestao> {
        let c = &obj.cabecalho;
        validar_escopo_id(&c.escopo_id, false)?;
        if c.op_id.is_empty() || c.op_id.len() > 128 || c.op_id.contains('\0') {
            return Err(ErroRede::FormatoInvalido("op_id inválido".into()));
        }
        if c.seq < 0 {
            return Err(ErroRede::FormatoInvalido("seq negativo".into()));
        }
        let agora_ms = (agora_unix().max(0) as u64) * 1000;
        validar_hlc(&c.hlc, agora_ms)?;
        if obj.envelope_cifrado.len() > MAX_ENVELOPE_OBJETO || obj.envelope_cifrado.len() < TAMANHO_CABECALHO {
            return Err(ErroRede::FormatoInvalido("envelope cifrado com tamanho fora dos limites".into()));
        }
        if *blake3::hash(&obj.envelope_cifrado).as_bytes() != c.hash_envelope {
            return Err(ErroRede::Cripto("hash_envelope não confere com o envelope cifrado".into()));
        }
        // O cabeçalho autenticado do envelope (os 47 primeiros bytes) deve bater com o externo.
        let interno = desserializar_cabecalho(&obj.envelope_cifrado)?;
        if interno.objeto_tag != c.objeto_tag
            || interno.chave_versao != c.chave_versao
            || interno.key_id != c.key_id
            || interno.compressao != c.compressao
        {
            return Err(ErroRede::FormatoInvalido(
                "cabeçalho externo diverge do cabeçalho autenticado do envelope".into(),
            ));
        }
        if c.escopo_id.starts_with("cofre:") && c.compressao != Compressao::Nenhuma {
            return Err(ErroRede::Cripto("objetos do cofre nunca são comprimidos".into()));
        }
        // Remetente e autor (`device_pub`): ambos precisam ser `Par` ativos (não revogados/suspensos) no log.
        let estado = self.estado_confianca()?;
        let exigir_par_ativo = |chave_pub: &[u8; 32], rotulo: &str| -> ResRede<()> {
            let reg = estado.dispositivos.get(chave_pub).ok_or_else(|| {
                ErroRede::NaoAutorizado(format!("{rotulo} não consta no log assinado de dispositivos"))
            })?;
            if estado.revogados.contains(chave_pub)
                || reg.status != EstadoDispositivo::Ativo
                || reg.papel != PapelDispositivo::Par
            {
                return Err(ErroRede::NaoAutorizado(format!(
                    "{rotulo} precisa ser um par ativo e não revogado"
                )));
            }
            Ok(())
        };
        exigir_par_ativo(&obj.remetente_pub, "remetente")?;
        exigir_par_ativo(&obj.device_pub, "device_pub")?;
        let sig: [u8; 64] = obj.assinatura_cabecalho.as_slice().try_into().map_err(|_| {
            ErroRede::AssinaturaInvalida("assinatura do cabeçalho de ingestão com tamanho inválido".into())
        })?;
        verificar_assinatura_ed25519(&obj.remetente_pub, &obj.bytes_para_assinar(), &sig)?;

        let padded = aplicar_padding_faixa(&obj.envelope_cifrado);
        let tam_novo = padded.len() as u64;
        let agora_txt = atelier_core::db::agora();
        let (resultado, delta_add, delta_sub) = self.com_conn(|conn| {
            let tx = conn.transaction().map_err(banco)?;
            tx.execute(
                "INSERT INTO escopos(escopo_id, max_seq, atualizado_em) VALUES(?1, ?2, ?3)
                 ON CONFLICT(escopo_id) DO UPDATE SET max_seq = MAX(max_seq, excluded.max_seq), atualizado_em = excluded.atualizado_em",
                params![c.escopo_id, c.seq, agora_txt],
            )
            .map_err(banco)?;
            let atual: Option<(i64, String, String, Vec<u8>, i64)> = tx
                .query_row(
                    "SELECT id, op_id, hlc, device_pub, length(envelope_cifrado)
                     FROM objetos_compactados WHERE escopo_id=?1 AND objeto_tag=?2",
                    params![c.escopo_id, c.objeto_tag.to_vec()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(banco)?;
            let (resultado, add, sub) = match atual {
                None => {
                    self.verificar_cota(tam_novo)?;
                    tx.execute(
                        "INSERT INTO objetos_compactados
                         (escopo_id, objeto_tag, seq, op_id, chave_versao, key_id, compressao, hlc, envelope_cifrado,
                          hash_envelope, assinatura_ed25519, device_pub, remetente_pub, assinatura_cabecalho,
                          eh_tombstone, recebido_em)
                         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
                        params![
                            c.escopo_id,
                            c.objeto_tag.to_vec(),
                            c.seq,
                            c.op_id,
                            c.chave_versao,
                            c.key_id.to_vec(),
                            compressao_para_texto(c.compressao),
                            c.hlc,
                            padded,
                            c.hash_envelope.to_vec(),
                            c.assinatura_ed25519,
                            obj.device_pub.to_vec(),
                            obj.remetente_pub.to_vec(),
                            obj.assinatura_cabecalho,
                            i64::from(c.eh_tombstone),
                            agora_txt
                        ],
                    )
                    .map_err(banco)?;
                    (ResultadoIngestao::Gravado, tam_novo, 0u64)
                }
                Some((_, op_id_atual, _, _, _)) if op_id_atual == c.op_id => {
                    (ResultadoIngestao::Duplicado, 0u64, 0u64)
                }
                Some((id, _, hlc_atual, dev_atual, tam_antigo)) => {
                    let nova_vence = (c.hlc.as_str(), obj.device_pub.as_slice()) > (hlc_atual.as_str(), dev_atual.as_slice());
                    if nova_vence {
                        let antigo = u64::try_from(tam_antigo.max(0)).unwrap_or(0);
                        let acrescimo = tam_novo.saturating_sub(antigo);
                        if acrescimo > 0 {
                            self.verificar_cota(acrescimo)?;
                        }
                        tx.execute(
                            "UPDATE objetos_compactados SET seq=?2, op_id=?3, chave_versao=?4, key_id=?5, compressao=?6,
                               hlc=?7, envelope_cifrado=?8, hash_envelope=?9, assinatura_ed25519=?10, device_pub=?11,
                               remetente_pub=?12, assinatura_cabecalho=?13, eh_tombstone=?14, recebido_em=?15
                             WHERE id=?1",
                            params![
                                id,
                                c.seq,
                                c.op_id,
                                c.chave_versao,
                                c.key_id.to_vec(),
                                compressao_para_texto(c.compressao),
                                c.hlc,
                                padded,
                                c.hash_envelope.to_vec(),
                                c.assinatura_ed25519,
                                obj.device_pub.to_vec(),
                                obj.remetente_pub.to_vec(),
                                obj.assinatura_cabecalho,
                                i64::from(c.eh_tombstone),
                                agora_txt
                            ],
                        )
                        .map_err(banco)?;
                        tx.execute(
                            "UPDATE meta SET valor = CAST(valor AS INTEGER) + 1 WHERE chave='versoes_compactadas'",
                            [],
                        )
                        .map_err(banco)?;
                        (ResultadoIngestao::GravadoCompactando, tam_novo, antigo)
                    } else {
                        (ResultadoIngestao::Obsoleto, 0u64, 0u64)
                    }
                }
            };
            tx.commit().map_err(banco)?;
            Ok((resultado, add, sub))
        })?;
        if delta_add > delta_sub {
            self.contabilizar_acrescimo(delta_add - delta_sub);
        } else if delta_sub > delta_add {
            self.contabilizar_reducao(delta_sub - delta_add);
        }
        Ok(resultado)
    }

    /// Página de objetos compactados de um escopo (envelope já sem o padding de repouso).
    pub fn ler_objetos_pagina(
        &self,
        escopo_id: &str,
        apos_id: i64,
        limite: u32,
    ) -> ResRede<(Vec<ObjetoServido>, i64, bool)> {
        validar_escopo_id(escopo_id, false)?;
        let lim = limite_pagina(limite);
        self.com_conn(|c| {
            let mut st = c
                .prepare(
                    "SELECT id, objeto_tag, seq, op_id, chave_versao, key_id, compressao, hlc, envelope_cifrado,
                            hash_envelope, assinatura_ed25519, device_pub, eh_tombstone, recebido_em
                     FROM objetos_compactados WHERE escopo_id=?1 AND id>?2 ORDER BY id ASC LIMIT ?3",
                )
                .map_err(banco)?;
            let linhas = st
                .query_map(params![escopo_id, apos_id, lim + 1], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, u32>(4)?,
                        r.get::<_, Vec<u8>>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, Vec<u8>>(8)?,
                        r.get::<_, Vec<u8>>(9)?,
                        r.get::<_, Vec<u8>>(10)?,
                        r.get::<_, Vec<u8>>(11)?,
                        r.get::<_, i64>(12)?,
                        r.get::<_, String>(13)?,
                    ))
                })
                .map_err(banco)?;
            let mut out = Vec::new();
            let mut ultimo = apos_id;
            let mut mais = false;
            let mut bytes_pagina = 0usize;
            for l in linhas {
                let (id, tag, seq, op_id, cv, key_id, comp, hlc, padded, hash_env, assin, dev, tomb, recebido) =
                    l.map_err(banco)?;
                if out.len() as i64 >= lim
                    || (!out.is_empty() && bytes_pagina.saturating_add(padded.len()) > ORCAMENTO_PAGINA_BYTES)
                {
                    mais = true;
                    break;
                }
                bytes_pagina = bytes_pagina.saturating_add(padded.len());
                ultimo = id;
                out.push(ObjetoServido {
                    cabecalho: CabecalhoIngestao {
                        escopo_id: escopo_id.to_string(),
                        objeto_tag: arr32(tag)?,
                        op_id,
                        seq,
                        hlc,
                        eh_tombstone: tomb != 0,
                        chave_versao: cv,
                        key_id: arr8(key_id)?,
                        compressao: compressao_de_texto(&comp)?,
                        hash_envelope: arr32(hash_env)?,
                        assinatura_ed25519: assin,
                    },
                    device_pub: arr32(dev)?,
                    envelope_cifrado: remover_padding_faixa(&padded)?,
                    recebido_em: recebido,
                });
            }
            Ok((out, ultimo, mais))
        })
    }

    /// Escopos guardados, com contagem de objetos compactados.
    pub fn listar_escopos(&self) -> ResRede<Vec<EscopoInfo>> {
        self.com_conn(|c| {
            let mut st = c
                .prepare(
                    "SELECT e.escopo_id, e.max_seq, (SELECT COUNT(*) FROM objetos_compactados o WHERE o.escopo_id=e.escopo_id)
                     FROM escopos e ORDER BY e.escopo_id",
                )
                .map_err(banco)?;
            let linhas = st
                .query_map([], |r| {
                    Ok(EscopoInfo {
                        escopo_id: r.get(0)?,
                        max_seq: r.get(1)?,
                        objetos: r.get::<_, i64>(2)? as u64,
                    })
                })
                .map_err(banco)?;
            linhas.collect::<Result<Vec<_>, _>>().map_err(banco)
        })
    }

    // ------------------------------------------------------------------ chunks

    fn caminho_chunk(&self, hash: &[u8; 32]) -> PathBuf {
        let h = hex(hash);
        self.dir.join("chunks").join(&h[..2]).join(h)
    }

    /// Guarda um chunk cifrado, deduplicado **só dentro deste namespace** (o `chunk_hash` já vem
    /// derivado por `K_dedup_vN`; o Librarian não consegue nem tenta recalculá-lo).
    /// Confere `blake3_ciphertext` quando `chunk_hash` já existe e rejeita divergência.
    /// Retorna `true` se era novo.
    pub fn guardar_chunk(&self, chunk_hash: &[u8; 32], blob: &[u8]) -> ResRede<bool> {
        if blob.len() > MAX_CHUNK_CIFRADO || blob.len() < TAMANHO_CABECALHO {
            return Err(ErroRede::FormatoInvalido("chunk cifrado com tamanho fora dos limites".into()));
        }
        desserializar_cabecalho(blob)?;
        {
            let mut em_curso = self.chunks_em_curso.lock().unwrap_or_else(|e| e.into_inner());
            if !em_curso.insert(*chunk_hash) {
                return Err(ErroRede::Invalido("gravação concorrente para o mesmo chunk_hash".into()));
            }
        }
        let _guarda = GuardaChunk {
            em_curso: &self.chunks_em_curso,
            hash: *chunk_hash,
        };

        let hash_ct = *blake3::hash(blob).as_bytes();
        let existente: Option<Option<Vec<u8>>> = self.com_conn(|c| {
            c.query_row(
                "SELECT blake3_ciphertext FROM chunks_cifrados WHERE chunk_hash=?1",
                params![chunk_hash.to_vec()],
                |r| r.get::<_, Option<Vec<u8>>>(0),
            )
            .optional()
            .map_err(banco)
        })?;

        let caminho = self.caminho_chunk(chunk_hash);
        if let Some(hash_guardado_opt) = existente {
            match hash_guardado_opt {
                Some(guardado) => {
                    if guardado.as_slice() != hash_ct.as_slice() {
                        return Err(ErroRede::Cripto(
                            "chunk_hash já existe com ciphertext divergente (conflito de integridade)".into(),
                        ));
                    }
                }
                None => {
                    // Registro migrado sem blake3_ciphertext: confere contra o arquivo em disco.
                    if let Some(disco) = self.ler_chunk(chunk_hash)? {
                        let hash_disco = *blake3::hash(&disco).as_bytes();
                        if hash_disco != hash_ct {
                            return Err(ErroRede::Cripto(
                                "chunk_hash já existe com ciphertext divergente (conflito de integridade)".into(),
                            ));
                        }
                    }
                    self.com_conn(|c| {
                        c.execute(
                            "UPDATE chunks_cifrados SET blake3_ciphertext=?1 WHERE chunk_hash=?2",
                            params![hash_ct.to_vec(), chunk_hash.to_vec()],
                        )
                        .map_err(banco)?;
                        Ok(())
                    })?;
                }
            }
            if caminho.exists() {
                return Ok(false);
            }
            let padded = aplicar_padding_faixa(blob);
            self.verificar_cota(padded.len() as u64)?;
            escrever_atomico(&caminho, &padded)?;
            self.contabilizar_acrescimo(padded.len() as u64);
            return Ok(false);
        }

        let padded = aplicar_padding_faixa(blob);
        self.verificar_cota(padded.len() as u64)?;
        escrever_atomico(&caminho, &padded)?;
        self.com_conn(|c| {
            c.execute(
                "INSERT INTO chunks_cifrados(chunk_hash, tamanho, blake3_ciphertext, recebido_em) VALUES(?1,?2,?3,?4)",
                params![
                    chunk_hash.to_vec(),
                    blob.len() as i64,
                    hash_ct.to_vec(),
                    atelier_core::db::agora()
                ],
            )
            .map_err(banco)?;
            Ok(())
        })?;
        self.contabilizar_acrescimo(padded.len() as u64);
        Ok(true)
    }

    pub fn ler_chunk(&self, chunk_hash: &[u8; 32]) -> ResRede<Option<Vec<u8>>> {
        let caminho = self.caminho_chunk(chunk_hash);
        match std::fs::read(&caminho) {
            Ok(bytes) => Ok(Some(remover_padding_faixa(&bytes)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn listar_chunks_pagina(&self, apos_id: i64, limite: u32) -> ResRede<(Vec<[u8; 32]>, i64, bool)> {
        let lim = limite_pagina(limite);
        self.com_conn(|c| {
            let mut st = c
                .prepare("SELECT id, chunk_hash FROM chunks_cifrados WHERE id>?1 ORDER BY id ASC LIMIT ?2")
                .map_err(banco)?;
            let linhas = st
                .query_map(params![apos_id, lim + 1], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))
                .map_err(banco)?;
            let (mut out, mut ultimo, mut mais) = (Vec::new(), apos_id, false);
            for l in linhas {
                let (id, h) = l.map_err(banco)?;
                if out.len() as i64 >= lim {
                    mais = true;
                    break;
                }
                ultimo = id;
                out.push(arr32(h)?);
            }
            Ok((out, ultimo, mais))
        })
    }

    pub fn contar_chunks(&self) -> ResRede<u64> {
        self.com_conn(|c| {
            c.query_row("SELECT COUNT(*) FROM chunks_cifrados", [], |r| r.get::<_, i64>(0))
                .map(|n| n as u64)
                .map_err(banco)
        })
    }

    // ------------------------------------------------------------------ aposentados/*.zip cifrados

    fn caminho_aposentado(&self, id: &str) -> PathBuf {
        self.dir.join("aposentados").join(format!("{id}.cifrado"))
    }

    fn caminho_parcial(&self, id: &str) -> PathBuf {
        self.dir.join("aposentados").join(format!("{id}.parcial"))
    }

    /// Recebe uma fatia de um `aposentado.zip` **já cifrado**. As fatias chegam em ordem
    /// (`offset` precisa ser exatamente o que já foi recebido — o erro informa o valor para
    /// retomar). Na última (`final_hash`), confere o `BLAKE3` do arquivo inteiro, aplica o
    /// padding em faixas e publica de forma atômica.
    pub fn receber_parte_aposentado(
        &self,
        id: &str,
        offset: u64,
        dados: &[u8],
        final_hash: Option<[u8; 32]>,
    ) -> ResRede<ProgressoAposentado> {
        validar_id_aposentado(id)?;
        if dados.len() > MAX_PARTE_APOSENTADO {
            return Err(ErroRede::FormatoInvalido("fatia de aposentado grande demais".into()));
        }
        if let Some((tamanho, hash)) = self.info_aposentado(id)? {
            return if final_hash == Some(hash) {
                Ok(ProgressoAposentado { recebido: tamanho, concluido: true })
            } else {
                Err(ErroRede::Invalido(format!("aposentado '{id}' já existe e é imutável")))
            };
        }
        {
            let mut em_curso = self.aposentados_em_curso.lock().unwrap_or_else(|e| e.into_inner());
            if !em_curso.insert(id.to_string()) {
                return Err(ErroRede::Invalido(format!("upload de '{id}' já em andamento")));
            }
        }
        let _guarda = GuardaAposentado {
            em_curso: &self.aposentados_em_curso,
            id: id.to_string(),
        };
        let parcial = self.caminho_parcial(id);
        let dir_aposentados = self.dir.join("aposentados");
        let parcial_ja_existe = parcial.exists();
        if !parcial_ja_existe {
            // Limpa eventuais órfãos expirados antes de aplicar o teto de parciais simultâneos.
            let _ = self.limpar_parciais_expirados(Duration::from_secs(TTL_PARCIAL_SEGS));
            let parciais_ativos = contar_parciais_em_dir(&dir_aposentados);
            if parciais_ativos >= MAX_PARCIAIS_SIMULTANEOS_POR_DONO {
                return Err(ErroRede::Invalido(format!(
                    "limite de {MAX_PARCIAIS_SIMULTANEOS_POR_DONO} uploads parciais simultâneos atingido para este dono"
                )));
            }
        }
        let acrescimo_inicial = if parcial_ja_existe {
            dados.len() as u64
        } else {
            PREFIXO_ARQUIVO_PADDING.saturating_add(dados.len() as u64)
        };
        self.verificar_cota(acrescimo_inicial)?;

        let mut opcoes = std::fs::OpenOptions::new();
        opcoes.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opcoes.mode(0o600);
        }
        let mut arquivo = opcoes.open(&parcial)?;
        permissao_0600(&parcial);
        let mut tamanho_arquivo = arquivo.metadata()?.len();
        let mut bytes_adicionados = 0u64;
        if tamanho_arquivo < PREFIXO_ARQUIVO_PADDING {
            arquivo.set_len(0)?;
            arquivo.write_all(&[0u8; PREFIXO_ARQUIVO_PADDING as usize])?;
            bytes_adicionados = bytes_adicionados.saturating_add(PREFIXO_ARQUIVO_PADDING.saturating_sub(tamanho_arquivo));
            tamanho_arquivo = PREFIXO_ARQUIVO_PADDING;
        }
        let recebido = tamanho_arquivo.saturating_sub(PREFIXO_ARQUIVO_PADDING);
        if offset != recebido {
            if bytes_adicionados > 0 {
                self.contabilizar_acrescimo(bytes_adicionados);
            }
            return Err(ErroRede::Invalido(format!("offset_incorreto: recebido={recebido}")));
        }
        let total = recebido
            .checked_add(dados.len() as u64)
            .ok_or_else(|| ErroRede::FormatoInvalido("overflow no tamanho do aposentado".into()))?;
        if total > MAX_APOSENTADO {
            return Err(ErroRede::FormatoInvalido("aposentado excede o tamanho máximo".into()));
        }
        arquivo.seek(SeekFrom::End(0))?;
        arquivo.write_all(dados)?;
        bytes_adicionados = bytes_adicionados.saturating_add(dados.len() as u64);
        self.contabilizar_acrescimo(bytes_adicionados);

        let Some(esperado) = final_hash else {
            arquivo.sync_data()?;
            return Ok(ProgressoAposentado { recebido: total, concluido: false });
        };

        // Última fatia: confere o hash do conteúdo inteiro.
        arquivo.seek(SeekFrom::Start(PREFIXO_ARQUIVO_PADDING))?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut restante = total;
        while restante > 0 {
            let n = usize::try_from(restante).map(|r| buf.len().min(r)).unwrap_or(buf.len());
            arquivo.read_exact(&mut buf[..n])?;
            hasher.update(&buf[..n]);
            restante = restante.saturating_sub(n as u64);
        }
        if *hasher.finalize().as_bytes() != esperado {
            let tam_parcial = arquivo.metadata().map(|m| m.len()).unwrap_or(0);
            drop(arquivo);
            let _ = std::fs::remove_file(&parcial);
            self.contabilizar_reducao(tam_parcial);
            return Err(ErroRede::Cripto("hash BLAKE3 do aposentado não confere; upload descartado".into()));
        }
        // Prefixo com o comprimento real + zeros até o fim da faixa.
        let faixa = crate::padding::tamanho_da_faixa_u64(total);
        let tam_antes_faixa = PREFIXO_ARQUIVO_PADDING.saturating_add(total);
        let padding_extra = faixa.saturating_sub(tam_antes_faixa);
        if padding_extra > 0 {
            if let Err(e) = self.verificar_cota(padding_extra) {
                let tam_parcial = arquivo.metadata().map(|m| m.len()).unwrap_or(0);
                drop(arquivo);
                let _ = std::fs::remove_file(&parcial);
                self.contabilizar_reducao(tam_parcial);
                return Err(e);
            }
        }
        arquivo.seek(SeekFrom::Start(0))?;
        arquivo.write_all(&total.to_le_bytes())?;
        arquivo.set_len(faixa)?;
        arquivo.sync_all()?;
        drop(arquivo);
        std::fs::rename(&parcial, self.caminho_aposentado(id))?;
        fsync_diretorio(&dir_aposentados)?;
        self.contabilizar_acrescimo(padding_extra);
        self.com_conn(|c| {
            c.execute(
                "INSERT INTO aposentados_cifrados(id, tamanho, hash_blake3, recebido_em) VALUES(?1,?2,?3,?4)",
                params![id, total as i64, esperado.to_vec(), atelier_core::db::agora()],
            )
            .map_err(banco)?;
            Ok(())
        })?;
        Ok(ProgressoAposentado { recebido: total, concluido: true })
    }

    fn info_aposentado(&self, id: &str) -> ResRede<Option<(u64, [u8; 32])>> {
        self.com_conn(|c| {
            let linha: Option<(i64, Vec<u8>)> = c
                .query_row(
                    "SELECT tamanho, hash_blake3 FROM aposentados_cifrados WHERE id=?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(banco)?;
            linha.map(|(t, h)| Ok((t as u64, arr32(h)?))).transpose()
        })
    }

    pub fn listar_aposentados(&self) -> ResRede<Vec<AposentadoInfo>> {
        self.com_conn(|c| {
            let mut st = c
                .prepare("SELECT id, tamanho, hash_blake3 FROM aposentados_cifrados ORDER BY id")
                .map_err(banco)?;
            let linhas = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Vec<u8>>(2)?)))
                .map_err(banco)?;
            let mut out = Vec::new();
            for l in linhas {
                let (id, tamanho, hash) = l.map_err(banco)?;
                out.push(AposentadoInfo { id, tamanho: tamanho as u64, hash_blake3: arr32(hash)? });
            }
            Ok(out)
        })
    }

    /// Lê até `max` bytes do aposentado cifrado a partir de `offset`. Retorna `(dados, total)`.
    pub fn ler_aposentado(&self, id: &str, offset: u64, max: u32) -> ResRede<Option<(Vec<u8>, u64)>> {
        validar_id_aposentado(id)?;
        let Some((total, _)) = self.info_aposentado(id)? else {
            return Ok(None);
        };
        let max = u64::from(max).min(MAX_PARTE_APOSENTADO as u64);
        let quanto = total.saturating_sub(offset).min(max) as usize;
        let mut dados = vec![0u8; quanto];
        if quanto > 0 {
            let pos = PREFIXO_ARQUIVO_PADDING
                .checked_add(offset)
                .ok_or_else(|| ErroRede::FormatoInvalido("overflow no offset de leitura do aposentado".into()))?;
            let mut f = std::fs::File::open(self.caminho_aposentado(id))?;
            f.seek(SeekFrom::Start(pos))?;
            f.read_exact(&mut dados)?;
        }
        Ok(Some((dados, total)))
    }

    // ------------------------------------------------------------------ diagnóstico

    pub fn estatisticas(&self) -> ResRede<EstatisticasDono> {
        self.com_conn(|c| {
            let n = |sql: &str| -> ResRede<u64> {
                c.query_row(sql, [], |r| r.get::<_, i64>(0)).map(|v| v as u64).map_err(banco)
            };
            Ok(EstatisticasDono {
                escopos: n("SELECT COUNT(*) FROM escopos")?,
                objetos: n("SELECT COUNT(*) FROM objetos_compactados")?,
                versoes_compactadas: n("SELECT CAST(valor AS INTEGER) FROM meta WHERE chave='versoes_compactadas'")?,
                eventos_log: n("SELECT COUNT(*) FROM log_dispositivos")?,
                envelopes: n("SELECT COUNT(*) FROM envelopes_opacos")?,
                chunks: n("SELECT COUNT(*) FROM chunks_cifrados")?,
                aposentados: n("SELECT COUNT(*) FROM aposentados_cifrados")?,
            })
        })
    }
}

fn cabeca_do_banco(c: &Connection) -> ResRede<CabecaLog> {
    let linha: Option<(i64, Vec<u8>)> = c
        .query_row("SELECT seq, hash FROM log_dispositivos ORDER BY seq DESC LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .map_err(banco)?;
    match linha {
        Some((seq, hash)) => Ok(CabecaLog { seq, hash: arr32(hash)? }),
        None => Ok(CabecaLog { seq: 0, hash: [0u8; 32] }),
    }
}

const ESQUEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
    chave TEXT PRIMARY KEY,
    valor TEXT NOT NULL
);
INSERT OR IGNORE INTO meta(chave, valor) VALUES('versoes_compactadas', '0');
INSERT OR IGNORE INTO meta(chave, valor) VALUES('piso_seq_log', '0');

CREATE TABLE IF NOT EXISTS escopos (
    escopo_id TEXT PRIMARY KEY,
    max_seq INTEGER NOT NULL DEFAULT 0,
    atualizado_em TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS objetos_compactados (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    escopo_id TEXT NOT NULL REFERENCES escopos(escopo_id) ON DELETE CASCADE,
    objeto_tag BLOB NOT NULL CHECK (length(objeto_tag) = 32),
    seq INTEGER NOT NULL,
    op_id TEXT NOT NULL,
    chave_versao INTEGER NOT NULL,
    key_id BLOB NOT NULL,
    compressao TEXT NOT NULL,
    hlc TEXT NOT NULL,
    envelope_cifrado BLOB NOT NULL,
    hash_envelope BLOB NOT NULL,
    assinatura_ed25519 BLOB NOT NULL,
    device_pub BLOB NOT NULL,
    remetente_pub BLOB NOT NULL,
    assinatura_cabecalho BLOB NOT NULL,
    eh_tombstone INTEGER NOT NULL DEFAULT 0,
    recebido_em TEXT NOT NULL,
    UNIQUE (escopo_id, objeto_tag)
);

CREATE TABLE IF NOT EXISTS log_dispositivos (
    seq INTEGER PRIMARY KEY,
    hash BLOB NOT NULL UNIQUE,
    hash_anterior BLOB NOT NULL,
    tipo TEXT NOT NULL,
    evento_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS envelopes_opacos (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    escopo_id TEXT NOT NULL,
    chave_versao INTEGER NOT NULL,
    tipo_chave TEXT NOT NULL,
    destinatario_pub BLOB NOT NULL CHECK (length(destinatario_pub) = 32),
    ciphertext BLOB NOT NULL,
    hash_blake3 BLOB NOT NULL,
    criado_em TEXT NOT NULL,
    UNIQUE (escopo_id, chave_versao, tipo_chave, destinatario_pub, hash_blake3)
);
CREATE INDEX IF NOT EXISTS idx_envelopes_dest ON envelopes_opacos(destinatario_pub, id);

CREATE TABLE IF NOT EXISTS chunks_cifrados (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    chunk_hash BLOB NOT NULL UNIQUE CHECK (length(chunk_hash) = 32),
    tamanho INTEGER NOT NULL,
    blake3_ciphertext BLOB NOT NULL CHECK (length(blake3_ciphertext) = 32),
    recebido_em TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS aposentados_cifrados (
    id TEXT PRIMARY KEY,
    tamanho INTEGER NOT NULL,
    hash_blake3 BLOB NOT NULL,
    recebido_em TEXT NOT NULL
);
";

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn limite_parciais_simultaneos_e_limpeza_de_orfaos() {
        let dir = tempfile::tempdir().unwrap();
        let dono_id = "ab".repeat(32);
        let arm = ArmazenamentoLibrarian::abrir(dir.path(), None).unwrap();
        let dono = arm.dono(&dono_id).unwrap();

        for i in 0..MAX_PARCIAIS_SIMULTANEOS_POR_DONO {
            let p = dono.receber_parte_aposentado(&format!("ap-{i:02}"), 0, b"parte", None).unwrap();
            assert!(!p.concluido);
        }
        // O 17º parcial simultâneo é recusado.
        let err = dono.receber_parte_aposentado("ap-extra", 0, b"parte", None).unwrap_err();
        assert!(matches!(err, ErroRede::Invalido(_)), "erro inesperado: {err:?}");

        // Limpeza com TTL zero remove os órfãos imediatamente e libera novas vagas.
        let removidos = dono.limpar_parciais_expirados(Duration::ZERO).unwrap();
        assert_eq!(removidos, MAX_PARCIAIS_SIMULTANEOS_POR_DONO);
        let p = dono.receber_parte_aposentado("ap-novo", 0, b"parte", None).unwrap();
        assert!(!p.concluido);
    }

    #[test]
    fn cota_por_dono_barra_escrita_excedente() {
        let dir = tempfile::tempdir().unwrap();
        let dono_id = "cd".repeat(32);
        let arm = ArmazenamentoLibrarian::abrir_com_cota(dir.path(), None, 512).unwrap();
        let dono = arm.dono(&dono_id).unwrap();

        // Cabe dentro da cota de 512 bytes.
        dono.receber_parte_aposentado("ap-1", 0, &[1u8; 200], None).unwrap();
        // Ultrapassa a cota de 512 bytes.
        let err = dono.receber_parte_aposentado("ap-1", 200, &[2u8; 400], None).unwrap_err();
        assert!(matches!(err, ErroRede::Invalido(_)), "erro inesperado: {err:?}");
    }
}
