//! Identidade local do dispositivo (`device.toml`), autoria estruturada e HLC persistido no SQLite.

use crate::db::{Erro, Res};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Teto estrito de deriva futura aceita em HLC remoto (+5 minutos, §5.2).
pub const TETO_DERIVA_FUTURA_MS: u64 = 5 * 60 * 1000;

/// Alfabeto base32 sem caracteres ambíguos (`0`, `o`, `1`, `l`, `i`).
const ALFABETO_TAG: &[u8] = b"23456789abcdefghjkmnpqrstuvwxyz";

/// Identidade persistida deste dispositivo em `<pasta_atelier>/device.toml`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DeviceLocal {
    pub device_id: String,
    pub encarnacao_id: String,
    pub nome: String,
    pub os: String,
}

impl DeviceLocal {
    fn ler_valido(destino: &Path) -> Res<Option<Self>> {
        let texto = match std::fs::read_to_string(destino) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Erro::Invalido(format!("não li {destino:?}: {e}"))),
        };
        let dev: DeviceLocal = toml::from_str(&texto)
            .map_err(|e| Erro::Invalido(format!("device.toml inválido em {destino:?}: {e}")))?;
        if !dev.device_id.trim().is_empty() && !dev.encarnacao_id.trim().is_empty() {
            Ok(Some(dev))
        } else {
            Ok(None)
        }
    }

    fn aguardar_e_ler_vencedor(destino: &Path) -> Res<Self> {
        let mut ultimo_erro = None;
        for tentativa in 0..20 {
            match Self::ler_valido(destino) {
                Ok(Some(dev)) => return Ok(dev),
                Ok(None) => ultimo_erro = Some("device.toml vazio ou incompleto".to_string()),
                Err(e) => ultimo_erro = Some(e.to_string()),
            }
            if tentativa < 19 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        Err(Erro::Invalido(format!(
            "não consegui ler {destino:?} após criação concorrente: {}",
            ultimo_erro.unwrap_or_default()
        )))
    }

    /// Carrega `device.toml` de `pasta` ou cria um novo atomicamente sem sobrescrever
    /// (`tmp + hard_link`, com fallback `OpenOptions::create_new` se o filesystem não suportar hard links).
    pub fn carregar_ou_criar_em(pasta: &Path) -> Res<Self> {
        use std::io::Write;

        let destino = pasta.join("device.toml");
        if destino.exists() {
            if let Some(dev) = Self::ler_valido(&destino)? {
                return Ok(dev);
            }
        }

        std::fs::create_dir_all(pasta)
            .map_err(|e| Erro::Invalido(format!("não criei {pasta:?}: {e}")))?;

        let novo = DeviceLocal {
            device_id: Uuid::new_v4().to_string(),
            encarnacao_id: Uuid::new_v4().to_string(),
            nome: hostname_local(),
            os: os_normalizado().to_string(),
        };

        let conteudo = toml::to_string_pretty(&novo)
            .map_err(|e| Erro::Invalido(format!("falha ao serializar device.toml: {e}")))?;
        let tmp = pasta.join(format!(".device.toml.{}.tmp", Uuid::new_v4()));
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(|e| Erro::Invalido(format!("não criei {tmp:?}: {e}")))?;
            f.write_all(conteudo.as_bytes())
                .and_then(|_| f.sync_all())
                .map_err(|e| {
                    let _ = std::fs::remove_file(&tmp);
                    Erro::Invalido(format!("não gravei {tmp:?}: {e}"))
                })?;
        }

        // `hard_link` é 100% atômico em POSIX e Windows e NUNCA sobrescreve `destino` se já existir.
        match std::fs::hard_link(&tmp, &destino) {
            Ok(()) => {
                let _ = std::fs::remove_file(&tmp);
                return Ok(novo);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(&tmp);
                return Self::aguardar_e_ler_vencedor(&destino);
            }
            Err(_) => {
                // Fallback para filesystems sem suporte a hard link (ex.: FAT32/exFAT/alguns FUSE):
                // usa `O_EXCL` (`create_new(true)`), também sem nunca sobrescrever `destino`.
                let _ = std::fs::remove_file(&tmp);
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&destino)
                {
                    Ok(mut f) => {
                        f.write_all(conteudo.as_bytes())
                            .and_then(|_| f.sync_all())
                            .map_err(|e| Erro::Invalido(format!("não gravei {destino:?}: {e}")))?;
                        return Ok(novo);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        return Self::aguardar_e_ler_vencedor(&destino);
                    }
                    Err(e) => {
                        return Err(Erro::Invalido(format!("não criei {destino:?}: {e}")));
                    }
                }
            }
        }
    }

    /// Carrega ou cria `device.toml` na pasta padrão do atelier (`bancada::pasta_atelier()`).
    pub fn carregar_ou_criar() -> Res<Self> {
        Self::carregar_ou_criar_em(&crate::workspace::pasta_atelier())
    }

    /// Construtor determinístico para testes e para o simulador de múltiplas réplicas.
    pub fn para_teste(device_id: &str, os: &str) -> Self {
        Self {
            device_id: device_id.to_string(),
            encarnacao_id: format!("enc-{device_id}"),
            nome: format!("teste-{device_id}"),
            os: os.to_string(),
        }
    }
}

/// Nome normalizado do sistema operacional atual (`"linux"`, `"windows"`, `"macos"`).
pub fn os_normalizado() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn hostname_local() -> String {
    sysinfo::System::host_name()
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "dispositivo".to_string())
}

/// Autoria estruturada obrigatória em todas as entidades colaborativas (§3.3).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Autor {
    pub tipo: String,
    pub id: String,
    pub handle: String,
    pub tag: String,
}

impl Autor {
    /// Autor humano padrão para o dispositivo local.
    pub fn humano_local(device: &DeviceLocal) -> Self {
        let handle = format!("@{}", sanitizar_handle(&device.nome, "local"));
        Self {
            tipo: "humano".to_string(),
            id: device.device_id.clone(),
            handle,
            tag: tag_de_id(&device.device_id),
        }
    }

    /// Autor humano vindo de um Companion remoto (nunca finge ser o dispositivo local).
    pub fn humano_companion_remoto(device_id: &str, nome: &str) -> Self {
        let id_limpo = device_id.trim();
        let id = format!("companion:{id_limpo}");
        let handle = format!("@companion-{}", sanitizar_handle(nome, "remoto"));
        Self {
            tipo: "humano".to_string(),
            tag: tag_de_id(id_limpo),
            handle,
            id,
        }
    }

    /// Converte um campo legado (`Option<&str>`) em `Autor` estruturado, sem nunca deixar vazio ou nulo.
    pub fn de_legado(autor_texto: Option<&str>, device: &DeviceLocal) -> Self {
        let bruto = match autor_texto.map(str::trim) {
            Some(s) if !s.is_empty() => s,
            _ => return Self::humano_local(device),
        };

        // Se já for um JSON válido de `Autor` preenchido, preserva.
        if bruto.starts_with('{') {
            if let Ok(mut parsed) = serde_json::from_str::<Autor>(bruto) {
                if !parsed.tipo.trim().is_empty() && !parsed.id.trim().is_empty() {
                    if parsed.handle.trim().is_empty() {
                        parsed.handle = format!("@{}", sanitizar_handle(&parsed.id, "local"));
                    }
                    if parsed.tag.trim().is_empty() {
                        parsed.tag = tag_de_id(&parsed.id);
                    }
                    return parsed;
                }
            }
        }

        let lower = bruto.to_lowercase();
        let eh_agente = [
            "claude",
            "codex",
            "gemini",
            "antigravity",
            "agente",
            "orquestrador",
            "mcp",
            "bot",
            "sistema",
        ]
        .iter()
        .any(|k| lower.contains(k));

        if eh_agente {
            let slug = sanitizar_handle(bruto, "agente");
            let id = format!("agente:{slug}");
            Self {
                tipo: "agente".to_string(),
                tag: tag_de_id(&id),
                handle: format!("@{slug}"),
                id,
            }
        } else {
            let slug = sanitizar_handle(bruto, "local");
            Self {
                tipo: "humano".to_string(),
                id: device.device_id.clone(),
                handle: format!("@{slug}"),
                tag: tag_de_id(&device.device_id),
            }
        }
    }
}

fn sanitizar_handle(texto: &str, fallback: &str) -> String {
    let limpo: String = texto
        .trim()
        .trim_start_matches('@')
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else if c.is_whitespace() || c == '.' || c == '/' {
                '-'
            } else {
                '\0'
            }
        })
        .filter(|&c| c != '\0')
        .collect();
    let compactado = limpo.trim_matches('-').to_string();
    if compactado.is_empty() {
        fallback.to_string()
    } else {
        compactado
    }
}

/// Gera sufixo determinístico de 4 caracteres a partir de `BLAKE3(id)` sem `0/o/1/l/i`.
pub fn tag_de_id(id: &str) -> String {
    let hash = blake3::hash(id.as_bytes());
    let bytes = hash.as_bytes();
    let mut out = String::with_capacity(4);
    for &b in &bytes[..4] {
        let idx = (b as usize) % ALFABETO_TAG.len();
        out.push(ALFABETO_TAG[idx] as char);
    }
    out
}

/// Relógio Lógico Híbrido (HLC) em formato lexicograficamente ordenável:
/// `"{wall_ms:016x}-{logical:04x}-{device_id}"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hlc {
    pub wall_ms: u64,
    pub logical: u16,
    pub device_id: String,
}

impl fmt::Display for Hlc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}-{:04x}-{}", self.wall_ms, self.logical, self.device_id)
    }
}

impl FromStr for Hlc {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut partes = s.splitn(3, '-');
        let wall_str = partes.next().ok_or_else(|| "HLC vazio".to_string())?;
        let log_str = partes.next().ok_or_else(|| "HLC sem contador lógico".to_string())?;
        let dev_str = partes.next().ok_or_else(|| "HLC sem device_id".to_string())?;

        if wall_str.len() != 16 || log_str.len() != 4 || dev_str.trim().is_empty() {
            return Err(format!("formato de HLC inválido: {s}"));
        }

        let wall_ms = u64::from_str_radix(wall_str, 16)
            .map_err(|e| format!("wall_ms inválido no HLC ({s}): {e}"))?;
        let logical = u16::from_str_radix(log_str, 16)
            .map_err(|e| format!("logical inválido no HLC ({s}): {e}"))?;

        Ok(Self {
            wall_ms,
            logical,
            device_id: dev_str.to_string(),
        })
    }
}

impl Ord for Hlc {
    fn cmp(&self, other: &Self) -> Ordering {
        self.wall_ms
            .cmp(&other.wall_ms)
            .then_with(|| self.logical.cmp(&other.logical))
            .then_with(|| self.device_id.cmp(&other.device_id))
    }
}

impl PartialOrd for Hlc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Timestamp atual em milissegundos desde UNIX_EPOCH.
pub fn agora_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn ler_ultimo_hlc(conn: &Connection) -> Res<Option<Hlc>> {
    let valor: Option<String> = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'ultimo_hlc'", [], |r| r.get(0))
        .optional()?;
    match valor {
        Some(s) if !s.trim().is_empty() => Ok(Hlc::from_str(&s).ok()),
        _ => Ok(None),
    }
}

fn gravar_ultimo_hlc(conn: &Connection, hlc: &str) -> Res<()> {
    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES ('ultimo_hlc', ?1) \
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        params![hlc],
    )?;
    Ok(())
}

/// Avança monotonicamente o HLC local em `sync_meta` na mesma conexão/transação.
pub fn avancar_hlc(conn: &Connection, device_id: &str, agora_ms: u64) -> Res<String> {
    if device_id.trim().is_empty() {
        return Err(Erro::Invalido("device_id vazio ao avançar HLC".into()));
    }
    let anterior = ler_ultimo_hlc(conn)?;
    let (wall_ms, logical) = match anterior {
        Some(prev) if agora_ms > prev.wall_ms => (agora_ms, 0),
        Some(prev) => match prev.logical.checked_add(1) {
            Some(next) => (prev.wall_ms, next),
            None => (prev.wall_ms.saturating_add(1), 0),
        },
        None => (agora_ms, 0),
    };
    let novo = Hlc {
        wall_ms,
        logical,
        device_id: device_id.to_string(),
    };
    let texto = novo.to_string();
    gravar_ultimo_hlc(conn, &texto)?;
    Ok(texto)
}

/// Faz parse de um HLC remoto e rejeita relógios mais de +5 minutos no futuro (§5.2).
pub fn validar_hlc_remoto(hlc_remoto: &str, agora_ms: u64) -> Result<Hlc, String> {
    let hlc = Hlc::from_str(hlc_remoto)?;
    let limite = agora_ms.saturating_add(TETO_DERIVA_FUTURA_MS);
    if hlc.wall_ms > limite {
        return Err(format!(
            "HLC remoto além do teto de +5 min ({} > {})",
            hlc.wall_ms, limite
        ));
    }
    Ok(hlc)
}

/// Valida um HLC remoto (+5 min) e avança `ultimo_hlc` local para ficar estritamente maior
/// que o remoto, o local anterior e `>= agora_ms`.
pub fn mesclar_hlc_remoto(
    conn: &Connection,
    local_device_id: &str,
    hlc_remoto: &str,
    agora_ms: u64,
) -> Res<String> {
    if local_device_id.trim().is_empty() {
        return Err(Erro::Invalido("device_id local vazio ao mesclar HLC".into()));
    }
    let remoto = validar_hlc_remoto(hlc_remoto, agora_ms).map_err(Erro::Invalido)?;
    let local = ler_ultimo_hlc(conn)?;

    let local_wall = local.as_ref().map(|h| h.wall_ms).unwrap_or(0);
    let max_wall = agora_ms.max(remoto.wall_ms).max(local_wall);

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

    let novo = Hlc {
        wall_ms,
        logical,
        device_id: local_device_id.to_string(),
    };
    let texto = novo.to_string();
    gravar_ultimo_hlc(conn, &texto)?;
    Ok(texto)
}

/// Extrai o `device_id` embutido em um HLC no formato `"{wall:016x}-{log:04x}-{device_id}"`.
/// Retorna `""` se o HLC estiver vazio ou não contiver `device_id`.
pub(crate) fn device_de_hlc(hlc: &str) -> &str {
    let mut partes = hlc.splitn(3, '-');
    let _ = partes.next();
    let _ = partes.next();
    partes.next().unwrap_or("").trim()
}

/// Ordem LWW determinística por `(hlc, device_id)`.
pub fn comparar_lww(hlc_a: &str, dev_a: &str, hlc_b: &str, dev_b: &str) -> Ordering {
    hlc_a.cmp(hlc_b).then_with(|| dev_a.cmp(dev_b))
}

#[cfg(test)]
mod testes {
    use super::*;

    fn conn_sync_meta() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE sync_meta (chave TEXT PRIMARY KEY, valor TEXT NOT NULL);")
            .unwrap();
        c
    }

    #[test]
    fn device_local_cria_e_recarrega_em_pasta_temporaria() {
        let dir = std::env::temp_dir().join(format!("atelier-dev-{}", Uuid::new_v4()));
        let primeiro = DeviceLocal::carregar_ou_criar_em(&dir).unwrap();
        assert!(!primeiro.device_id.is_empty());
        assert!(!primeiro.encarnacao_id.is_empty());
        assert!(dir.join("device.toml").exists());

        let segundo = DeviceLocal::carregar_ou_criar_em(&dir).unwrap();
        assert_eq!(primeiro, segundo, "reabrir deve preservar a mesma identidade");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tag_de_id_tem_4_chars_sem_ambiguos() {
        for id in ["dev-1", "dev-2", "550e8400-e29b-41d4-a716-446655440000", "agente:claude"] {
            let tag = tag_de_id(id);
            assert_eq!(tag.len(), 4);
            for ch in tag.chars() {
                assert!(
                    !matches!(ch, '0' | 'o' | '1' | 'l' | 'i'),
                    "caractere ambíguo {ch} em {tag}"
                );
            }
            assert_eq!(tag, tag_de_id(id), "deve ser determinística");
        }
    }

    #[test]
    fn autor_de_legado_nunca_fica_vazio_e_separa_humano_de_agente() {
        let dev = DeviceLocal::para_teste("dev-a", "linux");

        let vazio = Autor::de_legado(None, &dev);
        assert_eq!(vazio.tipo, "humano");
        assert_eq!(vazio.id, "dev-a");
        assert!(!vazio.handle.is_empty());
        assert_eq!(vazio.tag.len(), 4);

        let humano = Autor::de_legado(Some("Paulo"), &dev);
        assert_eq!(humano.tipo, "humano");
        assert_eq!(humano.id, "dev-a");
        assert_eq!(humano.handle, "@paulo");

        let agente = Autor::de_legado(Some("Claude"), &dev);
        assert_eq!(agente.tipo, "agente");
        assert_eq!(agente.id, "agente:claude");
        assert_eq!(agente.handle, "@claude");
        assert_eq!(agente.tag.len(), 4);

        let json_str = serde_json::to_string(&agente).unwrap();
        assert_eq!(Autor::de_legado(Some(&json_str), &dev), agente);
    }

    #[test]
    fn hlc_monotonico_ordenacao_e_rejeicao_deriva_futura() {
        let c = conn_sync_meta();

        let h1 = avancar_hlc(&c, "dev-a", 1_700_000_000_000).unwrap();
        let h2 = avancar_hlc(&c, "dev-a", 1_700_000_000_000).unwrap();
        let h3 = avancar_hlc(&c, "dev-a", 1_699_000_000_000).unwrap(); // relógio voltou
        let h4 = avancar_hlc(&c, "dev-a", 1_700_000_000_500).unwrap();

        assert!(h1 < h2, "{h1} < {h2}");
        assert!(h2 < h3, "relógio voltando ainda mantém monotonicidade: {h2} < {h3}");
        assert!(h3 < h4, "{h3} < {h4}");

        let p1 = Hlc::from_str(&h1).unwrap();
        let p4 = Hlc::from_str(&h4).unwrap();
        assert!(p1 < p4);
        assert_eq!(p1.to_string(), h1);

        // Desempate LWW determinístico
        assert_eq!(comparar_lww(&h1, "dev-a", &h1, "dev-b"), Ordering::Less);
        assert_eq!(comparar_lww(&h2, "dev-a", &h1, "dev-z"), Ordering::Greater);

        // Rejeição de HLC remoto > +5 min
        let futuro_ok = Hlc {
            wall_ms: 1_700_000_000_500 + TETO_DERIVA_FUTURA_MS,
            logical: 0,
            device_id: "dev-b".into(),
        }
        .to_string();
        assert!(validar_hlc_remoto(&futuro_ok, 1_700_000_000_500).is_ok());

        let futuro_demais = Hlc {
            wall_ms: 1_700_000_000_500 + TETO_DERIVA_FUTURA_MS + 1,
            logical: 0,
            device_id: "dev-b".into(),
        }
        .to_string();
        assert!(validar_hlc_remoto(&futuro_demais, 1_700_000_000_500).is_err());
        assert!(mesclar_hlc_remoto(&c, "dev-a", &futuro_demais, 1_700_000_000_500).is_err());

        // Mescla válida avança além do remoto
        let mesclado = mesclar_hlc_remoto(&c, "dev-a", &futuro_ok, 1_700_000_000_500).unwrap();
        assert!(mesclado > futuro_ok, "{mesclado} > {futuro_ok}");
    }

    #[test]
    fn m3_device_local_criacao_concorrente_sem_corrida() {
        use std::sync::{Arc, Barrier};
        let dir = std::env::temp_dir().join(format!("atelier-dev-race-{}", Uuid::new_v4()));
        let n = 16usize;
        let barreira = Arc::new(Barrier::new(n));
        let mut handles = Vec::with_capacity(n);
        for _ in 0..n {
            let b = barreira.clone();
            let d = dir.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                DeviceLocal::carregar_ou_criar_em(&d).unwrap()
            }));
        }
        let resultados: Vec<DeviceLocal> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let primeiro = &resultados[0];
        for r in &resultados[1..] {
            assert_eq!(r, primeiro, "todas as threads devem convergir para o mesmo device.toml");
        }
        let sobras: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(sobras.is_empty(), "não pode sobrar arquivo .tmp: {sobras:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
