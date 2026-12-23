//! Quarentena de executáveis e scripts de terceiros (Onda 1C / Fatia 4A — `docs/SINCRONIZACAO-E-COMPANION.md` §8.1).
//!
//! Arquivo que chega de **outro `dono_id`** e parece executável (extensão perigosa, bit `+x`, assinatura
//! binária ou shebang) nunca é materializado na pasta de trabalho nem ganha `+x`: os bytes ficam retidos
//! em um cofre local (`<pasta_atelier>/quarentena/`, `0o700`; arquivos `0o600`, com nome opaco) até uma
//! aprovação **estritamente local** do usuário ([`aprovar_e_promover_quarentena`]).
//!
//! Arquivos do **próprio dono** (ou legados sem origem conhecida) nunca entram em quarentena:
//! [`eh_de_terceiro`] só devolve `true` quando origem e dono local são conhecidos e diferentes.
//!
//! Sem migração de `atelier.db`: a procedência e o dono local vivem na tabela genérica `sync_meta`
//! (`quarentena_origem:<arquivo_uuid>` e `dono_local_id`), e o estado usa `estado_local = 'quarentena'`
//! (a coluna é `TEXT` sem `CHECK`).

use crate::db::{Erro, Res};
use crate::sync::arquivos::{
    caminho_longo_disco, resolver_caminho_seguro_no_workspace, validar_caminho_relativo_arquivo,
};
use crate::sync::identidade::Autor;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Extensões (minúsculas, sem ponto) tratadas como executáveis/scripts perigosos.
pub const EXTENSOES_PERIGOSAS: &[&str] = &[
    "exe",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "com",
    "scr",
    "lnk",
    "sh",
    "msi",
    "msix",
    "appx",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "hta",
    "jar",
    "appimage",
    "desktop",
    "command",
    "reg",
    "dll",
    "so",
    "dylib",
    "pif",
    "cpl",
    "msc",
    "bash",
    "zsh",
    "py",
    "pl",
    "rb",
    "php",
    "scpt",
    "applescript",
    "workflow",
    "url",
    "inf",
    "chm",
    "iso",
    "img",
    "vhd",
    "vhdx",
    "docm",
    "xlsm",
];

/// Pasta (dentro de `pasta_atelier`) que guarda os bytes em quarentena.
pub const PASTA_QUARENTENA: &str = "quarentena";

/// Chave de `sync_meta` com o `dono_id` do usuário local (gravada pela camada de rede).
pub const CHAVE_DONO_LOCAL: &str = "dono_local_id";

const PREFIXO_CHAVE_ORIGEM: &str = "quarentena_origem:";

/// Por que um arquivo de terceiro foi retido.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MotivoQuarentena {
    /// Nome/caminho com override Unicode bidirecional ou marca direcional enganosa.
    UnicodeBidi,
    /// Extensão final (ou intermediária disfarçada) está em [`EXTENSOES_PERIGOSAS`].
    ExtensaoPerigosa(String),
    /// O terceiro pediu o bit executável.
    BitExecutavel,
    /// Cabeçalho do conteúdo é PE, ELF, Mach-O ou shebang.
    AssinaturaBinariaOuScript(&'static str),
}

impl std::fmt::Display for MotivoQuarentena {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnicodeBidi => write!(f, "nome com caracteres Unicode de direção enganosos"),
            Self::ExtensaoPerigosa(ext) => write!(f, "extensão executável/script (.{ext})"),
            Self::BitExecutavel => write!(f, "pede permissão de execução"),
            Self::AssinaturaBinariaOuScript(tipo) => write!(f, "conteúdo é {tipo}"),
        }
    }
}

fn eh_controle_bidi(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')
}

/// Procura extensão perigosa no último componente do caminho. Devolve a extensão final real quando
/// ela é perigosa; senão a primeira extensão intermediária perigosa (`foto.sh.png`).
fn extensao_perigosa_do_nome(caminho_relativo: &str) -> Option<String> {
    let ultimo = caminho_relativo
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(caminho_relativo);
    // Windows ignora espaços e pontos finais (`a.exe. ` abre como `a.exe`); `:` separa fluxo ADS.
    let aparado = ultimo.trim_end_matches([' ', '.', '\t']);
    let normalizado = aparado.replace(':', ".").to_lowercase();
    let segmentos: Vec<&str> = normalizado.split('.').map(str::trim).collect();
    if segmentos.len() < 2 {
        return None;
    }
    // Tudo após o primeiro ponto é candidato (inclui nome só-extensão como `.exe`).
    let candidatos = &segmentos[1..];
    let perigosa = |s: &&str| EXTENSOES_PERIGOSAS.contains(s);
    if let Some(final_real) = candidatos.last().filter(|s| perigosa(s)) {
        return Some((*final_real).to_string());
    }
    candidatos.iter().find(|s| perigosa(s)).map(|s| (*s).to_string())
}

fn assinatura_do_cabecalho(cab: &[u8]) -> Option<&'static str> {
    if cab.starts_with(b"MZ") {
        return Some("executável Windows (PE)");
    }
    if cab.starts_with(b"\x7fELF") {
        return Some("executável Linux (ELF)");
    }
    if cab.len() >= 4 {
        let m = [cab[0], cab[1], cab[2], cab[3]];
        if matches!(
            m,
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
        ) {
            return Some("executável macOS (Mach-O)");
        }
    }
    if cab.starts_with(b"#!") {
        return Some("script com shebang");
    }
    None
}

/// Classifica um arquivo **que já se sabe ser de terceiro** (use [`eh_de_terceiro`] antes).
/// `cabecalho_bytes` são os primeiros bytes do conteúdo (>= 4 quando houver); `None` quando o conteúdo
/// ainda não foi baixado (só nome e bit).
pub fn classificar_arquivo_terceiro(
    caminho_relativo: &str,
    executavel: bool,
    cabecalho_bytes: Option<&[u8]>,
) -> Option<MotivoQuarentena> {
    if caminho_relativo.chars().any(eh_controle_bidi) {
        return Some(MotivoQuarentena::UnicodeBidi);
    }
    if let Some(ext) = extensao_perigosa_do_nome(caminho_relativo) {
        return Some(MotivoQuarentena::ExtensaoPerigosa(ext));
    }
    if executavel {
        return Some(MotivoQuarentena::BitExecutavel);
    }
    cabecalho_bytes
        .and_then(assinatura_do_cabecalho)
        .map(MotivoQuarentena::AssinaturaBinariaOuScript)
}

/// `true` somente quando origem e dono local são conhecidos, não-vazios e diferentes.
/// Arquivo do próprio dono ou legado sem origem (`None`) nunca é de terceiro.
pub fn eh_de_terceiro(origem_dono_id: Option<&str>, dono_local: Option<&str>) -> bool {
    match (origem_dono_id, dono_local) {
        (Some(orig), Some(loc)) => {
            let (orig, loc) = (orig.trim(), loc.trim());
            !orig.is_empty() && !loc.is_empty() && orig != loc
        }
        _ => false,
    }
}

/// Procedência de uma op: só autoria **humana autenticada** dá um `dono_id` (em ops P1 validadas,
/// `autor.id` já foi conferido contra o dono do par). Qualquer campo de origem no payload é ignorado.
pub fn origem_dono_de_autor(autor: &Autor) -> Option<String> {
    if autor.tipo.trim().eq_ignore_ascii_case("humano") {
        let id = autor.id.trim();
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    None
}

// ---------- Persistência em `sync_meta` (sem migração) ----------

/// `dono_id` do usuário local, se a camada de rede já o registrou.
pub fn ler_dono_local(conn: &Connection) -> Res<Option<String>> {
    ler_meta(conn, CHAVE_DONO_LOCAL)
}

/// Registra o `dono_id` local (chamado pela camada de rede ao carregar a identidade).
pub fn registrar_dono_local(conn: &Connection, dono_id: &str) -> Res<()> {
    gravar_meta(conn, CHAVE_DONO_LOCAL, dono_id)
}

/// Procedência (`dono_id`) registrada para o arquivo, se houver.
pub fn ler_origem_arquivo(conn: &Connection, arquivo_uuid: &str) -> Res<Option<String>> {
    ler_meta(conn, &format!("{PREFIXO_CHAVE_ORIGEM}{arquivo_uuid}"))
}

/// Grava (`Some`) ou limpa (`None`) a procedência do arquivo.
pub fn registrar_origem_arquivo(
    conn: &Connection,
    arquivo_uuid: &str,
    origem_dono_id: Option<&str>,
) -> Res<()> {
    let chave = format!("{PREFIXO_CHAVE_ORIGEM}{arquivo_uuid}");
    match origem_dono_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(o) => gravar_meta(conn, &chave, o),
        None => {
            conn.execute("DELETE FROM sync_meta WHERE chave = ?1", [&chave])?;
            Ok(())
        }
    }
}

fn ler_meta(conn: &Connection, chave: &str) -> Res<Option<String>> {
    Ok(conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = ?1", [chave], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .filter(|s| !s.trim().is_empty()))
}

fn gravar_meta(conn: &Connection, chave: &str, valor: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES (?1, ?2) \
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        params![chave, valor],
    )?;
    Ok(())
}

// ---------- Armazenamento isolado ----------

/// Raiz padrão da quarentena: `<pasta_atelier>/quarentena` (fora de `itens/` e `conversas/`).
pub fn raiz_quarentena_padrao(pasta_atelier: &Path) -> PathBuf {
    pasta_atelier.join(PASTA_QUARENTENA)
}

/// Caminho interno opaco do arquivo retido: `<raiz>/<blake3(arquivo_uuid)>.qbin`.
pub fn caminho_qbin(raiz_quarentena: &Path, arquivo_uuid: &str) -> PathBuf {
    let opaco = blake3::hash(arquivo_uuid.as_bytes()).to_hex().to_string();
    raiz_quarentena.join(format!("{opaco}.qbin"))
}

/// Lê até `max` bytes iniciais de um arquivo regular (sem seguir symlink).
pub fn ler_cabecalho(caminho: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    let p = caminho_longo_disco(caminho);
    let meta = fs::symlink_metadata(&p)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(std::io::Error::other("não é arquivo regular"));
    }
    let mut buf = vec![0u8; max];
    let mut f = File::open(&p)?;
    let mut lido = 0;
    while lido < max {
        let n = f.read(&mut buf[lido..])?;
        if n == 0 {
            break;
        }
        lido += n;
    }
    buf.truncate(lido);
    Ok(buf)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn garantir_raiz_privada(raiz: &Path) -> Result<(), String> {
    let longo = caminho_longo_disco(raiz);
    fs::create_dir_all(&longo).map_err(|e| format!("falha ao criar quarentena: {e}"))?;
    let meta = fs::symlink_metadata(&longo).map_err(|e| format!("falha ao ler quarentena: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("raiz de quarentena inválida (symlink ou não é pasta)".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&longo, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("falha ao restringir quarentena (0700): {e}"))?;
    }
    Ok(())
}

/// Abre um arquivo novo só para o dono (`0o600` desde a criação no POSIX).
fn criar_exclusivo_privado(caminho: &Path) -> std::io::Result<File> {
    let mut op = OpenOptions::new();
    op.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        op.mode(0o600);
    }
    op.open(caminho)
}

/// Copia `origem` → `destino` (novo, `0o600`) calculando o SHA-256 no mesmo passe.
fn copiar_com_sha256(origem: &Path, destino: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(origem).map_err(|e| format!("origem ilegível: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("origem não é arquivo regular".into());
    }
    let mut entrada = File::open(origem).map_err(|e| format!("falha ao abrir origem: {e}"))?;
    let mut saida =
        criar_exclusivo_privado(destino).map_err(|e| format!("falha ao criar destino: {e}"))?;
    let mut sha = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let res: Result<(), String> = (|| {
        loop {
            let n = entrada.read(&mut buf).map_err(|e| format!("falha ao ler: {e}"))?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
            saida.write_all(&buf[..n]).map_err(|e| format!("falha ao gravar: {e}"))?;
        }
        saida.sync_all().map_err(|e| format!("falha ao sincronizar: {e}"))
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(destino);
        return Err(e);
    }
    Ok(hex(&sha.finalize()))
}

/// Retém `bytes_staging` na quarentena (`<raiz>/<blake3(uuid)>.qbin`, `0o600`, raiz `0o700`),
/// conferindo o SHA-256 contra `sha256_esperado` antes de confirmar. Consome o arquivo de staging.
/// Nunca usa o nome original e nunca aplica `+x`.
pub fn reter_em_quarentena(
    raiz_quarentena: &Path,
    arquivo_uuid: &str,
    bytes_staging: &Path,
    sha256_esperado: &str,
) -> Result<PathBuf, String> {
    if arquivo_uuid.trim().is_empty() {
        return Err("arquivo_uuid vazio".into());
    }
    garantir_raiz_privada(raiz_quarentena)?;
    let destino = caminho_qbin(raiz_quarentena, arquivo_uuid);
    let tmp = raiz_quarentena.join(format!(".tmp-{}", Uuid::new_v4().simple()));
    let staging = caminho_longo_disco(bytes_staging);

    let sha = copiar_com_sha256(&staging, &caminho_longo_disco(&tmp))?;
    if !sha.eq_ignore_ascii_case(sha256_esperado.trim()) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "SHA-256 do arquivo a reter ({sha}) diverge do esperado ({sha256_esperado})"
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("falha ao aplicar 0600: {e}"))?;
    }
    fs::rename(&tmp, &destino).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("falha ao gravar na quarentena: {e}")
    })?;
    let _ = fs::remove_file(&staging);
    Ok(destino)
}

// ---------- Aprovação e promoção (somente local) ----------

/// Pedido de aprovação montado pela UI local a partir do que o usuário **viu** na tela.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PedidoAprovacaoQuarentena {
    pub arquivo_uuid: String,
    pub sha256_exibido: String,
    pub origem_dono_id: String,
    pub destino_relativo: String,
    pub conceder_executavel: bool,
}

fn eh_cross_device_ou_sem_hardlink(e: &std::io::Error) -> bool {
    if matches!(
        e.kind(),
        std::io::ErrorKind::CrossesDevices | std::io::ErrorKind::Unsupported
    ) {
        return true;
    }
    #[cfg(unix)]
    if e.raw_os_error() == Some(18) {
        // EXDEV
        return true;
    }
    #[cfg(windows)]
    if e.raw_os_error() == Some(17) {
        // ERROR_NOT_SAME_DEVICE
        return true;
    }
    false
}

/// Fallback sem sobrescrever para promoção quando `hard_link` não está disponível (cross-device / FS sem hard link):
/// cria `destino` com `create_new(true)` (`O_EXCL`), copia os bytes verificando o SHA-256 e sincroniza.
fn promover_por_copia_exclusiva(
    origem: &Path,
    destino: &Path,
    destino_relativo: &str,
    sha256_esperado: &str,
    conceder_executavel: bool,
) -> Result<(), String> {
    let mut entrada =
        File::open(origem).map_err(|e| format!("falha ao abrir arquivo temporário: {e}"))?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(if conceder_executavel { 0o755 } else { 0o644 });
    }
    let mut saida = match opts.open(destino) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(format!(
                "já existe um arquivo em '{destino_relativo}'; aprovação recusada para não sobrescrever"
            ));
        }
        Err(e) => return Err(format!("falha ao criar destino na bancada: {e}")),
    };
    let mut sha = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let res: Result<(), String> = (|| {
        loop {
            let n = entrada
                .read(&mut buf)
                .map_err(|e| format!("falha ao ler temporário: {e}"))?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
            saida
                .write_all(&buf[..n])
                .map_err(|e| format!("falha ao gravar destino na bancada: {e}"))?;
        }
        let sha_final = hex(&sha.finalize());
        if !sha_final.eq_ignore_ascii_case(sha256_esperado) {
            return Err(format!(
                "arquivo alterado durante a promoção (SHA-256 {sha_final} != {sha256_esperado}); aprovação recusada"
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let modo = if conceder_executavel { 0o755 } else { 0o644 };
            saida
                .set_permissions(fs::Permissions::from_mode(modo))
                .map_err(|e| format!("falha ao aplicar permissão: {e}"))?;
        }
        #[cfg(not(unix))]
        let _ = conceder_executavel;
        saida
            .sync_all()
            .map_err(|e| format!("falha ao sincronizar destino na bancada: {e}"))
    })();
    if let Err(e) = res {
        drop(saida);
        let _ = fs::remove_file(destino);
        return Err(e);
    }
    Ok(())
}

/// Promove o arquivo retido para `destino_relativo` dentro da bancada, só se tudo o que o usuário
/// viu (SHA-256, origem, destino) bater com o registro local **e** com os bytes em disco.
/// Não sobrescreve arquivo existente (promoção atômica via `hard_link` + fallback `create_new`).
/// Aplica `0o644` (ou `0o755` só com `conceder_executavel`).
/// A atualização do estado no `sync_arquivos` é responsabilidade de quem chama.
pub fn aprovar_e_promover_quarentena(
    raiz_quarentena: &Path,
    pasta_workspace: &Path,
    pedido: &PedidoAprovacaoQuarentena,
    sha256_registrado: &str,
    origem_registrada: &str,
    destino_registrado: &str,
) -> Result<PathBuf, String> {
    if !pedido.sha256_exibido.eq_ignore_ascii_case(sha256_registrado) {
        return Err("SHA-256 exibido diverge do registrado; aprovação recusada".into());
    }
    if pedido.origem_dono_id != origem_registrada {
        return Err("origem exibida diverge da registrada; aprovação recusada".into());
    }
    if pedido.destino_relativo != destino_registrado {
        return Err("destino exibido diverge do registrado; aprovação recusada".into());
    }
    validar_caminho_relativo_arquivo(&pedido.destino_relativo)?;

    let qbin = caminho_longo_disco(&caminho_qbin(raiz_quarentena, &pedido.arquivo_uuid));
    let destino_logico = resolver_caminho_seguro_no_workspace(pasta_workspace, &pedido.destino_relativo)
        .map_err(|e: Erro| format!("destino inseguro na bancada: {e}"))?;
    let destino = caminho_longo_disco(&destino_logico);
    let pai = destino
        .parent()
        .ok_or_else(|| "destino sem pasta pai".to_string())?
        .to_path_buf();
    fs::create_dir_all(&pai).map_err(|e| format!("falha ao criar pasta destino: {e}"))?;

    let tmp = pai.join(format!(".atelier-quarentena-{}.tmp", Uuid::new_v4().simple()));
    // Copia e recalcula o SHA-256 no mesmo passe: o que chega ao destino é exatamente o que foi conferido.
    let sha = copiar_com_sha256(&qbin, &tmp)?;
    if !sha.eq_ignore_ascii_case(&pedido.sha256_exibido) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "arquivo em quarentena foi alterado em disco (SHA-256 {sha} != {}); aprovação recusada",
            pedido.sha256_exibido
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let modo = if pedido.conceder_executavel { 0o755 } else { 0o644 };
        if let Err(e) = fs::set_permissions(&tmp, fs::Permissions::from_mode(modo)) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("falha ao aplicar permissão: {e}"));
        }
    }
    // Promoção atômica sem sobrescrever (evita corrida TOCTOU de `exists()` + `rename()`):
    // `hard_link` falha atomicamente com `AlreadyExists` se o destino já existir.
    match fs::hard_link(&tmp, &destino) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp);
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "já existe um arquivo em '{}'; aprovação recusada para não sobrescrever",
                pedido.destino_relativo
            ));
        }
        Err(e) if eh_cross_device_ou_sem_hardlink(&e) => {
            let r = promover_por_copia_exclusiva(
                &tmp,
                &destino,
                &pedido.destino_relativo,
                &pedido.sha256_exibido,
                pedido.conceder_executavel,
            );
            let _ = fs::remove_file(&tmp);
            r?;
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(format!("falha ao promover para a bancada: {e}"));
        }
    }
    let _ = fs::remove_file(&qbin);
    Ok(destino_logico)
}

/// Decide se um arquivo (já com origem registrada) deve ser retido: combina procedência e
/// [`classificar_arquivo_terceiro`]. `dono_local` e `origem` ausentes → `None` (comportamento legado).
pub fn motivo_de_retencao(
    origem_dono_id: Option<&str>,
    dono_local: Option<&str>,
    caminho_relativo: &str,
    executavel: bool,
    cabecalho_bytes: Option<&[u8]>,
) -> Option<MotivoQuarentena> {
    if !eh_de_terceiro(origem_dono_id, dono_local) {
        return None;
    }
    classificar_arquivo_terceiro(caminho_relativo, executavel, cabecalho_bytes)
}
