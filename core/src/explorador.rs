//! Explorador de arquivos do atelier: lista pastas e serve arquivos para a pré-visualização na tela.
//! Só alcança o que está **dentro da bancada aberta** (caminho canônico, sem `..` nem atalho para fora). A exceção é
//! `imagem`: exibir na conversa uma imagem de qualquer pasta.

use crate::api::Banco;
use crate::db::Erro;
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Garante que `caminho` está dentro de `raiz` (os dois canônicos). Devolve o caminho canônico. As exceções são o
/// arquivo de pedidos ao atelier (`~/atelier/pedidos-ao-atelier.md`) e o `config.toml` (`~/atelier/config.toml`),
/// abertos para leitura e edição dentro do próprio app.
pub fn dentro(raiz: &Path, caminho: &Path) -> Result<PathBuf, Erro> {
    let r = raiz.canonicalize().map_err(|e| Erro::Invalido(format!("workspace inacessível: {e}")))?;
    let c = caminho.canonicalize().map_err(|_| Erro::NaoEncontrado(format!("{}", caminho.display())))?;
    let pedidos = crate::workspace::pasta_atelier().join("pedidos-ao-atelier.md").canonicalize().ok();
    let config = crate::workspace::arquivo_config().canonicalize().ok();
    if !c.starts_with(&r) && pedidos.as_ref() != Some(&c) && config.as_ref() != Some(&c) {
        return Err(Erro::Invalido("fora do workspace: o explorador só mostra arquivos do workspace aberto".into()));
    }
    Ok(sem_prefixo(c))
}

/// Garante que `caminho` (existente ou virtual no manifesto) permanece dentro de `raiz`:
/// canonicaliza `raiz` e o maior ancestral existente em disco, validando que não existem
/// segmentos `..`, bytes `\0` nem symlinks no trecho existente (rejeitando escapar de `raiz`).
pub fn dentro_virtual(raiz: &Path, caminho: &Path) -> Result<PathBuf, Erro> {
    let raiz_canon = raiz
        .canonicalize()
        .map_err(|e| Erro::Invalido(format!("workspace inacessível: {e}")))?;
    let raiz_limpo = sem_prefixo(raiz_canon.clone());

    if caminho.to_string_lossy().as_bytes().contains(&0) {
        return Err(Erro::Invalido("caminho contém byte nulo".into()));
    }
    if caminho
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(Erro::Invalido(
            "fora da bancada: '..' não é permitido no caminho".into(),
        ));
    }

    let alvo = if caminho.is_absolute() {
        caminho.to_path_buf()
    } else {
        raiz_limpo.join(caminho)
    };

    // Encontra o maior ancestral existente em disco e coleta os segmentos virtuais restantes.
    let mut atual = alvo.clone();
    let mut resto: Vec<OsString> = Vec::new();
    while std::fs::symlink_metadata(&atual).is_err() {
        let Some(nome) = atual.file_name() else {
            return Err(Erro::Invalido(
                "fora do workspace: o explorador só mostra arquivos do workspace aberto".into(),
            ));
        };
        let Some(pai) = atual.parent() else {
            return Err(Erro::Invalido(
                "fora do workspace: o explorador só mostra arquivos do workspace aberto".into(),
            ));
        };
        let nome_s = nome.to_string_lossy();
        if nome_s.as_bytes().contains(&0) || nome_s == ".." {
            return Err(Erro::Invalido("segmento de caminho inválido".into()));
        }
        if nome_s != "." {
            resto.push(nome.to_os_string());
        }
        atual = pai.to_path_buf();
    }
    resto.reverse();

    // O ancestral existente não pode ser symlink nem conter symlinks intermediários dentro da bancada.
    let meta = std::fs::symlink_metadata(&atual)
        .map_err(|e| Erro::Invalido(format!("caminho inacessível: {e}")))?;
    if meta.file_type().is_symlink() {
        return Err(Erro::Invalido("symlink não permitido no explorador".into()));
    }
    if let Ok(rel_exist) = atual
        .strip_prefix(raiz)
        .or_else(|_| atual.strip_prefix(&raiz_limpo))
        .or_else(|_| atual.strip_prefix(&raiz_canon))
    {
        let mut cursor = raiz_canon.clone();
        for comp in rel_exist.components() {
            if let Component::Normal(seg) = comp {
                cursor.push(seg);
                let m = std::fs::symlink_metadata(&cursor)
                    .map_err(|e| Erro::Invalido(format!("caminho inacessível: {e}")))?;
                if m.file_type().is_symlink() {
                    return Err(Erro::Invalido("symlink não permitido no explorador".into()));
                }
            }
        }
    }

    let atual_canon = atual
        .canonicalize()
        .map_err(|e| Erro::Invalido(format!("caminho inacessível: {e}")))?;
    let atual_limpo = sem_prefixo(atual_canon);
    if !atual_limpo.starts_with(&raiz_limpo) {
        return Err(Erro::Invalido(
            "fora do workspace: o explorador só mostra arquivos do workspace aberto".into(),
        ));
    }

    let mut final_path = atual_limpo;
    for seg in resto {
        final_path.push(seg);
    }
    if !final_path.starts_with(&raiz_limpo) {
        return Err(Erro::Invalido(
            "fora do workspace: o explorador só mostra arquivos do workspace aberto".into(),
        ));
    }
    Ok(final_path)
}

/// No Windows, `canonicalize` devolve `\\?\C:\...`; a tela compara com o caminho comum (a trilha do explorador, a
/// pasta do documento), então o prefixo sai (menos em caminho de rede, `\\?\UNC\`).
fn sem_prefixo(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(resto) if !resto.starts_with(r"UNC\") => PathBuf::from(resto),
        _ => p,
    }
}

pub fn raiz(b: &Banco) -> Result<PathBuf, Erro> {
    b.workspace_ativo().map(|x| PathBuf::from(x.caminho)).ok_or(Erro::Invalido("nenhum workspace aberto".into()))
}

fn caminho_de(q: &HashMap<String, String>) -> Result<PathBuf, Erro> {
    q.get("caminho").filter(|c| !c.trim().is_empty()).map(PathBuf::from).ok_or(Erro::Invalido("informe o caminho".into()))
}

/// Tipo de pré-visualização pela extensão.
pub fn espécie(nome: &str) -> &'static str {
    let ext = nome.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "pdf" => "pdf",
        "md" | "markdown" => "markdown",
        "mmd" | "mermaid" => "diagrama",
        "html" | "htm" => "html",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" => "imagem",
        "mp4" | "webm" | "mov" | "m4v" => "video",
        "mp3" | "wav" | "ogg" | "m4a" | "flac" => "audio",
        "xlsx" | "xlsm" | "xls" | "ods" => "planilha",
        "docx" | "doc" | "odt" | "rtf" => "documento",
        "txt" | "log" | "csv" | "tsv" | "json" | "jsonl" | "ndjson" | "canvas" | "har" | "yaml" | "yml" | "toml" | "xml" | "ini" | "cfg" | "conf" | "env"
        | "sql" | "py" | "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "css" | "scss" | "sh" | "bash" | "ps1" | "psm1"
        | "bat" | "cmd" | "go" | "java" | "kt" | "cs" | "c" | "h" | "cpp" | "hpp" | "rb" | "php" | "lua" | "r" | "tf" | "hcl"
        | "dockerfile" | "gitignore" | "properties" | "gradle" | "vue" | "svelte" => "texto",
        _ => "outro",
    }
}

fn eh_oculto_no_explorador(nome: &str) -> bool {
    if nome.ends_with(crate::comentarios::SUFIXO) {
        return true;
    }
    let low = nome.to_ascii_lowercase();
    low == crate::sync::arquivos::PASTA_VERSOES_CONFLITO
        || low == crate::sync::arquivos::PASTA_STAGING_LOCAL
        || low.ends_with(".tmp")
        || low.ends_with(".part")
        || low.ends_with(".parcial")
}

fn calcular_progresso_pct(arq: &crate::sync::arquivos::SyncArquivo) -> u8 {
    if arq.chunks.is_empty() {
        return if arq.tamanho_bytes == 0 { 100 } else { 0 };
    }
    let pct = (arq.staging_baixados as u64).saturating_mul(100) / (arq.chunks.len() as u64);
    pct.min(100) as u8
}

fn calcular_progresso_pct_resumo(arq: &crate::sync::arquivos::ResumoArquivoExplorador) -> u8 {
    let total = arq.total_chunks_efetivo();
    if total == 0 {
        return if arq.tamanho_bytes == 0 { 100 } else { 0 };
    }
    let pct = (arq.staging_baixados as u64).saturating_mul(100) / (total as u64);
    pct.min(100) as u8
}

/// Lista o conteúdo de uma pasta da bancada (por caminho absoluto dentro de `raiz` ou subcaminho
/// relativo), filtrando arquivos temporários/internos e mesclando entradas virtuais do manifesto
/// `sync_arquivos` quando `conn` é `Some`.
pub fn explorar_com_manifesto(
    raiz: &Path,
    sub: &str,
    conn: Option<&rusqlite::Connection>,
) -> Result<Value, Erro> {
    let raiz_canon = sem_prefixo(
        raiz.canonicalize()
            .map_err(|e| Erro::Invalido(format!("workspace inacessível: {e}")))?,
    );
    let sub_trim = sub.trim();
    let alvo = if sub_trim.is_empty() {
        raiz_canon.clone()
    } else if Path::new(sub_trim).is_absolute() {
        PathBuf::from(sub_trim)
    } else {
        raiz_canon.join(sub_trim.replace('/', std::path::MAIN_SEPARATOR_STR))
    };

    let dir = dentro_virtual(raiz, &alvo)?;
    let existe_disco = dir.exists();
    if existe_disco && !dir.is_dir() {
        return Err(Erro::Invalido("não é uma pasta".into()));
    }

    let prefixo_rel = dir
        .strip_prefix(&raiz_canon)
        .map(|rel| {
            rel.components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();

    let mut lista: Vec<Value> = Vec::new();
    let mut pastas_vistas: HashSet<String> = HashSet::new();
    let mut arquivos_disco: HashMap<String, usize> = HashMap::new();

    if existe_disco {
        for e in std::fs::read_dir(&dir)
            .map_err(|e| Erro::Invalido(e.to_string()))?
            .filter_map(|e| e.ok())
        {
            let nome = e.file_name().to_string_lossy().into_owned();
            if eh_oculto_no_explorador(&nome) {
                continue;
            }
            let meta = e.metadata().ok();
            let pasta = meta.as_ref().is_some_and(|m| m.is_dir());
            if pasta {
                pastas_vistas.insert(nome.clone());
            } else {
                arquivos_disco.insert(nome.clone(), lista.len());
            }
            lista.push(json!({
                "nome": nome,
                "caminho": e.path(),
                "pasta": pasta,
                "tamanho": meta.as_ref().map(|m| m.len()).unwrap_or(0),
                "modificado": meta.and_then(|m| m.modified().ok()).map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%dT%H:%M:%S%:z").to_string()),
                "especie": if pasta { "pasta" } else { espécie(&nome) },
                "remoto": false,
                "baixando": false,
            }));
        }
    }

    if let Some(c) = conn {
        let ativos = crate::sync::arquivos::listar_ativos_resumo_sob_prefixo(c, &prefixo_rel)?;
        if !existe_disco && ativos.is_empty() {
            return Err(Erro::NaoEncontrado(format!("{}", alvo.display())));
        }
        let pref_barra = if prefixo_rel.is_empty() {
            String::new()
        } else {
            format!("{prefixo_rel}/")
        };

        for arq in &ativos {
            // M1: usa o caminho efetivo em disco (`caminho_local_efetivo` quando houve renomeação
            // por colisão de caixa) para casar com a entrada do disco sem duplicar item virtual.
            let cam_efetivo = arq.caminho_disco_rel();
            let resto = if pref_barra.is_empty() {
                cam_efetivo
            } else {
                match cam_efetivo.strip_prefix(&pref_barra) {
                    Some(r) => r,
                    None => continue,
                }
            };
            if resto.is_empty() {
                continue;
            }
            if let Some((subpasta, _)) = resto.split_once('/') {
                if !eh_oculto_no_explorador(subpasta) && !pastas_vistas.contains(subpasta) {
                    pastas_vistas.insert(subpasta.to_string());
                    lista.push(json!({
                        "nome": subpasta,
                        "caminho": dir.join(subpasta),
                        "pasta": true,
                        "tamanho": 0,
                        "modificado": Value::Null,
                        "especie": "pasta",
                        "remoto": true,
                        "baixando": false,
                    }));
                }
            } else {
                let nome = resto;
                if eh_oculto_no_explorador(nome) {
                    continue;
                }
                let baixando = arq.estado_local == "baixando";
                let progresso_pct = baixando.then(|| calcular_progresso_pct_resumo(arq));
                if let Some(&idx) = arquivos_disco.get(nome) {
                    lista[idx]["arquivo_uuid"] = json!(arq.arquivo_uuid);
                    lista[idx]["baixando"] = json!(baixando);
                    lista[idx]["remoto"] = json!(arq.estado_local == "remoto");
                    if let Some(pct) = progresso_pct {
                        lista[idx]["progresso_pct"] = json!(pct);
                    }
                } else {
                    lista.push(json!({
                        "nome": nome,
                        "caminho": dir.join(nome),
                        "pasta": false,
                        "tamanho": arq.tamanho_bytes,
                        "modificado": arq.modificado_em,
                        "especie": espécie(nome),
                        "remoto": true,
                        "baixando": baixando,
                        "progresso_pct": progresso_pct,
                        "arquivo_uuid": arq.arquivo_uuid,
                    }));
                }
            }
        }
    } else if !existe_disco {
        return Err(Erro::NaoEncontrado(format!("{}", alvo.display())));
    }

    lista.sort_by(|a, b| {
        b["pasta"].as_bool().cmp(&a["pasta"].as_bool()).then_with(|| {
            a["nome"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b["nome"].as_str().unwrap_or("").to_lowercase())
        })
    });
    let pai = dir
        .parent()
        .filter(|p| p.starts_with(&raiz_canon))
        .map(Path::to_path_buf);
    Ok(json!({ "caminho": dir, "pai": pai, "raiz_bancada": raiz, "entradas": lista }))
}

/// Wrapper de retrocompatibilidade sem manifesto (`explorar_com_manifesto(raiz, sub, None)`).
pub fn explorar(raiz: &Path, sub: &str) -> Result<Value, Erro> {
    explorar_com_manifesto(raiz, sub, None)
}

/// Tamanho máximo (5 MiB) para espera síncrona de hidratação P0 em rotas HTTP/MCP.
/// Acima deste limite, responde imediatamente `202 Accepted` sem segurar o socket nem `miniatura::VAGAS`.
pub const LIMITE_ESPERA_LAZY_BYTES: u64 = 5 * 1024 * 1024;

/// Tempo máximo (5 segundos) de espera síncrona para hidratação P0 de arquivos `<= 5 MiB`.
pub const TIMEOUT_ESPERA_LAZY_SEGS: u64 = 5;

/// Resultado da verificação/hidratação on-demand de um arquivo da bancada (§7.2).
pub enum ResultadoLazy {
    /// Arquivo existe em disco (já local ou hidratado dentro da janela de espera).
    Local(PathBuf),
    /// Arquivo existe no manifesto `sync_arquivos`, mas ainda está remoto/baixando (`202 Accepted`).
    Aceito202(Value),
}

/// Constrói uma resposta HTTP `202 Accepted` com payload JSON padronizado de Lazy Load.
pub fn resposta_202(payload: Value) -> Response {
    (StatusCode::ACCEPTED, Json(payload)).into_response()
}

fn montar_payload_202(
    status: &str,
    workspace_id: &str,
    arq: &crate::sync::arquivos::SyncArquivo,
    bytes_baixados: u64,
    progresso_pct: u8,
    par_online: bool,
) -> Value {
    json!({
        "status": status,
        "bancada_id": workspace_id,
        "arquivo_uuid": arq.arquivo_uuid,
        "caminho_relativo": arq.caminho_relativo,
        "tamanho_bytes": arq.tamanho_bytes,
        "bytes_baixados": bytes_baixados,
        "progresso_pct": progresso_pct,
        "par_online": par_online,
    })
}

fn bytes_baixados_do_manifesto(arq: &crate::sync::arquivos::SyncArquivo) -> u64 {
    arq.chunks
        .iter()
        .take(arq.staging_baixados as usize)
        .map(|c| c.tamanho as u64)
        .sum::<u64>()
        .min(arq.tamanho_bytes)
}

fn resolver_caminho_disco_pos_hidratacao(
    b: &Banco,
    raiz: &Path,
    caminho_rel: &str,
    arquivo_uuid: &str,
) -> Option<PathBuf> {
    // M1: consulta primeiro `caminho_local_efetivo` salvo no banco para este `arquivo_uuid`.
    let efetivo_db = b
        .consultar_workspace(raiz, |c| {
            Ok(crate::sync::arquivos::buscar_por_uuid(c, arquivo_uuid)?
                .and_then(|a| a.caminho_local_efetivo))
        })
        .ok()
        .flatten();
    if let Some(ref ef) = efetivo_db {
        let p_ef = raiz.join(ef.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Ok(p) = dentro(raiz, &p_ef)
            && p.is_file()
        {
            return Some(p);
        }
    }
    let direto = raiz.join(caminho_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if let Ok(p) = dentro(raiz, &direto)
        && p.is_file()
    {
        return Some(p);
    }
    let efetivo_rel = b
        .consultar_workspace(raiz, |c| {
            let res = crate::sync::arquivos::resolver_caminho_colisao_caixa_no_banco(
                c,
                arquivo_uuid,
                caminho_rel,
                crate::sync::arquivos::fs_case_insensitive_padrao(),
            )?;
            Ok((res != caminho_rel).then_some(res))
        })
        .ok()
        .flatten()?;
    let efetivo = raiz.join(efetivo_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    dentro(raiz, &efetivo).ok().filter(|p| p.is_file())
}

/// Garante hidratação on-demand (Lazy Load não-bloqueante) para um `caminho_rel` já validado
/// dentro de `raiz`:
/// - Se já existe em disco → `Ok(ResultadoLazy::Local(p))` (`200 OK`);
/// - Se ausente em disco e ausente em `sync_arquivos` → `Err(Erro::NaoEncontrado)` (`404`);
/// - Se presente em `sync_arquivos` (`apagado_em IS NULL`):
///   - Com `feature = "rede"` e rede ativa: enfileira em P0; se `tamanho_bytes <= 5 MiB && par_online`,
///     aguarda até `min(esperar_ms_override.unwrap_or(5000), 5000)` ms; se concluiu → `Local(p)`,
///     senão → `Aceito202(...)` com `status = "baixando" | "par_offline"`;
///   - Sem `rede` ou com rede inativa → `Aceito202(...)` com `status = "rede_inativa"`, `par_online: false`.
pub async fn hidratar_relativo_lazy(
    b: &Banco,
    raiz: &Path,
    caminho_rel: &str,
    esperar_ms_override: Option<u64>,
) -> Result<ResultadoLazy, Erro> {
    crate::sync::arquivos::validar_caminho_relativo_arquivo(caminho_rel)
        .map_err(Erro::Invalido)?;
    if !crate::sync::arquivos::caminho_no_escopo_manifesto(caminho_rel) {
        return Err(Erro::Invalido(format!(
            "caminho fora do escopo do manifesto: '{caminho_rel}'"
        )));
    }
    let alvo = raiz.join(caminho_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let alvo_virt = dentro_virtual(raiz, &alvo)?;

    if std::fs::symlink_metadata(&alvo_virt)
        .ok()
        .is_some_and(|m| m.is_file() && !m.file_type().is_symlink())
    {
        return Ok(ResultadoLazy::Local(dentro(raiz, &alvo_virt)?));
    }

    let (arq_opt, workspace_id_db) = b.consultar_workspace(raiz, |c| {
        let arq = crate::sync::arquivos::buscar_ativo_por_caminho(c, caminho_rel)?;
        let bid: String = rusqlite::OptionalExtension::optional(c.query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
            [],
            |r| r.get::<_, String>(0),
        ))?
        .unwrap_or_default();
        Ok((arq, bid))
    })?;

    let Some(arq) = arq_opt else {
        return Err(Erro::NaoEncontrado(caminho_rel.to_string()));
    };

    // Caso o arquivo tenha sofrido rename determinístico por colisão de caixa, ele já pode estar em disco.
    if arq.estado_local == "local"
        && let Some(p) = resolver_caminho_disco_pos_hidratacao(b, raiz, &arq.caminho_relativo, &arq.arquivo_uuid)
    {
        return Ok(ResultadoLazy::Local(p));
    }

    let bytes_baixados_db = bytes_baixados_do_manifesto(&arq);
    let progresso_pct_db = calcular_progresso_pct(&arq);

    #[cfg(feature = "rede")]
    {
        if !b.rede.esta_ativa() {
            return Ok(ResultadoLazy::Aceito202(montar_payload_202(
                "rede_inativa",
                &workspace_id_db,
                &arq,
                bytes_baixados_db,
                progresso_pct_db,
                false,
            )));
        }

        let rede_enq = b.rede.clone();
        let chave_banc = raiz.to_string_lossy().into_owned();
        let rel_enq = arq.caminho_relativo.clone();
        let est = tokio::task::spawn_blocking(move || {
            rede_enq.enfileirar_hidratacao_p0(&chave_banc, &rel_enq)
        })
        .await
        .map_err(|e| Erro::Invalido(format!("erro interno ao enfileirar hidratação: {e}")))?
        .map_err(|e| Erro::Invalido(e.to_string()))?;

        match est {
            crate::rede::gerente::EstadoHidratacao::JaLocal => {
                if let Some(p) = resolver_caminho_disco_pos_hidratacao(
                    b,
                    raiz,
                    &arq.caminho_relativo,
                    &arq.arquivo_uuid,
                ) {
                    return Ok(ResultadoLazy::Local(p));
                }
                return Err(Erro::NaoEncontrado(caminho_rel.to_string()));
            }
            crate::rede::gerente::EstadoHidratacao::NaoEncontrado => {
                return Err(Erro::NaoEncontrado(caminho_rel.to_string()));
            }
            crate::rede::gerente::EstadoHidratacao::EmAndamento {
                workspace_id,
                arquivo_uuid,
                tamanho_bytes,
                bytes_baixados,
                progresso_pct,
                par_online,
            } => {
                let limite_ms = TIMEOUT_ESPERA_LAZY_SEGS * 1000;
                let esperar_ms = esperar_ms_override.unwrap_or(limite_ms).min(limite_ms);

                if tamanho_bytes <= LIMITE_ESPERA_LAZY_BYTES && par_online && esperar_ms > 0 {
                    let hidratou = b
                        .rede
                        .aguardar_hidratacao_p0(
                            &workspace_id,
                            &arquivo_uuid,
                            std::time::Duration::from_millis(esperar_ms),
                        )
                        .await
                        .unwrap_or(false);
                    if hidratou
                        && let Some(p) = resolver_caminho_disco_pos_hidratacao(
                            b,
                            raiz,
                            &arq.caminho_relativo,
                            &arquivo_uuid,
                        )
                    {
                        return Ok(ResultadoLazy::Local(p));
                    }
                    let (bb_atual, pct_atual, online_atual) =
                        b.rede.progresso_hidratacao(&workspace_id, &arquivo_uuid);
                    let status = if online_atual {
                        "baixando"
                    } else {
                        "par_offline"
                    };
                    return Ok(ResultadoLazy::Aceito202(montar_payload_202(
                        status,
                        &workspace_id,
                        &arq,
                        bb_atual.max(bytes_baixados),
                        pct_atual.max(progresso_pct),
                        online_atual,
                    )));
                }

                let status = if par_online { "baixando" } else { "par_offline" };
                return Ok(ResultadoLazy::Aceito202(montar_payload_202(
                    status,
                    &workspace_id,
                    &arq,
                    bytes_baixados,
                    progresso_pct,
                    par_online,
                )));
            }
        }
    }

    #[cfg(not(feature = "rede"))]
    {
        let _ = esperar_ms_override;
        Ok(ResultadoLazy::Aceito202(montar_payload_202(
            "rede_inativa",
            &workspace_id_db,
            &arq,
            bytes_baixados_db,
            progresso_pct_db,
            false,
        )))
    }
}

/// Variante de [`hidratar_relativo_lazy`] que aceita um caminho absoluto (ou relativo a `raiz`),
/// preservando as exceções locais (`pedidos-ao-atelier.md`, `config.toml`) quando o arquivo já existe em disco.
pub async fn hidratar_caminho_lazy(
    b: &Banco,
    raiz: &Path,
    alvo: &Path,
    esperar_ms_override: Option<u64>,
) -> Result<ResultadoLazy, Erro> {
    if std::fs::symlink_metadata(alvo).is_ok() {
        return Ok(ResultadoLazy::Local(dentro(raiz, alvo)?));
    }

    let raiz_canon = sem_prefixo(
        raiz.canonicalize()
            .map_err(|e| Erro::Invalido(format!("workspace inacessível: {e}")))?,
    );
    let virt = dentro_virtual(raiz, alvo)?;
    let caminho_rel = virt
        .strip_prefix(&raiz_canon)
        .map(|rel| {
            rel.components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();

    if caminho_rel.is_empty()
        || crate::sync::arquivos::validar_caminho_relativo_arquivo(&caminho_rel).is_err()
        || !crate::sync::arquivos::caminho_no_escopo_manifesto(&caminho_rel)
    {
        return Err(Erro::NaoEncontrado(format!("{}", alvo.display())));
    }

    hidratar_relativo_lazy(b, raiz, &caminho_rel, esperar_ms_override).await
}

/// `GET /api/arquivo?caminho=<arquivo>` → o conteúdo, com o tipo certo (ou `202 Accepted` se remoto/baixando).
/// HTML (e SVG) vêm com CSP `sandbox`: se o arquivo tiver script, ele roda isolado, sem acesso ao atelier.
pub async fn arquivo(State(b): State<Banco>, Query(q): Query<HashMap<String, String>>) -> Response {
    let (raiz, alvo) = match raiz(&b).and_then(|r| Ok((r, caminho_de(&q)?))) {
        Ok(x) => x,
        Err(e) => return e.into_response(),
    };
    match hidratar_caminho_lazy(&b, &raiz, &alvo, None).await {
        Ok(ResultadoLazy::Local(p)) => {
            if !p.is_file() {
                return Erro::Invalido("não é um arquivo".into()).into_response();
            }
            let tipo = mime_guess::from_path(&p).first_or_octet_stream().essence_str().to_string();
            servir(p, tipo).await
        }
        Ok(ResultadoLazy::Aceito202(payload)) => resposta_202(payload),
        Err(e) => e.into_response(),
    }
}

/// `GET /api/arquivo/miniatura?caminho=<imagem>&lado=<px>` → a imagem pequena (miniatura.rs); a que não dá para reduzir
/// (SVG, AVIF) vai como é. Consulta/hidrata o manifesto **antes** de adquirir vaga em `miniatura::VAGAS`.
pub async fn miniatura(State(b): State<Banco>, Query(q): Query<HashMap<String, String>>) -> Response {
    let (raiz, alvo) = match raiz(&b).and_then(|r| Ok((r, caminho_de(&q)?))) {
        Ok(x) => x,
        Err(e) => return e.into_response(),
    };
    if espécie(&alvo.to_string_lossy()) != "imagem" {
        // Preserva validação de path traversal antes de acusar tipo inválido.
        if let Err(e) = dentro_virtual(&raiz, &alvo) {
            return e.into_response();
        }
        return Erro::Invalido("não é uma imagem".into()).into_response();
    }
    let p = match hidratar_caminho_lazy(&b, &raiz, &alvo, None).await {
        Ok(ResultadoLazy::Local(p)) if p.is_file() && espécie(&p.to_string_lossy()) == "imagem" => p,
        Ok(ResultadoLazy::Local(_)) => return Erro::Invalido("não é uma imagem".into()).into_response(),
        Ok(ResultadoLazy::Aceito202(payload)) => return resposta_202(payload),
        Err(e) => return e.into_response(),
    };
    match reduzida(&p, q.get("lado")).await {
        Some(pequena) => pequena,
        None => {
            let tipo = mime_guess::from_path(&p).first_or_octet_stream().essence_str().to_string();
            servir(p, tipo).await
        }
    }
}

/// A imagem reduzida; `None` quando não dá para reduzir este formato.
async fn reduzida(p: &Path, lado: Option<&String>) -> Option<Response> {
    use crate::miniatura as m;
    let lado = lado.and_then(|l| l.parse::<u32>().ok()).unwrap_or(240).clamp(*m::LADO.start(), *m::LADO.end());
    let pronta = match m::guardada(p, lado) {
        Some(x) => Some(x),
        None => {
            let _vaga = m::VAGAS.acquire().await;
            let p = p.to_path_buf();
            tokio::task::spawn_blocking(move || m::fazer(&p, lado)).await.ok().flatten()
        }
    };
    // vale uns minutos no navegador: a lista virtual pede de novo a que sai e volta à vista
    pronta.map(|(tipo, bytes)| {
        ([(header::CONTENT_TYPE, tipo), (header::CACHE_CONTROL, "private, max-age=300"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], bytes).into_response()
    })
}

/// `GET /api/imagem?caminho=<arquivo>[&lado=<px>]` → uma imagem de **qualquer pasta**, só para a conversa exibir
/// (o componente de imagens e o `![](...)` do texto do agente). É a única leitura fora da bancada: só imagem, conferida
/// pela extensão **e** pelo começo do arquivo, e até `IMAGEM_MAX`. Com `lado`, vem reduzida.
pub async fn imagem(Query(q): Query<HashMap<String, String>>) -> Response {
    let (p, tipo) = match caminho_de(&q).and_then(|c| imagem_para_ver(&c)) {
        Ok(x) => x,
        Err(e) => return e.into_response(),
    };
    let pequena = match q.get("lado") {
        Some(l) => reduzida(&p, Some(l)).await,
        None => None,
    };
    let mut resposta = match pequena {
        Some(r) => r,
        None => servir(p, tipo.to_string()).await,
    };
    // o SVG só aparece pela <img>, que não roda script; aberto direto, também não
    resposta.headers_mut().insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox"));
    resposta
}

/// Teto de uma imagem mostrada na conversa: o mesmo de arrastar uma para lá.
const IMAGEM_MAX: u64 = 30 * 1024 * 1024;

/// O caminho canônico e o tipo de uma imagem que pode ser mostrada.
fn imagem_para_ver(caminho: &Path) -> Result<(PathBuf, &'static str), Erro> {
    de_fora(caminho, "imagem", IMAGEM_MAX, "máx. 30 MB", tipo_de_imagem)
}

/// O que a conversa pode ler de fora da bancada: um arquivo deste computador, até `maximo`, cujo tipo `tipo` reconhece
/// pela extensão **e** pelo começo do conteúdo.
fn de_fora(caminho: &Path, o_que: &str, maximo: u64, teto: &str, tipo: fn(&str, &[u8]) -> Option<&'static str>) -> Result<(PathBuf, &'static str), Erro> {
    use std::io::Read;
    let nao = || Erro::Invalido(format!("não é {o_que}"));
    // Endereço de rede (`\\servidor\...`) fica de fora antes de tocar no disco: só de tentar abrir, o Windows se
    // apresenta ao servidor, e quem escreve o caminho é o texto do agente.
    let s = caminho.to_string_lossy();
    let barra = |c: Option<char>| matches!(c, Some('/' | '\\'));
    let mut letras = s.chars();
    if !caminho.is_absolute() || (barra(letras.next()) && barra(letras.next())) {
        return Err(Erro::Invalido("informe o caminho completo de um arquivo deste computador".into()));
    }
    let p = caminho.canonicalize().map_err(|_| Erro::NaoEncontrado(format!("{}", caminho.display())))?;
    let dados = p.metadata().map_err(|_| nao())?;
    // `is_file` também barra o que não termina (/dev/zero, um cano)
    if !dados.is_file() {
        return Err(nao());
    }
    if dados.len() > maximo {
        return Err(Erro::Invalido(format!("arquivo grande demais ({teto})")));
    }
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut comeco = vec![];
    std::fs::File::open(&p).and_then(|f| f.take(64 * 1024).read_to_end(&mut comeco)).map_err(|e| Erro::Invalido(format!("não li o arquivo: {e}")))?;
    let tipo = tipo(&ext, &comeco).ok_or_else(nao)?;
    Ok((sem_prefixo(p), tipo))
}

/// Teto de um áudio ou vídeo: ele vai em pedaços, não entra na memória.
const MIDIA_MAX: u64 = 2 * 1024 * 1024 * 1024;

/// `GET /api/midia?caminho=<arquivo>` → um áudio ou vídeo de **qualquer pasta**, para os tocadores da conversa. Mesma
/// conferência da imagem (extensão e começo do arquivo, caminho de rede recusado). Aceita `Range`, para a barra de tempo.
pub async fn midia(Query(q): Query<HashMap<String, String>>, cabecalhos: axum::http::HeaderMap) -> Response {
    let (p, tipo) = match caminho_de(&q).and_then(|c| de_fora(&c, "um áudio nem um vídeo", MIDIA_MAX, "máx. 2 GB", tipo_de_midia)) {
        Ok(x) => x,
        Err(e) => return e.into_response(),
    };
    em_pedacos(p, tipo, cabecalhos.get(header::RANGE).and_then(|v| v.to_str().ok())).await
}

/// O tipo de um áudio ou vídeo, pela extensão e pelo começo do conteúdo. `None`: não é.
fn tipo_de_midia(ext: &str, c: &[u8]) -> Option<&'static str> {
    let ftyp = c.get(4..8) == Some(b"ftyp");
    // cabeçalho de um quadro MPEG camada III: sincronismo, versão, camada, taxa de bits e amostragem válidas
    let quadro_mp3 = matches!(c, [0xFF, b, d, ..] if b & 0xE0 == 0xE0 && b & 0x18 != 0x08 && b & 0x06 == 0x02 && d >> 4 != 0x0F && d & 0x0C != 0x0C);
    let id3 = matches!(c, [b'I', b'D', b'3', v, ..] if *v < 0xFF);
    let ebml = c.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) && c.iter().take(64).collect::<Vec<_>>().windows(4).any(|j| j.iter().map(|x| **x).eq(*b"webm"));
    let (vale, tipo) = match ext {
        "mp3" => (id3 || quadro_mp3, "audio/mpeg"),
        "m4a" => (ftyp, "audio/mp4"),
        "ogg" | "oga" | "opus" => (c.starts_with(b"OggS"), "audio/ogg"),
        "wav" => (c.starts_with(b"RIFF") && c.get(8..12) == Some(b"WAVE"), "audio/wav"),
        "flac" => (c.starts_with(b"fLaC") || id3, "audio/flac"),
        "webm" => (ebml, "video/webm"),
        "mp4" | "m4v" => (ftyp, "video/mp4"),
        // o QuickTime antigo começa direto por uma das caixas dele
        "mov" => (ftyp || matches!(c.get(4..8), Some(b"moov" | b"mdat" | b"wide" | b"free" | b"skip")), "video/quicktime"),
        _ => (false, ""),
    };
    vale.then_some(tipo)
}

/// `bytes=a-b`, `a-` ou `-n` → o primeiro e o último byte. `Ok(None)`: manda tudo (sem `Range`, ou um que não se
/// entende, ou vários de uma vez). `Err`: começa depois do fim.
fn intervalo(range: Option<&str>, total: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((a, b)) = range.and_then(|r| r.trim().strip_prefix("bytes=")).and_then(|r| r.split_once('-')) else { return Ok(None) };
    let ultimo = total.saturating_sub(1);
    match (a.trim(), b.trim()) {
        ("", n) => match n.parse::<u64>() {
            Ok(n) if n > 0 && total > 0 => Ok(Some((total.saturating_sub(n), ultimo))),
            Ok(_) => Err(()),
            Err(_) => Ok(None),
        },
        (a, b) => {
            let Ok(a) = a.parse::<u64>() else { return Ok(None) };
            let b = if b.is_empty() { ultimo } else { match b.parse::<u64>() { Ok(b) if b >= a => b.min(ultimo), _ => return Ok(None) } };
            if a >= total { Err(()) } else { Ok(Some((a, b))) }
        }
    }
}

/// O arquivo, ou o pedaço pedido dele, em fluxo.
async fn em_pedacos(p: PathBuf, tipo: &'static str, range: Option<&str>) -> Response {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let lido = async {
        let f = tokio::fs::File::open(&p).await?;
        let total = f.metadata().await?.len();
        Ok::<_, std::io::Error>((f, total))
    };
    let (mut f, total) = match lido.await {
        Ok(x) => x,
        Err(e) => return Erro::Invalido(format!("não li o arquivo: {e}")).into_response(),
    };
    let comuns = [
        (header::CONTENT_TYPE, tipo),
        (header::ACCEPT_RANGES, "bytes"),
        (header::CACHE_CONTROL, "private, no-cache"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
    ];
    let (status, de, quanto, faixa) = match intervalo(range, total) {
        Ok(None) => (StatusCode::OK, 0, total, None),
        Ok(Some((a, b))) => (StatusCode::PARTIAL_CONTENT, a, b - a + 1, Some(format!("bytes {a}-{b}/{total}"))),
        Err(()) => return (StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{total}"))]).into_response(),
    };
    if let Err(e) = f.seek(std::io::SeekFrom::Start(de)).await {
        return Erro::Invalido(format!("não li o arquivo: {e}")).into_response();
    }
    let corpo = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(f.take(quanto)));
    let mut r = (status, comuns, [(header::CONTENT_LENGTH, quanto.to_string())], corpo).into_response();
    if let Some(v) = faixa.and_then(|v| header::HeaderValue::from_str(&v).ok()) {
        r.headers_mut().insert(header::CONTENT_RANGE, v);
    }
    r
}

/// O tipo de uma imagem, pela extensão e pelo começo do conteúdo. `None`: não é imagem.
fn tipo_de_imagem(ext: &str, c: &[u8]) -> Option<&'static str> {
    if ext == "svg" {
        return e_svg(c).then_some("image/svg+xml");
    }
    if !matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp") {
        return None;
    }
    match c {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        // "BM" sozinho um texto também tem: confere os zeros reservados e o tamanho do segundo cabeçalho
        [b'B', b'M', _, _, _, _, 0, 0, 0, 0, _, _, _, _, 12 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0, ..] => Some("image/bmp"),
        // AVIF: a caixa `ftyp` do começo cita a marca avif (ou avis, a animada)
        [a, b, d, e, b'f', b't', b'y', b'p', ..] => {
            let fim = (u32::from_be_bytes([*a, *b, *d, *e]) as usize).min(c.len());
            c.get(8..fim)?.chunks_exact(4).any(|m| m == b"avif" || m == b"avis").then_some("image/avif")
        }
        _ => None,
    }
}

/// Um SVG começa por `<svg`, talvez depois da declaração XML, de comentários e do DOCTYPE.
fn e_svg(c: &[u8]) -> bool {
    let texto = String::from_utf8_lossy(c);
    let mut t = texto.trim_start_matches('\u{feff}');
    loop {
        t = t.trim_start();
        let fecho = if t.starts_with("<?") {
            "?>"
        } else if t.starts_with("<!--") {
            "-->"
        } else if t.starts_with("<!") {
            // o DOCTYPE pode trazer declarações próprias entre colchetes
            if t.find('[').is_some_and(|i| t.find('>').is_none_or(|f| i < f)) { "]>" } else { ">" }
        } else {
            break;
        };
        let Some(i) = t.find(fecho) else { return false };
        t = &t[i + fecho.len()..];
    }
    t.strip_prefix("<svg").is_some_and(|r| r.starts_with(|x: char| x.is_whitespace() || x == '>' || x == '/'))
}

/// Manda o arquivo (em fluxo), com o tipo certo; HTML e SVG com CSP `sandbox` (script roda isolado, sem o atelier).
async fn servir(p: PathBuf, tipo: String) -> Response {
    // em fluxo: um vídeo ou PDF grande não entra inteiro na memória
    match tokio::fs::File::open(&p).await {
        Ok(f) => {
            let tamanho = f.metadata().await.map(|m| m.len()).ok();
            let tipo = if tipo.starts_with("text/") || tipo == "application/json" { format!("{tipo}; charset=utf-8") } else { tipo };
            let mut resp = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, &tipo)
                .header(header::CACHE_CONTROL, "no-store")
                .header("X-Content-Type-Options", "nosniff");
            if let Some(n) = tamanho {
                resp = resp.header(header::CONTENT_LENGTH, n);
            }
            if tipo.contains("html") || tipo.contains("svg") {
                resp = resp.header(header::CONTENT_SECURITY_POLICY, "sandbox allow-scripts allow-popups; default-src * data: blob: 'unsafe-inline' 'unsafe-eval'");
            }
            resp.body(Body::from_stream(tokio_util::io::ReaderStream::new(f))).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(e) => Erro::Invalido(format!("não li o arquivo: {e}")).into_response(),
    }
}

/// Garante que um caminho de arquivo novo (ou existente) pertence à bancada aberta: a pasta pai precisa existir e estar
/// dentro da bancada, o nome não pode ter `..` nem separador, e se o arquivo já existir (mesmo como symlink) ele também
/// precisa resolver dentro da bancada.
fn dentro_para_criar(raiz: &Path, caminho: &Path) -> Result<PathBuf, Erro> {
    if caminho.exists() || caminho.symlink_metadata().is_ok() {
        return dentro(raiz, caminho);
    }
    let pai = caminho.parent().filter(|p| !p.as_os_str().is_empty()).ok_or_else(|| Erro::Invalido("informe a pasta do arquivo".into()))?;
    let nome = caminho.file_name().filter(|n| !n.is_empty()).ok_or_else(|| Erro::Invalido("informe o nome do arquivo".into()))?;
    let mut comps = Path::new(nome).components();
    if !matches!((comps.next(), comps.next()), (Some(std::path::Component::Normal(_)), None)) {
        return Err(Erro::Invalido("nome de arquivo inválido".into()));
    }
    let pai_real = dentro(raiz, pai)?;
    if !pai_real.is_dir() {
        return Err(Erro::Invalido("a pasta de destino não existe".into()));
    }
    Ok(pai_real.join(nome))
}

/// `PUT /api/arquivo { caminho, conteudo, modificado?, criar?, sobrescrever? }` — grava um arquivo de texto na bancada.
/// Sem `criar: true`, só edita arquivo que já existe. Com `criar: true` e `sobrescrever: false`, recusa se já existir.
/// Se `modificado` vier e o arquivo tiver mudado depois disso (o agente mexeu), recusa para não atropelar.
pub async fn salvar(State(b): State<Banco>, Json(d): Json<Value>) -> Result<Json<Value>, Erro> {
    let raiz = raiz(&b)?;
    let criar = d.get("criar").and_then(|v| v.as_bool()).unwrap_or(false);
    let sobrescrever = d.get("sobrescrever").and_then(|v| v.as_bool()).unwrap_or(true);
    let alvo = Path::new(d.get("caminho").and_then(|v| v.as_str()).unwrap_or(""));
    let p = if criar { dentro_para_criar(&raiz, alvo)? } else { dentro(&raiz, alvo)? };
    let existe = p.exists() || p.symlink_metadata().is_ok();
    if p.is_dir() {
        return Err(Erro::Invalido("o caminho aponta para uma pasta".into()));
    }
    if existe && !p.is_file() {
        return Err(Erro::Invalido("o destino não é um arquivo regular".into()));
    }
    if !criar && !existe {
        return Err(Erro::Invalido("só edita arquivo que já existe".into()));
    }
    if criar && !sobrescrever && existe {
        return Err(Erro::Invalido("o arquivo já existe".into()));
    }
    // só texto: arquivo sem extensão (Dockerfile, LEIAME) também vale
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !ext.is_empty() && !matches!(espécie(&p.to_string_lossy()), "texto" | "markdown" | "html" | "diagrama") {
        return Err(Erro::Invalido(format!("arquivo .{ext} não é texto; abra no programa dele")));
    }
    let conteudo = d.get("conteudo").and_then(|v| v.as_str()).ok_or(Erro::Invalido("sem conteúdo".into()))?;
    let atual = modificado(&p);
    if let Some(esperado) = d.get("modificado").and_then(|v| v.as_str()) {
        if atual.as_deref().is_some_and(|a| a != esperado) {
            return Err(Erro::Invalido("o arquivo mudou enquanto você editava (talvez o agente). Recarregue antes de salvar.".into()));
        }
    }
    let permissoes = std::fs::metadata(&p).ok().map(|m| m.permissions());
    let nome = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut b_rand = [0u8; 4];
    let _ = getrandom::getrandom(&mut b_rand);
    let suf: String = b_rand.iter().map(|x| format!("{x:02x}")).collect();
    let temp = p.with_file_name(format!(".{nome}.{suf}.tmp"));
    let gravou_temp = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, conteudo.as_bytes()));
    if gravou_temp.is_ok() {
        if let Some(perm) = permissoes {
            let _ = std::fs::set_permissions(&temp, perm);
        }
        if std::fs::rename(&temp, &p).is_ok() {
            return Ok(Json(json!({ "ok": true, "modificado": modificado(&p) })));
        }
    }
    let _ = std::fs::remove_file(&temp);
    std::fs::write(&p, conteudo).map_err(|e| Erro::Invalido(format!("não gravei: {e}")))?;
    Ok(Json(json!({ "ok": true, "modificado": modificado(&p) })))
}

fn modificado(p: &Path) -> Option<String> {
    std::fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string())
}

/// Uma bancada no caminho da URL (`/api/ver/<bancada em hex>/...`): o HTML carrega CSS, imagens e scripts **relativos**
/// pela própria URL, e um pedido relativo não leva `?bancada=` nem cabeçalho.
fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn de_hex(s: &str) -> Option<String> {
    if s.len() % 2 != 0 {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

/// O endereço do arquivo pelo caminho (para o HTML achar o que é relativo a ele).
fn url_ver(raiz: &Path, p: &Path) -> Option<String> {
    let r = sem_prefixo(raiz.canonicalize().ok()?);
    let rel = p.strip_prefix(&r).ok()?;
    let partes: Vec<String> = rel
        .components()
        .map(|c| {
            c.as_os_str().to_string_lossy().bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
        })
        .collect();
    Some(format!("/api/ver/{}/{}", hex(&r.to_string_lossy()), partes.join("/")))
}

/// `GET /api/ver/<bancada em hex>/<caminho relativo>`: o arquivo pelo caminho (com Lazy Load não-bloqueante).
/// Só de uma bancada conhecida e só de dentro dela. HTML com `?comentar=1` ganha o script de comentar.
pub async fn ver(
    State(b): State<Banco>,
    axum::extract::Path((banc, resto)): axum::extract::Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let raiz = match (|| -> Result<PathBuf, Erro> {
        let caminho = de_hex(&banc).ok_or(Erro::Invalido("workspace inválido".into()))?;
        if let Some(bc) = b.encontrar_workspace(&caminho) {
            return Ok(PathBuf::from(bc.caminho));
        }
        let cfg = crate::workspace::carregar();
        let bc = cfg
            .workspaces
            .iter()
            .find(|x| crate::workspace::mesmo_caminho(&x.caminho, &caminho))
            .ok_or(Erro::NaoEncontrado("workspace".into()))?;
        Ok(PathBuf::from(&bc.caminho))
    })() {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let alvo = raiz.join(resto.replace('/', std::path::MAIN_SEPARATOR_STR));
    let p = match hidratar_caminho_lazy(&b, &raiz, &alvo, None).await {
        Ok(ResultadoLazy::Local(p)) => p,
        Ok(ResultadoLazy::Aceito202(payload)) => return resposta_202(payload),
        Err(e) => return e.into_response(),
    };
    if !p.is_file() {
        return Erro::NaoEncontrado(resto).into_response();
    }
    let tipo = mime_guess::from_path(&p).first_or_octet_stream().essence_str().to_string();
    if tipo == "text/html" && q.get("comentar").is_some_and(|v| v == "1") {
        let Ok(mut html) = std::fs::read_to_string(&p) else { return servir(p, tipo).await };
        // embutido (não por endereço): carregar de outro lugar pode ser barrado
        let script = format!("<script>{}</script><script>{}</script>", include_str!("comentar.js"), include_str!("moldura_menu.js"));
        match html.to_lowercase().rfind("</body>") {
            Some(i) => html.insert_str(i, &script),
            None => html.push_str(&script),
        }
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::CONTENT_SECURITY_POLICY, "sandbox allow-scripts allow-popups; default-src * data: blob: 'unsafe-inline' 'unsafe-eval'")
            .body(Body::from(html))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    servir(p, tipo).await
}

/// `GET /api/comentar.js`: o script que roda dentro do markdown/HTML mostrado (seleção → "Comentar", grifos).
pub async fn comentar_js() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/javascript; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(include_str!("comentar.js")))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `GET /api/comentarios?caminho=` → os comentários do arquivo.
pub async fn comentarios(State(b): State<Banco>, Query(q): Query<HashMap<String, String>>) -> Result<Json<Value>, Erro> {
    let raiz = raiz(&b)?;
    let p = dentro(&raiz, &caminho_de(&q)?)?;
    Ok(Json(crate::comentarios::ler(&p)))
}

/// `POST /api/comentarios { caminho, acao, ... }`: criar (trecho, antes, depois, comentario), editar (id, comentario),
/// apagar (id), resolver (id, resposta), reabrir (id), limpar_resolvidos.
pub async fn mexer_comentarios(State(b): State<Banco>, Json(d): Json<Value>) -> Result<Json<Value>, Erro> {
    use crate::comentarios as c;
    let raiz = raiz(&b)?;
    let p = dentro(&raiz, Path::new(d.get("caminho").and_then(|v| v.as_str()).unwrap_or("")))?;
    let s = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let id = || d.get("id").and_then(|v| v.as_u64()).ok_or(Erro::Invalido("informe o id".into()));
    let r = match s("acao").as_str() {
        "criar" => c::criar(&p, &s("trecho"), &s("antes"), &s("depois"), &s("comentario"), "Paulo").map(|id| json!({ "id": id })),
        "editar" => c::editar(&p, id()?, &s("comentario")).map(|_| json!({})),
        "apagar" => c::apagar(&p, id()?).map(|_| json!({})),
        "resolver" => c::resolver(&p, id()?, &s("resposta"), "Paulo").map(|_| json!({})),
        "reabrir" => c::reabrir(&p, id()?).map(|_| json!({})),
        "limpar_resolvidos" => c::limpar_resolvidos(&p).map(|n| json!({ "removidos": n })),
        outra => Err(format!("ação desconhecida: {outra}")),
    };
    let mut v = r.map_err(Erro::Invalido)?;
    v["comentarios"] = c::ler(&p);
    Ok(Json(v))
}

/// `GET /api/arquivo/info?caminho=` → espécie, tamanho e hora de modificação (ou `202 Accepted` se remoto/baixando).
pub async fn info(State(b): State<Banco>, Query(q): Query<HashMap<String, String>>) -> Response {
    let (raiz, alvo) = match raiz(&b).and_then(|r| Ok((r, caminho_de(&q)?))) {
        Ok(x) => x,
        Err(e) => return e.into_response(),
    };
    let p = match hidratar_caminho_lazy(&b, &raiz, &alvo, None).await {
        Ok(ResultadoLazy::Local(p)) => p,
        Ok(ResultadoLazy::Aceito202(payload)) => return resposta_202(payload),
        Err(e) => return e.into_response(),
    };
    let nome = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Json(json!({
        "caminho": p, "nome": nome, "especie": espécie(&nome),
        "tamanho": std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0), "modificado": modificado(&p),
        // pelo caminho: o HTML acha CSS, imagens e scripts relativos
        "ver": url_ver(&raiz, &p),
    }))
    .into_response()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nao_sai_do_workspace() {
        let base = std::env::temp_dir().join(format!("atelier-expl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("bancada").join("itens")).unwrap();
        std::fs::write(base.join("segredo.txt"), b"x").unwrap();
        std::fs::write(base.join("bancada").join("itens").join("ok.md"), b"x").unwrap();
        let raiz = base.join("bancada");
        assert!(dentro(&raiz, &raiz.join("itens").join("ok.md")).is_ok());
        assert!(dentro(&raiz, &raiz.join("itens").join("..").join("..").join("segredo.txt")).is_err());
        assert!(dentro(&raiz, &base.join("segredo.txt")).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn imagem_pela_extensao_e_pelo_comeco() {
        let png = b"\x89PNG\r\n\x1a\n....";
        assert_eq!(tipo_de_imagem("png", png), Some("image/png"));
        // extensão trocada entre imagens não engana ninguém: vai o tipo do conteúdo
        assert_eq!(tipo_de_imagem("jpg", png), Some("image/png"));
        assert_eq!(tipo_de_imagem("txt", png), None);
        assert_eq!(tipo_de_imagem("jpeg", &[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(tipo_de_imagem("gif", b"GIF89a.."), Some("image/gif"));
        assert_eq!(tipo_de_imagem("webp", b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(tipo_de_imagem("avif", b"\0\0\0\x18ftypmif1\0\0\0\0avifmiaf"), Some("image/avif"));
        assert_eq!(tipo_de_imagem("avif", b"\0\0\0\x18ftypisom\0\0\0\0mp41avc1"), None);
        assert_eq!(tipo_de_imagem("bmp", b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0"), Some("image/bmp"));
        assert_eq!(tipo_de_imagem("bmp", b"BMW: anotacoes do carro"), None);
        assert_eq!(tipo_de_imagem("png", b"senha = 123"), None);
        assert_eq!(tipo_de_imagem("svg", b"<svg xmlns='x'/>"), Some("image/svg+xml"));
        assert_eq!(tipo_de_imagem("svg", b"\xef\xbb\xbf<?xml version='1.0'?>\n<!-- c -->\n<!DOCTYPE svg [ <!ENTITY a 'b'> ]>\n<svg>"), Some("image/svg+xml"));
        assert_eq!(tipo_de_imagem("svg", b"<html><svg></svg>"), None);
        assert_eq!(tipo_de_imagem("svg", b"<?xml version='1.0'?><svgfalso>"), None);
        assert_eq!(tipo_de_imagem("png", b"<svg>"), None);
    }

    #[test]
    fn midia_pela_extensao_e_pelo_comeco() {
        assert_eq!(tipo_de_midia("mp3", b"ID3\x04\0\0\0\0\0\0"), Some("audio/mpeg"));
        assert_eq!(tipo_de_midia("mp3", &[0xFF, 0xF3, 0x60, 0xC4]), Some("audio/mpeg"));
        // UTF-16 com marca de ordem começa por FF FE: não é quadro de MP3
        assert_eq!(tipo_de_midia("mp3", &[0xFF, 0xFE, b's', 0]), None);
        assert_eq!(tipo_de_midia("m4a", b"\0\0\0\x1cftypM4A "), Some("audio/mp4"));
        assert_eq!(tipo_de_midia("mp4", b"\0\0\0\x1cftypisom"), Some("video/mp4"));
        assert_eq!(tipo_de_midia("mov", b"\0\0\0\x08wide\0\0\0\0mdat"), Some("video/quicktime"));
        assert_eq!(tipo_de_midia("opus", b"OggS\0\x02"), Some("audio/ogg"));
        assert_eq!(tipo_de_midia("wav", b"RIFF\0\0\0\0WAVEfmt "), Some("audio/wav"));
        assert_eq!(tipo_de_midia("flac", b"fLaC\0"), Some("audio/flac"));
        assert_eq!(tipo_de_midia("webm", b"\x1a\x45\xdf\xa3....webm"), Some("video/webm"));
        assert_eq!(tipo_de_midia("webm", b"\x1a\x45\xdf\xa3....matroska"), None);
        assert_eq!(tipo_de_midia("mp4", b"senha = 123"), None);
        assert_eq!(tipo_de_midia("txt", b"ID3\x04"), None);
    }

    #[test]
    fn intervalos() {
        assert_eq!(intervalo(None, 100), Ok(None));
        assert_eq!(intervalo(Some("bytes=0-9"), 100), Ok(Some((0, 9))));
        assert_eq!(intervalo(Some("bytes=90-"), 100), Ok(Some((90, 99))));
        assert_eq!(intervalo(Some("bytes=-10"), 100), Ok(Some((90, 99))));
        assert_eq!(intervalo(Some("bytes=50-500"), 100), Ok(Some((50, 99))));
        assert_eq!(intervalo(Some("bytes=-500"), 100), Ok(Some((0, 99))));
        assert_eq!(intervalo(Some("bytes=100-"), 100), Err(()));
        assert_eq!(intervalo(Some("bytes=0-"), 0), Err(()));
        assert_eq!(intervalo(Some("bytes=9-1"), 100), Ok(None));
        assert_eq!(intervalo(Some("bytes=0-1,5-6"), 100), Ok(None));
        assert_eq!(intervalo(Some("linhas=1-2"), 100), Ok(None));
    }

    #[test]
    fn especies() {
        assert_eq!(espécie("a.PDF"), "pdf");
        assert_eq!(espécie("leia.md"), "markdown");
        assert_eq!(espécie("fluxo.mmd"), "diagrama");
        assert_eq!(espécie("x.tsx"), "texto");
        assert_eq!(espécie("foto.jpeg"), "imagem");
        assert_eq!(espécie("planilha.XLSX"), "planilha");
        assert_eq!(espécie("relatorio.docx"), "documento");
        assert_eq!(espécie("dados.csv"), "texto");
        assert_eq!(espécie("historia.canvas"), "texto");
        assert_eq!(espécie("pacote.zip"), "outro");
    }

    #[test]
    fn criar_nao_sai_do_workspace() {
        let base = std::env::temp_dir().join(format!("atelier-expl-criar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("bancada").join("itens")).unwrap();
        let raiz = base.join("bancada");
        let novo = dentro_para_criar(&raiz, &raiz.join("itens").join("novo.map.json"));
        assert!(novo.is_ok());
        assert!(dentro_para_criar(&raiz, &base.join("fora.map.json")).is_err());
        assert!(dentro_para_criar(&raiz, &raiz.join("itens").join("..").join("..").join("fora.map.json")).is_err());
        assert!(dentro_para_criar(&raiz, &raiz.join("nao-existe").join("x.map.json")).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dentro_virtual_valida_ancestral_traversal_nulo_e_symlink() {
        let base = std::env::temp_dir().join(format!("atelier-expl-virt-{}", uuid::Uuid::new_v4()));
        let raiz = base.join("bancada");
        std::fs::create_dir_all(raiz.join("itens")).unwrap();
        std::fs::write(base.join("fora.txt"), b"x").unwrap();

        let ok = dentro_virtual(&raiz, &raiz.join("itens/proj-remoto/sub")).unwrap();
        assert!(ok.ends_with(Path::new("itens/proj-remoto/sub")));

        assert!(dentro_virtual(&raiz, &raiz.join("itens/../..").join("fora.txt")).is_err());
        assert!(dentro_virtual(&raiz, &base.join("fora.txt")).is_err());
        assert!(dentro_virtual(&raiz, Path::new("itens/com\0nulo")).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&base, raiz.join("itens/link-fora")).unwrap();
            assert!(dentro_virtual(&raiz, &raiz.join("itens/link-fora/sub")).is_err());
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn explorar_filtra_temporarios_e_mescla_manifesto_virtual() {
        let base = std::env::temp_dir().join(format!("atelier-expl-man-{}", uuid::Uuid::new_v4()));
        let raiz = base.join("bancada");
        std::fs::create_dir_all(raiz.join("itens/proj/pasta-local")).unwrap();
        std::fs::create_dir_all(raiz.join(".atelier-versoes")).unwrap();
        std::fs::create_dir_all(raiz.join(".atelier-staging")).unwrap();
        std::fs::write(raiz.join("itens/proj/local.md"), b"oi").unwrap();
        std::fs::write(raiz.join("itens/proj/atualizando.md"), b"velho").unwrap();
        std::fs::write(raiz.join("itens/proj/rascunho.tmp"), b"x").unwrap();
        std::fs::write(raiz.join("itens/proj/dl.part"), b"x").unwrap();
        std::fs::write(raiz.join("itens/proj/zip.parcial"), b"x").unwrap();

        let conn = crate::db::abrir_em_memoria();
        let sha = "a".repeat(64);
        let b3 = "b".repeat(64);
        let chunks = format!(
            "[{{\"indice\":0,\"blake3\":\"{b3}\",\"tamanho\":10}},{{\"indice\":1,\"blake3\":\"{b3}\",\"tamanho\":10}}]"
        );
        conn.execute(
            "INSERT INTO sync_arquivos (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, hlc, device_id, modificado_em, estado_local, staging_baixados) \
             VALUES \
               ('u-loc', 'itens/proj/local.md', 2, ?1, ?2, 0, 'h1', 'd1', '2026-06-01T00:00:00Z', 'local', 0), \
               ('u-upd', 'itens/proj/atualizando.md', 20, ?1, ?2, 0, 'h2', 'd1', '2026-06-01T00:00:00Z', 'baixando', 1), \
               ('u-rem', 'itens/proj/remoto.pdf', 1234, ?1, ?2, 0, 'h3', 'd1', '2026-06-01T00:00:00Z', 'remoto', 0), \
               ('u-sub', 'itens/proj/sub-virtual/deep.txt', 20, ?1, ?2, 0, 'h4', 'd1', '2026-06-01T00:00:00Z', 'baixando', 1), \
               ('u-dup', 'itens/proj/pasta-local/extra.txt', 20, ?1, ?2, 0, 'h5', 'd1', '2026-06-01T00:00:00Z', 'remoto', 0)",
            rusqlite::params![sha, chunks],
        )
        .unwrap();

        // Raiz filtra .atelier-versoes e .atelier-staging
        let res_raiz = explorar(&raiz, "").unwrap();
        let nomes_raiz: Vec<&str> = res_raiz["entradas"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["nome"].as_str())
            .collect();
        assert!(!nomes_raiz.contains(&".atelier-versoes"));
        assert!(!nomes_raiz.contains(&".atelier-staging"));

        // Merge em itens/proj
        let res = explorar_com_manifesto(&raiz, "itens/proj", Some(&conn)).unwrap();
        let entradas = res["entradas"].as_array().unwrap();
        let por_nome = |n: &str| entradas.iter().find(|e| e["nome"] == n);

        assert!(por_nome("rascunho.tmp").is_none());
        assert!(por_nome("dl.part").is_none());
        assert!(por_nome("zip.parcial").is_none());

        // pasta-local não duplica
        assert_eq!(
            entradas.iter().filter(|e| e["nome"] == "pasta-local").count(),
            1
        );
        // sub-virtual sintetizada
        let sv = por_nome("sub-virtual").expect("subpasta virtual");
        assert_eq!(sv["pasta"], true);
        assert_eq!(sv["remoto"], true);
        assert_eq!(sv["baixando"], false);

        // local.md local
        let loc = por_nome("local.md").unwrap();
        assert_eq!(loc["remoto"], false);
        assert_eq!(loc["baixando"], false);
        assert_eq!(loc["arquivo_uuid"], "u-loc");

        // atualizando.md em disco mas baixando nova versão
        let upd = por_nome("atualizando.md").unwrap();
        assert_eq!(upd["remoto"], false);
        assert_eq!(upd["baixando"], true);
        assert_eq!(upd["progresso_pct"], 50);

        // remoto.pdf só no manifesto
        let rem = por_nome("remoto.pdf").unwrap();
        assert_eq!(rem["remoto"], true);
        assert_eq!(rem["baixando"], false);
        assert_eq!(rem["tamanho"], 1234);
        assert_eq!(rem["arquivo_uuid"], "u-rem");

        // Pasta que NÃO existe no disco mas existe no manifesto lista entradas virtuais (sem 404)
        let res_virt =
            explorar_com_manifesto(&raiz, "itens/proj/sub-virtual", Some(&conn)).unwrap();
        let ents_virt = res_virt["entradas"].as_array().unwrap();
        assert_eq!(ents_virt.len(), 1);
        assert_eq!(ents_virt[0]["nome"], "deep.txt");
        assert_eq!(ents_virt[0]["remoto"], true);
        assert_eq!(ents_virt[0]["baixando"], true);
        assert_eq!(ents_virt[0]["progresso_pct"], 50);

        // Pasta que não existe nem no disco nem no manifesto retorna 404
        assert!(matches!(
            explorar_com_manifesto(&raiz, "itens/inexistente", Some(&conn)),
            Err(Erro::NaoEncontrado(_))
        ));

        let _ = std::fs::remove_dir_all(&base);
    }
}
