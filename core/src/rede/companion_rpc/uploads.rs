//! Envio de fotos e arquivos do Companion para uma conversa do PC (`conversa_upload_*`, capacidade
//! `conversa_upload_anexo`).
//!
//! Fluxo: `iniciar` (o servidor gera o `upload_id`) → `chunk` em ordem (512 KiB, SHA-256 de cada um) → `finalizar`
//! (reconfere o SHA-256 total, detecta o tipo pelos bytes e move para `<ws>/conversas/<uuid>/anexos/<nome>`) →
//! `conversa_cmd` `enviar` com o `upload_id` em `anexos_uuids` (o servidor monta o anexo; nada de caminho, base64
//! ou tipo vindo do celular).
//!
//! Garantias:
//! - todo upload fica preso a `(device_pub, workspace_id, conversa_uuid, geração do Bastão)`; outro dispositivo
//!   recebe sempre `upload_invalido`, exista ou não o id (sem oráculo);
//! - o parcial mora fora do workspace (`<pasta_atelier>/uploads-companion/<upload_id>.parcial`): nada aparece no
//!   sync nem no explorador antes de concluir;
//! - revogação do workspace, kill-switch, mudança de geração e expiração apagam parciais e finalizados não
//!   consumidos; o que já foi enviado numa mensagem (consumido) nunca é apagado daqui.

use super::*;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};

/// Inatividade máxima de um upload aberto (renovada a cada chunk aceito).
pub const TTL_INATIVIDADE_UPLOAD_SEGS: i64 = 600;
/// Teto absoluto de vida de um upload aberto, desde o `iniciar`.
pub const TETO_ABSOLUTO_UPLOAD_SEGS: i64 = 3600;
/// Validade de um upload finalizado à espera do `conversa_cmd` que o envia.
pub const TTL_UPLOAD_FINALIZADO_SEGS: i64 = 3600;
/// Uploads abertos (ainda recebendo chunks) ao mesmo tempo por dispositivo.
pub const MAX_UPLOADS_ABERTOS_POR_DISPOSITIVO: usize = 4;
/// Bytes pendentes (abertos + finalizados não enviados) por dispositivo.
pub const MAX_BYTES_PENDENTES_POR_DISPOSITIVO: u64 = 128 * 1024 * 1024;
/// Anexos por mensagem (`anexos_uuids`).
pub const MAX_ANEXOS_POR_MENSAGEM: usize = 10;
/// Pasta dos parciais, dentro da pasta do atelier (fora de qualquer workspace).
pub const PASTA_UPLOADS_COMPANION: &str = "uploads-companion";
/// Tamanho máximo do nome final em bytes (a extensão é preservada).
const MAX_BYTES_NOME_ANEXO: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
enum FaseUpload {
    Aberto { proximo_indice: u64, ultimo_sha_chunk: Option<String> },
    Finalizado { caminho: PathBuf, anexo_tipo: &'static str, mime: String },
    /// Já entrou numa mensagem (`conversa_cmd` reservado com este `request_uuid`): o arquivo é da conversa agora.
    Consumido { caminho: PathBuf, anexo_tipo: &'static str, mime: String, request_uuid: String },
}

#[derive(Clone, Debug)]
struct Upload {
    sessao: SessaoPastaTrabalho,
    nome: String,
    tamanho: u64,
    sha256: String,
    total_chunks: u64,
    criado_em: i64,
    expira_em: i64,
    /// Há I/O em disco em curso fora do mutex (gravação de chunk ou finalização): ninguém mais mexe neste upload
    /// até o commit, e a expiração espera.
    em_curso: bool,
    fase: FaseUpload,
}

impl Upload {
    fn pendente(&self) -> bool {
        matches!(self.fase, FaseUpload::Aberto { .. } | FaseUpload::Finalizado { .. })
    }
}

/// Uploads em memória (um por `upload_id`).
#[derive(Default)]
pub(crate) struct EstadoUploads {
    mapa: Mutex<HashMap<String, Upload>>,
}

fn upload_invalido() -> ErroCompanion {
    ErroCompanion::novo("upload_invalido", "upload desconhecido")
}

/// `upload_id` gerado pelo servidor: 32 hexadecimais minúsculos.
pub fn upload_id_valido(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// SHA-256 em hexadecimal (64), normalizado para minúsculas.
fn normalizar_sha256(s: &str) -> Option<String> {
    let s = s.trim();
    (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

fn renovar_validade(agora: i64, criado_em: i64) -> i64 {
    (agora + TTL_INATIVIDADE_UPLOAD_SEGS).min(criado_em + TETO_ABSOLUTO_UPLOAD_SEGS)
}

fn pasta_parciais(pasta_atelier: &Path) -> PathBuf {
    pasta_atelier.join(PASTA_UPLOADS_COMPANION)
}

fn caminho_parcial(pasta_atelier: &Path, id: &str) -> PathBuf {
    pasta_parciais(pasta_atelier).join(format!("{id}.parcial"))
}

/// Remove um arquivo regular (nunca segue nem apaga o alvo de um symlink).
fn remover_arquivo_regular(p: &Path) {
    if let Ok(m) = std::fs::symlink_metadata(p)
        && (m.is_file() || m.file_type().is_symlink())
    {
        let _ = std::fs::remove_file(p);
    }
}

/// Garante a pasta dos parciais como diretório real (não symlink).
fn preparar_pasta_parciais(pasta_atelier: &Path) -> Result<PathBuf, ErroCompanion> {
    let dir = pasta_parciais(pasta_atelier);
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() && !eh_link_ou_reparse(&m) => {}
        Ok(_) => return Err(ErroCompanion::novo("erro_interno", "pasta de uploads inválida")),
        Err(_) => std::fs::create_dir_all(&dir).map_err(erro_interno)?,
    }
    let m = std::fs::symlink_metadata(&dir).map_err(erro_interno)?;
    if !m.is_dir() || eh_link_ou_reparse(&m) {
        return Err(ErroCompanion::novo("erro_interno", "pasta de uploads inválida"));
    }
    Ok(dir)
}

fn opcoes_escrita_sem_link() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o644).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        o.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    o
}

// ---------- nome, tipo e destino ----------

const NOMES_RESERVADOS_WINDOWS: [&str; 28] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
    "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³",
];

fn sem_pontas(s: &str) -> &str {
    s.trim().trim_start_matches(['.', ' ']).trim_end_matches(['.', ' '])
}

/// Nome seguro para o arquivo final: último segmento, sem controle/`\0`, sem caracteres proibidos no Windows, sem
/// ponto inicial (oculto) nem ponto/espaço final, sem nome reservado do Windows e com até 120 bytes (extensão
/// preservada). Sem nada aproveitável: `anexo-<16 primeiros hex do sha256>`.
pub fn sanitizar_nome_anexo(nome: &str, sha256: &str) -> String {
    let ultimo = nome.rsplit(['/', '\\']).next().unwrap_or("");
    let limpo: String = ultimo
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let reserva = |s: &str| {
        let raiz = s.split('.').next().unwrap_or("").trim_end().to_uppercase();
        NOMES_RESERVADOS_WINDOWS.contains(&raiz.as_str())
    };
    let mut s = limitar_bytes_nome(sem_pontas(&limpo), MAX_BYTES_NOME_ANEXO);
    // o corte pode expor um nome reservado ("CON" + espaços + "a.txt" vira "CON.txt"): confere DEPOIS de cortar,
    // e o `_` entra sem passar do teto (cortando a base de novo, se preciso)
    if reserva(&s) {
        s = limitar_bytes_nome(&format!("_{s}"), MAX_BYTES_NOME_ANEXO);
    }
    if s.is_empty() || s == "." || s == ".." {
        let pref: String = sha256.chars().filter(char::is_ascii_hexdigit).take(16).collect();
        return format!("anexo-{}", if pref.is_empty() { "0".repeat(16) } else { pref.to_ascii_lowercase() });
    }
    s
}

fn cortar_em_limite(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut fim = max;
    while !s.is_char_boundary(fim) {
        fim -= 1;
    }
    &s[..fim]
}

fn dividir_extensao(nome: &str) -> (&str, &str) {
    match nome.rfind('.') {
        Some(i) if i > 0 && nome.len() - i <= 17 => (&nome[..i], &nome[i..]),
        _ => (nome, ""),
    }
}

fn limitar_bytes_nome(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let (base, ext) = dividir_extensao(s);
    let base = sem_pontas(cortar_em_limite(base, max.saturating_sub(ext.len())));
    if base.is_empty() {
        return String::new();
    }
    format!("{base}{ext}")
}

/// Tipo do anexo pelos **bytes** (nunca pelo `mime` do celular): PNG, JPEG, GIF e WebP são `imagem` com o MIME
/// real; todo o resto (SVG, HEIC, PDF, texto, zip...) é `arquivo`, com uma dica segura de MIME.
pub fn detectar_tipo_anexo(cabeca: &[u8], nome: &str) -> (&'static str, String) {
    if let Some(m) = crate::conversa::mime_imagem_por_magica(cabeca) {
        return ("imagem", m.to_string());
    }
    if cabeca.starts_with(b"%PDF-") {
        return ("arquivo", "application/pdf".into());
    }
    let palpite = mime_guess::from_path(nome).first().map(|m| m.essence_str().to_string());
    let segura = palpite.filter(|m| {
        let m = m.as_str();
        matches!(
            m,
            "application/zip"
                | "application/json"
                | "application/gzip"
                | "application/x-tar"
                | "application/x-7z-compressed"
                | "application/epub+zip"
                | "application/msword"
                | "application/vnd.ms-excel"
                | "application/vnd.ms-powerpoint"
                | "text/plain"
                | "text/markdown"
                | "text/csv"
                | "image/heic"
                | "image/heif"
                | "image/avif"
        ) || m.starts_with("application/vnd.openxmlformats-officedocument.")
            || m.starts_with("application/vnd.oasis.opendocument.")
            || m.starts_with("audio/")
            || m.starts_with("video/")
    });
    // `application/pdf` fica fora da lista: só leva essa dica o que começa com `%PDF-` (acima)
    if let Some(m) = segura {
        return ("arquivo", m);
    }
    if cabeca.starts_with(b"PK\x03\x04") {
        return ("arquivo", "application/zip".into());
    }
    ("arquivo", "application/octet-stream".into())
}

/// `<ws>/conversas/<uuid>/anexos`, criando o que faltar, recusando symlink/reparse point em qualquer nível e
/// conferindo que o caminho canônico é exatamente o esperado.
pub fn preparar_pasta_anexos(workspace: &Path, conversa_uuid: &str) -> Result<PathBuf, ErroCompanion> {
    let invalida = || ErroCompanion::novo("pasta_anexos_invalida", "a pasta de anexos da conversa é inválida");
    let u = conversa_uuid.trim();
    if u.is_empty() || u == "." || u == ".." || u.contains(['/', '\\', ':', '\0']) {
        return Err(invalida());
    }
    let ws_canon = workspace.canonicalize().map_err(erro_interno)?;
    let mut atual = workspace.to_path_buf();
    for seg in ["conversas", u, "anexos"] {
        atual.push(seg);
        match std::fs::symlink_metadata(&atual) {
            Ok(m) if m.is_dir() && !eh_link_ou_reparse(&m) => {}
            Ok(_) => return Err(invalida()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match std::fs::create_dir(&atual) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(erro_interno(e)),
            },
            Err(e) => return Err(erro_interno(e)),
        }
        let m = std::fs::symlink_metadata(&atual).map_err(erro_interno)?;
        if !m.is_dir() || eh_link_ou_reparse(&m) {
            return Err(invalida());
        }
    }
    let canon = atual.canonicalize().map_err(erro_interno)?;
    if canon != ws_canon.join("conversas").join(u).join("anexos") {
        return Err(invalida());
    }
    Ok(canon)
}

/// Move o parcial para `pasta/nome` (colisão: ` (2)`, ` (3)`...). Reserva o nome com `create_new` (sem seguir
/// symlink, `0o644`); sem `rename` possível (outra partição, arquivo aberto no Windows), copia + fsync + remove.
fn mover_para_destino(parcial: &Path, pasta: &Path, nome: &str) -> Result<PathBuf, ErroCompanion> {
    // os dados do parcial vão ao disco antes do `rename` (um desligamento logo depois não deixa um anexo truncado)
    abrir_parcial_escrita(parcial).and_then(|f| f.sync_all()).map_err(erro_interno)?;
    let (base, ext) = dividir_extensao(nome);
    for n in 1..=999u32 {
        let candidato = if n == 1 { nome.to_string() } else { format!("{base} ({n}){ext}") };
        let destino = pasta.join(&candidato);
        let mut o = opcoes_escrita_sem_link();
        o.create_new(true);
        match o.open(&destino) {
            Ok(mut reserva) => {
                if std::fs::rename(parcial, &destino).is_err() {
                    let copiar = (|| -> std::io::Result<()> {
                        let mut origem = abrir_parcial_leitura(parcial)?;
                        std::io::copy(&mut origem, &mut reserva)?;
                        reserva.sync_all()
                    })();
                    if let Err(e) = copiar {
                        drop(reserva);
                        remover_arquivo_regular(&destino);
                        return Err(erro_interno(e));
                    }
                    remover_arquivo_regular(parcial);
                }
                return Ok(destino);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(erro_interno(e)),
        }
    }
    Err(ErroCompanion::novo("erro_interno", "nomes demais iguais na pasta de anexos"))
}

/// Confere a lista `anexos_uuids` de um `conversa_cmd` `enviar`: até 10, formato do servidor, sem repetidos.
pub fn validar_ids_anexos(ids: &[String]) -> Result<(), ErroCompanion> {
    if ids.len() > MAX_ANEXOS_POR_MENSAGEM {
        return Err(ErroCompanion::novo(
            "anexos_demais",
            format!("no máximo {MAX_ANEXOS_POR_MENSAGEM} anexos por mensagem"),
        ));
    }
    let mut vistos = std::collections::HashSet::new();
    for id in ids {
        if !upload_id_valido(id) {
            return Err(ErroCompanion::novo("anexo_id_invalido", "identificador de anexo inválido"));
        }
        if !vistos.insert(id.as_str()) {
            return Err(ErroCompanion::novo("anexo_id_invalido", "o mesmo anexo aparece duas vezes"));
        }
    }
    Ok(())
}

// ---------- estado ----------

/// Uploads tirados do mapa: os arquivos que deixaram em disco são apagados **fora** do mutex.
#[must_use]
struct Descartados(Vec<PathBuf>);

impl Descartados {
    fn apagar(self) -> usize {
        let n = self.0.len();
        for p in self.0 {
            remover_arquivo_regular(&p);
        }
        n
    }
}

/// O que um upload deixou em disco (parcial ou arquivo final ainda não enviado).
fn arquivo_pendente(pasta_atelier: &Path, id: &str, up: &Upload) -> Option<PathBuf> {
    match &up.fase {
        FaseUpload::Aberto { .. } => Some(caminho_parcial(pasta_atelier, id)),
        FaseUpload::Finalizado { caminho, .. } => Some(caminho.clone()),
        FaseUpload::Consumido { .. } => None,
    }
}

/// Abre o parcial sem seguir link e confere, pelo próprio descritor, que é um arquivo regular (no Windows o
/// `FILE_FLAG_OPEN_REPARSE_POINT` abre o reparse point em si, sem recusar: a checagem fecha essa porta).
fn conferir_regular(f: std::fs::File) -> std::io::Result<std::fs::File> {
    let m = f.metadata()?;
    if !m.is_file() || eh_link_ou_reparse(&m) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "o parcial não é um arquivo regular"));
    }
    Ok(f)
}

fn abrir_parcial_leitura(p: &Path) -> std::io::Result<std::fs::File> {
    conferir_regular(abrir_sem_seguir_link(p)?)
}

fn abrir_parcial_escrita(p: &Path) -> std::io::Result<std::fs::File> {
    conferir_regular(opcoes_escrita_sem_link().open(p)?)
}

fn erro_ocupado() -> ErroCompanion {
    ErroCompanion::novo("upload_ocupado", "este envio já tem uma operação em curso: tente de novo")
}

/// Lê o parcial inteiro em streaming: `(sha256, primeiros 16 bytes, bytes lidos)`.
fn conferir_parcial(parcial: &Path) -> std::io::Result<(String, Vec<u8>, u64)> {
    let mut f = abrir_parcial_leitura(parcial)?;
    let mut h = Sha256::new();
    let mut cabeca = Vec::with_capacity(16);
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if cabeca.len() < 16 {
            let falta = (16 - cabeca.len()).min(n);
            cabeca.extend_from_slice(&buf[..falta]);
        }
        h.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex(&h.finalize()), cabeca, total))
}

impl EstadoCompanion {
    fn uploads(&self) -> std::sync::MutexGuard<'_, HashMap<String, Upload>> {
        self.uploads.mapa.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tira do mapa os uploads que casam com `pred`; devolve os arquivos a apagar (depois de soltar o mutex).
    fn descartar_trancado(&self, g: &mut HashMap<String, Upload>, pred: impl Fn(&Upload) -> bool) -> Descartados {
        let ids: Vec<String> = g.iter().filter(|(_, u)| pred(u)).map(|(id, _)| id.clone()).collect();
        let mut arquivos = Vec::with_capacity(ids.len());
        for id in &ids {
            if let Some(up) = g.remove(id)
                && let Some(p) = arquivo_pendente(&self.pasta_atelier, id, &up)
            {
                arquivos.push(p);
            }
        }
        Descartados(arquivos)
    }

    /// Descarta sob o mutex, apaga fora dele. Devolve quantos uploads saíram.
    fn descartar_se(&self, pred: impl Fn(&Upload) -> bool) -> usize {
        let d = {
            let mut g = self.uploads();
            self.descartar_trancado(&mut g, pred)
        };
        d.apagar()
    }

    /// Expirados saem (apagando parcial/final não enviado) e parciais órfãos somem do disco. A varredura da pasta e
    /// as remoções rodam fora do mutex; só a conferência "este id ainda está vivo?" é feita sob ele.
    pub(crate) fn faxinar_uploads(&self) {
        let agora = agora_unix();
        // um upload com I/O em curso não expira no meio: quem o conduz comita ou desiste
        self.descartar_se(|u| u.expira_em <= agora && !u.em_curso);
        let dir = pasta_parciais(&self.pasta_atelier);
        let Ok(m) = std::fs::symlink_metadata(&dir) else { return };
        if !m.is_dir() || eh_link_ou_reparse(&m) {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        let candidatos: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let nome = e.file_name().to_string_lossy().to_string();
                nome.strip_suffix(".parcial").map(|id| (id.to_string(), e.path()))
            })
            .collect();
        if candidatos.is_empty() {
            return;
        }
        let orfaos: Vec<PathBuf> = {
            let g = self.uploads();
            candidatos.into_iter().filter(|(id, _)| !g.contains_key(id)).map(|(_, p)| p).collect()
        };
        Descartados(orfaos).apagar();
    }

    /// Kill-switch: descarta todos os uploads pendentes.
    pub(crate) fn descartar_todos_uploads(&self) -> usize {
        self.descartar_se(Upload::pendente)
    }

    /// Revogação: descarta os uploads pendentes deste dispositivo nos workspaces revogados.
    pub(crate) fn descartar_uploads_se(&self, par_pub: &[u8; 32], revogado: &impl Fn(&str) -> bool) -> usize {
        self.descartar_se(|u| u.pendente() && &u.sessao.device_pub == par_pub && revogado(&u.sessao.workspace_id))
    }

    /// Workspace parado/removido nesta máquina: descarta os uploads pendentes dele, de qualquer dispositivo,
    /// conectado ou não.
    pub(crate) fn descartar_uploads_do_workspace(&self, workspace_id: &str) -> usize {
        self.descartar_se(|u| u.pendente() && u.sessao.workspace_id == workspace_id)
    }

    /// Dispositivos com algum upload pendente (para a revogação vinda do log alcançar quem não está conectado).
    pub(crate) fn dispositivos_com_uploads(&self) -> Vec<[u8; 32]> {
        let mut v: Vec<[u8; 32]> =
            self.uploads().values().filter(|u| u.pendente()).map(|u| u.sessao.device_pub).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Workspaces com upload pendente deste dispositivo.
    pub(crate) fn workspaces_com_uploads(&self, par_pub: &[u8; 32]) -> Vec<String> {
        let mut v: Vec<String> = self
            .uploads()
            .values()
            .filter(|u| u.pendente() && &u.sessao.device_pub == par_pub)
            .map(|u| u.sessao.workspace_id.clone())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Uploads pendentes (abertos ou finalizados não enviados) de todos os dispositivos (testes).
    pub fn uploads_pendentes(&self) -> usize {
        self.uploads().values().filter(|u| u.pendente()).count()
    }

    /// Esquece todo o estado de uploads em memória, como um reinício do PC (testes). Não apaga arquivo nenhum.
    #[doc(hidden)]
    pub fn esquecer_estado_uploads_para_teste(&self) {
        self.uploads().clear();
    }

    fn descartar_upload(&self, id: &str) {
        let arquivo = {
            let mut g = self.uploads();
            g.remove(id).and_then(|up| arquivo_pendente(&self.pasta_atelier, id, &up))
        };
        if let Some(p) = arquivo {
            remover_arquivo_regular(&p);
        }
    }

    /// Cópia do upload `id`, só para o dono; para qualquer outro (ou id malformado/inexistente): `upload_invalido`.
    fn upload_do_dono(&self, id: &str, device_pub: &[u8; 32]) -> Result<Upload, ErroCompanion> {
        if !upload_id_valido(id) {
            return Err(upload_invalido());
        }
        self.uploads()
            .get(id)
            .filter(|u| &u.sessao.device_pub == device_pub)
            .cloned()
            .ok_or_else(upload_invalido)
    }

    /// `(proximo_indice, total_chunks)` de um upload aberto do dono (para o app ressincronizar depois de um erro).
    fn progresso_upload(&self, id: &str, device_pub: &[u8; 32]) -> Option<(u64, u64)> {
        let up = self.upload_do_dono(id, device_pub).ok()?;
        match up.fase {
            FaseUpload::Aberto { proximo_indice, .. } => Some((proximo_indice, up.total_chunks)),
            _ => None,
        }
    }

    /// Abre (ou retoma) um upload. Devolve `(upload_id, proximo_indice, total_chunks, expira_em)`.
    fn abrir_upload(
        &self,
        sessao: &SessaoPastaTrabalho,
        nome: &str,
        tamanho: u64,
        sha256: &str,
    ) -> Result<(String, u64, u64, i64), ErroCompanion> {
        self.faxinar_uploads();
        preparar_pasta_parciais(&self.pasta_atelier)?;
        let agora = agora_unix();
        let mut g = self.uploads();
        // o Bastão mudou de geração: o que era da geração anterior nesta conversa cai
        let velhos = self.descartar_trancado(&mut g, |u| {
            u.pendente()
                && u.sessao.device_pub == sessao.device_pub
                && u.sessao.workspace_id == sessao.workspace_id
                && u.sessao.conversa_uuid == sessao.conversa_uuid
                && u.sessao.geracao != sessao.geracao
        });
        let resultado = self.abrir_upload_trancado(&mut g, agora, sessao, nome, tamanho, sha256);
        drop(g);
        velhos.apagar();
        resultado
    }

    fn abrir_upload_trancado(
        &self,
        g: &mut HashMap<String, Upload>,
        agora: i64,
        sessao: &SessaoPastaTrabalho,
        nome: &str,
        tamanho: u64,
        sha256: &str,
    ) -> Result<(String, u64, u64, i64), ErroCompanion> {
        // retomada: mesmo arquivo, mesma conversa, mesma geração, parcial ainda vivo
        let retomar = g
            .iter()
            .find(|(_, u)| {
                &u.sessao == sessao
                    && u.sha256 == sha256
                    && u.tamanho == tamanho
                    && matches!(u.fase, FaseUpload::Aberto { .. })
            })
            .map(|(id, u)| (id.clone(), u.em_curso));
        if let Some((id, em_curso)) = retomar {
            if em_curso {
                return Err(erro_ocupado());
            }
            let parcial_ok = std::fs::symlink_metadata(caminho_parcial(&self.pasta_atelier, &id))
                .is_ok_and(|m| m.is_file() && !eh_link_ou_reparse(&m));
            if parcial_ok {
                let up = g.get_mut(&id).expect("acabou de ser achado");
                up.expira_em = renovar_validade(agora, up.criado_em);
                up.nome = nome.to_string();
                let FaseUpload::Aberto { proximo_indice, .. } = up.fase else { unreachable!() };
                return Ok((id, proximo_indice, up.total_chunks, up.expira_em));
            }
            g.remove(&id);
        }
        let do_dispositivo = || g.values().filter(|u| u.sessao.device_pub == sessao.device_pub);
        let abertos = do_dispositivo().filter(|u| matches!(u.fase, FaseUpload::Aberto { .. })).count();
        if abertos >= MAX_UPLOADS_ABERTOS_POR_DISPOSITIVO {
            return Err(ErroCompanion::novo(
                "uploads_demais",
                format!("no máximo {MAX_UPLOADS_ABERTOS_POR_DISPOSITIVO} envios abertos por celular"),
            ));
        }
        let pendentes: u64 = do_dispositivo().filter(|u| u.pendente()).map(|u| u.tamanho).sum();
        if pendentes.saturating_add(tamanho) > MAX_BYTES_PENDENTES_POR_DISPOSITIVO {
            return Err(ErroCompanion::novo(
                "uploads_demais",
                format!(
                    "envios pendentes passariam de {} MiB neste celular",
                    MAX_BYTES_PENDENTES_POR_DISPOSITIVO / (1024 * 1024)
                ),
            ));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        // só cria o arquivo vazio (sem dados): a faxina de órfãos confere o mapa sob o mesmo mutex
        let mut o = opcoes_escrita_sem_link();
        o.create_new(true);
        o.open(caminho_parcial(&self.pasta_atelier, &id)).map_err(erro_interno)?;
        let total = tamanho.div_ceil(TAMANHO_CHUNK_COMPANION).max(1);
        let expira_em = renovar_validade(agora, agora);
        g.insert(
            id.clone(),
            Upload {
                sessao: sessao.clone(),
                nome: nome.to_string(),
                tamanho,
                sha256: sha256.to_string(),
                total_chunks: total,
                criado_em: agora,
                expira_em,
                em_curso: false,
                fase: FaseUpload::Aberto { proximo_indice: 0, ultimo_sha_chunk: None },
            },
        );
        Ok((id, 0, total, expira_em))
    }

    /// Grava o chunk `indice` (já conferido contra `sha_chunk`). Devolve `(proximo_indice, total_chunks)`.
    ///
    /// A gravação em disco roda **fora** do mutex global: o upload fica marcado `em_curso` (outro chunk, finalizar
    /// ou retomar desse mesmo upload recebem `upload_ocupado`) e o `proximo_indice` só avança no commit, sob o mutex.
    fn gravar_chunk(
        &self,
        id: &str,
        device_pub: &[u8; 32],
        indice: u64,
        sha_chunk: &str,
        dados: &[u8],
    ) -> Result<(u64, u64), ErroCompanion> {
        let agora = agora_unix();
        let (inicio, esperado) = {
            let mut g = self.uploads();
            let Some(up) = g.get_mut(id).filter(|u| &u.sessao.device_pub == device_pub) else {
                return Err(upload_invalido());
            };
            if up.em_curso {
                return Err(erro_ocupado());
            }
            if up.expira_em <= agora {
                let up = g.remove(id).expect("existe");
                let arquivo = arquivo_pendente(&self.pasta_atelier, id, &up);
                drop(g);
                if let Some(p) = arquivo {
                    remover_arquivo_regular(&p);
                }
                return Err(ErroCompanion::novo("upload_expirado", "o envio expirou: comece de novo"));
            }
            let FaseUpload::Aberto { proximo_indice, ultimo_sha_chunk } = &up.fase else {
                return Err(ErroCompanion::novo("upload_ja_finalizado", "este envio já foi finalizado"));
            };
            let proximo_indice = *proximo_indice;
            // repetição do último chunk aceito (a resposta se perdeu): idempotente
            if repete_ultimo_chunk(indice, proximo_indice) && ultimo_sha_chunk.as_deref() == Some(sha_chunk) {
                up.expira_em = renovar_validade(agora, up.criado_em);
                return Ok((proximo_indice, up.total_chunks));
            }
            if indice != proximo_indice {
                return Err(ErroCompanion::novo(
                    "indice_invalido",
                    format!("chunk fora de ordem: esperado {proximo_indice}"),
                ));
            }
            let Some(inicio) = indice.checked_mul(TAMANHO_CHUNK_COMPANION) else {
                return Err(ErroCompanion::novo("indice_invalido", "índice de chunk fora do arquivo"));
            };
            let esperado = if indice.saturating_add(1) < up.total_chunks {
                TAMANHO_CHUNK_COMPANION
            } else {
                up.tamanho.saturating_sub(inicio)
            };
            if dados.len() as u64 != esperado || inicio.saturating_add(esperado) > up.tamanho {
                return Err(ErroCompanion::novo(
                    "tamanho_chunk_invalido",
                    format!("o chunk {indice} deveria ter {esperado} bytes"),
                ));
            }
            up.em_curso = true;
            (inicio, esperado)
        };
        let parcial = caminho_parcial(&self.pasta_atelier, id);
        let gravar = (|| -> std::io::Result<()> {
            let mut f = abrir_parcial_escrita(&parcial)?;
            f.seek(SeekFrom::Start(inicio))?;
            f.write_all(dados)?;
            f.set_len(inicio + esperado)
        })();
        let mut g = self.uploads();
        let Some(up) = g.get_mut(id) else {
            // descartado durante a gravação (cancelamento, revogação, kill-switch, geração nova)
            drop(g);
            remover_arquivo_regular(&parcial);
            return Err(upload_invalido());
        };
        up.em_curso = false;
        gravar.map_err(erro_interno)?;
        let FaseUpload::Aberto { proximo_indice, ultimo_sha_chunk } = &mut up.fase else {
            return Err(ErroCompanion::novo("erro_interno", "estado inesperado do envio"));
        };
        *proximo_indice = indice + 1;
        *ultimo_sha_chunk = Some(sha_chunk.to_string());
        let proximo = *proximo_indice;
        up.expira_em = renovar_validade(agora, up.criado_em);
        Ok((proximo, up.total_chunks))
    }

    /// Reconfere o SHA-256 total e move o parcial para `pasta_anexos`. Devolve o upload já finalizado.
    ///
    /// A leitura (até 64 MiB) e a mudança de pasta (`rename` ou cópia + `fsync`) rodam **fora** do mutex global,
    /// com o upload marcado `em_curso`. No commit, se o upload foi descartado no meio (revogação, kill-switch,
    /// geração nova, cancelamento), o arquivo recém-movido é apagado e a resposta é erro.
    fn finalizar_upload(&self, id: &str, device_pub: &[u8; 32], pasta_anexos: &Path) -> Result<Upload, ErroCompanion> {
        let agora = agora_unix();
        let up = {
            let mut g = self.uploads();
            let Some(up) = g.get_mut(id).filter(|u| &u.sessao.device_pub == device_pub) else {
                return Err(upload_invalido());
            };
            if up.em_curso {
                return Err(erro_ocupado());
            }
            if up.expira_em <= agora {
                let up = g.remove(id).expect("existe");
                let arquivo = arquivo_pendente(&self.pasta_atelier, id, &up);
                drop(g);
                if let Some(p) = arquivo {
                    remover_arquivo_regular(&p);
                }
                return Err(ErroCompanion::novo("upload_expirado", "o envio expirou: comece de novo"));
            }
            let FaseUpload::Aberto { proximo_indice, .. } = up.fase else {
                return Err(ErroCompanion::novo("upload_ja_finalizado", "este envio já foi finalizado"));
            };
            if proximo_indice != up.total_chunks {
                return Err(ErroCompanion::novo(
                    "upload_incompleto",
                    format!("faltam chunks: recebidos {proximo_indice} de {}", up.total_chunks),
                ));
            }
            up.em_curso = true;
            up.clone()
        };
        let parcial = caminho_parcial(&self.pasta_atelier, id);
        // falha antes do commit: o upload sai do mapa (se ainda estiver lá) e o parcial é apagado
        let desistir = |e: ErroCompanion| {
            self.uploads().remove(id);
            remover_arquivo_regular(&parcial);
            Err(e)
        };
        let (sha, cabeca, lidos) = match conferir_parcial(&parcial) {
            Ok(v) => v,
            Err(e) => return desistir(erro_interno(e)),
        };
        if lidos != up.tamanho || sha != up.sha256 {
            return desistir(ErroCompanion::novo(
                "sha_divergente",
                "o arquivo recebido não confere com o SHA-256 anunciado: envie de novo",
            ));
        }
        let (anexo_tipo, mime) = detectar_tipo_anexo(&cabeca, &up.nome);
        let destino = match mover_para_destino(&parcial, pasta_anexos, &up.nome) {
            Ok(d) => d,
            Err(e) => {
                // o parcial continua íntegro: devolve o upload ao estado aberto para uma nova tentativa
                if let Some(u) = self.uploads().get_mut(id) {
                    u.em_curso = false;
                    return Err(e);
                }
                remover_arquivo_regular(&parcial);
                return Err(e);
            }
        };
        let mut g = self.uploads();
        let Some(u) = g.get_mut(id) else {
            drop(g);
            remover_arquivo_regular(&destino);
            return Err(upload_invalido());
        };
        u.em_curso = false;
        u.nome = destino.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        u.fase = FaseUpload::Finalizado { caminho: destino, anexo_tipo, mime };
        u.expira_em = agora_unix() + TTL_UPLOAD_FINALIZADO_SEGS;
        Ok(u.clone())
    }

    /// Depois que o `conversa_cmd` `enviar` foi **reservado** (`reservar_rpc_request` → `Reservado`), resolve e
    /// consome numa única seção crítica os `upload_id` de `anexos_uuids`: todos precisam estar finalizados, ser deste
    /// dispositivo/workspace/conversa/geração, dentro da validade e com o arquivo íntegro; só então **todos** passam
    /// a `Consumido { request_uuid }` (não expiram nem são apagados daqui). Qualquer falha não consome nenhum.
    /// Devolve os anexos que o servidor monta (tipo, nome, caminho, tamanho, mime).
    pub(crate) fn reservar_e_consumir_anexos(
        &self,
        device_pub: &[u8; 32],
        workspace_id: &str,
        conversa_uuid: &str,
        geracao: i64,
        ids: &[String],
        request_uuid: &str,
    ) -> Result<Vec<Value>, ErroCompanion> {
        validar_ids_anexos(ids)?;
        let agora = agora_unix();
        let mut g = self.uploads();
        let mut anexos = Vec::with_capacity(ids.len());
        let mut cair: Vec<String> = Vec::new();
        let mut falha: Option<ErroCompanion> = None;
        for id in ids {
            let Some(up) = g.get(id).filter(|u| &u.sessao.device_pub == device_pub) else {
                falha = Some(upload_invalido());
                break;
            };
            if up.sessao.workspace_id != workspace_id || up.sessao.conversa_uuid != conversa_uuid {
                falha = Some(upload_invalido());
                break;
            }
            if up.sessao.geracao != geracao {
                if up.pendente() && !up.em_curso {
                    cair.push(id.clone());
                }
                falha = Some(ErroCompanion::novo(
                    "geracao_divergente",
                    "o Bastão da conversa mudou: envie o anexo de novo",
                ));
                break;
            }
            if up.em_curso {
                falha = Some(ErroCompanion::novo("upload_incompleto", "o anexo ainda não foi finalizado"));
                break;
            }
            let (caminho, anexo_tipo, mime) = match &up.fase {
                FaseUpload::Aberto { .. } => {
                    falha = Some(ErroCompanion::novo("upload_incompleto", "o anexo ainda não foi finalizado"));
                    break;
                }
                FaseUpload::Consumido { request_uuid: r, .. } if r != request_uuid => {
                    falha =
                        Some(ErroCompanion::novo("anexo_ja_enviado", "este anexo já foi enviado em outra mensagem"));
                    break;
                }
                FaseUpload::Finalizado { caminho, anexo_tipo, mime }
                | FaseUpload::Consumido { caminho, anexo_tipo, mime, .. } => (caminho.clone(), *anexo_tipo, mime.clone()),
            };
            if matches!(up.fase, FaseUpload::Finalizado { .. }) && up.expira_em <= agora {
                cair.push(id.clone());
                falha = Some(ErroCompanion::novo("upload_expirado", "o anexo expirou: envie de novo"));
                break;
            }
            let integro = std::fs::symlink_metadata(&caminho)
                .is_ok_and(|m| m.is_file() && !eh_link_ou_reparse(&m) && m.len() == up.tamanho);
            if !integro {
                falha = Some(ErroCompanion::novo("upload_invalido", "o arquivo do anexo não está mais disponível"));
                break;
            }
            let nome = caminho.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(up.nome.clone());
            anexos.push(json!({
                "tipo": anexo_tipo,
                "nome": nome,
                "caminho": caminho.to_string_lossy(),
                "tamanho": up.tamanho,
                "mime": mime,
            }));
        }
        if let Some(e) = falha {
            let mut arquivos = Vec::new();
            for id in &cair {
                if let Some(up) = g.remove(id)
                    && let Some(p) = arquivo_pendente(&self.pasta_atelier, id, &up)
                {
                    arquivos.push(p);
                }
            }
            drop(g);
            Descartados(arquivos).apagar();
            return Err(e);
        }
        for id in ids {
            if let Some(up) = g.get_mut(id)
                && let FaseUpload::Finalizado { caminho, anexo_tipo, mime } = up.fase.clone()
            {
                up.fase = FaseUpload::Consumido { caminho, anexo_tipo, mime, request_uuid: request_uuid.to_string() };
                up.expira_em = agora + TTL_UPLOAD_FINALIZADO_SEGS;
            }
        }
        Ok(anexos)
    }

    /// O despacho falhou: os anexos voltam a ficar disponíveis para um novo `conversa_cmd`.
    pub(crate) fn devolver_uploads(&self, device_pub: &[u8; 32], ids: &[String], request_uuid: &str) {
        let mut g = self.uploads();
        for id in ids {
            if let Some(up) = g.get_mut(id).filter(|u| &u.sessao.device_pub == device_pub)
                && let FaseUpload::Consumido { caminho, anexo_tipo, mime, request_uuid: r } = up.fase.clone()
                && r == request_uuid
            {
                up.fase = FaseUpload::Finalizado { caminho, anexo_tipo, mime };
            }
        }
    }

    /// Cancela um upload pendente do dono (apaga parcial ou arquivo final não enviado). Dono, fase e remoção numa
    /// só aquisição do mutex; a remoção do arquivo, fora dele. Um upload com I/O em curso sai do mapa e quem o
    /// conduz apaga o que sobrar no commit.
    fn cancelar_upload(&self, id: &str, device_pub: &[u8; 32]) -> Result<(), ErroCompanion> {
        if !upload_id_valido(id) {
            return Err(upload_invalido());
        }
        let arquivo = {
            let mut g = self.uploads();
            let Some(up) = g.get(id).filter(|u| &u.sessao.device_pub == device_pub) else {
                return Err(upload_invalido());
            };
            if !up.pendente() {
                return Err(ErroCompanion::novo("anexo_ja_enviado", "este anexo já foi enviado numa mensagem"));
            }
            let up = g.remove(id).expect("existe");
            arquivo_pendente(&self.pasta_atelier, id, &up)
        };
        if let Some(p) = arquivo {
            remover_arquivo_regular(&p);
        }
        Ok(())
    }
}

/// O chunk `indice` é a repetição do último aceito (`proximo_indice - 1`)? Sem estouro em `u64::MAX`.
fn repete_ultimo_chunk(indice: u64, proximo_indice: u64) -> bool {
    proximo_indice > 0 && indice == proximo_indice - 1
}

// ---------- handlers ----------

fn exigir_escrita(ctx: &CtxCompanion) -> Result<(), ErroCompanion> {
    if ctx.companion_permitido {
        Ok(())
    } else {
        Err(ErroCompanion::novo(
            "companion_sem_opt_in",
            "este celular está em modo somente leitura: não pode enviar anexos",
        ))
    }
}

fn conferir_geracao(esperada: u64, atual: i64) -> Result<(), ErroCompanion> {
    if i64::try_from(esperada).ok() != Some(atual) {
        return Err(ErroCompanion::novo(
            "geracao_divergente",
            format!("geração esperada {esperada} diverge da geração atual {atual}"),
        ));
    }
    Ok(())
}

impl RedeGerente {
    /// Esquece o estado dos uploads em memória, como um reinício do PC (testes E2E).
    #[doc(hidden)]
    pub fn esquecer_estado_uploads_para_teste(&self) {
        self.companion.esquecer_estado_uploads_para_teste();
    }

    /// Política + opt-in de escrita + conversa sob mandato deste PC e não aposentada.
    fn conversa_para_upload(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        conversa_uuid: &str,
    ) -> Result<(CtxCompanion, crate::conversa::banco::Linha), ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        exigir_escrita(&ctx)?;
        let conn = Self::abrir_banco_leitura(&ctx)?;
        let (_, linha) = Self::conversa_sob_mandato(&conn, &ctx, conversa_uuid)?;
        if linha.aposentada_em.is_some() {
            return Err(ErroCompanion::novo(
                "conversa_aposentada",
                "esta conversa está aposentada: restaure-a no PC antes de enviar anexos",
            ));
        }
        Ok((ctx, linha))
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_iniciar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        workspace_id: &str,
        conversa_uuid: &str,
        geracao_esperada: u64,
        nome: &str,
        tamanho_bytes: u64,
        sha256: &str,
        tamanho_chunk: u64,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let (_ctx, linha) = self.conversa_para_upload(par_pub, workspace_id, conversa_uuid)?;
        conferir_geracao(geracao_esperada, linha.mandatario_geracao)?;
        if tamanho_bytes == 0 {
            return Err(ErroCompanion::novo("arquivo_vazio", "o arquivo está vazio"));
        }
        if tamanho_bytes > MAX_BYTES_ARQUIVO_COMPANION {
            return Err(ErroCompanion::novo(
                "arquivo_grande",
                format!("arquivo acima do limite de {} MiB", MAX_BYTES_ARQUIVO_COMPANION / (1024 * 1024)),
            ));
        }
        if tamanho_chunk != TAMANHO_CHUNK_COMPANION {
            return Err(ErroCompanion::novo(
                "tamanho_chunk_invalido",
                format!("o tamanho do chunk tem de ser {TAMANHO_CHUNK_COMPANION}"),
            ));
        }
        let sha = normalizar_sha256(sha256)
            .ok_or_else(|| ErroCompanion::novo("sha_invalido", "sha256 tem de ter 64 hexadecimais"))?;
        let nome_limpo = sanitizar_nome_anexo(nome, &sha);
        let sessao = SessaoPastaTrabalho {
            device_pub: par_pub,
            workspace_id: workspace_id.to_string(),
            conversa_uuid: linha.uuid.clone(),
            geracao: linha.mandatario_geracao,
        };
        let (id, proximo, total, expira_em) = self.companion.abrir_upload(&sessao, &nome_limpo, tamanho_bytes, &sha)?;
        // a abertura pode ter corrido com uma revogação do Workspace ou com o modo somente leitura
        if let Err(e) = self.ctx_companion(par_pub, workspace_id).and_then(|ctx| exigir_escrita(&ctx)) {
            self.companion.descartar_upload(&id);
            return Err(e);
        }
        Ok(MensagemRpc::ConversaUploadIniciarResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            upload_id: Some(id),
            tamanho_chunk: Some(TAMANHO_CHUNK_COMPANION),
            total_chunks: Some(total),
            proximo_indice: Some(proximo),
            expira_em: Some(expira_em),
            erro: None,
            codigo: None,
        })
    }

    /// Confere política, mandato e geração para um upload já aberto; geração nova descarta o upload.
    fn revalidar_upload(&self, par_pub: [u8; 32], upload_id: &str) -> Result<Upload, ErroCompanion> {
        let up = self.companion.upload_do_dono(upload_id, &par_pub)?;
        let (_ctx, linha) = self.conversa_para_upload(par_pub, &up.sessao.workspace_id, &up.sessao.conversa_uuid)?;
        if linha.mandatario_geracao != up.sessao.geracao {
            if up.pendente() {
                self.companion.descartar_upload(upload_id);
            }
            return Err(ErroCompanion::novo(
                "geracao_divergente",
                "o Bastão da conversa mudou: envie o anexo de novo",
            ));
        }
        Ok(up)
    }

    fn upload_chunk_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        upload_id: &str,
        indice: u64,
        sha256_chunk: &str,
        dados_b64: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        self.revalidar_upload(par_pub, upload_id)?;
        // base64 de 512 KiB com folga: nada maior é decodificado
        if dados_b64.len() as u64 > TAMANHO_CHUNK_COMPANION.div_ceil(3) * 4 + 16 {
            return Err(ErroCompanion::novo("tamanho_chunk_invalido", "chunk acima de 512 KiB"));
        }
        let sha = normalizar_sha256(sha256_chunk)
            .ok_or_else(|| ErroCompanion::novo("sha_invalido", "sha256_chunk tem de ter 64 hexadecimais"))?;
        let dados = BASE64_STD
            .decode(dados_b64.trim())
            .map_err(|_| ErroCompanion::novo("dados_invalidos", "dados_b64 não é base64 válido"))?;
        if sha256_chunk_hex(&dados) != sha {
            return Err(ErroCompanion::novo("sha_chunk_divergente", "o SHA-256 do chunk não confere"));
        }
        let (proximo, total) = self.companion.gravar_chunk(upload_id, &par_pub, indice, &sha, &dados)?;
        Ok(MensagemRpc::ConversaUploadChunkResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            upload_id: Some(upload_id.to_string()),
            indice: Some(indice),
            proximo_indice: Some(proximo),
            total_chunks: Some(total),
            erro: None,
            codigo: None,
        })
    }

    fn upload_finalizar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        upload_id: &str,
        geracao_esperada: u64,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let up = self.revalidar_upload(par_pub, upload_id)?;
        conferir_geracao(geracao_esperada, up.sessao.geracao)?;
        let ctx = self.ctx_companion(par_pub, &up.sessao.workspace_id)?;
        let pasta = preparar_pasta_anexos(Path::new(&ctx.caminho), &up.sessao.conversa_uuid)?;
        let fim = self.companion.finalizar_upload(upload_id, &par_pub, &pasta)?;
        // a finalização (fora do mutex) pode ter corrido com uma revogação ou com o modo somente leitura
        if let Err(e) = self.ctx_companion(par_pub, &up.sessao.workspace_id).and_then(|ctx| exigir_escrita(&ctx)) {
            self.companion.descartar_upload(upload_id);
            return Err(e);
        }
        let FaseUpload::Finalizado { anexo_tipo, mime, .. } = &fim.fase else {
            return Err(ErroCompanion::novo("erro_interno", "estado inesperado do envio"));
        };
        Ok(MensagemRpc::ConversaUploadFinalizarResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            upload_id: Some(upload_id.to_string()),
            nome: Some(fim.nome.clone()),
            anexo_tipo: Some(anexo_tipo.to_string()),
            mime: Some(mime.clone()),
            tamanho_bytes: Some(fim.tamanho),
            sha256: Some(fim.sha256.clone()),
            expira_em: Some(fim.expira_em),
            erro: None,
            codigo: None,
        })
    }

    fn upload_cancelar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        upload_id: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        let up = self.companion.upload_do_dono(upload_id, &par_pub)?;
        let ctx = self.ctx_companion(par_pub, &up.sessao.workspace_id)?;
        exigir_escrita(&ctx)?;
        self.companion.cancelar_upload(upload_id, &par_pub)?;
        Ok(MensagemRpc::ConversaUploadCancelarResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            erro: None,
            codigo: None,
        })
    }

    /// Roteia os quadros `conversa_upload_*` (chamado por `responder_rpc_companion_sync`).
    pub(super) fn responder_upload_sync(&self, par_pub: [u8; 32], msg: MensagemRpc) -> Option<MensagemRpc> {
        Some(match msg {
            MensagemRpc::ConversaUploadIniciar {
                request_uuid,
                workspace_id,
                conversa_uuid,
                geracao_esperada,
                nome,
                mime: _,
                tamanho_bytes,
                sha256,
                tamanho_chunk,
            } => self
                .upload_iniciar_sync(
                    par_pub,
                    &request_uuid,
                    &workspace_id,
                    &conversa_uuid,
                    geracao_esperada,
                    &nome,
                    tamanho_bytes,
                    &sha256,
                    tamanho_chunk,
                )
                .unwrap_or_else(|e| MensagemRpc::ConversaUploadIniciarResp {
                    request_uuid,
                    ok: false,
                    upload_id: None,
                    tamanho_chunk: None,
                    total_chunks: None,
                    proximo_indice: None,
                    expira_em: None,
                    erro: Some(e.mensagem),
                    codigo: Some(e.codigo.to_string()),
                }),
            MensagemRpc::ConversaUploadChunk { request_uuid, upload_id, indice, sha256_chunk, dados_b64 } => self
                .upload_chunk_sync(par_pub, &request_uuid, &upload_id, indice, &sha256_chunk, &dados_b64)
                .unwrap_or_else(|e| {
                    // só o dono vê o progresso (para retomar do ponto certo); os demais, nada
                    let progresso = self.companion.progresso_upload(&upload_id, &par_pub);
                    MensagemRpc::ConversaUploadChunkResp {
                        request_uuid,
                        ok: false,
                        upload_id: progresso.map(|_| upload_id.clone()),
                        indice: Some(indice),
                        proximo_indice: progresso.map(|p| p.0),
                        total_chunks: progresso.map(|p| p.1),
                        erro: Some(e.mensagem),
                        codigo: Some(e.codigo.to_string()),
                    }
                }),
            MensagemRpc::ConversaUploadFinalizar { request_uuid, upload_id, geracao_esperada } => self
                .upload_finalizar_sync(par_pub, &request_uuid, &upload_id, geracao_esperada)
                .unwrap_or_else(|e| MensagemRpc::ConversaUploadFinalizarResp {
                    request_uuid,
                    ok: false,
                    upload_id: None,
                    nome: None,
                    anexo_tipo: None,
                    mime: None,
                    tamanho_bytes: None,
                    sha256: None,
                    expira_em: None,
                    erro: Some(e.mensagem),
                    codigo: Some(e.codigo.to_string()),
                }),
            MensagemRpc::ConversaUploadCancelar { request_uuid, upload_id } => self
                .upload_cancelar_sync(par_pub, &request_uuid, &upload_id)
                .unwrap_or_else(|e| MensagemRpc::ConversaUploadCancelarResp {
                    request_uuid,
                    ok: false,
                    erro: Some(e.mensagem),
                    codigo: Some(e.codigo.to_string()),
                }),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn nome_sanitizado_contra_traversal_oculto_controle_e_windows() {
        assert_eq!(sanitizar_nome_anexo("foto.jpg", SHA), "foto.jpg");
        assert_eq!(sanitizar_nome_anexo("../../etc/passwd", SHA), "passwd");
        assert_eq!(sanitizar_nome_anexo("C:\\Users\\x\\..\\segredo.txt", SHA), "segredo.txt");
        assert_eq!(sanitizar_nome_anexo("..", SHA), "anexo-0123456789abcdef");
        assert_eq!(sanitizar_nome_anexo(".", SHA), "anexo-0123456789abcdef");
        assert_eq!(sanitizar_nome_anexo("", SHA), "anexo-0123456789abcdef");
        assert_eq!(sanitizar_nome_anexo("a/b/", SHA), "anexo-0123456789abcdef");
        assert_eq!(sanitizar_nome_anexo(".bashrc", SHA), "bashrc");
        assert_eq!(sanitizar_nome_anexo("nota.txt. . ", SHA), "nota.txt");
        assert_eq!(sanitizar_nome_anexo("a\0b\u{1}c\n.png", SHA), "abc.png");
        assert_eq!(sanitizar_nome_anexo("x:ads.txt", SHA), "x_ads.txt");
        for r in ["CON", "con.txt", "Nul.tar.gz", "COM1", "lpt9.log", "AUX .txt"] {
            let s = sanitizar_nome_anexo(r, SHA);
            assert!(s.starts_with('_'), "{r} → {s}");
        }
        assert_eq!(sanitizar_nome_anexo("CONSOLE.txt", SHA), "CONSOLE.txt");
        // o corte por tamanho expõe um nome reservado: a checagem vale DEPOIS do corte
        let truncado = format!("CON{}a.txt", " ".repeat(120));
        let s = sanitizar_nome_anexo(&truncado, SHA);
        assert_eq!(s, "_CON.txt");
        assert!(s.len() <= MAX_BYTES_NOME_ANEXO);
        let colado = format!("NUL{}.log", " ".repeat(116));
        let s = sanitizar_nome_anexo(&colado, SHA);
        assert!(s.starts_with('_') && s.len() <= MAX_BYTES_NOME_ANEXO, "{s}");
        let longo = format!("{}.pdf", "á".repeat(200));
        let s = sanitizar_nome_anexo(&longo, SHA);
        assert!(s.len() <= 120 && s.ends_with(".pdf"), "{s}");
    }

    #[test]
    fn tipo_vem_dos_bytes_nunca_do_nome() {
        assert_eq!(detectar_tipo_anexo(b"\x89PNG\r\n\x1a\n....", "x.bin"), ("imagem", "image/png".into()));
        assert_eq!(detectar_tipo_anexo(b"\xff\xd8\xff\xe0", "x"), ("imagem", "image/jpeg".into()));
        assert_eq!(detectar_tipo_anexo(b"GIF89a....", "x"), ("imagem", "image/gif".into()));
        assert_eq!(detectar_tipo_anexo(b"RIFF\0\0\0\0WEBPVP8 ", "x"), ("imagem", "image/webp".into()));
        assert_eq!(detectar_tipo_anexo(b"%PDF-1.7", "doc.pdf"), ("arquivo", "application/pdf".into()));
        // extensão de imagem com bytes de outra coisa: arquivo, sem dica de imagem
        assert_eq!(detectar_tipo_anexo(b"<svg xmlns", "x.svg"), ("arquivo", "application/octet-stream".into()));
        assert_eq!(detectar_tipo_anexo(b"oi", "falsa.png"), ("arquivo", "application/octet-stream".into()));
        assert_eq!(detectar_tipo_anexo(b"oi", "falso.pdf"), ("arquivo", "application/octet-stream".into()));
        assert_eq!(detectar_tipo_anexo(b"....ftypheic", "f.heic"), ("arquivo", "image/heic".into()));
        assert_eq!(detectar_tipo_anexo(b"<html>", "x.html"), ("arquivo", "application/octet-stream".into()));
        assert_eq!(detectar_tipo_anexo(b"ola", "nota.txt"), ("arquivo", "text/plain".into()));
        assert_eq!(detectar_tipo_anexo(b"PK\x03\x04", "x"), ("arquivo", "application/zip".into()));
    }

    #[test]
    fn repeticao_do_ultimo_chunk_sem_estouro() {
        assert!(!repete_ultimo_chunk(u64::MAX, 0));
        assert!(!repete_ultimo_chunk(0, 0));
        assert!(repete_ultimo_chunk(0, 1));
        assert!(repete_ultimo_chunk(u64::MAX - 1, u64::MAX));
        assert!(!repete_ultimo_chunk(u64::MAX, u64::MAX));
        assert!(!repete_ultimo_chunk(5, 7));
    }

    #[test]
    fn chunk_com_indice_u64_max_nao_estoura() {
        let dir = std::env::temp_dir().join(format!("atelier-uploads-max-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let est = EstadoCompanion::novo(&dir);
        let (id, _, _, _) = est.abrir_upload(&sessao(1, 1), "a.bin", 10, &"a".repeat(64)).unwrap();
        // antes de qualquer chunk aceito e depois do primeiro: nunca pânico, sempre índice inválido
        assert_eq!(est.gravar_chunk(&id, &[1; 32], u64::MAX, "x", &[0u8; 10]).unwrap_err().codigo, "indice_invalido");
        let sha0 = sha256_chunk_hex(&[0u8; 10]);
        assert_eq!(est.gravar_chunk(&id, &[1; 32], 0, &sha0, &[0u8; 10]).unwrap(), (1, 1));
        assert_eq!(est.gravar_chunk(&id, &[1; 32], u64::MAX, &sha0, &[0u8; 10]).unwrap_err().codigo, "indice_invalido");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Sobe um arquivo pequeno de um chunk até `Finalizado` e devolve o id.
    fn finalizado(est: &EstadoCompanion, pasta: &Path, s: &SessaoPastaTrabalho, nome: &str, dados: &[u8]) -> String {
        let sha = sha256_chunk_hex(dados);
        let (id, _, _, _) = est.abrir_upload(s, nome, dados.len() as u64, &sha).unwrap();
        est.gravar_chunk(&id, &s.device_pub, 0, &sha, dados).unwrap();
        est.finalizar_upload(&id, &s.device_pub, pasta).unwrap();
        id
    }

    #[test]
    fn consumo_unico_e_atomico_entre_pedidos_concorrentes() {
        let dir = std::env::temp_dir().join(format!("atelier-uploads-cons-{}", uuid::Uuid::new_v4()));
        let pasta = dir.join("anexos");
        std::fs::create_dir_all(&pasta).unwrap();
        let est = std::sync::Arc::new(EstadoCompanion::novo(&dir));
        let s = sessao(1, 1);
        let id = finalizado(&est, &pasta, &s, "a.png", b"\x89PNG\r\n\x1a\nabc");
        // 16 pedidos (request_uuid diferentes) disputando o mesmo upload: só um leva
        let ganhos: usize = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..16)
                .map(|i| {
                    let est = &est;
                    let id = id.clone();
                    sc.spawn(move || {
                        est.reservar_e_consumir_anexos(&[1; 32], "ws", "conv", 1, &[id], &format!("req-{i}")).is_ok()
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap() as usize).sum()
        });
        assert_eq!(ganhos, 1);
        assert_eq!(
            est.reservar_e_consumir_anexos(&[1; 32], "ws", "conv", 1, std::slice::from_ref(&id), "outro").unwrap_err().codigo,
            "anexo_ja_enviado"
        );
        // tudo ou nada: um id ruim na lista não consome o bom
        let bom = finalizado(&est, &pasta, &s, "b.png", b"\x89PNG\r\n\x1a\nbcd");
        let inexistente = uuid::Uuid::new_v4().simple().to_string();
        assert_eq!(
            est.reservar_e_consumir_anexos(&[1; 32], "ws", "conv", 1, &[bom.clone(), inexistente], "r1").unwrap_err().codigo,
            "upload_invalido"
        );
        assert!(est.reservar_e_consumir_anexos(&[1; 32], "ws", "conv", 1, std::slice::from_ref(&bom), "r2").is_ok());
        // devolver (despacho falhou) libera para outro pedido
        est.devolver_uploads(&[1; 32], std::slice::from_ref(&bom), "r2");
        assert!(est.reservar_e_consumir_anexos(&[1; 32], "ws", "conv", 1, std::slice::from_ref(&bom), "r3").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn descarte_durante_io_fora_do_mutex_nao_deixa_arquivo() {
        let dir = std::env::temp_dir().join(format!("atelier-uploads-io-{}", uuid::Uuid::new_v4()));
        let pasta = dir.join("anexos");
        std::fs::create_dir_all(&pasta).unwrap();
        let est = EstadoCompanion::novo(&dir);
        let s = sessao(1, 1);
        let dados = b"conteudo".to_vec();
        let sha = sha256_chunk_hex(&dados);
        let (id, _, _, _) = est.abrir_upload(&s, "x.txt", dados.len() as u64, &sha).unwrap();
        // com I/O em curso, outra operação no mesmo upload espera a vez (e a faxina não o expira)
        est.uploads().get_mut(&id).unwrap().em_curso = true;
        assert_eq!(est.gravar_chunk(&id, &[1; 32], 0, &sha, &dados).unwrap_err().codigo, "upload_ocupado");
        assert_eq!(est.finalizar_upload(&id, &[1; 32], &pasta).unwrap_err().codigo, "upload_ocupado");
        est.uploads().get_mut(&id).unwrap().expira_em = 0;
        est.faxinar_uploads();
        assert_eq!(est.uploads_pendentes(), 1);
        est.uploads().get_mut(&id).unwrap().em_curso = false;
        est.uploads().get_mut(&id).unwrap().expira_em = agora_unix() + 60;
        // cancelamento: dono, fase e remoção na mesma aquisição; o outro dispositivo não cancela
        assert_eq!(est.cancelar_upload(&id, &[2; 32]).unwrap_err().codigo, "upload_invalido");
        est.gravar_chunk(&id, &[1; 32], 0, &sha, &dados).unwrap();
        assert!(est.cancelar_upload(&id, &[1; 32]).is_ok());
        assert!(!caminho_parcial(&dir, &id).exists());
        assert_eq!(est.cancelar_upload(&id, &[1; 32]).unwrap_err().codigo, "upload_invalido");
        // workspace removido/parado: os pendentes dele caem sem depender de conexão
        finalizado(&est, &pasta, &s, "y.txt", b"yy");
        let id_z = finalizado(&est, &pasta, &sessao(3, 1), "z.txt", b"zz");
        assert_eq!(est.dispositivos_com_uploads(), vec![[1; 32], [3; 32]]);
        assert_eq!(est.workspaces_com_uploads(&[3; 32]), vec!["ws".to_string()]);
        assert_eq!(est.descartar_uploads_do_workspace("outro"), 0);
        assert_eq!(est.descartar_uploads_do_workspace("ws"), 2);
        assert!(est.upload_do_dono(&id_z, &[3; 32]).is_err());
        assert_eq!(std::fs::read_dir(&pasta).unwrap().count(), 0, "os finalizados não enviados foram apagados");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn parcial_trocado_por_symlink_e_recusado() {
        let dir = std::env::temp_dir().join(format!("atelier-uploads-link-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let est = EstadoCompanion::novo(&dir);
        let dados = b"abc".to_vec();
        let sha = sha256_chunk_hex(&dados);
        let (id, _, _, _) = est.abrir_upload(&sessao(1, 1), "x", 3, &sha).unwrap();
        let alvo = dir.join("alvo");
        std::fs::write(&alvo, b"segredo").unwrap();
        let parcial = caminho_parcial(&dir, &id);
        std::fs::remove_file(&parcial).unwrap();
        std::os::unix::fs::symlink(&alvo, &parcial).unwrap();
        assert_eq!(est.gravar_chunk(&id, &[1; 32], 0, &sha, &dados).unwrap_err().codigo, "erro_interno");
        assert_eq!(std::fs::read(&alvo).unwrap(), b"segredo");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn contrato_json_dos_quadros_de_upload() {
        let id = "0123456789abcdef0123456789abcdef";
        let literais = [
            json!({"tipo":"conversa_upload_iniciar","request_uuid":"r","bancada_id":"ws","conversa_uuid":"c",
                   "geracao_esperada":1,"nome":"foto.jpg","mime":"image/jpeg","tamanho_bytes":10,"sha256":SHA,
                   "tamanho_chunk":524288}),
            json!({"tipo":"conversa_upload_iniciar_resp","request_uuid":"r","ok":true,"upload_id":id,
                   "tamanho_chunk":524288,"total_chunks":1,"proximo_indice":0,"expira_em":5}),
            json!({"tipo":"conversa_upload_chunk","request_uuid":"r","upload_id":id,"indice":0,"sha256_chunk":SHA,
                   "dados_b64":"AA=="}),
            json!({"tipo":"conversa_upload_chunk_resp","request_uuid":"r","ok":false,"upload_id":id,"indice":0,
                   "proximo_indice":0,"total_chunks":1,"erro":"e","codigo":"indice_invalido"}),
            json!({"tipo":"conversa_upload_finalizar","request_uuid":"r","upload_id":id,"geracao_esperada":1}),
            json!({"tipo":"conversa_upload_finalizar_resp","request_uuid":"r","ok":true,"upload_id":id,
                   "nome":"foto.jpg","anexo_tipo":"imagem","mime":"image/jpeg","tamanho_bytes":10,"sha256":SHA,
                   "expira_em":5}),
            json!({"tipo":"conversa_upload_cancelar","request_uuid":"r","upload_id":id}),
            json!({"tipo":"conversa_upload_cancelar_resp","request_uuid":"r","ok":false,"erro":"e",
                   "codigo":"upload_invalido"}),
        ];
        for l in literais {
            let m: MensagemRpc = serde_json::from_value(l.clone()).unwrap_or_else(|e| panic!("{l}: {e}"));
            assert_eq!(serde_json::to_value(&m).unwrap(), l, "ida e volta bit a bit");
        }
        // `mime` é opcional no iniciar
        let sem_mime = json!({"tipo":"conversa_upload_iniciar","request_uuid":"r","bancada_id":"ws","conversa_uuid":"c",
                              "geracao_esperada":1,"nome":"a","tamanho_bytes":1,"sha256":SHA,"tamanho_chunk":524288});
        assert!(matches!(serde_json::from_value(sem_mime).unwrap(), MensagemRpc::ConversaUploadIniciar { mime: None, .. }));
        assert!(CAPACIDADES_SERVIDOR.contains(&"conversa_upload_anexo"));
    }

    #[test]
    fn ids_de_anexo_validados() {
        let ok = uuid::Uuid::new_v4().simple().to_string();
        assert!(validar_ids_anexos(std::slice::from_ref(&ok)).is_ok());
        assert_eq!(validar_ids_anexos(&[ok.clone(), ok.clone()]).unwrap_err().codigo, "anexo_id_invalido");
        assert_eq!(validar_ids_anexos(&["../x".into()]).unwrap_err().codigo, "anexo_id_invalido");
        assert_eq!(validar_ids_anexos(&[ok.to_uppercase()]).unwrap_err().codigo, "anexo_id_invalido");
        let muitos: Vec<String> = (0..11).map(|_| uuid::Uuid::new_v4().simple().to_string()).collect();
        assert_eq!(validar_ids_anexos(&muitos).unwrap_err().codigo, "anexos_demais");
    }

    fn sessao(dev: u8, geracao: i64) -> SessaoPastaTrabalho {
        SessaoPastaTrabalho {
            device_pub: [dev; 32],
            workspace_id: "ws".into(),
            conversa_uuid: "conv".into(),
            geracao,
        }
    }

    #[test]
    fn retomada_chunk_idempotente_e_limites_por_dispositivo() {
        let dir = std::env::temp_dir().join(format!("atelier-uploads-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // um parcial órfão de uma execução anterior some na inicialização
        std::fs::create_dir_all(dir.join(PASTA_UPLOADS_COMPANION)).unwrap();
        std::fs::write(dir.join(PASTA_UPLOADS_COMPANION).join("velho.parcial"), b"x").unwrap();
        let est = EstadoCompanion::novo(&dir);
        assert!(!dir.join(PASTA_UPLOADS_COMPANION).join("velho.parcial").exists());

        let dados = vec![5u8; (TAMANHO_CHUNK_COMPANION + 10) as usize];
        let sha = sha256_chunk_hex(&dados);
        let s = sessao(1, 1);
        let (id, prox, total, _) = est.abrir_upload(&s, "a.bin", dados.len() as u64, &sha).unwrap();
        assert!(upload_id_valido(&id));
        assert_eq!((prox, total), (0, 2));
        let c0 = &dados[..TAMANHO_CHUNK_COMPANION as usize];
        let sha0 = sha256_chunk_hex(c0);
        assert_eq!(est.gravar_chunk(&id, &[1; 32], 0, &sha0, c0).unwrap(), (1, 2));
        // repetição do mesmo chunk: idempotente
        assert_eq!(est.gravar_chunk(&id, &[1; 32], 0, &sha0, c0).unwrap(), (1, 2));
        // fora de ordem
        assert_eq!(est.gravar_chunk(&id, &[1; 32], 0, &"0".repeat(64), c0).unwrap_err().codigo, "indice_invalido");
        // último chunk com tamanho errado
        assert_eq!(est.gravar_chunk(&id, &[1; 32], 1, "x", &[5u8; 11]).unwrap_err().codigo, "tamanho_chunk_invalido");
        // outro dispositivo: sem oráculo
        assert_eq!(est.gravar_chunk(&id, &[2; 32], 1, "x", &[5u8; 10]).unwrap_err().codigo, "upload_invalido");
        assert_eq!(est.upload_do_dono(&id, &[2; 32]).unwrap_err().codigo, "upload_invalido");
        // retomada: mesmo arquivo → mesmo id e o próximo índice atual
        let (id2, prox2, _, _) = est.abrir_upload(&s, "a.bin", dados.len() as u64, &sha).unwrap();
        assert_eq!((id2.as_str(), prox2), (id.as_str(), 1));
        // geração nova na mesma conversa descarta o parcial
        let (id3, prox3, _, _) = est.abrir_upload(&sessao(1, 2), "a.bin", dados.len() as u64, &sha).unwrap();
        assert_ne!(id3, id);
        assert_eq!(prox3, 0);
        assert!(!caminho_parcial(&dir, &id).exists());
        // limites: 4 abertos por dispositivo
        for i in 0..3u8 {
            est.abrir_upload(&sessao(1, 2), "b", 10, &format!("{i:064}")).unwrap();
        }
        assert_eq!(est.abrir_upload(&sessao(1, 2), "b", 10, &"9".repeat(64)).unwrap_err().codigo, "uploads_demais");
        // outro dispositivo não é afetado, mas tem o teto de bytes pendentes
        est.abrir_upload(&sessao(3, 1), "c", MAX_BYTES_ARQUIVO_COMPANION, &"1".repeat(64)).unwrap();
        est.abrir_upload(&sessao(3, 1), "c", MAX_BYTES_ARQUIVO_COMPANION, &"2".repeat(64)).unwrap();
        assert_eq!(est.abrir_upload(&sessao(3, 1), "c", 1, &"3".repeat(64)).unwrap_err().codigo, "uploads_demais");
        // kill-switch descarta tudo e apaga os parciais
        assert_eq!(est.descartar_todos_uploads(), 6);
        assert_eq!(est.uploads_pendentes(), 0);
        assert_eq!(std::fs::read_dir(dir.join(PASTA_UPLOADS_COMPANION)).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn pasta_de_anexos_recusa_symlink_e_colisao_vira_numero() {
        let ws = std::env::temp_dir().join(format!("atelier-anexos-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(ws.join("conversas")).unwrap();
        let fora = ws.join("fora");
        std::fs::create_dir_all(&fora).unwrap();
        std::os::unix::fs::symlink(&fora, ws.join("conversas").join("u-link")).unwrap();
        assert_eq!(preparar_pasta_anexos(&ws, "u-link").unwrap_err().codigo, "pasta_anexos_invalida");
        assert_eq!(preparar_pasta_anexos(&ws, "..").unwrap_err().codigo, "pasta_anexos_invalida");
        std::fs::create_dir_all(ws.join("conversas").join("u2")).unwrap();
        std::os::unix::fs::symlink(&fora, ws.join("conversas").join("u2").join("anexos")).unwrap();
        assert_eq!(preparar_pasta_anexos(&ws, "u2").unwrap_err().codigo, "pasta_anexos_invalida");

        let pasta = preparar_pasta_anexos(&ws, "u3").unwrap();
        for n in 0..3 {
            let p = ws.join(format!("p{n}"));
            std::fs::write(&p, b"x").unwrap();
            let d = mover_para_destino(&p, &pasta, "foto.png").unwrap();
            let esperado = ["foto.png", "foto (2).png", "foto (3).png"][n];
            assert_eq!(d.file_name().unwrap().to_str().unwrap(), esperado);
            assert!(!p.exists());
        }
        // um symlink plantado com o nome do destino nunca é seguido
        std::os::unix::fs::symlink(fora.join("alvo"), pasta.join("plantado.txt")).unwrap();
        let p = ws.join("p9");
        std::fs::write(&p, b"y").unwrap();
        let d = mover_para_destino(&p, &pasta, "plantado.txt").unwrap();
        assert_eq!(d.file_name().unwrap().to_str().unwrap(), "plantado (2).txt");
        assert!(!fora.join("alvo").exists());
        let _ = std::fs::remove_dir_all(&ws);
    }
}
