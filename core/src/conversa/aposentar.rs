//! Cold storage (aposentadoria) de conversas antigas (issue #76).
//!
//! Ao aposentar uma conversa raiz, o histórico (`conversa_eventos`), uma versão Markdown legível
//! (`conversa.md`), o manifesto íntegro (`manifesto.json`), eventuais conversas filhas (`filhas.json`)
//! e a pasta de arquivos da conversa (`conversas/<uuid>/` e legado `<id>/`) são empacotados em um
//! único arquivo zip no 1º nível de `aposentados/`:
//!
//!   `<workspace>/aposentados/conversa-<uuid8>-<slug>.zip`
//!
//! O zip é validado integralmente antes do `rename` atômico e antes de qualquer alteração no SQLite
//! ou no disco. A limpeza de `conversa_eventos` acontece **sem emitir tombstones** em `sync_tombstones`,
//! permitindo que a restauração (inclusive entre dispositivos sincronizados) traga tudo de volta.

use crate::db::{self, Erro, Res};
use crate::sync::identidade::{Autor, device_de_hlc};
use crate::sync::log::{self as sync_log, ChaveLocal};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};

use super::agentes;
use super::banco::{self, SavepointGuard};
use super::referencias;

/// Limite a partir do qual um arquivo entra na lista de arquivos grandes (5 MiB).
pub const GRANDE: u64 = crate::aposentar::GRANDE;
const PASTA_APOSENTADOS: &str = "aposentados";
const VERSAO_MANIFESTO: u32 = 1;
const TEXTO_SAIDA_DESCARTADA: &str = "[saída descartada ao aposentar]";

fn erro(msg: impl Into<String>) -> Erro {
    Erro::Invalido(msg.into())
}

// ---------- tipos públicos ----------

/// Arquivo grande (> 5 MiB) encontrado na pasta da conversa ou de suas subtarefas.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArquivoGrande {
    /// Caminho relativo usado para identificar o arquivo na opção `lixeira_arquivos`.
    pub caminho: String,
    /// Tamanho em bytes.
    pub bytes: u64,
}

/// Análise prévia calculada antes de aposentar uma conversa.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnaliseAposentarConversa {
    pub conversa_id: i64,
    pub conversa_uuid: String,
    pub titulo: String,
    pub agente: String,
    /// Total de eventos no SQLite (conversa raiz + filhas).
    pub total_eventos: usize,
    /// Tamanho aproximado em bytes dos eventos armazenados no SQLite (raiz + filhas).
    pub bytes_banco: u64,
    /// Porção de `bytes_banco` ocupada por `dados["saida"]` em eventos de ferramenta.
    pub bytes_saidas_ferramentas: u64,
    /// Soma em bytes dos arquivos na pasta da conversa (e filhas), ignorando metadados internos de sync.
    pub bytes_pasta: u64,
    /// Quantidade total de arquivos encontrados nas pastas da conversa (e filhas).
    pub arquivos: usize,
    /// Arquivos maiores que `GRANDE` (5 MiB), ordenados do maior para o menor.
    pub grandes: Vec<ArquivoGrande>,
    /// Limite em bytes usado em `grandes` (5 MiB).
    pub limite: u64,
    /// Quantidade de conversas filhas (`pai_id` descendente) incluídas junto no mesmo zip.
    pub filhas: usize,
}

/// Opções escolhidas pelo usuário ao aposentar uma conversa.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpcoesAposentarConversa {
    /// Quando `true`, substitui `dados["saida"]` das ferramentas por `"[saída descartada ao aposentar]"`,
    /// preservando todos os demais metadados do evento. Padrão: `false`.
    #[serde(default)]
    pub descartar_saidas_ferramentas: bool,
    /// Caminhos relativos (retornados na análise) a mover para a Lixeira em vez de incluir no zip.
    #[serde(default)]
    pub lixeira_arquivos: Vec<String>,
}

/// Resultado retornado após aposentar uma conversa.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResultadoAposentarConversa {
    pub aposentada: bool,
    pub conversa_id: i64,
    pub conversa_uuid: String,
    /// Caminho relativo no 1º nível de `aposentados/`: `aposentados/conversa-<uuid8>-<slug>.zip`.
    pub zip: String,
    pub aposentada_em: String,
    pub total_eventos: usize,
    pub arquivos: usize,
    pub filhas: usize,
    pub bytes_banco: u64,
    pub bytes_pasta: u64,
    pub bytes_zip: u64,
    pub lixeira: usize,
    pub bytes_lixeira: u64,
    pub saidas_ferramentas_incluidas: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aviso: Option<String>,
}

/// Resultado retornado após restaurar uma conversa aposentada.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResultadoRestaurarConversa {
    pub restaurada: bool,
    pub conversa_id: i64,
    pub conversa_uuid: String,
    pub total_eventos: usize,
    pub arquivos: usize,
    pub filhas: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aviso: Option<String>,
}

/// Manifesto salvo em `manifesto.json` dentro do zip de uma conversa aposentada.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestoConversaAposentada {
    pub versao: u32,
    pub conversa_uuid: String,
    pub titulo: String,
    pub agente: String,
    pub criada_em: String,
    pub atualizada_em: String,
    pub aposentada_em: String,
    pub total_eventos: usize,
    pub saidas_ferramentas_incluidas: bool,
    pub sha256_eventos: String,
    #[serde(default)]
    pub total_arquivos: usize,
    #[serde(default)]
    pub total_filhas: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256_filhas: Option<String>,
}

/// Evento serializado em `eventos.json` e `filhas.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EventoExportado {
    pub seq: i64,
    pub evento_uuid: Option<String>,
    pub tipo: String,
    pub dados: Value,
    pub hora: String,
    pub mandatario_geracao: i64,
    pub revisao: i64,
    pub hlc: String,
    pub autor_json: Value,
}

/// Conversa filha exportada em `filhas.json` dentro do zip da conversa raiz.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct FilhaExportada {
    uuid: String,
    pai_uuid: String,
    titulo: String,
    titulo_manual: bool,
    agente: String,
    estado: Value,
    criada_em: String,
    atualizada_em: String,
    arquivada: bool,
    hlc: String,
    autor_json: Value,
    mandatario_device_id: String,
    mandatario_geracao: i64,
    ultimo_os: String,
    eventos: Vec<EventoExportado>,
}

// ---------- helpers internos ----------

struct MetadadosConversa {
    id: i64,
    uuid: String,
    item_id: Option<i64>,
    pai_id: Option<i64>,
    titulo: String,
    titulo_manual: bool,
    agente: String,
    estado: Value,
    criada_em: String,
    atualizada_em: String,
    arquivada: bool,
    hlc: String,
    autor_json: Value,
    mandatario_device_id: String,
    mandatario_geracao: i64,
    mandatario_turno_ativo: String,
    ultimo_os: String,
    aposentada_em: Option<String>,
    aposentada_zip: Option<String>,
}

fn ler_metadados_conversa(conn: &Connection, id: i64) -> Res<MetadadosConversa> {
    conn.query_row(
        "SELECT id, uuid, item_id, pai_id, titulo, titulo_manual, agente, estado, \
                criada_em, atualizada_em, arquivada, hlc, autor_json, \
                mandatario_device_id, mandatario_geracao, mandatario_turno_ativo, ultimo_os, \
                aposentada_em, aposentada_zip \
         FROM conversas WHERE id = ?1",
        [id],
        |r| {
            let estado_str: String = r.get(7)?;
            let autor_str: String = r.get(12)?;
            Ok(MetadadosConversa {
                id: r.get(0)?,
                uuid: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                item_id: r.get(2)?,
                pai_id: r.get(3)?,
                titulo: r.get(4)?,
                titulo_manual: r.get::<_, i64>(5)? != 0,
                agente: r.get(6)?,
                estado: serde_json::from_str(&estado_str).unwrap_or_else(|_| json!({})),
                criada_em: r.get(8)?,
                atualizada_em: r.get(9)?,
                arquivada: r.get::<_, i64>(10)? != 0,
                hlc: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
                autor_json: serde_json::from_str(&autor_str).unwrap_or_else(|_| json!({})),
                mandatario_device_id: r.get::<_, Option<String>>(13)?.unwrap_or_default(),
                mandatario_geracao: r.get::<_, Option<i64>>(14)?.unwrap_or(0),
                mandatario_turno_ativo: r
                    .get::<_, Option<String>>(15)?
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "ocioso".into()),
                ultimo_os: r.get::<_, Option<String>>(16)?.unwrap_or_default(),
                aposentada_em: r.get::<_, Option<String>>(17)?.filter(|s| !s.trim().is_empty()),
                aposentada_zip: r.get::<_, Option<String>>(18)?.filter(|s| !s.trim().is_empty()),
            })
        },
    )
    .optional()?
    .ok_or_else(|| Erro::NaoEncontrado(format!("conversa {id}")))
}

fn eh_pasta_interna_sync(nome: &std::ffi::OsStr) -> bool {
    let low = nome.to_string_lossy().to_ascii_lowercase();
    low == crate::sync::arquivos::PASTA_VERSOES_CONFLITO
        || low == crate::sync::arquivos::PASTA_STAGING_LOCAL
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn uuid8_de(uuid: &str) -> String {
    let curto: String = uuid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    if curto.is_empty() {
        "00000000".into()
    } else {
        curto
    }
}

/// Monta um caminho livre no 1º nível de `<workspace>/aposentados/`:
/// `aposentados/conversa-<uuid8>-<slug>.zip` (resolvendo colisões com `-2`, `-3`, ...).
fn escolher_caminho_zip(workspace: &Path, uuid: &str, titulo: &str) -> (PathBuf, String) {
    let dir = workspace.join(PASTA_APOSENTADOS);
    let u8 = uuid8_de(uuid);
    let slug = crate::pastas::slug(titulo);
    let base = if slug.is_empty() {
        format!("conversa-{u8}")
    } else {
        format!("conversa-{u8}-{slug}")
    };

    let mut tentativa = 1usize;
    loop {
        let nome = if tentativa == 1 {
            format!("{base}.zip")
        } else {
            format!("{base}-{tentativa}.zip")
        };
        let abs = dir.join(&nome);
        if !abs.exists() {
            return (abs, format!("{PASTA_APOSENTADOS}/{nome}"));
        }
        tentativa += 1;
    }
}

/// Garante que `<workspace>/conversas/<chave>` existe, é diretório real (sem symlink)
/// e está estritamente dentro de `<workspace>/conversas/`.
fn pasta_conversa_segura(workspace: &Path, chave: &str) -> Option<PathBuf> {
    let chave = chave.trim();
    if chave.is_empty()
        || chave == "."
        || chave == ".."
        || chave.contains('/')
        || chave.contains('\\')
        || chave.contains(':')
        || chave.contains('\0')
    {
        return None;
    }
    let base = workspace.join("conversas");
    let pasta = base.join(chave);
    let meta = std::fs::symlink_metadata(&pasta).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let base_canon = base.canonicalize().ok()?;
    let pasta_canon = pasta.canonicalize().ok()?;
    if !pasta_canon.starts_with(&base_canon) || pasta_canon == base_canon {
        return None;
    }
    Some(pasta_canon)
}

/// Pastas existentes no disco para uma conversa: `<uuid>` (prioritária) e fallback legado `<id>`.
fn pastas_da_conversa(workspace: &Path, uuid: &str, id: i64) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut vistas = HashSet::new();
    if !uuid.trim().is_empty() {
        if let Some(p) = pasta_conversa_segura(workspace, uuid) {
            if vistas.insert(p.clone()) {
                out.push(p);
            }
        }
    }
    if id > 0 {
        let id_str = id.to_string();
        if id_str != uuid {
            if let Some(p) = pasta_conversa_segura(workspace, &id_str) {
                if vistas.insert(p.clone()) {
                    out.push(p);
                }
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
struct ArquivoColetado {
    origem: PathBuf,
    /// Chave usada na análise e em `lixeira_arquivos` (`<rel>` na raiz, `filhas/<uuid>/<rel>` nas filhas).
    chave_analise: String,
    /// Caminho exato dentro do zip (`arquivos/<rel>` na raiz, `arquivos_filhas/<uuid>/<rel>` nas filhas).
    caminho_zip: String,
    /// Pasta raiz de conversa à qual pertence este arquivo.
    pasta_origem: PathBuf,
    /// Caminho relativo dentro de `pasta_origem`.
    rel_na_pasta: String,
    bytes: u64,
}

fn coletar_arquivos_e_subpastas(
    pasta: &Path,
    prefixo_analise: Option<&str>,
    prefixo_zip: &str,
    vistos_zip: &mut HashSet<String>,
    arquivos_out: &mut Vec<ArquivoColetado>,
    subpastas_out: &mut BTreeMap<String, ()>,
) {
    let mut pilha = vec![pasta.to_path_buf()];
    while let Some(d) = pilha.pop() {
        let Ok(entradas) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entradas.flatten() {
            let Ok(tipo) = e.file_type() else { continue };
            if tipo.is_symlink() {
                continue;
            }
            if eh_pasta_interna_sync(&e.file_name()) {
                continue;
            }
            let p = e.path();
            let rel = p
                .strip_prefix(pasta)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            if tipo.is_dir() {
                let dir_zip = format!("{prefixo_zip}/{rel}");
                subpastas_out.insert(dir_zip, ());
                pilha.push(p);
            } else if let Ok(m) = e.metadata() {
                let caminho_zip = format!("{prefixo_zip}/{rel}");
                if !vistos_zip.insert(caminho_zip.clone()) {
                    continue;
                }
                let chave_analise = match prefixo_analise {
                    Some(pref) => format!("{pref}/{rel}"),
                    None => rel.clone(),
                };
                arquivos_out.push(ArquivoColetado {
                    origem: p,
                    chave_analise,
                    caminho_zip,
                    pasta_origem: pasta.to_path_buf(),
                    rel_na_pasta: rel,
                    bytes: m.len(),
                });
            }
        }
    }
}

fn coletar_arquivos_arvore(
    workspace: &Path,
    raiz: &MetadadosConversa,
    filhas: &[MetadadosConversa],
) -> (Vec<ArquivoColetado>, Vec<String>, Vec<PathBuf>) {
    let mut arquivos = Vec::new();
    let mut subpastas = BTreeMap::new();
    let mut vistos_zip = HashSet::new();
    let mut pastas_usadas = Vec::new();
    let mut pastas_vistas = HashSet::new();

    for pasta in pastas_da_conversa(workspace, &raiz.uuid, raiz.id) {
        if pastas_vistas.insert(pasta.clone()) {
            pastas_usadas.push(pasta.clone());
        }
        coletar_arquivos_e_subpastas(
            &pasta,
            None,
            "arquivos",
            &mut vistos_zip,
            &mut arquivos,
            &mut subpastas,
        );
    }

    for f in filhas {
        let pref_analise = format!("filhas/{}", f.uuid);
        let pref_zip = format!("arquivos_filhas/{}", f.uuid);
        for pasta in pastas_da_conversa(workspace, &f.uuid, f.id) {
            if pastas_vistas.insert(pasta.clone()) {
                pastas_usadas.push(pasta.clone());
            }
            coletar_arquivos_e_subpastas(
                &pasta,
                Some(&pref_analise),
                &pref_zip,
                &mut vistos_zip,
                &mut arquivos,
                &mut subpastas,
            );
        }
    }

    arquivos.sort_by(|a, b| a.caminho_zip.cmp(&b.caminho_zip));
    let dirs = subpastas.into_keys().collect();
    (arquivos, dirs, pastas_usadas)
}

fn ler_eventos_brutos(conn: &Connection, conversa_id: i64) -> Res<(Vec<EventoExportado>, u64, u64)> {
    let mut st = conn.prepare(
        "SELECT seq, evento_uuid, tipo, dados, hora, mandatario_geracao, revisao, hlc, autor_json \
         FROM conversa_eventos WHERE conversa_id = ?1 ORDER BY seq ASC",
    )?;
    let mut out = Vec::new();
    let mut bytes_banco = 0u64;
    let mut bytes_saidas = 0u64;

    let rows = st.query_map([conversa_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<i64>>(5)?.unwrap_or(0),
            r.get::<_, Option<i64>>(6)?.unwrap_or(1),
            r.get::<_, Option<String>>(7)?.unwrap_or_default(),
            r.get::<_, Option<String>>(8)?.unwrap_or_else(|| "{}".into()),
        ))
    })?;

    for row in rows {
        let (seq, evento_uuid, tipo, dados_str, hora, geracao, revisao, hlc, autor_str) = row?;
        bytes_banco += dados_str.len() as u64
            + tipo.len() as u64
            + hora.len() as u64
            + evento_uuid.as_deref().map_or(0, |s| s.len() as u64)
            + autor_str.len() as u64;

        let dados: Value = serde_json::from_str(&dados_str).unwrap_or_else(|_| json!({}));
        let autor_json: Value = serde_json::from_str(&autor_str).unwrap_or_else(|_| json!({}));

        let eh_ferramenta = tipo == "ferramenta" || dados.get("tipo").and_then(Value::as_str) == Some("ferramenta");
        if eh_ferramenta {
            if let Some(saida) = dados.get("saida") {
                match saida {
                    Value::String(s) if !s.is_empty() && s != TEXTO_SAIDA_DESCARTADA => {
                        bytes_saidas += s.len() as u64;
                    }
                    Value::Null | Value::String(_) => {}
                    outro => {
                        bytes_saidas += outro.to_string().len() as u64;
                    }
                }
            }
        }

        out.push(EventoExportado {
            seq,
            evento_uuid,
            tipo,
            dados,
            hora,
            mandatario_geracao: geracao,
            revisao,
            hlc,
            autor_json,
        });
    }

    Ok((out, bytes_banco, bytes_saidas))
}

fn aplicar_descarte_saidas(eventos: &mut [EventoExportado]) {
    for ev in eventos {
        let eh_ferramenta =
            ev.tipo == "ferramenta" || ev.dados.get("tipo").and_then(Value::as_str) == Some("ferramenta");
        if !eh_ferramenta {
            continue;
        }
        if let Some(obj) = ev.dados.as_object_mut() {
            let tem_saida = match obj.get("saida") {
                Some(Value::String(s)) => !s.is_empty(),
                Some(Value::Null) | None => false,
                Some(_) => true,
            };
            if tem_saida {
                obj.insert("saida".into(), Value::String(TEXTO_SAIDA_DESCARTADA.into()));
            }
        }
    }
}

fn validar_precondicoes(
    conn: &Connection,
    workspace: &Path,
    id: i64,
    em_uso_em_vivas: bool,
) -> Res<(MetadadosConversa, Vec<MetadadosConversa>)> {
    let raiz = ler_metadados_conversa(conn, id)?;
    if raiz.pai_id.is_some() {
        return Err(erro(
            "esta conversa é uma subtarefa de outra conversa e não pode ser aposentada sozinha; aposente a conversa principal",
        ));
    }
    if raiz.aposentada_em.is_some() {
        return Err(erro("esta conversa já está aposentada"));
    }
    if em_uso_em_vivas {
        return Err(erro(
            "a conversa está em uso (turno ativo, fila ou pendência aberta); aguarde terminar ou encerre antes de aposentar",
        ));
    }

    let arvore_ids = banco::arvore_completa_ids(conn, id)?;
    let mut filhas = Vec::new();
    for cid in &arvore_ids {
        if *cid == id {
            continue;
        }
        filhas.push(ler_metadados_conversa(conn, *cid)?);
    }

    // Exige custódia local do Bastão quando a conversa já possui mandatário remoto definido
    // (workspaces locais sem rede / mandatario_device_id vazio nunca são bloqueados).
    let local_dev = db::contexto_sync(conn)
        .map(|(d, _)| d.device_id)
        .unwrap_or_default();
    let eh_mandatario_local = |mand: &str| {
        let m = mand.trim();
        m.is_empty() || m == local_dev.trim()
    };
    if !eh_mandatario_local(&raiz.mandatario_device_id)
        || filhas.iter().any(|f| !eh_mandatario_local(&f.mandatario_device_id))
    {
        return Err(erro(
            "esta conversa está sob o controle de outro computador; assuma o controle aqui ou aposente no computador que está com o controle da conversa",
        ));
    }

    if raiz.mandatario_turno_ativo == "executando"
        || filhas.iter().any(|f| f.mandatario_turno_ativo == "executando")
    {
        return Err(erro(
            "a conversa (ou uma subtarefa dela) está com turno em execução; aguarde concluir antes de aposentar",
        ));
    }

    // Verifica se há tarefas da equipe pendentes ou em execução vinculadas à árvore
    let placeholders = arvore_ids.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
    let sql = format!(
        "SELECT COUNT(*) FROM conversa_tarefas \
         WHERE (pai_id IN ({placeholders}) OR conversa_id IN ({placeholders})) \
           AND estado IN ('fila', 'rodando', 'esperando')"
    );
    let mut params_vec: Vec<i64> = Vec::with_capacity(arvore_ids.len() * 2);
    params_vec.extend_from_slice(&arvore_ids);
    params_vec.extend_from_slice(&arvore_ids);
    let tarefas_ativas: i64 = conn.query_row(
        &sql,
        rusqlite::params_from_iter(params_vec.iter()),
        |r| r.get(0),
    )?;
    if tarefas_ativas > 0 {
        return Err(erro(
            "há subtarefas em andamento ou na fila nesta conversa; aguarde concluírem ou encerre antes de aposentar",
        ));
    }

    // Verifica se há anexos sob `conversas/<uuid>/` no manifesto `sync_arquivos` ainda não hidratados no disco local.
    let uuids_arvore: Vec<&str> = std::iter::once(raiz.uuid.as_str())
        .chain(filhas.iter().map(|f| f.uuid.as_str()))
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .collect();
    for u in uuids_arvore {
        let prefixo = format!("conversas/{u}");
        if let Ok(ativos) = crate::sync::arquivos::listar_ativos_sob_prefixo(conn, &prefixo) {
            let pendentes: Vec<String> = ativos
                .into_iter()
                .filter(|a| {
                    let rel = a
                        .caminho_local_efetivo
                        .as_deref()
                        .unwrap_or(&a.caminho_relativo);
                    a.estado_local != "local" || !workspace.join(rel).exists()
                })
                .map(|a| a.caminho_relativo)
                .collect();
            if !pendentes.is_empty() {
                return Err(erro(format!(
                    "há {} anexo(s) desta conversa ainda não sincronizados no disco local (ex.: {}); aguarde a sincronização/download dos anexos antes de aposentar",
                    pendentes.len(),
                    pendentes[0],
                )));
            }
        }
    }

    Ok((raiz, filhas))
}

fn link_relativo_arquivo(caminho: &str) -> Option<String> {
    let norm = caminho.trim().replace('\\', "/");
    if norm.is_empty() {
        return None;
    }
    // Procura ".../conversas/<chave>/<resto>" ou "conversas/<chave>/<resto>"
    let apos_conversas = if let Some(idx) = norm.find("/conversas/") {
        &norm[idx + "/conversas/".len()..]
    } else if let Some(resto) = norm.strip_prefix("conversas/") {
        resto
    } else {
        return None;
    };
    let (_, rel) = apos_conversas.split_once('/')?;
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || rel.contains("..") {
        return None;
    }
    Some(format!("arquivos/{rel}"))
}

fn nome_base_caminho(caminho: &str) -> String {
    let norm = caminho.replace('\\', "/");
    norm.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(caminho)
        .to_string()
}

fn eh_extensao_imagem(caminho: &str) -> bool {
    let low = caminho.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".bmp"]
        .iter()
        .any(|ext| low.ends_with(ext))
}

fn cortar_resumo(s: &str, max_chars: usize) -> String {
    let limpo = s.trim();
    if limpo.chars().count() <= max_chars {
        limpo.to_string()
    } else {
        let pref: String = limpo.chars().take(max_chars).collect();
        format!("{pref}…")
    }
}

/// Renderiza uma conversa para Markdown limpo e legível fora do atelier (`conversa.md`).
///
/// Inclui cabeçalho com título, agente e datas, mensagens do usuário, respostas do agente,
/// resumo discreto das ferramentas executadas e links relativos para `arquivos/...`.
pub fn renderizar_markdown(titulo: &str, agente: &str, criada_em: &str, eventos: &[Value]) -> String {
    let mut s = String::new();
    let titulo_exibir = if titulo.trim().is_empty() {
        "Conversa sem título"
    } else {
        titulo.trim()
    };
    let agente_nome = agentes::nome(agente);
    let ultima_hora = eventos
        .iter()
        .rev()
        .find_map(|e| e.get("hora").and_then(Value::as_str).filter(|h| !h.trim().is_empty()));

    s.push_str(&format!("# {titulo_exibir}\n\n"));
    s.push_str(&format!("- **Agente:** {agente_nome}\n"));
    if !criada_em.trim().is_empty() {
        s.push_str(&format!("- **Criada em:** {}\n", criada_em.trim()));
    }
    if let Some(ult) = ultima_hora {
        s.push_str(&format!("- **Última atividade:** {ult}\n"));
    }
    s.push_str(&format!("- **Eventos:** {}\n", eventos.len()));
    s.push_str("\n---\n");

    let ag_de = |e: &Value| {
        let a = e.get("agente").and_then(Value::as_str).filter(|x| !x.is_empty()).unwrap_or(agente);
        agentes::nome(a)
    };
    let sufixo_hora = |e: &Value| -> String {
        e.get("hora")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(|h| format!(" *(em {h})*"))
            .unwrap_or_default()
    };

    for e in eventos {
        match e["tipo"].as_str().unwrap_or("") {
            "usuario" => {
                let quem = if e["orquestrador"] == true { "Orquestrador" } else { "Paulo" };
                s.push_str(&format!("\n## {quem}{}\n\n", sufixo_hora(e)));
                let refs = referencias::do_evento(e);
                if !refs.is_empty() {
                    s.push_str(&referencias::formatar_para_transcricao(&refs));
                    s.push_str("\n\n");
                }
                let txt = e["texto"].as_str().unwrap_or("").trim();
                if !txt.is_empty() {
                    s.push_str(txt);
                    s.push('\n');
                }
                for a in e["anexos"].as_array().into_iter().flatten() {
                    let caminho = a["caminho"].as_str().unwrap_or("");
                    let nome = a["nome"]
                        .as_str()
                        .filter(|n| !n.trim().is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| nome_base_caminho(caminho));
                    let eh_img = a["tipo"] == "imagem" || eh_extensao_imagem(caminho);
                    if let Some(rel) = link_relativo_arquivo(caminho) {
                        if eh_img {
                            s.push_str(&format!("\n![{nome}]({rel})\n"));
                        } else {
                            s.push_str(&format!("- Anexo: [{nome}]({rel})\n"));
                        }
                    } else if !caminho.is_empty() {
                        s.push_str(&format!("- Anexo: `{nome}` (`{caminho}`)\n"));
                    } else if !nome.is_empty() {
                        s.push_str(&format!("- Anexo: `{nome}`\n"));
                    }
                }
            }
            "texto" => {
                s.push_str(&format!("\n## {}{}\n\n", ag_de(e), sufixo_hora(e)));
                let txt = e["texto"].as_str().unwrap_or("").trim();
                if !txt.is_empty() {
                    s.push_str(txt);
                    s.push('\n');
                }
            }
            "imagem" => {
                let caminho = e["caminho"].as_str().unwrap_or("");
                let nome = nome_base_caminho(caminho);
                if let Some(rel) = link_relativo_arquivo(caminho) {
                    s.push_str(&format!("\n![{nome}]({rel})\n"));
                } else if !caminho.is_empty() {
                    s.push_str(&format!("\n*Imagem ({}): `{caminho}`*\n", ag_de(e)));
                }
            }
            "ferramenta" if e["oculta"] == true => {}
            "ferramenta" if e["sub"].is_object() => {
                let sub = &e["sub"];
                let nome = sub["nome"].as_str().unwrap_or("subagente");
                let estado = sub["estado"].as_str().unwrap_or("");
                let pedido = cortar_resumo(sub["pedido"].as_str().unwrap_or(""), 240);
                let res = sub["resultado"]
                    .as_str()
                    .map(|r| format!(" → {}", cortar_resumo(r, 400)))
                    .unwrap_or_default();
                s.push_str(&format!("- *Subagente* **{nome}** ({estado}): {pedido}{res}\n"));
            }
            "ferramenta" => {
                let titulo_f = e["titulo"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or("ferramenta");
                let status = e["status"].as_str().unwrap_or("");
                let diffs: Vec<&str> = e["diffs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|d| d["caminho"].as_str())
                    .collect();
                let extra_diffs = if diffs.is_empty() {
                    String::new()
                } else {
                    format!(" → {}", diffs.join(", "))
                };
                let status_txt = if status.is_empty() {
                    String::new()
                } else {
                    format!(" ({status})")
                };
                s.push_str(&format!("- *Ferramenta:* **{titulo_f}**{status_txt}{extra_diffs}\n"));
                for img in e["imagens"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if let Some(rel) = link_relativo_arquivo(img) {
                        let nome = nome_base_caminho(img);
                        s.push_str(&format!("  - ![{nome}]({rel})\n"));
                    }
                }
            }
            "troca" => {
                let de = agentes::nome(e["de"].as_str().unwrap_or(""));
                let para = agentes::nome(e["para"].as_str().unwrap_or(""));
                s.push_str(&format!("\n---\n*Conversa transferida de {de} para {para}.*\n---\n"));
            }
            "assunto" if e["desfeito"] != true => {
                let nome = e["nome"].as_str().unwrap_or("").trim();
                if nome.is_empty() {
                    s.push_str("\n---\n\n## Novo assunto\n\n");
                } else {
                    s.push_str(&format!("\n---\n\n## Assunto: {nome}\n\n"));
                }
            }
            "retorno" => {
                for t in e["tarefas"].as_array().into_iter().flatten() {
                    let tarefa = t["tarefa"].as_str().unwrap_or("");
                    let modelo = t["modelo"].as_str().unwrap_or("");
                    let estado = t["estado"].as_str().unwrap_or("");
                    let texto = t["texto"].as_str().unwrap_or("").trim();
                    s.push_str(&format!(
                        "\n> **Retorno de subtarefa \"{tarefa}\"** ({modelo} · {estado})\n>\n> {}\n",
                        texto.replace('\n', "\n> ")
                    ));
                }
            }
            "chamado" => {
                let canal = e["nome"].as_str().unwrap_or("");
                let de = if e["de"] == "paulo" {
                    "Paulo"
                } else {
                    e["de"].as_str().unwrap_or("")
                };
                s.push_str(&format!(
                    "\n## Canal \"{canal}\" — {de}{}\n\n{}\n",
                    sufixo_hora(e),
                    e["texto"].as_str().unwrap_or("").trim()
                ));
            }
            "pergunta" => {
                let perg = e["spec"]["pergunta"].as_str().unwrap_or("");
                let resp = if e["resposta"].is_null() {
                    "(sem resposta)".to_string()
                } else if let Some(txt) = e["resposta"].as_str() {
                    txt.to_string()
                } else {
                    e["resposta"].to_string()
                };
                s.push_str(&format!("\n> **Pergunta ({}):** {perg}\n> **Resposta:** {resp}\n", ag_de(e)));
            }
            "formulario" => {
                let msg = e["mensagem"].as_str().unwrap_or("");
                let r = &e["resposta"];
                let resp = match r["acao"].as_str() {
                    Some("accept") => format!("respondeu: {}", r["conteudo"]),
                    Some("decline") => "recusou".into(),
                    Some(_) => "cancelou".into(),
                    None => "não respondeu".into(),
                };
                s.push_str(&format!("\n> **Formulário ({}):** {msg} — {resp}\n", ag_de(e)));
            }
            "componente" => {
                s.push_str(&format!(
                    "- *Componente ({}):* {}\n",
                    ag_de(e),
                    cortar_resumo(&e["spec"].to_string(), 300)
                ));
            }
            "aviso" => {
                let txt = e["texto"].as_str().unwrap_or("").trim();
                if !txt.is_empty() {
                    s.push_str(&format!("\n> *Aviso:* {txt}\n"));
                }
            }
            "mcp_login" if e["estado"] == "conectado" => {
                s.push_str(&format!(
                    "- *Conectado ao servidor MCP `{}`.*\n",
                    e["servidor"].as_str().unwrap_or("")
                ));
            }
            _ => {}
        }
    }

    s
}

/// Valida integralmente um `.zip.parcial` antes de promovê-lo a `.zip` final e antes de tocar no banco/disco.
fn validar_zip_parcial(
    parcial: &Path,
    manifesto_esperado: &ManifestoConversaAposentada,
    arquivos_esperados: &[&ArquivoColetado],
    filhas_esperadas: &[FilhaExportada],
) -> Res<()> {
    let f = File::open(parcial).map_err(|e| erro(format!("não consegui reabrir o zip para conferência: {e}")))?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| erro(format!("zip inválido na conferência: {e}")))?;

    // 1. manifesto.json
    let manifesto: ManifestoConversaAposentada = {
        let mut ent = z
            .by_name("manifesto.json")
            .map_err(|e| erro(format!("manifesto.json ausente no zip: {e}")))?;
        let mut buf = Vec::new();
        ent.read_to_end(&mut buf)
            .map_err(|e| erro(format!("falha ao ler manifesto.json no zip: {e}")))?;
        serde_json::from_slice(&buf)
            .map_err(|e| erro(format!("manifesto.json corrompido no zip: {e}")))?
    };
    if manifesto.versao != VERSAO_MANIFESTO
        || manifesto.conversa_uuid != manifesto_esperado.conversa_uuid
        || manifesto.total_eventos != manifesto_esperado.total_eventos
        || manifesto.saidas_ferramentas_incluidas != manifesto_esperado.saidas_ferramentas_incluidas
        || manifesto.sha256_eventos != manifesto_esperado.sha256_eventos
        || manifesto.total_arquivos != manifesto_esperado.total_arquivos
        || manifesto.total_filhas != manifesto_esperado.total_filhas
        || manifesto.sha256_filhas != manifesto_esperado.sha256_filhas
    {
        return Err(erro("manifesto.json não confere com os dados gerados"));
    }

    // 2. eventos.json (parse JSON + SHA-256 exato + contagem exata)
    {
        let mut ent = z
            .by_name("eventos.json")
            .map_err(|e| erro(format!("eventos.json ausente no zip: {e}")))?;
        let mut buf = Vec::new();
        ent.read_to_end(&mut buf)
            .map_err(|e| erro(format!("falha ao ler eventos.json no zip: {e}")))?;
        let hash_real = sha256_hex(&buf);
        if hash_real != manifesto.sha256_eventos {
            return Err(erro(format!(
                "SHA-256 de eventos.json não confere (esperado {}, obtido {hash_real})",
                manifesto.sha256_eventos
            )));
        }
        let evs: Vec<EventoExportado> = serde_json::from_slice(&buf)
            .map_err(|e| erro(format!("eventos.json inválido no zip: {e}")))?;
        if evs.len() != manifesto.total_eventos {
            return Err(erro(format!(
                "contagem de eventos não confere no zip (esperado {}, obtido {})",
                manifesto.total_eventos,
                evs.len()
            )));
        }
    }

    // 3. conversa.md
    {
        let mut ent = z
            .by_name("conversa.md")
            .map_err(|e| erro(format!("conversa.md ausente no zip: {e}")))?;
        let mut md = String::new();
        ent.read_to_string(&mut md)
            .map_err(|e| erro(format!("falha ao ler conversa.md no zip: {e}")))?;
        if md.trim().is_empty() {
            return Err(erro("conversa.md ficou vazio no zip"));
        }
    }

    // 4. filhas.json (se houver filhas)
    if !filhas_esperadas.is_empty() {
        let mut ent = z
            .by_name("filhas.json")
            .map_err(|e| erro(format!("filhas.json ausente no zip: {e}")))?;
        let mut buf = Vec::new();
        ent.read_to_end(&mut buf)
            .map_err(|e| erro(format!("falha ao ler filhas.json no zip: {e}")))?;
        let hash_real = sha256_hex(&buf);
        if manifesto.sha256_filhas.as_deref() != Some(hash_real.as_str()) {
            return Err(erro("SHA-256 de filhas.json não confere no zip"));
        }
        let lidas: Vec<FilhaExportada> = serde_json::from_slice(&buf)
            .map_err(|e| erro(format!("filhas.json inválido no zip: {e}")))?;
        if lidas.len() != filhas_esperadas.len() {
            return Err(erro("contagem de conversas filhas não confere no zip"));
        }
    }

    // 5. Contagem e presença exata de arquivos sob arquivos/ e arquivos_filhas/
    let mut encontrados = 0usize;
    let mut presentes = HashSet::new();
    for i in 0..z.len() {
        let ent = z
            .by_index(i)
            .map_err(|e| erro(format!("entrada corrompida #{i} no zip: {e}")))?;
        if ent.is_dir() {
            continue;
        }
        let nome = ent.name().to_string();
        if nome.starts_with("arquivos/") || nome.starts_with("arquivos_filhas/") {
            encontrados += 1;
            presentes.insert((nome, ent.size()));
        }
    }
    if encontrados != arquivos_esperados.len() {
        return Err(erro(format!(
            "quantidade de arquivos no zip não confere (esperado {}, obtido {encontrados})",
            arquivos_esperados.len()
        )));
    }
    for arq in arquivos_esperados {
        if !presentes.contains(&(arq.caminho_zip.clone(), arq.bytes)) {
            return Err(erro(format!(
                "arquivo esperado ausente ou truncado no zip: {}",
                arq.caminho_zip
            )));
        }
    }

    Ok(())
}

fn validar_caminho_zip_aposentado(workspace: &Path, aposentada_zip: &str) -> Res<PathBuf> {
    let norm = aposentada_zip.trim().replace('\\', "/");
    let Some(nome) = norm.strip_prefix(&format!("{PASTA_APOSENTADOS}/")) else {
        return Err(erro(format!(
            "caminho de zip aposentado inválido (esperado {PASTA_APOSENTADOS}/<arquivo>.zip): {aposentada_zip}"
        )));
    };
    if nome.is_empty()
        || nome.starts_with('.')
        || nome.contains('/')
        || nome.contains('\\')
        || nome.contains("..")
        || nome.contains(':')
        || nome.contains('\0')
        || !nome.to_ascii_lowercase().ends_with(".zip")
    {
        return Err(erro(format!("nome de arquivo zip inválido: {aposentada_zip}")));
    }

    let dir_apos = workspace.join(PASTA_APOSENTADOS);
    let zip_abs = dir_apos.join(nome);
    let meta = std::fs::symlink_metadata(&zip_abs)
        .map_err(|_| Erro::NaoEncontrado(format!("zip da conversa não encontrado em {norm}")))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(erro(format!("zip aposentado inválido em {norm}")));
    }
    let dir_canon = dir_apos
        .canonicalize()
        .map_err(|e| erro(format!("pasta {PASTA_APOSENTADOS}/ inacessível: {e}")))?;
    let zip_canon = zip_abs
        .canonicalize()
        .map_err(|e| erro(format!("zip aposentado inacessível: {e}")))?;
    if !zip_canon.starts_with(&dir_canon) || zip_canon.parent() != Some(dir_canon.as_path()) {
        return Err(erro("caminho de zip aposentado aponta para fora de aposentados/"));
    }
    Ok(zip_canon)
}

fn caminho_zip_seguro<R: Read>(ent: &zip::read::ZipFile<'_, R>) -> Res<PathBuf> {
    let Some(rel) = ent.enclosed_name() else {
        return Err(erro(format!(
            "entrada insegura (path traversal) no zip: {}",
            ent.name()
        )));
    };
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(erro(format!(
                    "entrada insegura no zip: {}",
                    ent.name()
                )));
            }
        }
    }
    Ok(rel)
}

fn mover_ou_mesclar_pasta(origem: &Path, destino: &Path) -> std::io::Result<()> {
    if !origem.is_dir() {
        return Ok(());
    }
    if !destino.exists() {
        if let Some(pai) = destino.parent() {
            std::fs::create_dir_all(pai)?;
        }
        return std::fs::rename(origem, destino);
    }
    // Se já existir pasta no destino (ex.: recriada vazia ou com algum arquivo), mescla recursivamente
    for e in std::fs::read_dir(origem)? {
        let e = e?;
        let p = e.path();
        let alvo = destino.join(e.file_name());
        if e.file_type()?.is_dir() {
            std::fs::create_dir_all(&alvo)?;
            mover_ou_mesclar_pasta(&p, &alvo)?;
        } else if !alvo.exists() {
            if let Some(pai) = alvo.parent() {
                std::fs::create_dir_all(pai)?;
            }
            if std::fs::rename(&p, &alvo).is_err() {
                std::fs::copy(&p, &alvo)?;
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    Ok(())
}

fn tentar_incremental_vacuum(conn: &Connection) {
    if !conn.is_autocommit() {
        return;
    }
    let auto_vacuum: i64 = conn
        .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
        .unwrap_or(0);
    if auto_vacuum != 2 {
        return;
    }
    let freelist: i64 = conn
        .query_row("PRAGMA freelist_count", [], |r| r.get(0))
        .unwrap_or(0);
    if freelist >= 1024 {
        let _ = conn.execute_batch("PRAGMA incremental_vacuum(512);");
    }
}

fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    let _ = getrandom::getrandom(&mut b);
    u64::from_le_bytes(b)
}

// ---------- API pública ----------

/// Calcula a análise prévia de aposentadoria de uma conversa (sem alterar banco nem disco).
///
/// Para integrar o estado vivo de memória (`VIVAS`) na Onda 2, use [`analisar_conversa_com_estado`].
pub fn analisar_conversa(conn: &Connection, workspace: &Path, id: i64) -> Res<AnaliseAposentarConversa> {
    analisar_conversa_com_estado(conn, workspace, id, false)
}

/// Variante de [`analisar_conversa`] que recebe `em_uso_em_vivas` (se a conversa ou alguma filha
/// está com turno ativo, fila ou pendência em memória).
pub fn analisar_conversa_com_estado(
    conn: &Connection,
    workspace: &Path,
    id: i64,
    em_uso_em_vivas: bool,
) -> Res<AnaliseAposentarConversa> {
    let (raiz, filhas) = validar_precondicoes(conn, workspace, id, em_uso_em_vivas)?;

    let (evs_raiz, mut bytes_banco, mut bytes_saidas) = ler_eventos_brutos(conn, raiz.id)?;
    let mut total_eventos = evs_raiz.len();
    for f in &filhas {
        let (evs_f, b_f, s_f) = ler_eventos_brutos(conn, f.id)?;
        total_eventos += evs_f.len();
        bytes_banco += b_f;
        bytes_saidas += s_f;
    }

    let (arquivos, _dirs, _pastas) = coletar_arquivos_arvore(workspace, &raiz, &filhas);
    let bytes_pasta: u64 = arquivos.iter().map(|a| a.bytes).sum();
    let mut grandes: Vec<ArquivoGrande> = arquivos
        .iter()
        .filter(|a| a.bytes > GRANDE)
        .map(|a| ArquivoGrande {
            caminho: a.chave_analise.clone(),
            bytes: a.bytes,
        })
        .collect();
    grandes.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.caminho.cmp(&b.caminho)));

    Ok(AnaliseAposentarConversa {
        conversa_id: raiz.id,
        conversa_uuid: raiz.uuid,
        titulo: raiz.titulo,
        agente: raiz.agente,
        total_eventos,
        bytes_banco,
        bytes_saidas_ferramentas: bytes_saidas,
        bytes_pasta,
        arquivos: arquivos.len(),
        grandes,
        limite: GRANDE,
        filhas: filhas.len(),
    })
}

/// Aposenta uma conversa de forma atômica e sem perda.
///
/// Para integrar o estado vivo de memória (`VIVAS`) na Onda 2, use [`aposentar_conversa_com_estado`].
pub fn aposentar_conversa(
    conn: &Connection,
    workspace: &Path,
    id: i64,
    opcoes: OpcoesAposentarConversa,
) -> Res<ResultadoAposentarConversa> {
    aposentar_conversa_com_estado(conn, workspace, id, opcoes, false)
}

/// Variante de [`aposentar_conversa`] que recebe `em_uso_em_vivas` (verificação de memória em `VIVAS`).
pub fn aposentar_conversa_com_estado(
    conn: &Connection,
    workspace: &Path,
    id: i64,
    opcoes: OpcoesAposentarConversa,
    em_uso_em_vivas: bool,
) -> Res<ResultadoAposentarConversa> {
    aposentar_conversa_interno(conn, workspace, id, opcoes, em_uso_em_vivas, None)
}

fn aposentar_conversa_interno(
    conn: &Connection,
    workspace: &Path,
    id: i64,
    opcoes: OpcoesAposentarConversa,
    em_uso_em_vivas: bool,
    gancho_pos_escrita: Option<&dyn Fn(&Path) -> std::io::Result<()>>,
) -> Res<ResultadoAposentarConversa> {
    let (mut raiz, mut filhas) = validar_precondicoes(conn, workspace, id, em_uso_em_vivas)?;

    // Garante UUID persistido para raiz e filhas antes de empacotar e sincronizar
    if raiz.uuid.trim().is_empty() {
        raiz.uuid = banco::uuid_da_conversa(conn, raiz.id)?;
    }
    for f in &mut filhas {
        if f.uuid.trim().is_empty() {
            f.uuid = banco::uuid_da_conversa(conn, f.id)?;
        }
    }

    // 1. Monta eventos.json, filhas.json, conversa.md, manifesto.json e lista de arquivos
    let (mut evs_raiz, mut bytes_banco, _bytes_saidas) = ler_eventos_brutos(conn, raiz.id)?;
    let mut filhas_exportadas = Vec::with_capacity(filhas.len());
    let mut total_eventos_arvore = evs_raiz.len();

    let mut mapa_uuid_por_id: BTreeMap<i64, String> = BTreeMap::new();
    mapa_uuid_por_id.insert(raiz.id, raiz.uuid.clone());
    for f in &filhas {
        mapa_uuid_por_id.insert(f.id, f.uuid.clone());
    }

    for f in &filhas {
        let (mut evs_f, b_f, _) = ler_eventos_brutos(conn, f.id)?;
        bytes_banco += b_f;
        total_eventos_arvore += evs_f.len();
        if opcoes.descartar_saidas_ferramentas {
            aplicar_descarte_saidas(&mut evs_f);
        }
        let pai_uuid = f
            .pai_id
            .and_then(|pid| mapa_uuid_por_id.get(&pid).cloned())
            .unwrap_or_else(|| raiz.uuid.clone());
        filhas_exportadas.push(FilhaExportada {
            uuid: f.uuid.clone(),
            pai_uuid,
            titulo: f.titulo.clone(),
            titulo_manual: f.titulo_manual,
            agente: f.agente.clone(),
            estado: f.estado.clone(),
            criada_em: f.criada_em.clone(),
            atualizada_em: f.atualizada_em.clone(),
            arquivada: f.arquivada,
            hlc: f.hlc.clone(),
            autor_json: f.autor_json.clone(),
            mandatario_device_id: f.mandatario_device_id.clone(),
            mandatario_geracao: f.mandatario_geracao,
            ultimo_os: f.ultimo_os.clone(),
            eventos: evs_f,
        });
    }

    if opcoes.descartar_saidas_ferramentas {
        aplicar_descarte_saidas(&mut evs_raiz);
    }

    let eventos_md_values: Vec<Value> = evs_raiz.iter().map(|e| e.dados.clone()).collect();
    let mut md = renderizar_markdown(&raiz.titulo, &raiz.agente, &raiz.criada_em, &eventos_md_values);
    if !filhas_exportadas.is_empty() {
        md.push_str("\n---\n\n## Subtarefas incluídas\n");
        for f in &filhas_exportadas {
            let f_vals: Vec<Value> = f.eventos.iter().map(|e| e.dados.clone()).collect();
            let f_md = renderizar_markdown(&f.titulo, &f.agente, &f.criada_em, &f_vals);
            md.push('\n');
            md.push_str(&f_md);
        }
    }

    let eventos_bytes = serde_json::to_vec_pretty(&evs_raiz)
        .map_err(|e| erro(format!("falha ao serializar eventos.json: {e}")))?;
    let sha256_eventos = sha256_hex(&eventos_bytes);

    let filhas_bytes = if filhas_exportadas.is_empty() {
        None
    } else {
        Some(
            serde_json::to_vec_pretty(&filhas_exportadas)
                .map_err(|e| erro(format!("falha ao serializar filhas.json: {e}")))?,
        )
    };
    let sha256_filhas = filhas_bytes.as_deref().map(sha256_hex);

    let (todos_arquivos, subpastas, pastas_disco) = coletar_arquivos_arvore(workspace, &raiz, &filhas);
    let bytes_pasta: u64 = todos_arquivos.iter().map(|a| a.bytes).sum();

    let lixeira_set: HashSet<String> = opcoes
        .lixeira_arquivos
        .iter()
        .map(|s| s.trim().replace('\\', "/"))
        .filter(|s| !s.is_empty())
        .collect();

    let mut arquivos_no_zip: Vec<&ArquivoColetado> = Vec::new();
    let mut arquivos_para_lixeira: Vec<&ArquivoColetado> = Vec::new();
    for arq in &todos_arquivos {
        if lixeira_set.contains(&arq.chave_analise) {
            arquivos_para_lixeira.push(arq);
        } else {
            arquivos_no_zip.push(arq);
        }
    }

    let aposentada_em = db::agora();
    let saidas_incluidas = !opcoes.descartar_saidas_ferramentas;
    let manifesto = ManifestoConversaAposentada {
        versao: VERSAO_MANIFESTO,
        conversa_uuid: raiz.uuid.clone(),
        titulo: raiz.titulo.clone(),
        agente: raiz.agente.clone(),
        criada_em: raiz.criada_em.clone(),
        atualizada_em: raiz.atualizada_em.clone(),
        aposentada_em: aposentada_em.clone(),
        total_eventos: evs_raiz.len(),
        saidas_ferramentas_incluidas: saidas_incluidas,
        sha256_eventos,
        total_arquivos: arquivos_no_zip.len(),
        total_filhas: filhas_exportadas.len(),
        sha256_filhas,
    };
    let manifesto_bytes = serde_json::to_vec_pretty(&manifesto)
        .map_err(|e| erro(format!("falha ao serializar manifesto.json: {e}")))?;

    // 2. Escreve aposentados/.conversa-<uuid8>.zip.parcial
    let dir_apos = workspace.join(PASTA_APOSENTADOS);
    std::fs::create_dir_all(&dir_apos)
        .map_err(|e| erro(format!("não criei a pasta {PASTA_APOSENTADOS}/: {e}")))?;
    let (zip_final, zip_rel) = escolher_caminho_zip(workspace, &raiz.uuid, &raiz.titulo);
    let parcial = dir_apos.join(format!(".conversa-{}.zip.parcial", uuid8_de(&raiz.uuid)));

    let escrever = || -> std::io::Result<()> {
        let mut z = zip::ZipWriter::new(BufWriter::new(File::create(&parcial)?));
        let op_padrao = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        z.start_file("manifesto.json", op_padrao)?;
        z.write_all(&manifesto_bytes)?;

        let op_ev = op_padrao.large_file(eventos_bytes.len() as u64 >= u32::MAX as u64);
        z.start_file("eventos.json", op_ev)?;
        z.write_all(&eventos_bytes)?;

        z.start_file("conversa.md", op_padrao)?;
        z.write_all(md.as_bytes())?;

        if let Some(ref fb) = filhas_bytes {
            let op_f = op_padrao.large_file(fb.len() as u64 >= u32::MAX as u64);
            z.start_file("filhas.json", op_f)?;
            z.write_all(fb)?;
        }

        for d in &subpastas {
            z.add_directory(d.as_str(), zip::write::SimpleFileOptions::default())?;
        }
        for arq in &arquivos_no_zip {
            let op_a = op_padrao.large_file(arq.bytes >= u32::MAX as u64);
            z.start_file(arq.caminho_zip.as_str(), op_a)?;
            std::io::copy(&mut File::open(&arq.origem)?, &mut z)?;
        }

        z.finish()?.flush()
    };

    if let Err(e) = escrever() {
        let _ = std::fs::remove_file(&parcial);
        return Err(erro(format!("não consegui compactar a conversa: {e}")));
    }

    if let Some(gancho) = gancho_pos_escrita {
        if let Err(e) = gancho(&parcial) {
            let _ = std::fs::remove_file(&parcial);
            return Err(erro(format!("falha injetada após escrita do parcial: {e}")));
        }
    }

    // 3. Reabre e valida integralmente o .zip.parcial
    if let Err(e) = validar_zip_parcial(&parcial, &manifesto, &arquivos_no_zip, &filhas_exportadas) {
        let _ = std::fs::remove_file(&parcial);
        return Err(e);
    }

    // 4. Rename atômico .zip.parcial → aposentados/conversa-<uuid8>-<slug>.zip
    if let Err(e) = std::fs::rename(&parcial, &zip_final) {
        let _ = std::fs::remove_file(&parcial);
        return Err(erro(format!("não consegui salvar o zip aposentado: {e}")));
    }

    // 5. Transação SQLite: marca aposentada_em/aposentada_zip e apaga conversa_eventos SEM tombstones
    let (device, workspace_dir) = match db::contexto_sync(conn) {
        Ok(ctx) => ctx,
        Err(e) => {
            let _ = std::fs::remove_file(&zip_final);
            return Err(e);
        }
    };
    let autor = Autor::humano_local(&device);
    let tx_res: Res<()> = (|| {
        let sp = SavepointGuard::iniciar(conn)?;
        let ids_arvore: Vec<i64> = std::iter::once(raiz.id)
            .chain(filhas.iter().map(|f| f.id))
            .collect();

        for cid in ids_arvore {
            let hlc_ant: Option<String> = conn
                .query_row("SELECT hlc FROM conversas WHERE id = ?1", [cid], |r| r.get(0))
                .optional()?;
            conn.execute(
                "UPDATE conversas SET aposentada_em = ?1, aposentada_zip = ?2, atualizada_em = ?3 WHERE id = ?4",
                params![aposentada_em, zip_rel, aposentada_em, cid],
            )?;
            // CRÍTICO: limpa conversa_eventos localmente SEM registrar tombstones em sync_tombstones!
            conn.execute("DELETE FROM conversa_eventos WHERE conversa_id = ?1", [cid])?;

            let hlc_prev = hlc_ant.as_deref().filter(|s| !s.trim().is_empty());
            let dev_prev = hlc_prev.map(device_de_hlc).filter(|s| !s.is_empty());
            sync_log::registrar_upsert(
                conn,
                "conversas",
                ChaveLocal::Id(cid),
                hlc_prev,
                dev_prev,
                &device,
                &autor,
                workspace_dir.as_deref().or(Some(workspace)),
            )?;
        }

        sp.commit()?;
        Ok(())
    })();

    if let Err(e) = tx_res {
        let _ = std::fs::remove_file(&zip_final);
        return Err(e);
    }

    super::avisar_sync_opt(workspace_dir.as_deref().or(Some(workspace)));

    // 6. Pós-commit: mover escolhidos para a Lixeira e remover pastas locais com rename .aposentando-*
    let mut n_lixeira = 0usize;
    let mut bytes_lixeira = 0u64;
    let mut avisos = Vec::new();

    for pasta in &pastas_disco {
        let nome = pasta
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let temp = pasta.with_file_name(format!(".aposentando-{nome}-{}", rand_u64()));
        if let Err(e) = std::fs::rename(pasta, &temp) {
            avisos.push(format!(
                "o zip está salvo, mas não removi {} (em uso?): {e}",
                pasta.display()
            ));
            continue;
        }
        let temp_canon = temp.canonicalize().ok();
        for arq in &arquivos_para_lixeira {
            if arq.pasta_origem != *pasta {
                continue;
            }
            let alvo = temp.join(arq.rel_na_pasta.replace('/', std::path::MAIN_SEPARATOR_STR));
            let seguro = alvo
                .canonicalize()
                .ok()
                .zip(temp_canon.as_ref())
                .is_some_and(|(a, t)| a.starts_with(t) && a.is_file());
            if !seguro {
                continue;
            }
            match trash::delete(&alvo) {
                Ok(()) => {
                    n_lixeira += 1;
                    bytes_lixeira += arq.bytes;
                }
                Err(e) => {
                    avisos.push(format!(
                        "não consegui mover {} para a Lixeira ({e})",
                        arq.chave_analise
                    ));
                }
            }
        }
        if let Err(e) = std::fs::remove_dir_all(&temp) {
            avisos.push(format!(
                "o zip está salvo, mas sobrou a pasta temporária {} ({e}): apague à mão",
                temp.display()
            ));
        }
    }

    // 7. incremental_vacuum opcional fora da transação
    tentar_incremental_vacuum(conn);

    let bytes_zip = zip_final.metadata().map(|m| m.len()).unwrap_or(0);
    let aviso = (!avisos.is_empty()).then(|| avisos.join("; "));

    Ok(ResultadoAposentarConversa {
        aposentada: true,
        conversa_id: raiz.id,
        conversa_uuid: raiz.uuid,
        zip: zip_rel,
        aposentada_em,
        total_eventos: total_eventos_arvore,
        arquivos: arquivos_no_zip.len(),
        filhas: filhas_exportadas.len(),
        bytes_banco,
        bytes_pasta,
        bytes_zip,
        lixeira: n_lixeira,
        bytes_lixeira,
        saidas_ferramentas_incluidas: saidas_incluidas,
        aviso,
    })
}

/// Restaura uma conversa aposentada de forma idempotente, trazendo eventos e arquivos de volta,
/// zerando `sessao`/`sessao_agente` e `aposentada_em`/`aposentada_zip`, e apagando o zip só após commit.
pub fn restaurar_conversa(
    conn: &Connection,
    workspace: &Path,
    id: i64,
) -> Res<ResultadoRestaurarConversa> {
    let raiz = ler_metadados_conversa(conn, id)?;
    if raiz.pai_id.is_some() {
        return Err(erro(
            "esta conversa é uma subtarefa; restaure a conversa principal para restaurar tudo junto",
        ));
    }

    let Some(ref zip_rel) = raiz.aposentada_zip else {
        if raiz.aposentada_em.is_none() {
            return Ok(ResultadoRestaurarConversa {
                restaurada: false,
                conversa_id: raiz.id,
                conversa_uuid: raiz.uuid,
                total_eventos: 0,
                arquivos: 0,
                filhas: 0,
                aviso: None,
            });
        }
        return Err(erro("conversa marcada como aposentada mas sem caminho de zip registrado"));
    };

    let zip_abs = validar_caminho_zip_aposentado(workspace, zip_rel)?;

    // Extrai para pasta temporária segura em <workspace>/conversas/.restaurando-*
    let dir_conversas = workspace.join("conversas");
    std::fs::create_dir_all(&dir_conversas)
        .map_err(|e| erro(format!("não criei conversas/: {e}")))?;
    let temp = dir_conversas.join(format!(".restaurando-{}-{}", uuid8_de(&raiz.uuid), rand_u64()));
    std::fs::create_dir_all(&temp)
        .map_err(|e| erro(format!("não criei pasta temporária de restauração: {e}")))?;

    let extrair = || -> Res<(ManifestoConversaAposentada, Vec<EventoExportado>, Vec<FilhaExportada>, usize)> {
        let f = File::open(&zip_abs).map_err(|e| erro(format!("não abri {}: {e}", zip_abs.display())))?;
        let mut z = zip::ZipArchive::new(f)
            .map_err(|e| erro(format!("zip inválido em {}: {e}", zip_abs.display())))?;

        let mut arquivos_extraidos = 0usize;
        for i in 0..z.len() {
            let mut ent = z
                .by_index(i)
                .map_err(|e| erro(format!("falha ao ler entrada #{i} do zip: {e}")))?;
            let rel = caminho_zip_seguro(&ent)?;
            let destino = temp.join(&rel);
            if ent.is_dir() {
                std::fs::create_dir_all(&destino)
                    .map_err(|e| erro(format!("falha ao criar pasta {}: {e}", destino.display())))?;
                continue;
            }
            if let Some(pai) = destino.parent() {
                std::fs::create_dir_all(pai)
                    .map_err(|e| erro(format!("falha ao criar pasta pai: {e}")))?;
            }
            let mut out = File::create(&destino)
                .map_err(|e| erro(format!("falha ao extrair {}: {e}", destino.display())))?;
            std::io::copy(&mut ent, &mut out)
                .map_err(|e| erro(format!("falha ao gravar {}: {e}", destino.display())))?;

            let nome = ent.name();
            if nome.starts_with("arquivos/") || nome.starts_with("arquivos_filhas/") {
                arquivos_extraidos += 1;
            }
        }

        let manifesto_bytes = std::fs::read(temp.join("manifesto.json"))
            .map_err(|e| erro(format!("manifesto.json ausente no zip: {e}")))?;
        let manifesto: ManifestoConversaAposentada = serde_json::from_slice(&manifesto_bytes)
            .map_err(|e| erro(format!("manifesto.json inválido: {e}")))?;
        if manifesto.versao != VERSAO_MANIFESTO {
            return Err(erro(format!(
                "versão de manifesto não suportada: {}",
                manifesto.versao
            )));
        }
        if !raiz.uuid.is_empty() && manifesto.conversa_uuid != raiz.uuid {
            return Err(erro(format!(
                "o zip pertence à conversa {}, não à conversa {}",
                manifesto.conversa_uuid, raiz.uuid
            )));
        }

        let eventos_bytes = std::fs::read(temp.join("eventos.json"))
            .map_err(|e| erro(format!("eventos.json ausente no zip: {e}")))?;
        let sha_ev = sha256_hex(&eventos_bytes);
        if sha_ev != manifesto.sha256_eventos {
            return Err(erro(
                "integridade falhou: SHA-256 de eventos.json não confere com manifesto.json",
            ));
        }
        let eventos: Vec<EventoExportado> = serde_json::from_slice(&eventos_bytes)
            .map_err(|e| erro(format!("eventos.json corrompido: {e}")))?;

        let filhas_path = temp.join("filhas.json");
        let filhas: Vec<FilhaExportada> = if filhas_path.is_file() {
            let fb = std::fs::read(&filhas_path)
                .map_err(|e| erro(format!("falha ao ler filhas.json: {e}")))?;
            if let Some(ref esp) = manifesto.sha256_filhas {
                if sha256_hex(&fb) != *esp {
                    return Err(erro(
                        "integridade falhou: SHA-256 de filhas.json não confere com manifesto.json",
                    ));
                }
            }
            serde_json::from_slice(&fb)
                .map_err(|e| erro(format!("filhas.json corrompido: {e}")))?
        } else {
            Vec::new()
        };

        Ok((manifesto, eventos, filhas, arquivos_extraidos))
    };

    let (manifesto, eventos, filhas, arquivos_extraidos) = match extrair() {
        Ok(x) => x,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(e);
        }
    };

    let (device, workspace_dir) = match db::contexto_sync(conn) {
        Ok(ctx) => ctx,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(e);
        }
    };
    let autor = Autor::humano_local(&device);
    let agora = db::agora();
    let mut total_eventos = eventos.len();

    let tx_res: Res<()> = (|| {
        let sp = SavepointGuard::iniciar(conn)?;
        let ws_sync = workspace_dir.as_deref().or(Some(workspace));

        let inserir_e_sincronizar_eventos = |cid: i64, evs: &[EventoExportado]| -> Res<()> {
            for ev in evs {
                let dados_str = ev.dados.to_string();
                let autor_str = ev.autor_json.to_string();
                let evento_uuid = ev
                    .evento_uuid
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let hlc_ant_ev: Option<String> = conn
                    .query_row(
                        "SELECT hlc FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
                        params![cid, ev.seq],
                        |r| r.get(0),
                    )
                    .optional()?;
                let nova_revisao = ev.revisao.saturating_add(1).max(1);
                conn.execute(
                    "INSERT INTO conversa_eventos \
                     (conversa_id, seq, tipo, dados, hora, evento_uuid, mandatario_geracao, revisao, hlc, autor_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                     ON CONFLICT(conversa_id, seq) DO UPDATE SET \
                         tipo = excluded.tipo, \
                         dados = excluded.dados, \
                         hora = excluded.hora, \
                         evento_uuid = CASE WHEN conversa_eventos.evento_uuid IS NULL OR conversa_eventos.evento_uuid = '' \
                                            THEN excluded.evento_uuid ELSE conversa_eventos.evento_uuid END, \
                         mandatario_geracao = excluded.mandatario_geracao, \
                         revisao = MAX(conversa_eventos.revisao, excluded.revisao) + 1, \
                         hlc = excluded.hlc, \
                         autor_json = excluded.autor_json",
                    params![
                        cid,
                        ev.seq,
                        ev.tipo,
                        dados_str,
                        ev.hora,
                        evento_uuid,
                        ev.mandatario_geracao,
                        nova_revisao,
                        ev.hlc,
                        autor_str,
                    ],
                )?;
                let hlc_ev_prev = hlc_ant_ev
                    .as_deref()
                    .or(Some(ev.hlc.as_str()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let dev_ev_prev = hlc_ev_prev.map(device_de_hlc).filter(|s| !s.is_empty());
                sync_log::registrar_upsert(
                    conn,
                    "conversa_eventos",
                    ChaveLocal::Par(cid, ev.seq),
                    hlc_ev_prev,
                    dev_ev_prev,
                    &device,
                    &autor,
                    ws_sync,
                )?;
            }
            Ok(())
        };

        // 1. Primeiro atualiza e emite `sync_ops` de `conversas` da raiz (limpando `aposentada_em` antes dos eventos)
        let hlc_ant_raiz: Option<String> = conn
            .query_row("SELECT hlc FROM conversas WHERE id = ?1", [raiz.id], |r| r.get(0))
            .optional()?;
        conn.execute(
            "UPDATE conversas \
             SET aposentada_em = NULL, aposentada_zip = NULL, \
                 sessao = NULL, sessao_agente = NULL, atualizada_em = ?1 \
             WHERE id = ?2",
            params![agora, raiz.id],
        )?;
        let hlc_prev = hlc_ant_raiz.as_deref().filter(|s| !s.trim().is_empty());
        let dev_prev = hlc_prev.map(device_de_hlc).filter(|s| !s.is_empty());
        sync_log::registrar_upsert(
            conn,
            "conversas",
            ChaveLocal::Id(raiz.id),
            hlc_prev,
            dev_prev,
            &device,
            &autor,
            ws_sync,
        )?;

        // 2. Garante e emite `sync_ops` de `conversas` de todas as filhas antes de re-emitir os eventos
        let mut uuid_para_id: BTreeMap<String, i64> = BTreeMap::new();
        uuid_para_id.insert(manifesto.conversa_uuid.clone(), raiz.id);
        let mut filhas_restauradas: Vec<(i64, &[EventoExportado])> = Vec::with_capacity(filhas.len());

        for f in &filhas {
            total_eventos += f.eventos.len();
            let filha_id = match banco::conversa_id_por_uuid(conn, &f.uuid)? {
                Some(fid) => {
                    let hlc_ant_f: Option<String> = conn
                        .query_row("SELECT hlc FROM conversas WHERE id = ?1", [fid], |r| r.get(0))
                        .optional()?;
                    conn.execute(
                        "UPDATE conversas \
                         SET aposentada_em = NULL, aposentada_zip = NULL, \
                             sessao = NULL, sessao_agente = NULL, atualizada_em = ?1 \
                         WHERE id = ?2",
                        params![agora, fid],
                    )?;
                    let hlc_p = hlc_ant_f.as_deref().filter(|s| !s.trim().is_empty());
                    let dev_p = hlc_p.map(device_de_hlc).filter(|s| !s.is_empty());
                    sync_log::registrar_upsert(
                        conn,
                        "conversas",
                        ChaveLocal::Id(fid),
                        hlc_p,
                        dev_p,
                        &device,
                        &autor,
                        ws_sync,
                    )?;
                    fid
                }
                None => {
                    let pai_local = uuid_para_id.get(&f.pai_uuid).copied().unwrap_or(raiz.id);
                    conn.execute(
                        "INSERT INTO conversas \
                         (uuid, item_id, pai_id, titulo, titulo_manual, agente, sessao, sessao_agente, cwd, yolo, \
                          estado, criada_em, atualizada_em, arquivada, hlc, autor_json, \
                          mandatario_device_id, mandatario_geracao, ultimo_os, aposentada_em, aposentada_zip) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, NULL, 0, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, NULL, NULL)",
                        params![
                            f.uuid,
                            raiz.item_id,
                            pai_local,
                            f.titulo,
                            f.titulo_manual as i64,
                            f.agente,
                            f.estado.to_string(),
                            f.criada_em,
                            agora,
                            f.arquivada as i64,
                            f.hlc,
                            f.autor_json.to_string(),
                            f.mandatario_device_id,
                            f.mandatario_geracao,
                            f.ultimo_os,
                        ],
                    )?;
                    let fid = conn.last_insert_rowid();
                    sync_log::registrar_upsert(
                        conn,
                        "conversas",
                        ChaveLocal::Id(fid),
                        None,
                        None,
                        &device,
                        &autor,
                        ws_sync,
                    )?;
                    fid
                }
            };
            uuid_para_id.insert(f.uuid.clone(), filha_id);
            filhas_restauradas.push((filha_id, &f.eventos));
        }

        // 3. Re-insere e re-emite `sync_ops` para todos os `conversa_eventos` da raiz e das filhas
        inserir_e_sincronizar_eventos(raiz.id, &eventos)?;
        for (fid, evs_f) in filhas_restauradas {
            inserir_e_sincronizar_eventos(fid, evs_f)?;
        }

        sp.commit()?;
        Ok(())
    })();

    if let Err(e) = tx_res {
        let _ = std::fs::remove_dir_all(&temp);
        return Err(e);
    }

    super::avisar_sync_opt(workspace_dir.as_deref().or(Some(workspace)));

    // Só após commit: move arquivos/ e arquivos_filhas/ para conversas/<uuid>/ e apaga o zip
    let mut avisos = Vec::new();
    let pasta_arqs_raiz = temp.join("arquivos");
    if pasta_arqs_raiz.is_dir() {
        let destino_raiz = dir_conversas.join(&manifesto.conversa_uuid);
        if let Err(e) = mover_ou_mesclar_pasta(&pasta_arqs_raiz, &destino_raiz) {
            avisos.push(format!(
                "eventos restaurados, mas não movi arquivos para {}: {e}",
                destino_raiz.display()
            ));
        }
    }

    let pasta_arqs_filhas = temp.join("arquivos_filhas");
    if pasta_arqs_filhas.is_dir() {
        if let Ok(entradas) = std::fs::read_dir(&pasta_arqs_filhas) {
            for ent in entradas.flatten() {
                if !ent.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let nome_f = ent.file_name().to_string_lossy().into_owned();
                if nome_f.is_empty() || nome_f.contains('/') || nome_f.contains('\\') || nome_f.contains("..") {
                    continue;
                }
                let destino_f = dir_conversas.join(&nome_f);
                if let Err(e) = mover_ou_mesclar_pasta(&ent.path(), &destino_f) {
                    avisos.push(format!(
                        "não movi arquivos da subtarefa {nome_f}: {e}"
                    ));
                }
            }
        }
    }

    let _ = std::fs::remove_dir_all(&temp);

    if let Err(e) = std::fs::remove_file(&zip_abs) {
        avisos.push(format!(
            "a conversa voltou, mas o zip ficou em {} ({e})",
            zip_abs.display()
        ));
    }

    let aviso = (!avisos.is_empty()).then(|| avisos.join("; "));
    Ok(ResultadoRestaurarConversa {
        restaurada: true,
        conversa_id: raiz.id,
        conversa_uuid: manifesto.conversa_uuid,
        total_eventos,
        arquivos: arquivos_extraidos,
        filhas: filhas.len(),
        aviso,
    })
}

#[cfg(test)]
mod testes {
    use super::*;

    struct PastaTemp(PathBuf);
    impl PastaTemp {
        fn nova() -> Self {
            let p = std::env::temp_dir().join(format!(
                "atelier-aposentar-conv-{}-{}",
                std::process::id(),
                rand_u64()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for PastaTemp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn preparar_banco() -> (Connection, PastaTemp) {
        let conn = Connection::open_in_memory().unwrap();
        db::migrar(&conn).unwrap();
        crate::sync::log::garantir_colunas_aposentadoria(&conn);
        (conn, PastaTemp::nova())
    }

    fn popular_conversa_basica(conn: &Connection, ws: &Path) -> (i64, String) {
        let cid = banco::criar(conn, None, "claude", Some("/tmp/proj"), "Revisão de Arquitetura!", &json!({})).unwrap();
        let uuid = banco::uuid_da_conversa(conn, cid).unwrap();
        conn.execute(
            "UPDATE conversas SET sessao = 'sessao-ativa-123', sessao_agente = 'claude' WHERE id = ?1",
            [cid],
        )
        .unwrap();

        let pasta_anexos = ws.join("conversas").join(&uuid).join("anexos");
        std::fs::create_dir_all(&pasta_anexos).unwrap();
        let anexo_path = pasta_anexos.join("notas-reuniao.txt");
        std::fs::write(&anexo_path, "Anotação secreta: Projeto Fênix aprovado.\n").unwrap();

        let ev0 = json!({
            "tipo": "usuario",
            "texto": "Olá, vamos revisar a arquitetura do módulo de busca?",
            "hora": "2026-12-20T10:00:00Z",
            "anexos": [{
                "tipo": "arquivo",
                "nome": "notas-reuniao.txt",
                "caminho": anexo_path.to_string_lossy()
            }]
        });
        let ev1 = json!({
            "tipo": "ferramenta",
            "agente": "claude",
            "id": "tool-1",
            "titulo": "cargo test",
            "kind": "execute",
            "status": "completed",
            "entrada": { "cmd": "cargo test" },
            "saida": "A".repeat(4096),
            "diffs": [{ "caminho": "src/busca.rs" }],
            "hora": "2026-12-20T10:00:05Z"
        });
        let ev2 = json!({
            "tipo": "texto",
            "agente": "claude",
            "texto": "Tudo certo! A chave única **EstrelaPolar-76** foi confirmada na revisão.",
            "hora": "2026-12-20T10:00:10Z"
        });

        banco::gravar_evento(conn, cid, 0, &ev0).unwrap();
        banco::gravar_evento(conn, cid, 1, &ev1).unwrap();
        banco::gravar_evento(conn, cid, 2, &ev2).unwrap();

        (cid, uuid)
    }

    #[test]
    fn ciclo_completo_analisar_aposentar_buscar_e_restaurar() {
        let (conn, tmp) = preparar_banco();
        let ws = tmp.0.as_path();
        let (cid, uuid) = popular_conversa_basica(&conn, ws);

        // Adiciona arquivo > 5 MiB e pastas internas de sync que devem ser ignoradas
        let pasta_conv = ws.join("conversas").join(&uuid);
        std::fs::write(pasta_conv.join("grande.bin"), vec![7u8; (GRANDE + 32) as usize]).unwrap();
        std::fs::create_dir_all(pasta_conv.join(".atelier-versoes")).unwrap();
        std::fs::write(
            pasta_conv.join(".atelier-versoes/ignorar.bin"),
            vec![9u8; (GRANDE + 64) as usize],
        )
        .unwrap();

        // Guarda snapshot exato dos eventos antes de aposentar
        let (eventos_antes, _, _) = ler_eventos_brutos(&conn, cid).unwrap();
        assert_eq!(eventos_antes.len(), 3);

        // 1. Analisar
        let analise = analisar_conversa(&conn, ws, cid).unwrap();
        assert_eq!(analise.conversa_id, cid);
        assert_eq!(analise.conversa_uuid, uuid);
        assert_eq!(analise.total_eventos, 3);
        assert!(analise.bytes_banco > 4096);
        assert_eq!(analise.bytes_saidas_ferramentas, 4096);
        assert_eq!(analise.arquivos, 2); // notas-reuniao.txt + grande.bin (ignora .atelier-versoes)
        assert_eq!(analise.grandes.len(), 1);
        assert_eq!(analise.grandes[0].caminho, "grande.bin");
        assert_eq!(analise.filhas, 0);

        // 2. Aposentar
        let res = aposentar_conversa(&conn, ws, cid, OpcoesAposentarConversa::default()).unwrap();
        assert!(res.aposentada);
        assert!(res.zip.starts_with("aposentados/conversa-"), "zip: {}", res.zip);
        assert!(res.zip.ends_with(".zip"));
        assert_eq!(
            res.zip.matches('/').count(),
            1,
            "zip deve ficar estritamente no 1º nível de aposentados/: {}",
            res.zip
        );
        assert!(res.saidas_ferramentas_incluidas);
        assert_eq!(res.arquivos, 2);
        assert!(ws.join(&res.zip).is_file());
        assert!(!pasta_conv.exists(), "pasta local da conversa deve sair do disco");

        // Banco: eventos esvaziados, aposentada_em e aposentada_zip preenchidos, ZERO tombstones!
        assert_eq!(banco::contar_eventos(&conn, cid).unwrap(), 0);
        let tombstones: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_tombstones", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tombstones, 0, "aposentar NUNCA pode emitir tombstones em sync_tombstones");

        let (ap_em, ap_zip): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT aposentada_em, aposentada_zip FROM conversas WHERE id = ?1",
                [cid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(ap_em.is_some());
        assert_eq!(ap_zip.as_deref(), Some(res.zip.as_str()));

        // Verifica conversa.md legível dentro do zip com link relativo para arquivos/...
        {
            let mut z = zip::ZipArchive::new(File::open(ws.join(&res.zip)).unwrap()).unwrap();
            let mut md = String::new();
            z.by_name("conversa.md").unwrap().read_to_string(&mut md).unwrap();
            assert!(md.contains("# Revisão de Arquitetura!"));
            assert!(md.contains("EstrelaPolar-76"));
            assert!(md.contains("arquivos/anexos/notas-reuniao.txt"), "md sem link relativo:\n{md}");
            assert!(md.contains("cargo test"));
        }

        // 3. Buscar no zip aposentado (conversa.md + anexo de texto, ignorando eventos.json)
        let achou_md = crate::aposentar::buscar(ws, "EstrelaPolar-76", 20).unwrap();
        assert_eq!(achou_md["achados"], 1, "{achou_md}");
        assert_eq!(achou_md["itens"][0]["tipo"], "conversa");
        assert_eq!(achou_md["itens"][0]["arquivo"], "conversa.md");

        let achou_anexo = crate::aposentar::buscar(ws, "Projeto Fênix", 20).unwrap();
        assert_eq!(achou_anexo["achados"], 1, "{achou_anexo}");
        assert_eq!(achou_anexo["itens"][0]["tipo"], "conversa");
        assert_eq!(achou_anexo["itens"][0]["arquivo"], "arquivos/anexos/notas-reuniao.txt");

        // Conteúdo exclusivo de eventos.json/manifesto.json não deve poluir resultados
        let nao_polui = crate::aposentar::buscar(ws, "sha256_eventos", 20).unwrap();
        assert_eq!(nao_polui["achados"], 0, "manifesto.json não deve aparecer na busca: {nao_polui}");

        // 4. Restaurar
        let rest = restaurar_conversa(&conn, ws, cid).unwrap();
        assert!(rest.restaurada);
        assert_eq!(rest.total_eventos, 3);
        assert_eq!(rest.arquivos, 2);
        assert!(!ws.join(&res.zip).exists(), "zip deve ser removido após restauração");

        // Eventos restaurados preservam todo o conteúdo e avançam `revisao` + `hlc` para re-sincronizar em P2P
        let (eventos_depois, _, _) = ler_eventos_brutos(&conn, cid).unwrap();
        assert_eq!(eventos_depois.len(), eventos_antes.len());
        for (antes, depois) in eventos_antes.iter().zip(eventos_depois.iter()) {
            assert_eq!(depois.seq, antes.seq);
            assert_eq!(depois.evento_uuid, antes.evento_uuid);
            assert_eq!(depois.tipo, antes.tipo);
            assert_eq!(depois.dados, antes.dados);
            assert_eq!(depois.hora, antes.hora);
            assert_eq!(depois.mandatario_geracao, antes.mandatario_geracao);
            assert_eq!(depois.autor_json, antes.autor_json);
            assert_eq!(depois.revisao, antes.revisao + 1);
            assert!(depois.hlc > antes.hlc, "hlc deveria avançar na restauração: {} <= {}", depois.hlc, antes.hlc);
        }

        // sessao e sessao_agente limpos; aposentada_em e aposentada_zip zerados
        let (sessao, sessao_ag, ap_em2, ap_zip2): (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT sessao, sessao_agente, aposentada_em, aposentada_zip FROM conversas WHERE id = ?1",
                [cid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert!(sessao.is_none());
        assert!(sessao_ag.is_none());
        assert!(ap_em2.is_none());
        assert!(ap_zip2.is_none());

        // Anexos restaurados 100% idênticos
        assert_eq!(
            std::fs::read_to_string(pasta_conv.join("anexos/notas-reuniao.txt")).unwrap(),
            "Anotação secreta: Projeto Fênix aprovado.\n"
        );
        assert_eq!(
            std::fs::metadata(pasta_conv.join("grande.bin")).unwrap().len(),
            GRANDE + 32
        );

        // Idempotência: chamar restaurar novamente não falha e retorna restaurada=false
        let rest2 = restaurar_conversa(&conn, ws, cid).unwrap();
        assert!(!rest2.restaurada);
    }

    #[test]
    fn falha_na_validacao_corrompida_nao_perde_nada() {
        let (conn, tmp) = preparar_banco();
        let ws = tmp.0.as_path();
        let (cid, uuid) = popular_conversa_basica(&conn, ws);
        let pasta_conv = ws.join("conversas").join(&uuid);

        let corromper = |parcial: &Path| -> std::io::Result<()> {
            // Sobrescreve o .zip.parcial com bytes corrompidos antes da etapa 3 (validação)
            std::fs::write(parcial, b"isto nao e um zip valido")
        };

        let err = aposentar_conversa_interno(
            &conn,
            ws,
            cid,
            OpcoesAposentarConversa::default(),
            false,
            Some(&corromper),
        )
        .unwrap_err();
        assert!(err.to_string().contains("zip inválido"), "erro inesperado: {err}");

        // Zero perda: eventos intactos, pasta intacta, sem .zip nem .zip.parcial sobrando!
        assert_eq!(banco::contar_eventos(&conn, cid).unwrap(), 3);
        assert!(pasta_conv.join("anexos/notas-reuniao.txt").is_file());
        let (ap_em, ap_zip): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT aposentada_em, aposentada_zip FROM conversas WHERE id = ?1",
                [cid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(ap_em.is_none());
        assert!(ap_zip.is_none());

        let sobras: Vec<_> = std::fs::read_dir(ws.join(PASTA_APOSENTADOS))
            .unwrap()
            .flatten()
            .collect();
        assert!(sobras.is_empty(), "não deve sobrar parcial nem zip em aposentados/: {sobras:?}");
    }

    #[test]
    fn descartar_saidas_ferramentas_true_vs_false() {
        let (conn, tmp) = preparar_banco();
        let ws = tmp.0.as_path();
        let (cid, _) = popular_conversa_basica(&conn, ws);

        // Aposenta descartando saídas de ferramentas
        let res = aposentar_conversa(
            &conn,
            ws,
            cid,
            OpcoesAposentarConversa {
                descartar_saidas_ferramentas: true,
                lixeira_arquivos: vec![],
            },
        )
        .unwrap();
        assert!(!res.saidas_ferramentas_incluidas);

        // Confere manifesto e eventos no zip
        {
            let mut z = zip::ZipArchive::new(File::open(ws.join(&res.zip)).unwrap()).unwrap();
            let mut mbuf = Vec::new();
            z.by_name("manifesto.json").unwrap().read_to_end(&mut mbuf).unwrap();
            let man: ManifestoConversaAposentada = serde_json::from_slice(&mbuf).unwrap();
            assert!(!man.saidas_ferramentas_incluidas);

            let mut ebuf = Vec::new();
            z.by_name("eventos.json").unwrap().read_to_end(&mut ebuf).unwrap();
            let evs: Vec<EventoExportado> = serde_json::from_slice(&ebuf).unwrap();
            let tool = evs.iter().find(|e| e.tipo == "ferramenta").unwrap();
            assert_eq!(tool.dados["saida"], json!(TEXTO_SAIDA_DESCARTADA));
            // Metadados da ferramenta são preservados intactos!
            assert_eq!(tool.dados["titulo"], json!("cargo test"));
            assert_eq!(tool.dados["status"], json!("completed"));
            assert_eq!(tool.dados["entrada"]["cmd"], json!("cargo test"));
            assert_eq!(tool.dados["diffs"][0]["caminho"], json!("src/busca.rs"));
        }

        // Restaura e re-aposenta com descartar=false: saída preservada como estava após restauração
        restaurar_conversa(&conn, ws, cid).unwrap();
        let evs = banco::eventos(&conn, cid).unwrap();
        assert_eq!(evs[1]["saida"], json!(TEXTO_SAIDA_DESCARTADA));
        assert_eq!(evs[1]["titulo"], json!("cargo test"));

        // Em outra conversa, descartar=false mantém a saída completa intacta
        let (cid2, _) = popular_conversa_basica(&conn, ws);
        let res2 = aposentar_conversa(&conn, ws, cid2, OpcoesAposentarConversa::default()).unwrap();
        assert!(res2.saidas_ferramentas_incluidas);
        restaurar_conversa(&conn, ws, cid2).unwrap();
        let evs2 = banco::eventos(&conn, cid2).unwrap();
        assert_eq!(evs2[1]["saida"], json!("A".repeat(4096)));
    }

    #[test]
    fn bloqueia_turno_ativo_em_uso_ou_subtarefa() {
        let (conn, tmp) = preparar_banco();
        let ws = tmp.0.as_path();
        let (pai, _) = popular_conversa_basica(&conn, ws);

        // Cria subtarefa (pai_id = Some(pai))
        let filha = banco::criar(&conn, None, "codex", None, "Subtarefa 1", &json!({})).unwrap();
        conn.execute("UPDATE conversas SET pai_id = ?1 WHERE id = ?2", params![pai, filha])
            .unwrap();
        banco::gravar_evento(&conn, filha, 0, &json!({ "tipo": "texto", "texto": "feito", "hora": "h1" })).unwrap();

        // 1. Subtarefa não pode ser analisada nem aposentada separadamente
        let err_sub = analisar_conversa(&conn, ws, filha).unwrap_err();
        assert!(err_sub.to_string().contains("subtarefa"), "{err_sub}");
        let err_sub2 = aposentar_conversa(&conn, ws, filha, OpcoesAposentarConversa::default()).unwrap_err();
        assert!(err_sub2.to_string().contains("subtarefa"), "{err_sub2}");

        // 2. Conversa com mandatario_turno_ativo == "executando" é bloqueada
        conn.execute(
            "UPDATE conversas SET mandatario_turno_ativo = 'executando' WHERE id = ?1",
            [pai],
        )
        .unwrap();
        let err_exec = analisar_conversa(&conn, ws, pai).unwrap_err();
        assert!(err_exec.to_string().contains("turno em execução"), "{err_exec}");
        let err_exec2 = aposentar_conversa(&conn, ws, pai, OpcoesAposentarConversa::default()).unwrap_err();
        assert!(err_exec2.to_string().contains("turno em execução"), "{err_exec2}");

        // Limpa turno do pai, mas coloca na filha: também bloqueia!
        conn.execute("UPDATE conversas SET mandatario_turno_ativo = 'ocioso' WHERE id = ?1", [pai]).unwrap();
        conn.execute("UPDATE conversas SET mandatario_turno_ativo = 'executando' WHERE id = ?1", [filha]).unwrap();
        assert!(analisar_conversa(&conn, ws, pai).is_err());

        // Limpa turno da filha, mas em_uso_em_vivas == true: também bloqueia!
        conn.execute("UPDATE conversas SET mandatario_turno_ativo = 'ocioso' WHERE id = ?1", [filha]).unwrap();
        let err_viva = analisar_conversa_com_estado(&conn, ws, pai, true).unwrap_err();
        assert!(err_viva.to_string().contains("em uso"), "{err_viva}");

        // Quando ociosa e livre, a análise conta a filha e a aposentadoria inclui a filha no mesmo zip!
        let an = analisar_conversa(&conn, ws, pai).unwrap();
        assert_eq!(an.filhas, 1);
        assert_eq!(an.total_eventos, 4); // 3 do pai + 1 da filha

        let ap = aposentar_conversa(&conn, ws, pai, OpcoesAposentarConversa::default()).unwrap();
        assert_eq!(ap.filhas, 1);
        assert_eq!(banco::contar_eventos(&conn, pai).unwrap(), 0);
        assert_eq!(banco::contar_eventos(&conn, filha).unwrap(), 0);

        // Já aposentada: recusa re-aposentar
        let err_dup = aposentar_conversa(&conn, ws, pai, OpcoesAposentarConversa::default()).unwrap_err();
        assert!(err_dup.to_string().contains("já está aposentada"), "{err_dup}");

        // Restaurar o pai restaura a filha e seus eventos também!
        let rest = restaurar_conversa(&conn, ws, pai).unwrap();
        assert!(rest.restaurada);
        assert_eq!(rest.filhas, 1);
        assert_eq!(banco::contar_eventos(&conn, pai).unwrap(), 3);
        assert_eq!(banco::contar_eventos(&conn, filha).unwrap(), 1);
    }

    #[test]
    fn resolve_colisao_de_nome_do_zip_e_rejeita_path_traversal() {
        let (conn, tmp) = preparar_banco();
        let ws = tmp.0.as_path();
        let (cid, uuid) = popular_conversa_basica(&conn, ws);

        // Cria previamente o primeiro nome candidato para forçar colisão
        let (primeiro_abs, _) = escolher_caminho_zip(ws, &uuid, "Revisão de Arquitetura!");
        std::fs::create_dir_all(primeiro_abs.parent().unwrap()).unwrap();
        std::fs::write(&primeiro_abs, b"ja existe").unwrap();

        let res = aposentar_conversa(&conn, ws, cid, OpcoesAposentarConversa::default()).unwrap();
        assert!(res.zip.ends_with("-2.zip"), "deveria resolver colisão com -2.zip: {}", res.zip);
        assert!(ws.join(&res.zip).is_file());

        // Path traversal em aposentada_zip é recusado na restauração
        assert!(validar_caminho_zip_aposentado(ws, "aposentados/../secreto.zip").is_err());
        assert!(validar_caminho_zip_aposentado(ws, "aposentados/sub/conv.zip").is_err());
        assert!(validar_caminho_zip_aposentado(ws, "../fora.zip").is_err());
    }

    #[test]
    fn p2p_aposentar_e_restaurar_em_a_recupera_eventos_em_b() {
        let dir_a = PastaTemp::nova();
        let dir_b = PastaTemp::nova();
        let dev_a = crate::sync::DeviceLocal::para_teste("dev-p2p-apos-a", "linux");
        let dev_b = crate::sync::DeviceLocal::para_teste("dev-p2p-apos-b", "windows");
        let conn_a = db::abrir_com_device(&dir_a.0.join("atelier.db"), &dev_a).unwrap();
        let conn_b = db::abrir_com_device(&dir_b.0.join("atelier.db"), &dev_b).unwrap();

        let bid = "77777777-8888-4999-8aaa-bbbbbbbbbbbb";
        for c in [&conn_a, &conn_b] {
            c.execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1) \
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [bid],
            )
            .unwrap();
        }

        // Helper para ler sync_ops locais de A a partir de um seq e aplicar em B
        let replicar_a_para_b = |desde_seq: i64| -> i64 {
            let ops = sync_log::ler_ops_desde(&conn_a, desde_seq, 500).unwrap();
            let mut ultimo = desde_seq;
            let agora = chrono::Utc::now().timestamp_millis().max(0) as u64;
            for op in ops {
                if op.origem != "local" {
                    ultimo = op.seq;
                    continue;
                }
                let r = crate::sync::aplicador::aplicar_op_remota(
                    &conn_b,
                    &op,
                    &dev_b,
                    agora,
                    Some(dir_b.0.as_path()),
                )
                .unwrap();
                assert!(
                    matches!(r, crate::sync::aplicador::ResultadoAplicacao::Aplicada { .. }),
                    "op {} ({} {}) não foi aplicada em B: {:?}",
                    op.op_id,
                    op.tabela,
                    op.entidade_uuid,
                    r
                );
                ultimo = op.seq;
            }
            ultimo
        };

        // 1. Cria conversa raiz + filha + eventos em A e sincroniza para B
        let cid_a = banco::criar(&conn_a, None, "claude", None, "Conversa P2P", &json!({})).unwrap();
        let cuuid = banco::uuid_da_conversa(&conn_a, cid_a).unwrap();
        banco::gravar_evento(
            &conn_a,
            cid_a,
            0,
            &json!({ "tipo": "usuario", "texto": "primeira msg", "hora": "2026-12-25T10:00:00Z" }),
        )
        .unwrap();
        banco::gravar_evento(
            &conn_a,
            cid_a,
            1,
            &json!({ "tipo": "texto", "agente": "claude", "texto": "primeira resposta", "hora": "2026-12-25T10:00:05Z" }),
        )
        .unwrap();

        let filha_a = banco::criar(&conn_a, None, "codex", None, "Filha P2P", &json!({})).unwrap();
        let filha_uuid = banco::uuid_da_conversa(&conn_a, filha_a).unwrap();
        conn_a
            .execute("UPDATE conversas SET pai_id = ?1 WHERE id = ?2", params![cid_a, filha_a])
            .unwrap();
        sync_log::registrar_upsert(
            &conn_a,
            "conversas",
            ChaveLocal::Id(filha_a),
            None,
            None,
            &dev_a,
            &Autor::humano_local(&dev_a),
            Some(dir_a.0.as_path()),
        )
        .unwrap();
        banco::gravar_evento(
            &conn_a,
            filha_a,
            0,
            &json!({ "tipo": "texto", "agente": "codex", "texto": "resultado da filha", "hora": "2026-12-25T10:01:00Z" }),
        )
        .unwrap();

        let mut cursor = replicar_a_para_b(0);
        let cid_b = banco::conversa_id_por_uuid(&conn_b, &cuuid).unwrap().unwrap();
        let filha_b = banco::conversa_id_por_uuid(&conn_b, &filha_uuid).unwrap().unwrap();
        assert_eq!(banco::contar_eventos(&conn_b, cid_b).unwrap(), 2);
        assert_eq!(banco::contar_eventos(&conn_b, filha_b).unwrap(), 1);

        // 2. Peer A aposenta -> replica para Peer B -> eventos somem em B e aposentada_em é preenchido
        let ap = aposentar_conversa(&conn_a, dir_a.0.as_path(), cid_a, OpcoesAposentarConversa::default()).unwrap();
        assert!(ap.aposentada);
        cursor = replicar_a_para_b(cursor);

        let linha_b_apos = banco::ler(&conn_b, cid_b).unwrap();
        assert!(linha_b_apos.aposentada_em.is_some());
        assert_eq!(banco::contar_eventos(&conn_b, cid_b).unwrap(), 0);
        assert_eq!(banco::contar_eventos(&conn_b, filha_b).unwrap(), 0);

        // 3. Peer A restaura (apagando o .zip em seguida) -> replica novas sync_ops para Peer B
        let rest = restaurar_conversa(&conn_a, dir_a.0.as_path(), cid_a).unwrap();
        assert!(rest.restaurada);
        assert!(!dir_a.0.join(&ap.zip).exists(), "zip foi removido após restauração em A");

        let _ = replicar_a_para_b(cursor);

        // Peer B deve recuperar aposentada_em = None E TODOS os eventos (raiz e filha) intactos!
        let linha_b_rest = banco::ler(&conn_b, cid_b).unwrap();
        assert!(linha_b_rest.aposentada_em.is_none());
        assert!(linha_b_rest.aposentada_zip.is_none());
        let evs_b = banco::eventos(&conn_b, cid_b).unwrap();
        assert_eq!(evs_b.len(), 2);
        assert_eq!(evs_b[0]["texto"], json!("primeira msg"));
        assert_eq!(evs_b[1]["texto"], json!("primeira resposta"));
        let evs_filha_b = banco::eventos(&conn_b, filha_b).unwrap();
        assert_eq!(evs_filha_b.len(), 1);
        assert_eq!(evs_filha_b[0]["texto"], json!("resultado da filha"));
    }

    #[test]
    fn bloqueia_mandatario_remoto_e_anexos_nao_hidratados_e_renderiza_assunto_markdown() {
        let (conn, tmp) = preparar_banco();
        let ws = tmp.0.as_path();
        let (cid, uuid) = popular_conversa_basica(&conn, ws);

        // 1. Mandatário de outro computador bloqueia análise e aposentadoria
        conn.execute(
            "UPDATE conversas SET mandatario_device_id = 'outro-pc-remoto' WHERE id = ?1",
            [cid],
        )
        .unwrap();
        let err_mand = analisar_conversa(&conn, ws, cid).unwrap_err();
        assert!(err_mand.to_string().contains("outro computador"), "{err_mand}");
        let err_mand2 = aposentar_conversa(&conn, ws, cid, OpcoesAposentarConversa::default()).unwrap_err();
        assert!(err_mand2.to_string().contains("outro computador"), "{err_mand2}");

        // Limpando mandatário (local) volta a permitir
        conn.execute("UPDATE conversas SET mandatario_device_id = '' WHERE id = ?1", [cid]).unwrap();
        assert!(analisar_conversa(&conn, ws, cid).is_ok());

        // 2. Anexo pendente em sync_arquivos (remoto/não existente em disco) bloqueia aposentadoria
        let rel_remoto = format!("conversas/{uuid}/anexos/pendente.pdf");
        conn.execute(
            "INSERT INTO sync_arquivos \
             (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, hlc, device_id, modificado_em, estado_local, staging_baixados) \
             VALUES ('arq-remoto-1', ?1, 1024, 'sha', '[]', 0, 'hlc1', 'dev-remoto', '2026-12-25T10:00:00Z', 'remoto', 0)",
            [&rel_remoto],
        )
        .unwrap();
        let err_anexo = analisar_conversa(&conn, ws, cid).unwrap_err();
        assert!(err_anexo.to_string().contains("não sincronizados"), "{err_anexo}");

        // Quando hidratado no disco e marcado como 'local', passa
        std::fs::write(ws.join(&rel_remoto), b"pdf baixado").unwrap();
        conn.execute(
            "UPDATE sync_arquivos SET estado_local = 'local' WHERE arquivo_uuid = 'arq-remoto-1'",
            [],
        )
        .unwrap();
        assert!(analisar_conversa(&conn, ws, cid).is_ok());

        // 3. renderizar_markdown renderiza evento "assunto" ativo e ignora desfeito
        let md = renderizar_markdown(
            "Teste Assuntos",
            "claude",
            "2026-12-25T10:00:00Z",
            &[
                json!({ "tipo": "usuario", "texto": "msg 1" }),
                json!({ "tipo": "assunto", "nome": "Frente B", "desfeito": false }),
                json!({ "tipo": "usuario", "texto": "msg 2" }),
                json!({ "tipo": "assunto", "nome": "Desfeito", "desfeito": true }),
            ],
        );
        assert!(md.contains("\n---\n\n## Assunto: Frente B\n\n"), "{md}");
        assert!(!md.contains("Assunto: Desfeito"), "{md}");
    }
}
