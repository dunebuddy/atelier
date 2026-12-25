//! Quanto o atelier está gastando (memória e CPU), para a barra de status: o app inteiro (núcleo, interface e os
//! processos filhos) e cada terminal ou agente aberto (pela sessão), para a tela somar por workspace.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System};

/// Linux com glibc: o malloc abre uma reserva ("arena") por linha de execução que disputa memória, até 8 por núcleo, e o
/// que se solta numa arena dificilmente volta ao sistema. Com duas, o atelier fica com muito menos memória parada.
/// Chamar no começo do processo, antes de criar qualquer linha de execução: arena já criada não sai. É `mallopt`, e não
/// a variável `MALLOC_ARENA_MAX`, para não valer nos agentes e terminais que o app abre. Nos outros sistemas, nada.
pub fn poupar_memoria() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

/// Depois de soltar muita memória de uma vez (uma conversa, o modelo do ditado): o glibc só devolve sozinho o que está
/// no topo de cada arena; o `malloc_trim` devolve também os buracos do meio.
pub fn devolver_memoria() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Sessão do terminal (o número que a tela dá) → processo que ela abriu.
fn sessoes() -> &'static Mutex<HashMap<u64, u32>> {
    static S: OnceLock<Mutex<HashMap<u64, u32>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn registrar_sessao(sessao: u64, pid: u32) {
    let _ = sessoes().lock().unwrap_or_else(|e| e.into_inner()).insert(sessao, pid);
}

/// Esquece a sessão, se ela ainda for deste processo (o número pode ter sido reaproveitado por um "Reabrir").
pub fn esquecer_sessao(sessao: u64, pid: u32) {
    let mut s = sessoes().lock().unwrap_or_else(|e| e.into_inner());
    if s.get(&sessao) == Some(&pid) {
        s.remove(&sessao);
    }
}

/// Memória que é só do processo. No Windows, o working set (`memory()`) conta as páginas compartilhadas, e os vários
/// processos do WebView2 dividem as mesmas DLLs: somar working sets inflava o total (500 MB para ~190 reais). Lá
/// `virtual_memory()` é a memória privada (a coluna "Memória" do Gerenciador de Tarefas).
fn memoria(p: &Process) -> u64 {
    if cfg!(windows) { p.virtual_memory() } else { p.memory() }
}

fn sistema() -> Option<&'static Mutex<System>> {
    static S: OnceLock<Option<Mutex<System>>> = OnceLock::new();
    S.get_or_init(|| System::new().ok().map(Mutex::new)).as_ref()
}

/// O processo e todos os descendentes dele.
fn arvore(filhos: &HashMap<Pid, Vec<Pid>>, raiz: Pid) -> Vec<Pid> {
    let mut v = vec![raiz];
    let mut i = 0;
    while i < v.len() {
        if let Some(f) = filhos.get(&v[i]) {
            v.extend(f.iter().copied());
        }
        i += 1;
    }
    v
}

/// Os processos abaixo de `raiz`, com a hora em que começaram (o número de um que já saiu pode ser reaproveitado).
pub fn descendentes(raiz: u32) -> Vec<(u32, u64)> {
    let Some(sys) = sistema() else { return vec![] };
    let mut sys = sys.lock().unwrap_or_else(|e| e.into_inner());
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().without_tasks());
    let mut filhos: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, p) in sys.processes() {
        if p.thread_kind().is_none() {
            if let Some(pai) = p.parent() {
                filhos.entry(pai).or_default().push(*pid);
            }
        }
    }
    arvore(&filhos, Pid::from_u32(raiz)).into_iter().skip(1)
        .filter_map(|p| sys.process(p).map(|x| (p.as_u32(), x.start_time()))).collect()
}

/// Mata os que ainda estão de pé e são os mesmos de `descendentes`.
pub fn matar(l: &[(u32, u64)]) {
    let Some(sys) = sistema() else { return };
    let mut sys = sys.lock().unwrap_or_else(|e| e.into_inner());
    let pids: Vec<Pid> = l.iter().map(|(p, _)| Pid::from_u32(*p)).collect();
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), true, ProcessRefreshKind::nothing().without_tasks());
    for (pid, inicio) in l {
        if let Some(p) = sys.process(Pid::from_u32(*pid)).filter(|p| p.start_time() == *inicio) {
            p.kill();
        }
    }
}

/// Filhos de cada processo (sem as threads, que o Linux lista como processos).
fn filhos_de(sys: &System) -> HashMap<Pid, Vec<Pid>> {
    let mut filhos: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, p) in sys.processes() {
        if p.thread_kind().is_none() {
            if let Some(pai) = p.parent() {
                filhos.entry(pai).or_default().push(*pid);
            }
        }
    }
    filhos
}

/// A interface roda no WebView (Edge WebView2 no Windows, WebKit no Linux), filho do app.
fn e_da_interface(p: &Process) -> bool {
    let n = p.name().to_string_lossy().to_lowercase();
    n.contains("webview") || n.contains("webkit")
}

/// Uma amostra para a telemetria: o app (núcleo e interface) e o total (com os agentes e terminais abertos).
pub struct Amostra {
    pub ram: u64,
    pub ram_total: u64,
    /// % da máquina
    pub cpu: f32,
    pub cpu_total: f32,
}

/// Atualiza a lista de processos preservando o delta de CPU desde a amostra anterior.
/// No Linux, o `sysinfo` atualiza `old_utime`/`utime` em toda chamada a `refresh_processes_specifics`, mesmo sem
/// `with_cpu()`: fazer `All` com `nothing()` seguido de `Some` com `with_cpu()` zerava o delta em 100% das amostras.
/// Lá, `with_cpu()` já vai na passada `All` (sem syscalls extras além de `/proc/<pid>/stat` e `/proc/stat`) e a segunda
/// passada lê só a memória dos processos do app. No Windows, `All` com `nothing()` não mexe nos tempos nem abre handles
/// de terceiros, então CPU e memória ficam na segunda passada (`Some`).
fn atualizar_arvore(sys: &mut System) {
    #[cfg(not(windows))]
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().without_tasks().with_cpu());
    #[cfg(windows)]
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().without_tasks());
}

fn atualizar_detalhes(sys: &mut System, pids: &[Pid]) {
    #[cfg(not(windows))]
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(pids), false, ProcessRefreshKind::nothing().without_tasks().with_memory());
    #[cfg(windows)]
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(pids), false, ProcessRefreshKind::nothing().without_tasks().with_memory().with_cpu());
}

/// `sys` é de quem chama: a conta de CPU é a média desde a amostra anterior dele, sem mexer na da barra de status.
pub fn amostrar(sys: &mut System) -> Amostra {
    atualizar_arvore(sys);
    let filhos = filhos_de(sys);
    let eu = sysinfo::get_current_pid().ok();
    let tudo = eu.map(|e| arvore(&filhos, e)).unwrap_or_default();
    let mut total = tudo.clone();
    for pid in sessoes().lock().unwrap_or_else(|e| e.into_inner()).values() {
        total.extend(arvore(&filhos, Pid::from_u32(*pid)));
    }
    total.sort();
    total.dedup();
    let mut app: Vec<Pid> = eu.into_iter().collect();
    for p in tudo.iter().filter(|p| sys.process(**p).is_some_and(e_da_interface)) {
        app.extend(arvore(&filhos, *p));
    }
    app.sort();
    app.dedup();
    atualizar_detalhes(sys, &total);
    let nucleos = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f32;
    let soma = |pids: &[Pid]| -> (u64, f32) {
        pids.iter().filter_map(|p| sys.process(*p)).fold((0, 0.0), |(m, c), p| (m + memoria(p), c + p.cpu_usage()))
    };
    let (ram, cpu) = soma(&app);
    let (ram_total, cpu_total) = soma(&total);
    Amostra { ram, ram_total, cpu: cpu / nucleos, cpu_total: cpu_total / nucleos }
}

/// Medição agora. A CPU é a média desde a medição anterior (a tela pede a cada poucos segundos).
pub fn medir() -> Value {
    let Some(sys) = sistema() else { return json!({ "erro": "medição indisponível neste sistema" }) };
    let mut sys = sys.lock().unwrap_or_else(|e| e.into_inner());
    sys.refresh_memory();
    // primeiro só a lista (e CPU no Linux, para não zerar o delta); memória (e CPU no Windows) só dos processos do app.
    // Sem as threads: no Linux o sysinfo lista cada thread como um processo filho, com a memória e a CPU do processo
    // inteiro, e a soma contava o app uma vez por thread (32 GB e 3600% de CPU)
    atualizar_arvore(&mut sys);
    let nucleos = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f32;
    let filhos = filhos_de(&sys);
    let eu = sysinfo::get_current_pid().ok();
    let tudo = eu.map(|e| arvore(&filhos, e)).unwrap_or_default();
    let mut nossos = tudo.clone();
    for pid in sessoes().lock().unwrap_or_else(|e| e.into_inner()).values() {
        nossos.extend(arvore(&filhos, Pid::from_u32(*pid)));
    }
    nossos.sort();
    nossos.dedup();
    atualizar_detalhes(&mut sys, &nossos);
    let soma = |pids: &[Pid]| -> (u64, f32) {
        pids.iter().filter_map(|p| sys.process(*p)).fold((0, 0.0), |(m, c), p| (m + memoria(p), c + p.cpu_usage()))
    };
    let (ram, cpu) = soma(&tudo);
    let nucleo = eu.and_then(|e| sys.process(e)).map(memoria).unwrap_or(0);
    let interface: Vec<Pid> = tudo.iter().copied().filter(|p| sys.process(*p).is_some_and(e_da_interface)).collect();
    let (ram_interface, _) = soma(&interface);
    let por_sessao: serde_json::Map<String, Value> = sessoes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(s, pid)| {
            let (m, c) = soma(&arvore(&filhos, Pid::from_u32(*pid)));
            (s.to_string(), json!({ "ram": m, "cpu": c / nucleos }))
        })
        .collect();
    json!({
        "ram_maquina": sys.total_memory(),
        "ram_livre": sys.available_memory(),
        "ram": ram,
        "cpu": cpu / nucleos,
        "nucleo": nucleo,
        "interface": ram_interface,
        "sessoes": por_sessao,
    })
}

// ---------- o ambiente dos programas que o atelier abre ----------
//
// Rodando de um AppImage, o AppRun põe no ambiente do atelier umas 20 variáveis apontando para dentro da imagem
// montada (`/tmp/.mount_xxx`): LD_LIBRARY_PATH, PATH, XDG_DATA_DIRS, GTK_*, GIO_MODULE_DIR, PYTHON*... O atelier (e o
// WebKit) precisam delas; o bash do terminal, o xdg-open e os agentes não: com as bibliotecas da imagem, os programas
// do sistema quebram ("grep: libpcre2-8.so.0: no version information", "flatpak: symbol lookup error"). Então quem
// abre um programa aplica estes ajustes: tira o que aponta para a imagem e mantém o resto.

/// Variáveis a mudar (Some) ou tirar (None) no ambiente de um programa aberto pelo atelier. Vazio fora de um AppImage.
pub fn ajustes_de_ambiente() -> Vec<(String, Option<String>)> {
    match std::env::var("APPDIR") {
        Ok(d) if cfg!(target_os = "linux") && d.len() > 1 => ajustes(&d, std::env::vars()),
        _ => vec![],
    }
}

fn ajustes(appdir: &str, vars: impl Iterator<Item = (String, String)>) -> Vec<(String, Option<String>)> {
    // as que o AppRun cria do nada (o GTK_THEME vem do plugin do GTK do linuxdeploy)
    const DA_IMAGEM: [&str; 6] = ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "PYTHONDONTWRITEBYTECODE", "GTK_THEME"];
    let raiz = appdir.trim_end_matches('/');
    vars.filter_map(|(k, v)| {
        if DA_IMAGEM.contains(&k.as_str()) {
            return Some((k, None));
        }
        // o fontconfig sem COLRv1 é só para o WebKit da imagem; os programas do sistema desenham COLRv1
        if k == "FONTCONFIG_FILE" && v.ends_with(CONF_SEM_COLRV1) {
            return Some((k, None));
        }
        if !v.split(':').any(|p| da_imagem(p, raiz)) {
            return None;
        }
        let resto: Vec<&str> = v.split(':').filter(|p| !p.is_empty() && !da_imagem(p, raiz)).collect();
        Some((k, if resto.is_empty() { None } else { Some(resto.join(":")) }))
    })
    .collect()
}

/// Um caminho de dentro desta imagem ou de outra montagem de AppImage. Depois de uma atualização, o atelier novo é
/// aberto pelo antigo e herda o ambiente dele: o LD_LIBRARY_PATH fica com a montagem nova na frente e a antiga atrás.
/// Se a antiga continua montada (um programa aberto por ela ainda roda), o terminal pegava as bibliotecas dela.
fn da_imagem(p: &str, raiz: &str) -> bool {
    p.starts_with(raiz) || p.split('/').any(|c| c.starts_with(".mount_") || c.starts_with("appimage_extracted_"))
}

/// Reabre o atelier depois de uma atualização. Num AppImage, abre o arquivo da imagem (o novo) com o ambiente do
/// sistema, e não com o desta montagem; devolve false fora de um AppImage (aí quem chama usa o reinício do Tauri).
pub fn reabrir_appimage() -> bool {
    let Some(img) = std::env::var_os("APPIMAGE").filter(|_| cfg!(target_os = "linux")) else { return false };
    let mut c = std::process::Command::new(img);
    c.args(std::env::args_os().skip(1));
    ambiente_limpo(&mut c);
    c.spawn().is_ok()
}

/// Registra o atelier como quem abre os links atelier:// (Linux). Faz o que o plugin de deep link faz, mas com o
/// ambiente do sistema: o plugin roda o `xdg-mime` (um script que chama o grep) com as bibliotecas do AppImage, e o
/// grep do sistema reclamava da libpcre2 da imagem. Só mexe quando a entrada mudou.
pub fn registrar_links_linux() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let exec = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok());
    let (Some(exec), Some(dados)) = (exec, dirs::data_dir()) else { return };
    let pasta = dados.join("applications");
    let arquivo = pasta.join("atelier-handler.desktop");
    let conteudo = format!(
        "[Desktop Entry]\nType=Application\nName=atelier\nExec=\"{}\" %u\nTerminal=false\nMimeType=x-scheme-handler/atelier\nNoDisplay=true\n",
        exec.display()
    );
    if std::fs::read_to_string(&arquivo).is_ok_and(|a| a == conteudo) {
        return;
    }
    if std::fs::create_dir_all(&pasta).is_err() || std::fs::write(&arquivo, conteudo).is_err() {
        return;
    }
    let rodar = |c: &mut std::process::Command| {
        ambiente_limpo(c).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status()
    };
    let _ = rodar(std::process::Command::new("update-desktop-database").arg(&pasta));
    let _ = rodar(std::process::Command::new("xdg-mime").args(["default", "atelier-handler.desktop", "x-scheme-handler/atelier"]));
}

// ---------- emoji COLRv1 no AppImage ----------
//
// O AppImage leva o WebKitGTK do Ubuntu 22.04, cujo FreeType não sabe desenhar fonte COLRv1 e derruba o app ao
// mostrar um emoji colorido. O Fedora 45 só tem o Noto Color Emoji nesse formato (`Noto-COLRv1.ttf`). Então, rodando de
// um AppImage, o atelier abre com um fontconfig que inclui o do sistema e esconde as fontes COLRv1 (o emoji sai na
// fonte de emoji em preto e branco, ou em outra colorida no formato antigo). Quem já pôs FONTCONFIG_FILE manda.

/// O arquivo de configuração do fontconfig que esconde as fontes COLRv1 (nome reconhecido em `ajustes`).
const CONF_SEM_COLRV1: &str = "atelier-sem-colrv1.conf";

/// Chamar antes de abrir a janela (o GTK lê o fontconfig uma vez). Fora de um AppImage no Linux, nada.
pub fn fontes_sem_colrv1() {
    if !cfg!(target_os = "linux") || std::env::var_os("APPDIR").is_none() || std::env::var_os("FONTCONFIG_FILE").is_some() {
        return;
    }
    let colrv1 = fontes_colrv1();
    if colrv1.is_empty() {
        return;
    }
    let Some(pasta) = dirs::cache_dir().map(|d| d.join("atelier")) else { return };
    let arquivo = pasta.join(CONF_SEM_COLRV1);
    let mut conf = String::from(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"fonts.dtd\">\n<!-- gerado pelo atelier: esconde do WebKit do AppImage as fontes COLRv1 -->\n<fontconfig>\n  <include ignore_missing=\"yes\">/etc/fonts/fonts.conf</include>\n  <selectfont>\n    <rejectfont>\n",
    );
    for f in &colrv1 {
        let f = f.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        conf.push_str(&format!("      <glob>{f}</glob>\n"));
    }
    conf.push_str("    </rejectfont>\n  </selectfont>\n</fontconfig>\n");
    if std::fs::create_dir_all(&pasta).is_err() || std::fs::write(&arquivo, conf).is_err() {
        return;
    }
    // antes de qualquer thread: é o começo do programa
    unsafe { std::env::set_var("FONTCONFIG_FILE", &arquivo) };
}

/// As fontes coloridas do sistema que estão no formato COLRv1 (pelo `fc-list`, com o ambiente do sistema).
fn fontes_colrv1() -> Vec<String> {
    let mut c = std::process::Command::new("fc-list");
    c.args([":color=true", "file"]);
    ambiente_limpo(&mut c);
    let Ok(saida) = c.output() else { return vec![] };
    String::from_utf8_lossy(&saida.stdout)
        .lines()
        .map(|l| l.trim().trim_end_matches(':').trim().to_string())
        .filter(|f| !f.is_empty() && std::fs::read(f).is_ok_and(|b| eh_colrv1(&b)))
        .collect()
}

/// A fonte tem tabela COLR versão 1 ou mais? (TrueType/OpenType, ou a primeira de uma coleção .ttc)
fn eh_colrv1(b: &[u8]) -> bool {
    let u16_em = |i: usize| b.get(i..i + 2).map(|x| u16::from_be_bytes([x[0], x[1]]) as usize);
    let u32_em = |i: usize| b.get(i..i + 4).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]) as usize);
    let inicio = if b.starts_with(b"ttcf") { u32_em(12).unwrap_or(0) } else { 0 };
    let Some(n) = u16_em(inicio + 4) else { return false };
    (0..n).any(|k| {
        let r = inicio + 12 + k * 16;
        b.get(r..r + 4) == Some(b"COLR") && u32_em(r + 8).and_then(u16_em).is_some_and(|v| v >= 1)
    })
}

/// `ajustes_de_ambiente` aplicado num `std::process::Command`.
pub fn ambiente_limpo(c: &mut std::process::Command) -> &mut std::process::Command {
    for (k, v) in ajustes_de_ambiente() {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    c
}

/// `ajustes_de_ambiente` aplicado num `tokio::process::Command`.
pub fn ambiente_limpo_tokio(c: &mut tokio::process::Command) -> &mut tokio::process::Command {
    for (k, v) in ajustes_de_ambiente() {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    c
}

#[cfg(test)]
mod testes {
    #[test]
    fn tira_do_ambiente_o_que_aponta_para_o_appimage() {
        let d = "/tmp/.mount_atelieX";
        let vars = [
            ("LD_LIBRARY_PATH", "/tmp/.mount_atelieX/usr/lib/:/tmp/.mount_atelieX/usr/lib32/"),
            ("PATH", "/tmp/.mount_atelieX/usr/bin/:/home/p/.cargo/bin:/usr/bin"),
            ("XDG_DATA_DIRS", "/tmp/.mount_atelieX/usr/share/:/usr/share:"),
            ("GTK_IM_MODULE_FILE", "/tmp/.mount_atelieX//usr/lib/gtk-3.0/3.0.0/immodules.cache"),
            ("APPIMAGE", "/home/p/atelier.AppImage"),
            ("GTK_THEME", "Adwaita:light"),
            ("HOME", "/home/p"),
            ("LANG", "pt_BR.UTF-8"),
            ("FONTCONFIG_FILE", "/home/p/.cache/atelier/atelier-sem-colrv1.conf"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let a: std::collections::HashMap<_, _> = super::ajustes(d, vars.into_iter()).into_iter().collect();
        assert_eq!(a["LD_LIBRARY_PATH"], None);
        assert_eq!(a["PATH"].as_deref(), Some("/home/p/.cargo/bin:/usr/bin"));
        assert_eq!(a["XDG_DATA_DIRS"].as_deref(), Some("/usr/share"));
        assert_eq!(a["GTK_IM_MODULE_FILE"], None);
        assert_eq!(a["APPIMAGE"], None);
        assert_eq!(a["GTK_THEME"], None);
        assert_eq!(a["FONTCONFIG_FILE"], None);
        assert!(!a.contains_key("HOME") && !a.contains_key("LANG"), "o resto fica como está");
    }

    #[test]
    fn tira_tambem_a_montagem_da_versao_anterior() {
        // aberto pelo atelier antigo depois de uma atualização: a montagem antiga vem atrás no ambiente herdado
        let vars = [
            ("LD_LIBRARY_PATH", "/tmp/.mount_atelieN/usr/lib/:/tmp/.mount_atelieV/usr/lib/:/opt/x/lib"),
            ("PATH", "/tmp/.mount_atelieN/usr/bin/:/tmp/.mount_atelieV/usr/bin/:/usr/bin"),
            ("GIO_MODULE_DIR", "/tmp/appimage_extracted_abc/usr/lib/gio/modules"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let a: std::collections::HashMap<_, _> = super::ajustes("/tmp/.mount_atelieN", vars.into_iter()).into_iter().collect();
        assert_eq!(a["LD_LIBRARY_PATH"].as_deref(), Some("/opt/x/lib"));
        assert_eq!(a["PATH"].as_deref(), Some("/usr/bin"));
        assert_eq!(a["GIO_MODULE_DIR"], None);
    }

    #[test]
    fn mede_o_proprio_processo() {
        let m = super::medir();
        assert!(m["ram"].as_u64().unwrap() > 1_000_000, "{m}");
        assert!(m["ram_maquina"].as_u64().unwrap() > m["ram"].as_u64().unwrap());
        super::registrar_sessao(7, std::process::id());
        assert!(super::medir()["sessoes"]["7"]["ram"].as_u64().unwrap() > 0);
        super::esquecer_sessao(7, 1);
        assert!(super::medir()["sessoes"]["7"].is_object(), "outro pid não apaga");
        super::esquecer_sessao(7, std::process::id());
        assert!(super::medir()["sessoes"]["7"].is_null());
    }

    #[test]
    fn amostrar_mede_cpu_maior_que_zero_apos_trabalho() {
        let queimar = |ms: u64| {
            let inicio = std::time::Instant::now();
            let mut acc = 0u64;
            while inicio.elapsed() < std::time::Duration::from_millis(ms) {
                for i in 0..10_000u64 {
                    acc = acc.wrapping_add(std::hint::black_box(i).wrapping_mul(31));
                }
            }
            std::hint::black_box(acc);
        };
        // garante >= 1 tick de CPU acumulado antes da primeira amostra (sysinfo ignora quando old_utime == 0 && old_stime == 0)
        queimar(30);
        let mut sys = sysinfo::System::new().unwrap();
        let _primeira = super::amostrar(&mut sys);
        // queima CPU por ~250 ms (acima de sysinfo::MINIMUM_CPU_UPDATE_INTERVAL = 200 ms)
        queimar(250);
        let segunda = super::amostrar(&mut sys);
        assert!(segunda.ram > 0);
        assert!(segunda.cpu > 0.0 && segunda.cpu <= 100.0, "cpu inesperada: {}", segunda.cpu);
        assert!(segunda.cpu_total > 0.0 && segunda.cpu_total <= 100.0, "cpu_total inesperada: {}", segunda.cpu_total);
    }


    #[test]
    fn reconhece_fonte_colrv1() {
        // cabeçalho sfnt com uma tabela COLR no fim do arquivo
        let fonte = |versao: u16| {
            let mut b = vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
            b.extend_from_slice(b"COLR");
            b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 28, 0, 0, 0, 2]);
            b.extend_from_slice(&versao.to_be_bytes());
            b
        };
        assert!(super::eh_colrv1(&fonte(1)));
        assert!(!super::eh_colrv1(&fonte(0)));
        assert!(!super::eh_colrv1(b"lixo"));
        if let Ok(b) = std::fs::read("/usr/share/fonts/google-noto-color-emoji-fonts/Noto-COLRv1.ttf") {
            assert!(super::eh_colrv1(&b));
        }
    }
}

/// As placas de vídeo e quanta memória própria (VRAM) cada uma tem, para o ditado escolher entre processador e placa.
/// Placa integrada (Intel UHD/Iris, Radeon de processador) usa a RAM como se fosse VRAM: conta como sem VRAM. No
/// Windows lê o registro do driver (`HardwareInformation.qwMemorySize`); fora dele, devolve vazio (a tela decide pelo
/// nome que o navegador der).
pub fn placas_de_video() -> Vec<Value> {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_ANY};
        let classe = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
        let ler = |sub: &str, nome: &str| -> Option<Vec<u8>> {
            let chave = HSTRING::from(format!(r"{classe}\{sub}"));
            let valor = HSTRING::from(nome);
            let mut tam = 0u32;
            unsafe {
                RegGetValueW(HKEY_LOCAL_MACHINE, &chave, &valor, RRF_RT_ANY, None, None, Some(&mut tam)).ok().ok()?;
                let mut buf = vec![0u8; tam as usize];
                RegGetValueW(HKEY_LOCAL_MACHINE, &chave, &valor, RRF_RT_ANY, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut tam)).ok().ok()?;
                buf.truncate(tam as usize);
                Some(buf)
            }
        };
        let texto = |b: Vec<u8>| -> String {
            let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
            String::from_utf16_lossy(&u)
        };
        let mut placas = vec![];
        for i in 0..64 {
            let sub = format!("{i:04}");
            let Some(nome) = ler(&sub, "DriverDesc").map(texto) else { continue };
            let bytes = ler(&sub, "HardwareInformation.qwMemorySize")
                .or_else(|| ler(&sub, "HardwareInformation.MemorySize"))
                .map(|b| {
                    let mut a = [0u8; 8];
                    a[..b.len().min(8)].copy_from_slice(&b[..b.len().min(8)]);
                    u64::from_le_bytes(a)
                })
                .unwrap_or(0);
            let n = nome.to_lowercase();
            // adaptadores virtuais (área de trabalho remota, vídeo básico) não são placa
            if n.starts_with("microsoft") || placas.iter().any(|p: &Value| p["nome"] == nome.as_str()) {
                continue;
            }
            let integrada = (n.contains("intel") && !n.contains("arc")) || n.contains("radeon(tm) graphics") || n.contains("vega")
                || bytes < 1 << 30;
            placas.push(json!({ "nome": nome, "vram_mb": bytes / (1 << 20), "dedicada": !integrada }));
        }
        placas
    }
    #[cfg(not(windows))]
    {
        vec![]
    }
}
