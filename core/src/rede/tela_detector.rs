//! Detector genérico de janelas/espera do Portal Remoto de Tela (#150, Fatia 2).
//!
//! Duas camadas complementares, 100% locais e sem hardcode de ferramentas ou empresas:
//!
//! 1. **Camada universal ([`MonitorEsperaAgente`], 100% dos SOs):** quando um turno de agente
//!    fica silencioso por mais de `silencio_agente_segs` sem pendência ACP explícita e possui
//!    processo filho externo ativo (filtrando shells, adaptadores e compiladores de rotina),
//!    emite [`SinalTelaAtencao`] com debounce/cooldown de 30 s e limpeza automática (`ativo: false`)
//!    quando o processo externo encerra ou o turno sai do silêncio.
//! 2. **Camada nativa configurável ([`DetectorNativoTela`]):** só é ligada quando o Portal de
//!    Tela está habilitado, o detector está habilitado e há pelo menos um peer `Par` conectado
//!    (zero threads/CPU quando desligado).
//!    - Linux Wayland: Unix socket puro (`$NIRI_SOCKET`, `$SWAYSOCK`, `$HYPRLAND_INSTANCE_SIGNATURE`).
//!    - Linux X11: `x11rb` monitorando `_NET_CLIENT_LIST` e `_NET_WM_STATE_DEMANDS_ATTENTION`.
//!    - Windows: `windows 0.62` (`SetWinEventHook`, `HSHELL_FLASH`, `QueryFullProcessImageNameW`).
//!
//! **Privacidade e fail-closed:**
//! - `tela_detector.json` fica em `pasta_atelier` e nunca sincroniza.
//! - `incluir_titulo_janela` é `false` por padrão: títulos de janela nunca entram no `resumo`
//!   a menos que o usuário habilite explicitamente.
//! - Todo `resumo` é sanitizado (sem caracteres de controle) e truncado a `<= 120` caracteres.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// Nome do arquivo local de configuração do detector em `pasta_atelier` (nunca sincroniza).
pub const ARQUIVO_CONFIG_DETECTOR_TELA: &str = "tela_detector.json";

/// Teto de leitura do `tela_detector.json` (64 KiB).
const MAX_BYTES_CONFIG_DETECTOR: u64 = 64 * 1024;

/// Limites de `silencio_agente_segs` (padrão 12 s, faixa 5..=120 s).
pub const SILENCIO_AGENTE_MIN_SEGS: u64 = 5;
pub const SILENCIO_AGENTE_MAX_SEGS: u64 = 120;
pub const SILENCIO_AGENTE_PADRAO_SEGS: u64 = 12;

/// Debounce/cooldown padrão por episódio (30 s).
pub const COOLDOWN_EPISODIO_SEGS: u64 = 30;

/// Limites de segurança do contrato `TelaAtencao`.
pub const MAX_REGRAS_JANELA: usize = 64;
pub const MAX_RESUMO_CHARS: usize = 120;
pub const MAX_EPISODIO_ID_CHARS: usize = 128;
pub const MAX_TTL_TELA_ATENCAO_SEGS: u32 = 300;
pub const TTL_TELA_ATENCAO_PADRAO_SEGS: u32 = 60;

/// Origens válidas de [`SinalTelaAtencao`] / `MensagemRpc::TelaAtencao`.
pub const ORIGEM_TURNO_SILENCIOSO: &str = "turno_silencioso";
pub const ORIGEM_JANELA_NATIVA: &str = "janela_nativa";

fn verdadeiro() -> bool {
    true
}

fn silencio_padrao() -> u64 {
    SILENCIO_AGENTE_PADRAO_SEGS
}

// ---------- Configuração local (`tela_detector.json`) ----------

/// Regra configurável pelo usuário para detectar janelas específicas (sem nenhum hardcode).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegraJanela {
    #[serde(default)]
    pub nome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titulo_contem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_contem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executavel_contem: Option<String>,
    #[serde(default)]
    pub so_durante_turno_ativo: bool,
}

impl RegraJanela {
    fn normalizada(mut self) -> Option<Self> {
        self.nome = sanitizar_texto(&self.nome, 80);
        self.titulo_contem = normalizar_filtro_opt(self.titulo_contem);
        self.app_contem = normalizar_filtro_opt(self.app_contem);
        self.executavel_contem = normalizar_filtro_opt(self.executavel_contem);
        if self.titulo_contem.is_none()
            && self.app_contem.is_none()
            && self.executavel_contem.is_none()
        {
            return None;
        }
        Some(self)
    }
}

fn normalizar_filtro_opt(v: Option<String>) -> Option<String> {
    v.map(|s| sanitizar_texto(&s, MAX_RESUMO_CHARS))
        .filter(|s| !s.is_empty())
}

/// Configuração local do detector de janelas/espera (`pasta_atelier/tela_detector.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDetectorTela {
    /// Habilitado por padrão quando o Portal de Tela estiver habilitado.
    #[serde(default = "verdadeiro")]
    pub habilitado: bool,
    /// Segundos de silêncio do turno do agente antes de checar processo externo (padrão 12, faixa 5..=120).
    #[serde(default = "silencio_padrao")]
    pub silencio_agente_segs: u64,
    /// Detecta flag de urgência do SO (`_NET_WM_STATE_DEMANDS_ATTENTION`, `is_urgent`, `HSHELL_FLASH`).
    #[serde(default = "verdadeiro")]
    pub detectar_urgencia_so: bool,
    /// Privacidade por padrão (`false`): só inclui título da janela no resumo se o usuário ligar.
    #[serde(default)]
    pub incluir_titulo_janela: bool,
    /// Regras personalizadas de janela (sem nenhum valor pré-fixado).
    #[serde(default)]
    pub regras: Vec<RegraJanela>,
}

impl Default for ConfigDetectorTela {
    fn default() -> Self {
        Self {
            habilitado: true,
            silencio_agente_segs: SILENCIO_AGENTE_PADRAO_SEGS,
            detectar_urgencia_so: true,
            incluir_titulo_janela: false,
            regras: Vec::new(),
        }
    }
}

impl ConfigDetectorTela {
    /// Aplica clamp de limites, limpeza de textos e teto de regras.
    pub fn normalizada(mut self) -> Self {
        self.silencio_agente_segs = self
            .silencio_agente_segs
            .clamp(SILENCIO_AGENTE_MIN_SEGS, SILENCIO_AGENTE_MAX_SEGS);
        self.regras = self
            .regras
            .into_iter()
            .filter_map(RegraJanela::normalizada)
            .take(MAX_REGRAS_JANELA)
            .collect();
        self
    }
}

/// Carrega `tela_detector.json` em `pasta_atelier`. Se ausente ou ilegível, devolve o padrão normalizado.
pub fn carregar_config(pasta_atelier: &Path) -> ConfigDetectorTela {
    let caminho = pasta_atelier.join(ARQUIVO_CONFIG_DETECTOR_TELA);
    let Ok(f) = std::fs::File::open(&caminho) else {
        return ConfigDetectorTela::default();
    };
    match f.metadata() {
        Ok(m) if m.is_file() && m.len() <= MAX_BYTES_CONFIG_DETECTOR => {}
        _ => return ConfigDetectorTela::default(),
    }
    let mut bytes = Vec::with_capacity(1024);
    if f.take(MAX_BYTES_CONFIG_DETECTOR + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_BYTES_CONFIG_DETECTOR
    {
        return ConfigDetectorTela::default();
    }
    serde_json::from_slice::<ConfigDetectorTela>(&bytes)
        .map(ConfigDetectorTela::normalizada)
        .unwrap_or_default()
}

/// Salva `tela_detector.json` em `pasta_atelier` com escrita atômica (`tmp` + `sync_all` + `rename`).
pub fn salvar_config(
    pasta_atelier: &Path,
    cfg: &ConfigDetectorTela,
) -> Result<ConfigDetectorTela, String> {
    let normalizada = cfg.clone().normalizada();
    let json = serde_json::to_string_pretty(&normalizada)
        .map_err(|e| format!("falha ao serializar {ARQUIVO_CONFIG_DETECTOR_TELA}: {e}"))?;
    std::fs::create_dir_all(pasta_atelier)
        .map_err(|e| format!("falha ao criar pasta do atelier: {e}"))?;
    let destino = pasta_atelier.join(ARQUIVO_CONFIG_DETECTOR_TELA);
    let tmp = pasta_atelier.join(format!(
        "{ARQUIVO_CONFIG_DETECTOR_TELA}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &destino)
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("falha ao gravar {ARQUIVO_CONFIG_DETECTOR_TELA}: {e}"));
    }
    Ok(normalizada)
}

// ---------- Sanitização e validação ----------

/// Remove caracteres de controle, colapsa espaços e trunca a `max_chars` caracteres Unicode.
pub fn sanitizar_texto(texto: &str, max_chars: usize) -> String {
    let mut limpo = String::with_capacity(texto.len().min(max_chars));
    let mut ultimo_espaco = true;
    let mut qtd = 0usize;
    for ch in texto.chars() {
        let c = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if c == ' ' {
            if ultimo_espaco {
                continue;
            }
            ultimo_espaco = true;
        } else {
            ultimo_espaco = false;
        }
        if qtd >= max_chars {
            break;
        }
        limpo.push(c);
        qtd += 1;
    }
    while limpo.ends_with(' ') {
        limpo.pop();
    }
    limpo
}

/// Sanitiza e trunca `resumo` ao limite rígido do protocolo (`<= 120` caracteres).
pub fn sanitizar_resumo(texto: &str) -> String {
    sanitizar_texto(texto, MAX_RESUMO_CHARS)
}

/// Confere se `episodio_id` respeita os limites de segurança (`1..=128` chars, sem controles).
pub fn validar_episodio_id(id: &str) -> bool {
    let t = id.trim();
    !t.is_empty()
        && t.chars().count() <= MAX_EPISODIO_ID_CHARS
        && !t.chars().any(|c| c.is_control())
}

/// Confere se `origem` pertence à allowlist do contrato (`turno_silencioso` | `janela_nativa`).
pub fn origem_valida(origem: &str) -> bool {
    origem == ORIGEM_TURNO_SILENCIOSO || origem == ORIGEM_JANELA_NATIVA
}

// ---------- Regras de janela e privacidade ----------

/// Metadados observados de uma janela nativa do SO.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoJanela {
    pub id: String,
    pub titulo: String,
    pub app: String,
    pub executavel: String,
    pub urgente: bool,
}

fn contem_case_insensitive(palheiro: &str, agulha: &str) -> bool {
    if agulha.is_empty() {
        return false;
    }
    palheiro.to_lowercase().contains(&agulha.to_lowercase())
}

/// Avalia se uma janela satisfaz uma [`RegraJanela`] (AND lógico entre critérios preenchidos).
pub fn avaliar_regra(regra: &RegraJanela, janela: &InfoJanela, turno_ativo: bool) -> bool {
    if regra.so_durante_turno_ativo && !turno_ativo {
        return false;
    }
    let mut tem_criterio = false;
    if let Some(ref f) = regra.titulo_contem
        && !f.trim().is_empty()
    {
        tem_criterio = true;
        if !contem_case_insensitive(&janela.titulo, f.trim()) {
            return false;
        }
    }
    if let Some(ref f) = regra.app_contem
        && !f.trim().is_empty()
    {
        tem_criterio = true;
        if !contem_case_insensitive(&janela.app, f.trim()) {
            return false;
        }
    }
    if let Some(ref f) = regra.executavel_contem
        && !f.trim().is_empty()
    {
        tem_criterio = true;
        if !contem_case_insensitive(&janela.executavel, f.trim()) {
            return false;
        }
    }
    tem_criterio
}

/// Avalia uma janela sob `cfg`, devolvendo o `resumo` sanitizado se ela deve sinalizar atenção.
///
/// Respeita estritamente `cfg.incluir_titulo_janela == false`: quando desligado, o título da
/// janela nunca entra no texto devolvido (mesmo que a regra tenha casado por `titulo_contem`).
pub fn avaliar_janela(
    janela: &InfoJanela,
    cfg: &ConfigDetectorTela,
    turno_ativo: bool,
) -> Option<String> {
    if !cfg.habilitado {
        return None;
    }
    let id_app = primeiro_nao_vazio(&[&janela.app, &janela.executavel]);
    let titulo_opt = if cfg.incluir_titulo_janela {
        let t = sanitizar_resumo(&janela.titulo);
        (!t.is_empty()).then_some(t)
    } else {
        None
    };

    for regra in &cfg.regras {
        if avaliar_regra(regra, janela, turno_ativo) {
            let rotulo = sanitizar_texto(&regra.nome, 60);
            let base = if !rotulo.is_empty() {
                format!("Janela detectada ({rotulo})")
            } else if let Some(app) = id_app {
                format!("Janela detectada: {app}")
            } else {
                "Janela aguardando atenção".to_string()
            };
            let bruto = match (rotulo.is_empty(), id_app, titulo_opt) {
                (false, Some(app), Some(t)) => format!("{base} · {app}: {t}"),
                (false, Some(app), None) => format!("{base} · {app}"),
                (false, None, Some(t)) => format!("{base}: {t}"),
                (true, Some(_), Some(t)) => format!("{base} — {t}"),
                (true, None, Some(t)) => format!("Janela detectada: {t}"),
                _ => base,
            };
            return Some(sanitizar_resumo(&bruto));
        }
    }

    if cfg.detectar_urgencia_so && janela.urgente {
        let bruto = match (id_app, titulo_opt) {
            (Some(app), Some(t)) => format!("Janela urgente ({app}): {t}"),
            (Some(app), None) => format!("Janela urgente: {app}"),
            (None, Some(t)) => format!("Janela urgente: {t}"),
            (None, None) => "Janela pedindo atenção".to_string(),
        };
        return Some(sanitizar_resumo(&bruto));
    }

    None
}

fn primeiro_nao_vazio<'a>(candidatos: &[&'a str]) -> Option<&'a str> {
    candidatos
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
}

// ---------- Sinal unificado ----------

/// Sinal pronto para ser encaminhado via `RedeGerente::notificar_tela_atencao`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SinalTelaAtencao {
    pub workspace_id: Option<String>,
    pub conversa_uuid: Option<String>,
    pub episodio_id: String,
    pub origem: String,
    pub resumo: String,
    pub ativo: bool,
    pub ttl_segs: u32,
}

// ---------- Camada universal (`MonitorEsperaAgente` — 100% dos SOs) ----------

/// Processo descendente externo detectado abaixo do adaptador do agente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessoFilho {
    pub pid: u32,
    pub nome: String,
}

/// Filtra shells, adaptadores, runtimes e ferramentas de compilação/rotina que não indicam
/// uma janela interativa externa esperando ação do usuário.
pub(crate) fn eh_processo_rotina(nome: &str) -> bool {
    let base = nome.trim().to_ascii_lowercase();
    let sem_ext = base.strip_suffix(".exe").unwrap_or(&base);
    matches!(
        sem_ext,
        "" | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ash"
            | "ksh"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "conhost"
            | "wsl"
            | "wslhost"
            | "node"
            | "nodejs"
            | "bun"
            | "deno"
            | "python"
            | "python3"
            | "atelier"
            | "atelier-mcp"
            | "claude"
            | "codex"
            | "opencode"
            | "gemini"
            | "cargo"
            | "rustc"
            | "rustdoc"
            | "clippy-driver"
            | "rust-analyzer"
            | "rustfmt"
            | "cc"
            | "gcc"
            | "g++"
            | "clang"
            | "clang++"
            | "ld"
            | "lld"
            | "mold"
            | "ar"
            | "as"
            | "make"
            | "cmake"
            | "ninja"
            | "msbuild"
            | "cl"
            | "link"
            | "git"
            | "rg"
            | "ripgrep"
            | "fd"
            | "find"
            | "grep"
            | "egrep"
            | "fgrep"
            | "sed"
            | "awk"
            | "gawk"
            | "tar"
            | "gzip"
            | "gunzip"
            | "bzip2"
            | "xz"
            | "zip"
            | "unzip"
            | "npm"
            | "npx"
            | "pnpm"
            | "yarn"
            | "uv"
            | "pip"
            | "pip3"
            | "go"
            | "tsc"
            | "esbuild"
            | "vite"
            | "pytest"
            | "jest"
            | "vitest"
            | "sleep"
            | "cat"
            | "tail"
            | "head"
            | "tee"
            | "xargs"
            | "env"
            | "timeout"
            | "stdbuf"
            | "sort"
            | "uniq"
            | "wc"
            | "cut"
            | "tr"
            | "diff"
            | "cp"
            | "mv"
            | "rm"
            | "mkdir"
            | "chmod"
            | "chown"
            | "ps"
            | "which"
            | "true"
            | "false"
            | "systemd"
            | "dbus-daemon"
    )
}

/// Lista descendentes ativos externos abaixo de `pid_raiz`, excluindo shells, adaptadores e
/// compiladores de rotina.
pub fn filhos_externos_ativos(pid_raiz: u32) -> Vec<ProcessoFilho> {
    if pid_raiz == 0 {
        return Vec::new();
    }
    #[cfg(target_os = "linux")]
    {
        filhos_externos_em_proc(Path::new("/proc"), pid_raiz)
    }
    #[cfg(windows)]
    {
        filhos_externos_windows(pid_raiz)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
fn filhos_externos_em_proc(proc_dir: &Path, pid_raiz: u32) -> Vec<ProcessoFilho> {
    use std::collections::{HashSet, VecDeque};

    const LIMITE_NOS: usize = 512;
    let mut visitados = HashSet::new();
    let mut fila = VecDeque::new();
    visitados.insert(pid_raiz);
    fila.push_back(pid_raiz);

    let mut encontrados = Vec::new();

    while let Some(pid) = fila.pop_front() {
        let task_dir = proc_dir.join(pid.to_string()).join("task");
        let Ok(entries) = std::fs::read_dir(&task_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let children_path = entry.path().join("children");
            let Ok(conteudo) = std::fs::read_to_string(&children_path) else {
                continue;
            };
            for tok in conteudo.split_whitespace() {
                let Ok(child_pid) = tok.parse::<u32>() else {
                    continue;
                };
                if visitados.len() >= LIMITE_NOS {
                    break;
                }
                if !visitados.insert(child_pid) {
                    continue;
                }
                fila.push_back(child_pid);
                let comm_path = proc_dir.join(child_pid.to_string()).join("comm");
                if let Ok(comm_raw) = std::fs::read_to_string(&comm_path) {
                    let nome = sanitizar_texto(&comm_raw, 64);
                    if !nome.is_empty() && !eh_processo_rotina(&nome) {
                        encontrados.push(ProcessoFilho {
                            pid: child_pid,
                            nome,
                        });
                    }
                }
            }
        }
    }

    encontrados.sort_by_key(|p| p.pid);
    encontrados
}

#[cfg(windows)]
fn filhos_externos_windows(pid_raiz: u32) -> Vec<ProcessoFilho> {
    use std::collections::{HashSet, VecDeque};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: snapshot de processos somente leitura, fechado com `CloseHandle` antes de retornar.
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };

    let mut por_pai: HashMap<u32, Vec<(u32, String)>> = HashMap::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    // SAFETY: `entry.dwSize` inicializado; buffer `szExeFile` terminado em NUL pelo kernel.
    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let fim = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let nome = sanitizar_texto(&String::from_utf16_lossy(&entry.szExeFile[..fim]), 64);
            por_pai
                .entry(entry.th32ParentProcessID)
                .or_default()
                .push((entry.th32ProcessID, nome));
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    // SAFETY: `snap` veio de `CreateToolhelp32Snapshot`.
    let _ = unsafe { CloseHandle(snap) };

    const LIMITE_NOS: usize = 512;
    let mut visitados = HashSet::new();
    let mut fila = VecDeque::new();
    visitados.insert(pid_raiz);
    fila.push_back(pid_raiz);

    let mut encontrados = Vec::new();
    while let Some(pid) = fila.pop_front() {
        let Some(filhos) = por_pai.get(&pid) else {
            continue;
        };
        for (child_pid, nome) in filhos {
            if visitados.len() >= LIMITE_NOS {
                break;
            }
            if !visitados.insert(*child_pid) {
                continue;
            }
            fila.push_back(*child_pid);
            if !nome.is_empty() && !eh_processo_rotina(nome) {
                encontrados.push(ProcessoFilho {
                    pid: *child_pid,
                    nome: nome.clone(),
                });
            }
        }
    }

    encontrados.sort_by_key(|p| p.pid);
    encontrados
}

struct EstadoEpisodioAgente {
    episodio_id: String,
    workspace_id: Option<String>,
    ultimo_resumo: String,
    ultimo_envio: Instant,
}

/// Monitor universal de turno silencioso com processo filho externo ativo.
///
/// Mantém cooldown/debounce de 30 s por episódio e emite limpeza (`ativo: false`) quando a
/// espera termina (processo filho encerra, chega pendência ACP, silêncio zera ou detector é desligado).
pub struct MonitorEsperaAgente {
    episodios: HashMap<String, EstadoEpisodioAgente>,
    cooldown: Duration,
}

impl Default for MonitorEsperaAgente {
    fn default() -> Self {
        Self::novo()
    }
}

impl MonitorEsperaAgente {
    pub fn novo() -> Self {
        Self {
            episodios: HashMap::new(),
            cooldown: Duration::from_secs(COOLDOWN_EPISODIO_SEGS),
        }
    }

    /// Ajusta o cooldown entre re-emissões do mesmo episódio (útil em testes).
    pub fn com_cooldown(mut self, cooldown: Duration) -> Self {
        self.cooldown = cooldown;
        self
    }

    /// Avalia o estado de silêncio de um turno ativo, consultando `filhos_externos_ativos(pid)`.
    pub fn avaliar_turno_silencioso(
        &mut self,
        conversa_uuid: &str,
        workspace_id: Option<&str>,
        pid_agente: Option<u32>,
        segundos_silencio: u64,
        tem_pendencia_acp: bool,
        cfg: &ConfigDetectorTela,
    ) -> Option<SinalTelaAtencao> {
        let limiar = cfg
            .silencio_agente_segs
            .clamp(SILENCIO_AGENTE_MIN_SEGS, SILENCIO_AGENTE_MAX_SEGS);
        let filhos = if cfg.habilitado
            && !tem_pendencia_acp
            && segundos_silencio >= limiar
            && let Some(pid) = pid_agente
        {
            filhos_externos_ativos(pid)
        } else {
            Vec::new()
        };
        self.avaliar_turno_silencioso_com_filhos(
            conversa_uuid,
            workspace_id,
            &filhos,
            segundos_silencio,
            tem_pendencia_acp,
            cfg,
            Instant::now(),
        )
    }

    /// Versão determinística para testes (recebe lista de filhos e instante atual).
    #[allow(clippy::too_many_arguments)]
    pub fn avaliar_turno_silencioso_com_filhos(
        &mut self,
        conversa_uuid: &str,
        workspace_id: Option<&str>,
        filhos_externos: &[ProcessoFilho],
        segundos_silencio: u64,
        tem_pendencia_acp: bool,
        cfg: &ConfigDetectorTela,
        agora: Instant,
    ) -> Option<SinalTelaAtencao> {
        let limiar = cfg
            .silencio_agente_segs
            .clamp(SILENCIO_AGENTE_MIN_SEGS, SILENCIO_AGENTE_MAX_SEGS);
        let em_espera = cfg.habilitado
            && !tem_pendencia_acp
            && segundos_silencio >= limiar
            && !filhos_externos.is_empty();

        if !em_espera {
            return self.encerrar_conversa(conversa_uuid);
        }

        let mut nomes: Vec<&str> = filhos_externos
            .iter()
            .map(|f| f.nome.trim())
            .filter(|n| !n.is_empty())
            .collect();
        nomes.sort_unstable();
        nomes.dedup();
        let resumo = if nomes.is_empty() {
            "Agente aguardando processo externo".to_string()
        } else {
            let amostra = nomes.into_iter().take(2).collect::<Vec<_>>().join(", ");
            sanitizar_resumo(&format!("Agente aguardando processo externo: {amostra}"))
        };

        if let Some(ep) = self.episodios.get_mut(conversa_uuid) {
            if agora.saturating_duration_since(ep.ultimo_envio) < self.cooldown {
                return None;
            }
            ep.ultimo_envio = agora;
            ep.ultimo_resumo = resumo.clone();
            if let Some(ws) = workspace_id {
                ep.workspace_id = Some(ws.to_string());
            }
            return Some(SinalTelaAtencao {
                workspace_id: ep.workspace_id.clone(),
                conversa_uuid: Some(conversa_uuid.to_string()),
                episodio_id: ep.episodio_id.clone(),
                origem: ORIGEM_TURNO_SILENCIOSO.to_string(),
                resumo,
                ativo: true,
                ttl_segs: TTL_TELA_ATENCAO_PADRAO_SEGS,
            });
        }

        let episodio_id = format!("turno-{}", uuid::Uuid::new_v4().simple());
        let ws = workspace_id.map(str::to_string);
        self.episodios.insert(
            conversa_uuid.to_string(),
            EstadoEpisodioAgente {
                episodio_id: episodio_id.clone(),
                workspace_id: ws.clone(),
                ultimo_resumo: resumo.clone(),
                ultimo_envio: agora,
            },
        );
        Some(SinalTelaAtencao {
            workspace_id: ws,
            conversa_uuid: Some(conversa_uuid.to_string()),
            episodio_id,
            origem: ORIGEM_TURNO_SILENCIOSO.to_string(),
            resumo,
            ativo: true,
            ttl_segs: TTL_TELA_ATENCAO_PADRAO_SEGS,
        })
    }

    /// Encerra explicitamente o episódio de uma conversa (emitindo `ativo: false` se estava ativo).
    pub fn encerrar_conversa(&mut self, conversa_uuid: &str) -> Option<SinalTelaAtencao> {
        let ep = self.episodios.remove(conversa_uuid)?;
        Some(SinalTelaAtencao {
            workspace_id: ep.workspace_id,
            conversa_uuid: Some(conversa_uuid.to_string()),
            episodio_id: ep.episodio_id,
            origem: ORIGEM_TURNO_SILENCIOSO.to_string(),
            resumo: ep.ultimo_resumo,
            ativo: false,
            ttl_segs: 0,
        })
    }

    /// Limpa todos os episódios mantidos em memória.
    pub fn limpar(&mut self) {
        self.episodios.clear();
    }
}

// ---------- Parsing e máquina de estado dos detectores nativos ----------

/// Evento normalizado vindo de qualquer compositor/SO (Niri, Sway, Hyprland, X11, Windows).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventoJanelaNativa {
    Atualizada(InfoJanela),
    Urgencia { id: String, urgente: bool },
    Fechada { id: String },
}

/// Parseia uma linha JSON do `EventStream` do Niri (`$NIRI_SOCKET`).
///
/// Suporta `WindowOpenedOrChanged`, `WindowUrgencyChanged` e `WindowClosed`.
pub fn parsear_evento_niri(linha: &str) -> Option<EventoJanelaNativa> {
    let v: serde_json::Value = serde_json::from_str(linha.trim()).ok()?;
    if let Some(obj) = v.get("WindowOpenedOrChanged") {
        let w = obj.get("window").unwrap_or(obj);
        let id = valor_para_id(w.get("id")?)?;
        let titulo = w
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        let app = w
            .get("app_id")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        let urgente = w
            .get("is_urgent")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        let executavel = w
            .get("pid")
            .and_then(|x| x.as_u64())
            .and_then(|p| executavel_de_pid(p as u32))
            .unwrap_or_default();
        return Some(EventoJanelaNativa::Atualizada(InfoJanela {
            id,
            titulo,
            app,
            executavel,
            urgente,
        }));
    }
    if let Some(obj) = v.get("WindowUrgencyChanged") {
        let id = valor_para_id(obj.get("id")?)?;
        let urgente = obj.get("urgent").and_then(|x| x.as_bool())?;
        return Some(EventoJanelaNativa::Urgencia { id, urgente });
    }
    if let Some(obj) = v.get("WindowClosed") {
        let id = valor_para_id(obj.get("id")?)?;
        return Some(EventoJanelaNativa::Fechada { id });
    }
    None
}

/// Parseia um payload JSON de evento `window` do IPC i3/Sway (`$SWAYSOCK`).
pub fn parsear_evento_sway(payload: &str) -> Option<EventoJanelaNativa> {
    let v: serde_json::Value = serde_json::from_str(payload.trim()).ok()?;
    let change = v.get("change").and_then(|x| x.as_str())?;
    let c = v.get("container")?;
    let id = valor_para_id(c.get("id")?)?;

    if change == "close" {
        return Some(EventoJanelaNativa::Fechada { id });
    }

    if !matches!(change, "urgent" | "new" | "title" | "focus") {
        return None;
    }

    let titulo = c
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    let app = c
        .get("app_id")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            c.get("window_properties")
                .and_then(|p| p.get("class").or_else(|| p.get("instance")))
                .and_then(|x| x.as_str())
        })
        .unwrap_or_default()
        .to_string();
    let urgente = c.get("urgent").and_then(|x| x.as_bool()).unwrap_or(false);
    let executavel = c
        .get("pid")
        .and_then(|x| x.as_u64())
        .and_then(|p| executavel_de_pid(p as u32))
        .unwrap_or_default();

    Some(EventoJanelaNativa::Atualizada(InfoJanela {
        id,
        titulo,
        app,
        executavel,
        urgente,
    }))
}

/// Monta um pacote binário do protocolo IPC i3/Sway (`"i3-ipc"` + len u32 LE + tipo u32 LE + payload).
pub fn montar_pacote_ipc_sway(tipo: u32, payload: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(14 + payload.len());
    buf.extend_from_slice(b"i3-ipc");
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(&tipo.to_le_bytes());
    buf.extend_from_slice(payload);
    buf
}

/// Lê cabeçalho binário IPC i3/Sway, devolvendo `(tamanho_payload, tipo_evento)`.
pub fn ler_cabecalho_ipc_sway(cab: &[u8; 14]) -> Option<(u32, u32)> {
    if &cab[..6] != b"i3-ipc" {
        return None;
    }
    let len = u32::from_le_bytes([cab[6], cab[7], cab[8], cab[9]]);
    let tipo = u32::from_le_bytes([cab[10], cab[11], cab[12], cab[13]]);
    Some((len, tipo))
}

/// Parseia uma linha `EVENT>>DATA` do `socket2.sock` do Hyprland (`$HYPRLAND_INSTANCE_SIGNATURE`).
///
/// Suporta `openwindow`, `urgent`, `windowtitlev2`, `closewindow`.
pub fn parsear_evento_hyprland(linha: &str) -> Option<EventoJanelaNativa> {
    let linha = linha.trim();
    let (evento, dados) = linha.split_once(">>")?;
    match evento {
        "openwindow" => {
            // formato: WINDOWADDRESS,WORKSPACENAME,WINDOWCLASS,WINDOWTITLE
            let mut partes = dados.splitn(4, ',');
            let id = partes.next()?.trim().to_string();
            let _ws = partes.next()?;
            let app = partes.next()?.trim().to_string();
            let titulo = partes.next().unwrap_or_default().to_string();
            if id.is_empty() {
                return None;
            }
            Some(EventoJanelaNativa::Atualizada(InfoJanela {
                id,
                titulo,
                app,
                executavel: String::new(),
                urgente: false,
            }))
        }
        "urgent" => {
            let id = dados.trim().to_string();
            if id.is_empty() {
                return None;
            }
            Some(EventoJanelaNativa::Urgencia { id, urgente: true })
        }
        "windowtitlev2" => {
            // formato: WINDOWADDRESS,WINDOWTITLE
            let (id_raw, titulo) = dados.split_once(',')?;
            let id = id_raw.trim().to_string();
            if id.is_empty() {
                return None;
            }
            Some(EventoJanelaNativa::Atualizada(InfoJanela {
                id,
                titulo: titulo.to_string(),
                app: String::new(),
                executavel: String::new(),
                urgente: false,
            }))
        }
        "closewindow" => {
            let id = dados.trim().to_string();
            if id.is_empty() {
                return None;
            }
            Some(EventoJanelaNativa::Fechada { id })
        }
        _ => None,
    }
}

fn valor_para_id(v: &serde_json::Value) -> Option<String> {
    if let Some(n) = v.as_u64() {
        Some(n.to_string())
    } else if let Some(n) = v.as_i64() {
        Some(n.to_string())
    } else {
        v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
    }
}

fn executavel_de_pid(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .map(|s| sanitizar_texto(&s, 64))
            .filter(|s| !s.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

struct EpisodioJanelaAtivo {
    episodio_id: String,
    ultimo_resumo: String,
    ultimo_envio: Instant,
}

/// Máquina de estado pura para processar [`EventoJanelaNativa`] com cooldown/debounce de 30 s,
/// controle de privacidade e emissão de limpeza (`ativo: false`).
pub struct EstadoDetectorJanelas {
    janelas: HashMap<String, InfoJanela>,
    episodios: HashMap<String, EpisodioJanelaAtivo>,
    cooldown: Duration,
}

impl Default for EstadoDetectorJanelas {
    fn default() -> Self {
        Self::novo()
    }
}

impl EstadoDetectorJanelas {
    pub fn novo() -> Self {
        Self {
            janelas: HashMap::new(),
            episodios: HashMap::new(),
            cooldown: Duration::from_secs(COOLDOWN_EPISODIO_SEGS),
        }
    }

    pub fn com_cooldown(mut self, cooldown: Duration) -> Self {
        self.cooldown = cooldown;
        self
    }

    /// Processa um evento nativo e devolve o [`SinalTelaAtencao`] a emitir (se houver).
    pub fn processar(
        &mut self,
        evento: EventoJanelaNativa,
        cfg: &ConfigDetectorTela,
        turno_ativo: bool,
        agora: Instant,
    ) -> Option<SinalTelaAtencao> {
        match evento {
            EventoJanelaNativa::Fechada { id } => {
                self.janelas.remove(&id);
                let ep = self.episodios.remove(&id)?;
                Some(SinalTelaAtencao {
                    workspace_id: None,
                    conversa_uuid: None,
                    episodio_id: ep.episodio_id,
                    origem: ORIGEM_JANELA_NATIVA.to_string(),
                    resumo: ep.ultimo_resumo,
                    ativo: false,
                    ttl_segs: 0,
                })
            }
            EventoJanelaNativa::Urgencia { id, urgente } => {
                let janela = self.janelas.entry(id.clone()).or_insert_with(|| InfoJanela {
                    id: id.clone(),
                    ..Default::default()
                });
                janela.urgente = urgente;
                let snap = janela.clone();
                self.avaliar_e_emitir(&id, &snap, cfg, turno_ativo, agora)
            }
            EventoJanelaNativa::Atualizada(nova) => {
                let id = nova.id.clone();
                let janela = self.janelas.entry(id.clone()).or_insert_with(|| InfoJanela {
                    id: id.clone(),
                    ..Default::default()
                });
                janela.titulo = nova.titulo;
                if !nova.app.is_empty() {
                    janela.app = nova.app;
                }
                if !nova.executavel.is_empty() {
                    janela.executavel = nova.executavel;
                }
                janela.urgente = nova.urgente;
                let snap = janela.clone();
                self.avaliar_e_emitir(&id, &snap, cfg, turno_ativo, agora)
            }
        }
    }

    fn avaliar_e_emitir(
        &mut self,
        id: &str,
        janela: &InfoJanela,
        cfg: &ConfigDetectorTela,
        turno_ativo: bool,
        agora: Instant,
    ) -> Option<SinalTelaAtencao> {
        match avaliar_janela(janela, cfg, turno_ativo) {
            Some(resumo) => {
                if let Some(ep) = self.episodios.get_mut(id) {
                    if agora.saturating_duration_since(ep.ultimo_envio) < self.cooldown {
                        return None;
                    }
                    ep.ultimo_envio = agora;
                    ep.ultimo_resumo = resumo.clone();
                    Some(SinalTelaAtencao {
                        workspace_id: None,
                        conversa_uuid: None,
                        episodio_id: ep.episodio_id.clone(),
                        origem: ORIGEM_JANELA_NATIVA.to_string(),
                        resumo,
                        ativo: true,
                        ttl_segs: TTL_TELA_ATENCAO_PADRAO_SEGS,
                    })
                } else {
                    let episodio_id = format!("janela-{}", uuid::Uuid::new_v4().simple());
                    self.episodios.insert(
                        id.to_string(),
                        EpisodioJanelaAtivo {
                            episodio_id: episodio_id.clone(),
                            ultimo_resumo: resumo.clone(),
                            ultimo_envio: agora,
                        },
                    );
                    Some(SinalTelaAtencao {
                        workspace_id: None,
                        conversa_uuid: None,
                        episodio_id,
                        origem: ORIGEM_JANELA_NATIVA.to_string(),
                        resumo,
                        ativo: true,
                        ttl_segs: TTL_TELA_ATENCAO_PADRAO_SEGS,
                    })
                }
            }
            None => {
                let ep = self.episodios.remove(id)?;
                Some(SinalTelaAtencao {
                    workspace_id: None,
                    conversa_uuid: None,
                    episodio_id: ep.episodio_id,
                    origem: ORIGEM_JANELA_NATIVA.to_string(),
                    resumo: ep.ultimo_resumo,
                    ativo: false,
                    ttl_segs: 0,
                })
            }
        }
    }
}

// ---------- Supervisor leve do detector nativo (`DetectorNativoTela`) ----------

type CallbackSinal = Arc<dyn Fn(SinalTelaAtencao) + Send + Sync>;

/// Supervisor leve do detector nativo de janelas/urgência do SO.
///
/// Só nasce quando o Portal de Tela está habilitado, o detector está habilitado e há pelo menos
/// um peer `Par` conectado. Ao chamar [`DetectorNativoTela::parar`] (ou no `Drop`), sinaliza
/// encerramento imediato da thread/socket (zero CPU e zero threads quando desligado).
pub struct DetectorNativoTela {
    backend: &'static str,
    parar_flag: Arc<AtomicBool>,
    #[cfg(windows)]
    thread_id: Arc<std::sync::atomic::AtomicU32>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DetectorNativoTela {
    /// Tenta iniciar o detector nativo para o ambiente gráfico atual.
    ///
    /// Retorna `None` (zero threads) quando não há compositor/display suportado disponível.
    pub fn iniciar<F>(
        cfg_rx: watch::Receiver<ConfigDetectorTela>,
        turno_ativo: Arc<AtomicBool>,
        emitir: F,
    ) -> Option<Self>
    where
        F: Fn(SinalTelaAtencao) + Send + Sync + 'static,
    {
        let cb: CallbackSinal = Arc::new(emitir);
        let parar_flag = Arc::new(AtomicBool::new(false));

        #[cfg(target_os = "linux")]
        {
            linux_nativo::iniciar(parar_flag, cfg_rx, turno_ativo, cb)
        }
        #[cfg(windows)]
        {
            windows_nativo::iniciar(parar_flag, cfg_rx, turno_ativo, cb)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (cfg_rx, turno_ativo, cb, parar_flag);
            None
        }
    }

    pub fn backend_ativo(&self) -> &'static str {
        self.backend
    }

    /// Para a supervisão nativa imediatamente.
    pub fn parar(&mut self) {
        self.parar_flag.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            let tid = self.thread_id.load(Ordering::Acquire);
            if tid != 0 {
                // SAFETY: `PostThreadMessageW(tid, WM_QUIT, ...)` acorda `GetMessageW` da thread do detector.
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                        tid,
                        windows::Win32::UI::WindowsAndMessaging::WM_QUIT,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            }
        }
        // Não bloqueia indefinidamente o caller no Drop; a thread encerra no próximo timeout curto.
        let _ = self.thread.take();
    }
}

impl Drop for DetectorNativoTela {
    fn drop(&mut self) {
        self.parar();
    }
}

// ---------- Backends Linux (Wayland sockets puros + X11 x11rb) ----------

#[cfg(target_os = "linux")]
mod linux_nativo {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;

    enum BackendLinux {
        Niri(PathBuf),
        Sway(PathBuf),
        Hyprland(PathBuf),
        X11,
    }

    impl BackendLinux {
        fn nome(&self) -> &'static str {
            match self {
                Self::Niri(_) => "wayland-niri",
                Self::Sway(_) => "wayland-sway",
                Self::Hyprland(_) => "wayland-hyprland",
                Self::X11 => "x11",
            }
        }
    }

    fn detectar_backend() -> Option<BackendLinux> {
        if let Some(p) = std::env::var_os("NIRI_SOCKET")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.exists())
        {
            return Some(BackendLinux::Niri(p));
        }
        if let Some(p) = std::env::var_os("SWAYSOCK")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.exists())
        {
            return Some(BackendLinux::Sway(p));
        }
        if let Some(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.contains('/') && !s.contains(".."))
        {
            let xdg = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .map(|d| d.join("hypr").join(&sig).join(".socket2.sock"));
            let fallback = PathBuf::from("/tmp")
                .join("hypr")
                .join(&sig)
                .join(".socket2.sock");
            if let Some(p) = xdg.filter(|p| p.exists()) {
                return Some(BackendLinux::Hyprland(p));
            }
            if fallback.exists() {
                return Some(BackendLinux::Hyprland(fallback));
            }
        }
        // Só usa X11 quando não há Wayland ativo (evita ruído/incompletude de XWayland).
        let tem_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let tem_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if !tem_wayland && tem_display {
            return Some(BackendLinux::X11);
        }
        None
    }

    pub(super) fn iniciar(
        parar_flag: Arc<AtomicBool>,
        cfg_rx: watch::Receiver<ConfigDetectorTela>,
        turno_ativo: Arc<AtomicBool>,
        cb: CallbackSinal,
    ) -> Option<DetectorNativoTela> {
        let backend = detectar_backend()?;
        let nome = backend.nome();
        let parar_t = Arc::clone(&parar_flag);
        let handle = std::thread::Builder::new()
            .name(format!("atelier-det-{nome}"))
            .spawn(move || {
                let mut estado = EstadoDetectorJanelas::novo();
                match backend {
                    BackendLinux::Niri(sock) => {
                        rodar_niri(&sock, &parar_t, &cfg_rx, &turno_ativo, &mut estado, &cb)
                    }
                    BackendLinux::Sway(sock) => {
                        rodar_sway(&sock, &parar_t, &cfg_rx, &turno_ativo, &mut estado, &cb)
                    }
                    BackendLinux::Hyprland(sock) => {
                        rodar_hyprland(&sock, &parar_t, &cfg_rx, &turno_ativo, &mut estado, &cb)
                    }
                    BackendLinux::X11 => {
                        rodar_x11(&parar_t, &cfg_rx, &turno_ativo, &mut estado, &cb)
                    }
                }
            })
            .ok()?;

        Some(DetectorNativoTela {
            backend: nome,
            parar_flag,
            thread: Some(handle),
        })
    }

    fn rodar_niri(
        socket_path: &Path,
        parar: &AtomicBool,
        cfg_rx: &watch::Receiver<ConfigDetectorTela>,
        turno_ativo: &AtomicBool,
        estado: &mut EstadoDetectorJanelas,
        cb: &CallbackSinal,
    ) {
        while !parar.load(Ordering::Acquire) {
            let Ok(mut stream) = UnixStream::connect(socket_path) else {
                esperar_ou_parar(parar, Duration::from_secs(2));
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            if stream.write_all(b"\"EventStream\"\n").is_err() {
                esperar_ou_parar(parar, Duration::from_secs(2));
                continue;
            }
            let mut leitor = BufReader::new(stream);
            let mut linha = String::new();
            while !parar.load(Ordering::Acquire) {
                linha.clear();
                match leitor.read_line(&mut linha) {
                    Ok(0) => break,
                    Ok(_) => {
                        if let Some(ev) = parsear_evento_niri(&linha) {
                            let cfg = cfg_rx.borrow().clone();
                            if let Some(sinal) = estado.processar(
                                ev,
                                &cfg,
                                turno_ativo.load(Ordering::Acquire),
                                Instant::now(),
                            ) {
                                cb(sinal);
                            }
                        }
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
            }
            if !parar.load(Ordering::Acquire) {
                esperar_ou_parar(parar, Duration::from_secs(2));
            }
        }
    }

    fn rodar_sway(
        socket_path: &Path,
        parar: &AtomicBool,
        cfg_rx: &watch::Receiver<ConfigDetectorTela>,
        turno_ativo: &AtomicBool,
        estado: &mut EstadoDetectorJanelas,
        cb: &CallbackSinal,
    ) {
        const IPC_SUBSCRIBE: u32 = 2;
        const IPC_EVENT_WINDOW: u32 = 0x8000_0003;
        const MAX_PAYLOAD: u32 = 1024 * 1024;

        while !parar.load(Ordering::Acquire) {
            let Ok(mut stream) = UnixStream::connect(socket_path) else {
                esperar_ou_parar(parar, Duration::from_secs(2));
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let sub = montar_pacote_ipc_sway(IPC_SUBSCRIBE, br#"["window"]"#);
            if stream.write_all(&sub).is_err() {
                esperar_ou_parar(parar, Duration::from_secs(2));
                continue;
            }
            let mut cab = [0u8; 14];
            while !parar.load(Ordering::Acquire) {
                match ler_exato_com_timeout(&mut stream, &mut cab, parar) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(()) => break,
                }
                let Some((len, tipo)) = ler_cabecalho_ipc_sway(&cab) else {
                    break;
                };
                if len > MAX_PAYLOAD {
                    break;
                }
                let mut payload = vec![0u8; len as usize];
                match ler_exato_com_timeout(&mut stream, &mut payload, parar) {
                    Ok(true) => {}
                    Ok(false) | Err(()) => break,
                }
                if tipo == IPC_EVENT_WINDOW
                    && let Ok(texto) = std::str::from_utf8(&payload)
                    && let Some(ev) = parsear_evento_sway(texto)
                {
                    let cfg = cfg_rx.borrow().clone();
                    if let Some(sinal) = estado.processar(
                        ev,
                        &cfg,
                        turno_ativo.load(Ordering::Acquire),
                        Instant::now(),
                    ) {
                        cb(sinal);
                    }
                }
            }
            if !parar.load(Ordering::Acquire) {
                esperar_ou_parar(parar, Duration::from_secs(2));
            }
        }
    }

    fn ler_exato_com_timeout(
        stream: &mut UnixStream,
        buf: &mut [u8],
        parar: &AtomicBool,
    ) -> Result<bool, ()> {
        let mut lidos = 0;
        while lidos < buf.len() {
            if parar.load(Ordering::Acquire) {
                return Ok(false);
            }
            match stream.read(&mut buf[lidos..]) {
                Ok(0) => return Ok(false),
                Ok(n) => lidos += n,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(_) => return Err(()),
            }
        }
        Ok(true)
    }

    fn rodar_hyprland(
        socket_path: &Path,
        parar: &AtomicBool,
        cfg_rx: &watch::Receiver<ConfigDetectorTela>,
        turno_ativo: &AtomicBool,
        estado: &mut EstadoDetectorJanelas,
        cb: &CallbackSinal,
    ) {
        while !parar.load(Ordering::Acquire) {
            let Ok(stream) = UnixStream::connect(socket_path) else {
                esperar_ou_parar(parar, Duration::from_secs(2));
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut leitor = BufReader::new(stream);
            let mut linha = String::new();
            while !parar.load(Ordering::Acquire) {
                linha.clear();
                match leitor.read_line(&mut linha) {
                    Ok(0) => break,
                    Ok(_) => {
                        if let Some(ev) = parsear_evento_hyprland(&linha) {
                            let cfg = cfg_rx.borrow().clone();
                            if let Some(sinal) = estado.processar(
                                ev,
                                &cfg,
                                turno_ativo.load(Ordering::Acquire),
                                Instant::now(),
                            ) {
                                cb(sinal);
                            }
                        }
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
            }
            if !parar.load(Ordering::Acquire) {
                esperar_ou_parar(parar, Duration::from_secs(2));
            }
        }
    }

    fn rodar_x11(
        parar: &AtomicBool,
        cfg_rx: &watch::Receiver<ConfigDetectorTela>,
        turno_ativo: &AtomicBool,
        estado: &mut EstadoDetectorJanelas,
        cb: &CallbackSinal,
    ) {
        use std::collections::HashSet;
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _};

        let Ok((conn, tela)) = x11rb::connect(None) else {
            return;
        };
        let Some(root) = conn.setup().roots.get(tela).map(|s| s.root) else {
            return;
        };
        let atomo = |nome: &[u8]| -> Option<xproto::Atom> {
            conn.intern_atom(false, nome)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.atom)
                .filter(|&a| a != 0)
        };
        let Some(a_client_list) = atomo(b"_NET_CLIENT_LIST") else {
            return;
        };
        let Some(a_wm_state) = atomo(b"_NET_WM_STATE") else {
            return;
        };
        let Some(a_demands_attention) = atomo(b"_NET_WM_STATE_DEMANDS_ATTENTION") else {
            return;
        };
        let a_wm_name = atomo(b"_NET_WM_NAME");
        let a_utf8 = atomo(b"UTF8_STRING");
        let a_wm_pid = atomo(b"_NET_WM_PID");

        let mut conhecidas: HashSet<u32> = HashSet::new();

        while !parar.load(Ordering::Acquire) {
            let atuais: Vec<u32> = conn
                .get_property(false, root, a_client_list, AtomEnum::WINDOW, 0, 1024)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.value32().map(|it| it.collect()))
                .unwrap_or_default();
            let atuais_set: HashSet<u32> = atuais.iter().copied().collect();

            let cfg = cfg_rx.borrow().clone();
            let turno = turno_ativo.load(Ordering::Acquire);
            let agora = Instant::now();

            for &fechada in conhecidas.difference(&atuais_set) {
                if let Some(sinal) = estado.processar(
                    EventoJanelaNativa::Fechada {
                        id: fechada.to_string(),
                    },
                    &cfg,
                    turno,
                    agora,
                ) {
                    cb(sinal);
                }
            }

            for &win in &atuais {
                let urgente = conn
                    .get_property(false, win, a_wm_state, AtomEnum::ATOM, 0, 64)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .and_then(|r| r.value32().map(|mut it| it.any(|a| a == a_demands_attention)))
                    .unwrap_or(false);
                let titulo = ler_titulo_x11(&conn, win, a_wm_name, a_utf8);
                let app = ler_classe_x11(&conn, win);
                let executavel = a_wm_pid
                    .and_then(|a| {
                        conn.get_property(false, win, a, AtomEnum::CARDINAL, 0, 1)
                            .ok()?
                            .reply()
                            .ok()?
                            .value32()?
                            .next()
                    })
                    .and_then(executavel_de_pid)
                    .unwrap_or_default();

                if let Some(sinal) = estado.processar(
                    EventoJanelaNativa::Atualizada(InfoJanela {
                        id: win.to_string(),
                        titulo,
                        app,
                        executavel,
                        urgente,
                    }),
                    &cfg,
                    turno,
                    agora,
                ) {
                    cb(sinal);
                }
            }

            conhecidas = atuais_set;
            esperar_ou_parar(parar, Duration::from_secs(1));
        }
    }

    fn ler_titulo_x11(
        conn: &x11rb::rust_connection::RustConnection,
        win: u32,
        a_net_wm_name: Option<u32>,
        a_utf8: Option<u32>,
    ) -> String {
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
        if let (Some(a_name), Some(a_u8)) = (a_net_wm_name, a_utf8)
            && let Ok(c) = conn.get_property(false, win, a_name, a_u8, 0, 256)
            && let Ok(r) = c.reply()
            && !r.value.is_empty()
            && let Ok(s) = String::from_utf8(r.value)
        {
            return s;
        }
        conn.get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| String::from_utf8_lossy(&r.value).into_owned())
            .unwrap_or_default()
    }

    fn ler_classe_x11(conn: &x11rb::rust_connection::RustConnection, win: u32) -> String {
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
        let Ok(c) = conn.get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 128)
        else {
            return String::new();
        };
        let Ok(r) = c.reply() else {
            return String::new();
        };
        // WM_CLASS contém "instance\0Class\0": prioriza Class (segunda string) se existir.
        let partes: Vec<&str> = r
            .value
            .split(|&b| b == 0)
            .filter_map(|p| std::str::from_utf8(p).ok())
            .filter(|s| !s.is_empty())
            .collect();
        partes
            .get(1)
            .or_else(|| partes.first())
            .copied()
            .unwrap_or_default()
            .to_string()
    }

    fn esperar_ou_parar(parar: &AtomicBool, duracao: Duration) {
        let fim = Instant::now() + duracao;
        while !parar.load(Ordering::Acquire) && Instant::now() < fim {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

// ---------- Backend Windows (`windows 0.62`: SetWinEventHook + HSHELL_FLASH + QueryFullProcessImageNameW) ----------

#[cfg(windows)]
mod windows_nativo {
    use super::*;
    use std::cell::RefCell;
    use std::sync::atomic::AtomicU32;

    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::{
        GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DeregisterShellHookWindow, DestroyWindow,
        DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_NAMECHANGE,
        EVENT_SYSTEM_ALERT, EVENT_SYSTEM_FOREGROUND, GetClassNameW, GetMessageW, GetWindowTextW,
        GetWindowThreadProcessId, HSHELL_HIGHBIT, HSHELL_REDRAW, IsWindowVisible, MSG,
        RegisterClassW, RegisterShellHookWindow, RegisterWindowMessageW, TranslateMessage,
        WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WNDCLASSW, WS_POPUP,
    };
    use windows::core::{PWSTR, w};

    const HSHELL_FLASH: u32 = HSHELL_REDRAW | HSHELL_HIGHBIT;

    struct ContextoThreadWindows {
        cfg_rx: watch::Receiver<ConfigDetectorTela>,
        turno_ativo: Arc<AtomicBool>,
        estado: EstadoDetectorJanelas,
        cb: CallbackSinal,
        msg_shellhook: u32,
    }

    thread_local! {
        static CTX_WINDOWS: RefCell<Option<ContextoThreadWindows>> = const { RefCell::new(None) };
    }

    fn inspecionar_hwnd(hwnd: HWND, urgente: bool) -> Option<InfoJanela> {
        if hwnd.0.is_null() {
            return None;
        }
        // SAFETY: `IsWindowVisible` apenas consulta o estado da janela.
        if !urgente && !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return None;
        }
        let mut titulo_buf = [0u16; 256];
        // SAFETY: buffer UTF-16 válido.
        let n_titulo = unsafe { GetWindowTextW(hwnd, &mut titulo_buf) };
        let titulo = if n_titulo > 0 {
            String::from_utf16_lossy(&titulo_buf[..n_titulo as usize])
        } else {
            String::new()
        };

        let mut classe_buf = [0u16; 128];
        // SAFETY: buffer UTF-16 válido.
        let n_classe = unsafe { GetClassNameW(hwnd, &mut classe_buf) };
        let app = if n_classe > 0 {
            String::from_utf16_lossy(&classe_buf[..n_classe as usize])
        } else {
            String::new()
        };

        let mut pid = 0u32;
        // SAFETY: ponteiro válido para `pid`.
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        let executavel = executavel_windows(pid).unwrap_or_default();

        Some(InfoJanela {
            id: format!("0x{:x}", hwnd.0 as usize),
            titulo,
            app,
            executavel,
            urgente,
        })
    }

    fn executavel_windows(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        // SAFETY: `OpenProcess` com acesso mínimo `PROCESS_QUERY_LIMITED_INFORMATION`, fechado antes de sair.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` válido e `len` atualizado pelo kernel.
        let ok = unsafe {
            QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
        }
        .is_ok();
        // SAFETY: `handle` veio de `OpenProcess`.
        let _ = unsafe { CloseHandle(handle) };
        if !ok || len == 0 {
            return None;
        }
        let caminho = String::from_utf16_lossy(&buf[..len as usize]);
        let nome = Path::new(&caminho)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&caminho);
        Some(sanitizar_texto(nome, 64))
    }

    fn despachar_evento(ev: EventoJanelaNativa) {
        CTX_WINDOWS.with(|cell| {
            let mut guard = cell.borrow_mut();
            let Some(ctx) = guard.as_mut() else {
                return;
            };
            let cfg = ctx.cfg_rx.borrow().clone();
            let turno = ctx.turno_ativo.load(Ordering::Acquire);
            if let Some(sinal) = ctx.estado.processar(ev, &cfg, turno, Instant::now()) {
                (ctx.cb)(sinal);
            }
        });
    }

    unsafe extern "system" fn win_event_proc(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        // OBJID_WINDOW == 0
        if id_object != 0 || hwnd.0.is_null() {
            return;
        }
        match event {
            EVENT_OBJECT_DESTROY => {
                despachar_evento(EventoJanelaNativa::Fechada {
                    id: format!("0x{:x}", hwnd.0 as usize),
                });
            }
            EVENT_SYSTEM_ALERT => {
                if let Some(info) = inspecionar_hwnd(hwnd, true) {
                    despachar_evento(EventoJanelaNativa::Atualizada(info));
                }
            }
            EVENT_OBJECT_CREATE | EVENT_OBJECT_NAMECHANGE | EVENT_SYSTEM_FOREGROUND => {
                if let Some(info) = inspecionar_hwnd(hwnd, false) {
                    despachar_evento(EventoJanelaNativa::Atualizada(info));
                }
            }
            _ => {}
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let eh_shellhook = CTX_WINDOWS.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|c| c.msg_shellhook != 0 && msg == c.msg_shellhook)
        });
        if eh_shellhook && (wparam.0 as u32) == HSHELL_FLASH {
            let alvo = HWND(lparam.0 as *mut core::ffi::c_void);
            if let Some(info) = inspecionar_hwnd(alvo, true) {
                despachar_evento(EventoJanelaNativa::Atualizada(info));
            }
            return LRESULT(0);
        }
        // SAFETY: encaminhamento padrão do Win32.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub(super) fn iniciar(
        parar_flag: Arc<AtomicBool>,
        cfg_rx: watch::Receiver<ConfigDetectorTela>,
        turno_ativo: Arc<AtomicBool>,
        cb: CallbackSinal,
    ) -> Option<DetectorNativoTela> {
        let thread_id = Arc::new(AtomicU32::new(0));
        let tid_t = Arc::clone(&thread_id);
        let parar_t = Arc::clone(&parar_flag);

        let handle = std::thread::Builder::new()
            .name("atelier-det-windows".into())
            .spawn(move || {
                // SAFETY: `GetCurrentThreadId` apenas lê o ID da thread atual.
                let tid = unsafe { GetCurrentThreadId() };
                tid_t.store(tid, Ordering::Release);
                if parar_t.load(Ordering::Acquire) {
                    return;
                }

                // SAFETY: registro de mensagem de shell hook e classe de janela oculta desta thread.
                let msg_shellhook = unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) };
                let classe = w!("AtelierTelaDetectorMsgWnd");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    lpszClassName: classe,
                    ..Default::default()
                };
                unsafe {
                    let _ = RegisterClassW(&wc);
                }

                CTX_WINDOWS.with(|cell| {
                    *cell.borrow_mut() = Some(ContextoThreadWindows {
                        cfg_rx,
                        turno_ativo,
                        estado: EstadoDetectorJanelas::novo(),
                        cb,
                        msg_shellhook,
                    });
                });

                // SAFETY: janela oculta top-level para receber `HSHELL_FLASH`.
                let hwnd_hook = unsafe {
                    CreateWindowExW(
                        Default::default(),
                        classe,
                        w!("atelier-detector-tela"),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .ok();

                let shell_registrado = hwnd_hook
                    .is_some_and(|h| unsafe { RegisterShellHookWindow(h) }.as_bool());

                let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                // SAFETY: hooks out-of-context na própria thread do loop de mensagens.
                let hook_sys = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_ALERT,
                        None,
                        Some(win_event_proc),
                        0,
                        0,
                        flags,
                    )
                };
                let hook_obj = unsafe {
                    SetWinEventHook(
                        EVENT_OBJECT_CREATE,
                        EVENT_OBJECT_NAMECHANGE,
                        None,
                        Some(win_event_proc),
                        0,
                        0,
                        flags,
                    )
                };

                let mut msg = MSG::default();
                while !parar_t.load(Ordering::Acquire) {
                    // SAFETY: loop padrão de mensagens Win32 encerrado por `WM_QUIT`.
                    let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                    if ret.0 <= 0 {
                        break;
                    }
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                // SAFETY: libera todos os hooks e a janela antes de encerrar a thread.
                unsafe {
                    if !hook_sys.is_invalid() {
                        let _ = UnhookWinEvent(hook_sys);
                    }
                    if !hook_obj.is_invalid() {
                        let _ = UnhookWinEvent(hook_obj);
                    }
                    if let Some(h) = hwnd_hook {
                        if shell_registrado {
                            let _ = DeregisterShellHookWindow(h);
                        }
                        let _ = DestroyWindow(h);
                    }
                }
                CTX_WINDOWS.with(|cell| {
                    *cell.borrow_mut() = None;
                });
            })
            .ok()?;

        Some(DetectorNativoTela {
            backend: "windows",
            parar_flag,
            thread_id,
            thread: Some(handle),
        })
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn pasta_temp(nome: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("atelier-det-{nome}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn config_leitura_gravacao_atomica_e_normalizacao() {
        let p = pasta_temp("cfg");
        // Ausente → padrão seguro (incluir_titulo_janela == false)
        let padrao = carregar_config(&p);
        assert!(padrao.habilitado);
        assert_eq!(padrao.silencio_agente_segs, 12);
        assert!(padrao.detectar_urgencia_so);
        assert!(!padrao.incluir_titulo_janela);
        assert!(padrao.regras.is_empty());

        // Clamp e filtragem de regras vazias
        let entrada = ConfigDetectorTela {
            habilitado: true,
            silencio_agente_segs: 999,
            detectar_urgencia_so: false,
            incluir_titulo_janela: true,
            regras: vec![
                RegraJanela {
                    nome: "  Dialogo de senha\n ".into(),
                    titulo_contem: Some("  Autenticar  ".into()),
                    app_contem: None,
                    executavel_contem: None,
                    so_durante_turno_ativo: true,
                },
                RegraJanela {
                    nome: "Vazia".into(),
                    titulo_contem: Some("   ".into()),
                    app_contem: None,
                    executavel_contem: None,
                    so_durante_turno_ativo: false,
                },
            ],
        };
        let salva = salvar_config(&p, &entrada).unwrap();
        assert_eq!(salva.silencio_agente_segs, SILENCIO_AGENTE_MAX_SEGS);
        assert_eq!(salva.regras.len(), 1);
        assert_eq!(salva.regras[0].nome, "Dialogo de senha");
        assert_eq!(salva.regras[0].titulo_contem.as_deref(), Some("Autenticar"));

        let recarregada = carregar_config(&p);
        assert_eq!(recarregada, salva);

        // Clamp inferior
        let baixo = salvar_config(
            &p,
            &ConfigDetectorTela {
                silencio_agente_segs: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(baixo.silencio_agente_segs, SILENCIO_AGENTE_MIN_SEGS);

        // Arquivo corrompido cai para padrão seguro
        std::fs::write(p.join(ARQUIVO_CONFIG_DETECTOR_TELA), "{{invalido").unwrap();
        assert_eq!(carregar_config(&p), ConfigDetectorTela::default());

        let _ = std::fs::remove_dir_all(&p);
    }

    #[test]
    fn matching_de_regras_e_privacidade_do_titulo() {
        let regra = RegraJanela {
            nome: "Aprovação".into(),
            titulo_contem: Some("confirmar".into()),
            app_contem: Some("DialogApp".into()),
            executavel_contem: None,
            so_durante_turno_ativo: true,
        };
        let janela = InfoJanela {
            id: "w1".into(),
            titulo: "Confirmar acesso ao cofre secreto XYZ".into(),
            app: "org.example.DialogApp".into(),
            executavel: "dialog-app".into(),
            urgente: false,
        };

        // Fora de turno ativo: regra com so_durante_turno_ativo não dispara
        assert!(!avaliar_regra(&regra, &janela, false));
        // Durante turno ativo: casa (case-insensitive)
        assert!(avaliar_regra(&regra, &janela, true));

        // Privacidade padrão (`incluir_titulo_janela == false`): título NUNCA vaza no resumo
        let cfg_privado = ConfigDetectorTela {
            habilitado: true,
            silencio_agente_segs: 12,
            detectar_urgencia_so: true,
            incluir_titulo_janela: false,
            regras: vec![regra.clone()],
        };
        let resumo_privado = avaliar_janela(&janela, &cfg_privado, true).unwrap();
        assert!(!resumo_privado.contains("cofre secreto XYZ"), "título vazou: {resumo_privado}");
        assert!(resumo_privado.contains("Aprovação"), "{resumo_privado}");
        assert!(resumo_privado.chars().count() <= MAX_RESUMO_CHARS);

        // Urgência do SO também respeita `incluir_titulo_janela == false`
        let janela_urg = InfoJanela {
            id: "w2".into(),
            titulo: "Título ultra confidencial".into(),
            app: "meu-app".into(),
            executavel: String::new(),
            urgente: true,
        };
        let resumo_urg = avaliar_janela(&janela_urg, &cfg_privado, false).unwrap();
        assert!(!resumo_urg.contains("confidencial"), "título vazou na urgência: {resumo_urg}");
        assert!(resumo_urg.contains("meu-app"), "{resumo_urg}");

        // Quando o usuário liga explicitamente `incluir_titulo_janela == true`: inclui e trunca <= 120 chars
        let cfg_com_titulo = ConfigDetectorTela {
            incluir_titulo_janela: true,
            ..cfg_privado
        };
        let janela_longa = InfoJanela {
            id: "w3".into(),
            titulo: format!("Confirmar\n\r\t {}", "A".repeat(250)),
            app: "org.example.DialogApp".into(),
            executavel: String::new(),
            urgente: false,
        };
        let resumo_longo = avaliar_janela(&janela_longa, &cfg_com_titulo, true).unwrap();
        assert!(resumo_longo.contains("Confirmar"));
        assert!(!resumo_longo.contains('\n') && !resumo_longo.contains('\r'));
        assert!(resumo_longo.chars().count() <= MAX_RESUMO_CHARS);
    }

    #[test]
    fn parsear_eventos_niri_sway_e_hyprland() {
        // Niri: WindowOpenedOrChanged
        let ev_niri_open = parsear_evento_niri(
            r#"{"WindowOpenedOrChanged":{"window":{"id":42,"title":"Prompt","app_id":"pinentry-qt","is_urgent":true}}}"#,
        )
        .unwrap();
        assert_eq!(
            ev_niri_open,
            EventoJanelaNativa::Atualizada(InfoJanela {
                id: "42".into(),
                titulo: "Prompt".into(),
                app: "pinentry-qt".into(),
                executavel: String::new(),
                urgente: true,
            })
        );
        // Niri: WindowUrgencyChanged
        assert_eq!(
            parsear_evento_niri(r#"{"WindowUrgencyChanged":{"id":42,"urgent":false}}"#),
            Some(EventoJanelaNativa::Urgencia {
                id: "42".into(),
                urgente: false,
            })
        );
        // Niri: WindowClosed
        assert_eq!(
            parsear_evento_niri(r#"{"WindowClosed":{"id":42}}"#),
            Some(EventoJanelaNativa::Fechada { id: "42".into() })
        );

        // Sway: urgent + close + framing binário
        let ev_sway = parsear_evento_sway(
            r#"{"change":"urgent","container":{"id":99,"name":"Atenção","app_id":"org.app.Auth","urgent":true}}"#,
        )
        .unwrap();
        assert_eq!(
            ev_sway,
            EventoJanelaNativa::Atualizada(InfoJanela {
                id: "99".into(),
                titulo: "Atenção".into(),
                app: "org.app.Auth".into(),
                executavel: String::new(),
                urgente: true,
            })
        );
        assert_eq!(
            parsear_evento_sway(r#"{"change":"close","container":{"id":99}}"#),
            Some(EventoJanelaNativa::Fechada { id: "99".into() })
        );
        let pkt = montar_pacote_ipc_sway(2, br#"["window"]"#);
        let cab: [u8; 14] = pkt[..14].try_into().unwrap();
        assert_eq!(ler_cabecalho_ipc_sway(&cab), Some((10, 2)));

        // Hyprland: openwindow, urgent, windowtitlev2, closewindow
        assert_eq!(
            parsear_evento_hyprland("openwindow>>55a1,1,AuthPrompt,Confirmar, detalhe"),
            Some(EventoJanelaNativa::Atualizada(InfoJanela {
                id: "55a1".into(),
                titulo: "Confirmar, detalhe".into(),
                app: "AuthPrompt".into(),
                executavel: String::new(),
                urgente: false,
            }))
        );
        assert_eq!(
            parsear_evento_hyprland("urgent>>55a1"),
            Some(EventoJanelaNativa::Urgencia {
                id: "55a1".into(),
                urgente: true,
            })
        );
        assert_eq!(
            parsear_evento_hyprland("closewindow>>55a1"),
            Some(EventoJanelaNativa::Fechada { id: "55a1".into() })
        );
    }

    #[test]
    fn monitor_espera_agente_cooldown_debounce_e_limpeza() {
        let mut mon = MonitorEsperaAgente::novo().com_cooldown(Duration::from_secs(30));
        let cfg = ConfigDetectorTela::default(); // silencio_agente_segs = 12
        let t0 = Instant::now();
        let filho = vec![ProcessoFilho {
            pid: 4321,
            nome: "pinentry-gtk".into(),
        }];

        // Antes do limiar de silêncio: não dispara
        assert!(
            mon.avaliar_turno_silencioso_com_filhos("conv-1", Some("ws-1"), &filho, 11, false, &cfg, t0)
                .is_none()
        );
        // Com pendência ACP explícita: não duplica
        assert!(
            mon.avaliar_turno_silencioso_com_filhos("conv-1", Some("ws-1"), &filho, 15, true, &cfg, t0)
                .is_none()
        );

        // Atinge limiar sem pendência ACP + filho externo: emite ativo: true
        let s1 = mon
            .avaliar_turno_silencioso_com_filhos("conv-1", Some("ws-1"), &filho, 12, false, &cfg, t0)
            .expect("deveria emitir sinal");
        assert!(s1.ativo);
        assert_eq!(s1.origem, ORIGEM_TURNO_SILENCIOSO);
        assert_eq!(s1.workspace_id.as_deref(), Some("ws-1"));
        assert_eq!(s1.conversa_uuid.as_deref(), Some("conv-1"));
        assert!(s1.resumo.contains("pinentry-gtk"));
        assert_eq!(s1.ttl_segs, TTL_TELA_ATENCAO_PADRAO_SEGS);

        // Dentro do cooldown (10s depois): suprimido
        assert!(
            mon.avaliar_turno_silencioso_com_filhos(
                "conv-1",
                Some("ws-1"),
                &filho,
                22,
                false,
                &cfg,
                t0 + Duration::from_secs(10),
            )
            .is_none()
        );

        // Passado o cooldown (31s depois): renova mantendo mesmo episodio_id
        let s2 = mon
            .avaliar_turno_silencioso_com_filhos(
                "conv-1",
                Some("ws-1"),
                &filho,
                43,
                false,
                &cfg,
                t0 + Duration::from_secs(31),
            )
            .expect("deveria renovar após cooldown");
        assert!(s2.ativo);
        assert_eq!(s2.episodio_id, s1.episodio_id);

        // Processo filho encerra: emite limpeza (ativo: false) com o mesmo episodio_id
        let fim = mon
            .avaliar_turno_silencioso_com_filhos(
                "conv-1",
                Some("ws-1"),
                &[],
                45,
                false,
                &cfg,
                t0 + Duration::from_secs(33),
            )
            .expect("deveria emitir limpeza");
        assert!(!fim.ativo);
        assert_eq!(fim.episodio_id, s1.episodio_id);
        assert_eq!(fim.ttl_segs, 0);

        // Nova avaliação vazia não emite segunda limpeza
        assert!(
            mon.avaliar_turno_silencioso_com_filhos(
                "conv-1",
                Some("ws-1"),
                &[],
                46,
                false,
                &cfg,
                t0 + Duration::from_secs(34),
            )
            .is_none()
        );
    }

    #[test]
    fn estado_detector_janelas_aplica_cooldown_e_emite_limpeza_ao_fechar() {
        let mut st = EstadoDetectorJanelas::novo().com_cooldown(Duration::from_secs(30));
        let cfg = ConfigDetectorTela::default();
        let t0 = Instant::now();

        let s1 = st
            .processar(
                EventoJanelaNativa::Atualizada(InfoJanela {
                    id: "win-1".into(),
                    titulo: "Segredo".into(),
                    app: "dialog".into(),
                    executavel: String::new(),
                    urgente: true,
                }),
                &cfg,
                false,
                t0,
            )
            .expect("urgência inicial deve emitir");
        assert!(s1.ativo);
        assert_eq!(s1.origem, ORIGEM_JANELA_NATIVA);
        assert!(!s1.resumo.contains("Segredo"));

        // Evento repetido em 5s fica no cooldown
        assert!(
            st.processar(
                EventoJanelaNativa::Urgencia {
                    id: "win-1".into(),
                    urgente: true,
                },
                &cfg,
                false,
                t0 + Duration::from_secs(5),
            )
            .is_none()
        );

        // Fechar a janela emite limpeza imediatamente
        let fim = st
            .processar(
                EventoJanelaNativa::Fechada { id: "win-1".into() },
                &cfg,
                false,
                t0 + Duration::from_secs(6),
            )
            .expect("fechar janela deve emitir limpeza");
        assert!(!fim.ativo);
        assert_eq!(fim.episodio_id, s1.episodio_id);
        assert_eq!(fim.ttl_segs, 0);
    }

    #[test]
    fn estado_detector_limpa_titulo_vazio_e_encerra_match_de_titulo() {
        let mut st = EstadoDetectorJanelas::novo().com_cooldown(Duration::from_secs(30));
        let cfg = ConfigDetectorTela {
            habilitado: true,
            silencio_agente_segs: 12,
            detectar_urgencia_so: false,
            incluir_titulo_janela: false,
            regras: vec![RegraJanela {
                nome: "Aprovar".into(),
                titulo_contem: Some("Confirmar".into()),
                app_contem: None,
                executavel_contem: None,
                so_durante_turno_ativo: false,
            }],
        };
        let t0 = Instant::now();

        let s1 = st
            .processar(
                EventoJanelaNativa::Atualizada(InfoJanela {
                    id: "win-t".into(),
                    titulo: "Confirmar operação".into(),
                    app: "dialog".into(),
                    executavel: String::new(),
                    urgente: false,
                }),
                &cfg,
                false,
                t0,
            )
            .expect("regra de título deve disparar");
        assert!(s1.ativo);

        // Quando a janela limpa o título (`""`), não deve manter o match antigo e deve encerrar o episódio
        let fim = st
            .processar(
                EventoJanelaNativa::Atualizada(InfoJanela {
                    id: "win-t".into(),
                    titulo: String::new(),
                    app: "dialog".into(),
                    executavel: String::new(),
                    urgente: false,
                }),
                &cfg,
                false,
                t0 + Duration::from_secs(2),
            )
            .expect("limpar o título deve encerrar episódio de match de título");
        assert!(!fim.ativo);
        assert_eq!(fim.episodio_id, s1.episodio_id);

        // Nova atualização sem título continua sem casar
        assert!(
            st.processar(
                EventoJanelaNativa::Atualizada(InfoJanela {
                    id: "win-t".into(),
                    titulo: String::new(),
                    app: "dialog".into(),
                    executavel: String::new(),
                    urgente: false,
                }),
                &cfg,
                false,
                t0 + Duration::from_secs(40),
            )
            .is_none()
        );
    }

    #[test]
    fn filtro_de_processos_de_rotina_mantem_externos() {
        assert!(eh_processo_rotina("cargo"));
        assert!(eh_processo_rotina("rustc.exe"));
        assert!(eh_processo_rotina("atelier-mcp"));
        assert!(eh_processo_rotina("node"));
        assert!(eh_processo_rotina("bun"));
        assert!(eh_processo_rotina("gcc"));
        assert!(eh_processo_rotina("bash"));
        assert!(!eh_processo_rotina("pinentry-qt"));
        assert!(!eh_processo_rotina("zenity"));
        assert!(!eh_processo_rotina("credential-dialog.exe"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn filhos_externos_em_proc_filtra_rotina_e_percorre_arvore() {
        let fake_proc = pasta_temp("proc");
        // 100 (agente) -> 200 (bash, rotina) -> 300 (cargo, rotina) e 301 (pinentry-qt, externo)
        std::fs::create_dir_all(fake_proc.join("100/task/100")).unwrap();
        std::fs::write(fake_proc.join("100/task/100/children"), "200\n").unwrap();
        std::fs::create_dir_all(fake_proc.join("200/task/200")).unwrap();
        std::fs::write(fake_proc.join("200/comm"), "bash\n").unwrap();
        std::fs::write(fake_proc.join("200/task/200/children"), "300 301\n").unwrap();
        std::fs::create_dir_all(fake_proc.join("300/task/300")).unwrap();
        std::fs::write(fake_proc.join("300/comm"), "cargo\n").unwrap();
        std::fs::create_dir_all(fake_proc.join("301/task/301")).unwrap();
        std::fs::write(fake_proc.join("301/comm"), "pinentry-qt\n").unwrap();

        let res = filhos_externos_em_proc(&fake_proc, 100);
        assert_eq!(
            res,
            vec![ProcessoFilho {
                pid: 301,
                nome: "pinentry-qt".into(),
            }]
        );

        let _ = std::fs::remove_dir_all(&fake_proc);
    }
}
