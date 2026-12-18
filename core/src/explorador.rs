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
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Garante que `caminho` está dentro de `raiz` (os dois canônicos). Devolve o caminho canônico. As exceções são o
/// arquivo de pedidos ao atelier (`~/atelier/pedidos-ao-atelier.md`) e o `config.toml` (`~/atelier/config.toml`),
/// abertos para leitura e edição dentro do próprio app.
pub fn dentro(raiz: &Path, caminho: &Path) -> Result<PathBuf, Erro> {
    let r = raiz.canonicalize().map_err(|e| Erro::Invalido(format!("bancada inacessível: {e}")))?;
    let c = caminho.canonicalize().map_err(|_| Erro::NaoEncontrado(format!("{}", caminho.display())))?;
    let pedidos = crate::bancada::pasta_atelier().join("pedidos-ao-atelier.md").canonicalize().ok();
    let config = crate::bancada::arquivo_config().canonicalize().ok();
    if !c.starts_with(&r) && pedidos.as_ref() != Some(&c) && config.as_ref() != Some(&c) {
        return Err(Erro::Invalido("fora da bancada: o explorador só mostra arquivos da bancada aberta".into()));
    }
    Ok(sem_prefixo(c))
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
    b.bancada_ativa().map(|x| PathBuf::from(x.caminho)).ok_or(Erro::Invalido("nenhuma bancada aberta".into()))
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

/// `GET /api/explorar?caminho=<pasta>` → entradas (pastas primeiro).
pub async fn explorar(State(b): State<Banco>, Query(q): Query<HashMap<String, String>>) -> Result<Json<Value>, Erro> {
    let raiz = raiz(&b)?;
    let dir = dentro(&raiz, &caminho_de(&q)?)?;
    if !dir.is_dir() {
        return Err(Erro::Invalido("não é uma pasta".into()));
    }
    let mut lista: Vec<Value> = std::fs::read_dir(&dir)
        .map_err(|e| Erro::Invalido(e.to_string()))?
        .filter_map(|e| e.ok())
        // os comentários de um arquivo (`x.md.comentarios.json`) aparecem no próprio arquivo, não na lista
        .filter(|e| !e.file_name().to_string_lossy().ends_with(crate::comentarios::SUFIXO))
        .map(|e| {
            let meta = e.metadata().ok();
            let nome = e.file_name().to_string_lossy().into_owned();
            let pasta = meta.as_ref().is_some_and(|m| m.is_dir());
            json!({
                "nome": nome,
                "caminho": e.path(),
                "pasta": pasta,
                "tamanho": meta.as_ref().map(|m| m.len()).unwrap_or(0),
                "modificado": meta.and_then(|m| m.modified().ok()).map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%dT%H:%M:%S%:z").to_string()),
                "especie": if pasta { "pasta" } else { espécie(&nome) },
            })
        })
        .collect();
    lista.sort_by(|a, b| {
        b["pasta"].as_bool().cmp(&a["pasta"].as_bool()).then_with(|| {
            a["nome"].as_str().unwrap_or("").to_lowercase().cmp(&b["nome"].as_str().unwrap_or("").to_lowercase())
        })
    });
    let pai = dir.parent().filter(|p| p.starts_with(sem_prefixo(raiz.canonicalize().unwrap_or_default()))).map(Path::to_path_buf);
    Ok(Json(json!({ "caminho": dir, "pai": pai, "raiz_bancada": raiz, "entradas": lista })))
}

/// `GET /api/arquivo?caminho=<arquivo>` → o conteúdo, com o tipo certo. HTML (e SVG) vêm com CSP `sandbox`:
/// se o arquivo tiver script, ele roda isolado, sem acesso ao atelier.
pub async fn arquivo(State(b): State<Banco>, Query(q): Query<HashMap<String, String>>) -> Response {
    let r = (|| -> Result<(PathBuf, String), Erro> {
        let raiz = raiz(&b)?;
        let p = dentro(&raiz, &caminho_de(&q)?)?;
        if !p.is_file() {
            return Err(Erro::Invalido("não é um arquivo".into()));
        }
        let tipo = mime_guess::from_path(&p).first_or_octet_stream().essence_str().to_string();
        Ok((p, tipo))
    })();
    match r {
        Ok((p, tipo)) => servir(p, tipo).await,
        Err(e) => e.into_response(),
    }
}

/// `GET /api/arquivo/miniatura?caminho=<imagem>&lado=<px>` → a imagem pequena (miniatura.rs); a que não dá para reduzir
/// (SVG, AVIF) vai como é.
pub async fn miniatura(State(b): State<Banco>, Query(q): Query<HashMap<String, String>>) -> Response {
    let p = match raiz(&b).and_then(|r| dentro(&r, &caminho_de(&q)?)) {
        Ok(p) if p.is_file() && espécie(&p.to_string_lossy()) == "imagem" => p,
        Ok(_) => return Erro::Invalido("não é uma imagem".into()).into_response(),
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

/// `GET /api/ver/<bancada em hex>/<caminho relativo>`: o arquivo pelo caminho. Só de uma bancada conhecida e só de
/// dentro dela. HTML com `?comentar=1` ganha o script de comentar (selecionar um trecho e comentar).
pub async fn ver(axum::extract::Path((banc, resto)): axum::extract::Path<(String, String)>, Query(q): Query<HashMap<String, String>>) -> Response {
    let r = (|| -> Result<(PathBuf, String), Erro> {
        let caminho = de_hex(&banc).ok_or(Erro::Invalido("bancada inválida".into()))?;
        let cfg = crate::bancada::carregar();
        let b = cfg.bancadas.iter().find(|x| crate::bancada::mesmo_caminho(&x.caminho, &caminho)).ok_or(Erro::NaoEncontrado("bancada".into()))?;
        let raiz = PathBuf::from(&b.caminho);
        let p = dentro(&raiz, &raiz.join(resto.replace('/', std::path::MAIN_SEPARATOR_STR)))?;
        if !p.is_file() {
            return Err(Erro::NaoEncontrado(resto.clone()));
        }
        let tipo = mime_guess::from_path(&p).first_or_octet_stream().essence_str().to_string();
        Ok((p, tipo))
    })();
    let (p, tipo) = match r {
        Ok(x) => x,
        Err(e) => return e.into_response(),
    };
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

/// `GET /api/arquivo/info?caminho=` → espécie, tamanho e hora de modificação (com milissegundos, para editar com segurança).
pub async fn info(State(b): State<Banco>, Query(q): Query<HashMap<String, String>>) -> Result<Json<Value>, Erro> {
    let raiz = raiz(&b)?;
    let p = dentro(&raiz, &caminho_de(&q)?)?;
    let nome = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(Json(json!({
        "caminho": p, "nome": nome, "especie": espécie(&nome),
        "tamanho": std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0), "modificado": modificado(&p),
        // pelo caminho: o HTML acha CSS, imagens e scripts relativos
        "ver": url_ver(&raiz, &p),
    })))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nao_sai_da_bancada() {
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
    fn criar_nao_sai_da_bancada() {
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
}
