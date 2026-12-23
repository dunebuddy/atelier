mod teclas;
#[cfg(windows)]
mod teclas_windows;

use atelier_core::{api, workspace};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WindowEvent};

/// Esconde na bandeja e pede ao WebView2 para soltar memória enquanto ninguém olha.
fn esconder(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
        #[cfg(windows)]
        memoria_da_tela(&w, true);
    }
}

/// WebView2 em modo de pouca memória (escondido na bandeja) ou normal. Ao voltar, a tela pode levar um instante.
#[cfg(windows)]
fn memoria_da_tela(janela: &tauri::WebviewWindow, baixa: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use windows::core::Interface;
    let _ = janela.with_webview(move |w| unsafe {
        let Ok(core) = w.controller().CoreWebView2() else { return };
        if let Ok(c19) = core.cast::<ICoreWebView2_19>() {
            let nivel = if baixa { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL };
            let _ = c19.SetMemoryUsageTargetLevel(nivel);
        }
    });
}

fn trazer_para_frente(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        #[cfg(windows)]
        memoria_da_tela(&w, false);
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// O que toda janela do atelier precisa ao nascer (a principal, a de outro workspace e a solta). Janela nova no código
/// passa por aqui: sem isso ela fica sem microfone no Linux.
fn preparar_janela(janela: &tauri::WebviewWindow) {
    #[cfg(windows)]
    ajustar_janela(janela);
    #[cfg(target_os = "linux")]
    {
        microfone_linux(janela);
        menu_linux(janela);
        memoria_linux(janela);
    }
    #[cfg(target_os = "macos")]
    let _ = janela;
    // os atalhos do atelier com o foco num site
    teclas::ligar(janela);
}

/// O microfone (ditado) no Linux: o WebKitGTK vem com a captura de mídia desligada e, sem ninguém responder ao
/// pedido de permissão, nega. Liga a captura e aprova o microfone só para a tela do próprio app (como no Windows);
/// o resto (outras origens, outras permissões) segue o padrão, que é negar.
#[cfg(target_os = "linux")]
fn microfone_linux(janela: &tauri::WebviewWindow) {
    let teste = std::env::var_os("ATELIER_TESTE_MICROFONE").is_some();
    if teste {
        eprintln!("MICROFONE teste: ligando o microfone na janela {}", janela.label());
    }
    if std::env::var_os("ATELIER_TESTE_MICROFONE").is_some() {
        let j = janela.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(6));
            eprintln!("MICROFONE teste: pedindo");
            let _ = j.eval(
                "console.log('MICROFONE console ok'); (async () => { try { const f = await navigator.mediaDevices.getUserMedia({ audio: true }); \
                 const ctx = new AudioContext(); const src = ctx.createMediaStreamSource(f); const p = ctx.createScriptProcessor(4096, 1, 1); \
                 let n = 0; p.onaudioprocess = (e) => { n += e.inputBuffer.length; }; src.connect(p); p.connect(ctx.destination); \
                 setTimeout(() => console.log('MICROFONE OK amostras=' + n + ' taxa=' + ctx.sampleRate), 2000); \
                 } catch (e) { console.log('MICROFONE ERRO ' + e.name + ': ' + e.message); } })()",
            );
        });
    }
    let _ = janela.with_webview(move |w| {
        use webkit2gtk::glib::object::Cast;
        use webkit2gtk::{PermissionRequestExt, SettingsExt, UserMediaPermissionRequest, WebViewExt};
        let wv = w.inner();
        if let Some(s) = WebViewExt::settings(&wv) {
            s.set_enable_media_stream(true);
            if teste {
                eprintln!("MICROFONE teste: captura ligada ({})", s.enables_media_stream());
            }
        }
        // ATELIER_TESTE_MICROFONE=1: abre o microfone ao iniciar e escreve o resultado no terminal (para conferir o
        // AppImage em cada distro sem clicar em nada)
        if std::env::var_os("ATELIER_TESTE_MICROFONE").is_some() {
            if let Some(s) = WebViewExt::settings(&wv) {
                s.set_enable_write_console_messages_to_stdout(true);
            }
        }
        wv.connect_permission_request(|wv, req| {
            let do_app = wv.uri().is_some_and(|u| ["tauri://localhost", "http://tauri.localhost", "http://localhost:1420"].iter().any(|o| u.starts_with(o)));
            if do_app && req.downcast_ref::<UserMediaPermissionRequest>().is_some() {
                req.allow();
                return true;
            }
            false
        });
    });
}

/// Higiene de memória no Linux: o wry liga o cache de páginas (voltar/avançar) e deixa o contexto no modelo de cache de
/// navegador, que guarda muito no WebKitWebProcess/NetworkProcess; para uma SPA local isso só ocupa RAM. Desliga o
/// cache de páginas e usa o modelo de visualizador de documento. Sem limite de pressão de memória (nada que mate o
/// processo da tela). Sites (`site-*`) não passam por aqui e seguem com o cache normal.
#[cfg(target_os = "linux")]
fn memoria_linux(janela: &tauri::WebviewWindow) {
    let _ = janela.with_webview(|w| {
        use webkit2gtk::{CacheModel, SettingsExt, WebContextExt, WebViewExt};
        if let Some(s) = w.inner().settings() {
            s.set_enable_page_cache(false);
        }
        if let Some(ctx) = w.inner().context() {
            ctx.set_cache_model(CacheModel::DocumentViewer);
        }
    });
}

/// O botão direito no Linux: a tela barra o menu do navegador e mostra o do atelier. O que ela não alcança (um site de
/// outra origem aberto numa aba) cai aqui: ficam só copiar, colar e afins, em português; nada de voltar, parar ou
/// recarregar (recarregaria o atelier inteiro). Sem nada disso, não aparece menu.
#[cfg(target_os = "linux")]
fn menu_linux(janela: &tauri::WebviewWindow) {
    let _ = janela.with_webview(|w| {
        use webkit2gtk::{ContextMenuAction as Acao, ContextMenuExt, ContextMenuItem, ContextMenuItemExt, WebViewExt};
        w.inner().connect_context_menu(|_, menu, _, _| {
            let ficam: Vec<(Acao, &str)> = menu
                .items()
                .iter()
                .filter_map(|i| {
                    let acao = i.stock_action();
                    let rotulo = match acao {
                        Acao::Cut => "Recortar",
                        Acao::Copy => "Copiar",
                        Acao::Paste => "Colar",
                        Acao::SelectAll => "Selecionar tudo",
                        Acao::CopyLinkToClipboard => "Copiar o endereço",
                        Acao::CopyImageToClipboard => "Copiar imagem",
                        _ => return None,
                    };
                    Some((acao, rotulo))
                })
                .collect();
            menu.remove_all();
            for (acao, rotulo) in &ficam {
                menu.append(&ContextMenuItem::from_stock_action_with_label(*acao, rotulo));
            }
            // verdadeiro = não mostrar nada
            ficam.is_empty()
        });
    });
}

/// O "Colar" do menu do botão direito: no Linux, o mesmo comando do Ctrl+V dado ao WebKit (se a tela lesse a área de
/// transferência, ele abriria uma caixinha "Colar" por cima). Nos outros sistemas devolve falso e a tela lê ela mesma.
#[tauri::command]
fn colar_na_tela(janela: tauri::WebviewWindow) -> bool {
    #[cfg(target_os = "linux")]
    return janela
        .with_webview(|w| {
            use webkit2gtk::WebViewExt;
            w.inner().execute_editing_command("Paste");
        })
        .is_ok();
    #[cfg(not(target_os = "linux"))]
    {
        let _ = janela;
        false
    }
}

/// Ajustes da janela que o Tauri não faz no Windows:
/// - ícone **grande** (o da barra de tarefas): o Tauri só põe o pequeno, e sem o grande o Windows mostra o ícone
///   que guardou em cache para o exe (o redemoinho das primeiras versões);
/// - permissões do WebView2 respondidas sem a caixa dele (escura, solta, às vezes fora da janela): a tela do próprio
///   app ganha microfone (ditado), área de transferência e notificações; o resto, e qualquer outra origem (o HTML
///   aberto no explorador roda em 127.0.0.1:7477), fica negado, também sem perguntar.
#[cfg(windows)]
fn ajustar_janela(janela: &tauri::WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{take_pwstr, PermissionRequestedEventHandler};
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Shell::ExtractIconExW;
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, HICON, ICON_BIG, WM_SETICON};

    if let (Ok(hwnd), Ok(exe)) = (janela.hwnd(), std::env::current_exe()) {
        // o Windows guarda o ícone do exe em cache pelo caminho e não renova quando a atualização troca o arquivo:
        // avisar o Explorer que o exe mudou faz a barra de tarefas pegar o ícone novo (conferido na 0.1.5)
        unsafe {
            use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_UPDATEITEM, SHCNF_PATHW};
            let caminho = HSTRING::from(exe.as_os_str());
            SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_PATHW, Some(caminho.as_ptr() as *const _), None);
        }
        let mut grande = HICON::default();
        let n = unsafe { ExtractIconExW(&HSTRING::from(exe.as_os_str()), 0, Some(&mut grande), None, 1) };
        if n > 0 && !grande.is_invalid() {
            unsafe { SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(grande.0 as isize))) };
        }
    }

    let _ = janela.with_webview(|w| unsafe {
        let Ok(core) = w.controller().CoreWebView2() else { return };
        let handler = PermissionRequestedEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let uri = take_pwstr(uri);
            let mut tipo = COREWEBVIEW2_PERMISSION_KIND::default();
            args.PermissionKind(&mut tipo)?;
            let do_app = ["http://tauri.localhost", "https://tauri.localhost", "http://localhost:1420"]
                .iter()
                .any(|o| uri == *o || uri.starts_with(&format!("{o}/")));
            let usa = [COREWEBVIEW2_PERMISSION_KIND_MICROPHONE, COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ, COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS]
                .contains(&tipo);
            args.SetState(if do_app && usa { COREWEBVIEW2_PERMISSION_STATE_ALLOW } else { COREWEBVIEW2_PERMISSION_STATE_DENY })
        }));
        let mut token = 0i64;
        let _ = core.add_PermissionRequested(&handler, &mut token);
        // sem o menu do navegador em lugar nenhum, nem nos sites abertos em aba; o `contextmenu` da tela continua
        // chegando, e é nele que o atelier mostra o menu dele
        if let Ok(ajustes) = core.Settings() {
            let _ = ajustes.SetAreDefaultContextMenusEnabled(false);
        }
    });
}

fn anotar_atualizacao(t: &str) {
    use std::io::Write;
    let p = std::env::temp_dir().join("atelier-atualizacao.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{} v{} {t}", atelier_core::db::agora(), env!("CARGO_PKG_VERSION"));
    }
}

/// Reabre o atelier (depois de instalar uma versão). No AppImage, a versão nova abre com o ambiente do sistema: com
/// o reinício do Tauri ela herdava o desta montagem, e o terminal dela pegava as bibliotecas da imagem antiga.
fn reiniciar(app: tauri::AppHandle) -> ! {
    atelier_core::telemetria::despejar();
    if atelier_core::sistema::reabrir_appimage() {
        app.cleanup_before_exit();
        std::process::exit(0);
    }
    app.restart()
}

#[tauri::command]
fn reiniciar_app(app: tauri::AppHandle) {
    reiniciar(app)
}

async fn atualizar_sozinho(app: tauri::AppHandle) {
    use tauri_plugin_updater::UpdaterExt;
    anotar_atualizacao("procurando versão nova");
    let achada = match app.updater() {
        Ok(u) => u.check().await,
        Err(e) => return anotar_atualizacao(&format!("sem atualizador: {e}")),
    };
    match achada {
        Ok(Some(u)) => {
            anotar_atualizacao(&format!("achou {}; baixando e instalando", u.version));
            match u.download_and_install(|_, _| {}, || {}).await {
                Ok(()) => {
                    anotar_atualizacao("instalada; reiniciando");
                    reiniciar(app);
                }
                Err(e) => anotar_atualizacao(&format!("falhou ao instalar: {e}")),
            }
        }
        Ok(None) => anotar_atualizacao("já está na mais nova"),
        Err(e) => anotar_atualizacao(&format!("falhou ao procurar: {e}")),
    }
}

/// Rótulo da janela de um workspace (o mesmo caminho dá sempre o mesmo rótulo: uma janela por workspace).
fn rotulo_do_workspace(caminho: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    caminho.trim().trim_end_matches(['\\', '/']).to_lowercase().replace('/', "\\").hash(&mut h);
    format!("workspace-{:016x}", h.finish())
}

/// Abre o workspace numa janela nova (ou traz para a frente a que já está com ela). A janela principal é a do workspace
/// ativo: pedir o ativo só traz a principal. `abrir` (código de documento, ou `conversa/<número>`) é aberto quando a
/// janela carrega.
// Criar janela num comando síncrono trava o WebView2 no Windows (a janela nova fica branca e nada fecha): os
// comandos que abrem janela são `async`.
#[tauri::command]
async fn abrir_janela_workspace(app: tauri::AppHandle, caminho: String, nome: String, abrir: Option<String>) -> Result<(), String> {
    abrir_workspace_em_janela(app, caminho, nome, abrir)
}

/// Alias do comando chamado pela tela durante a transição para a v0.8.
#[tauri::command]
async fn abrir_janela_bancada(app: tauri::AppHandle, caminho: String, nome: String, abrir: Option<String>) -> Result<(), String> {
    abrir_janela_workspace(app, caminho, nome, abrir).await
}

fn seletores_da_janela(codificado: &str) -> String {
    let valor = codificado.replace('%', "%25").replace('&', "%26").replace('#', "%23");
    format!("workspace={valor}&bancada={valor}")
}

fn abrir_workspace_em_janela(app: tauri::AppHandle, caminho: String, nome: String, abrir: Option<String>) -> Result<(), String> {
    let ativa = workspace::carregar().ativa().map(|b| b.caminho.clone()).unwrap_or_default();
    if workspace::mesmo_caminho(&ativa, &caminho) && abrir.is_none() {
        trazer_para_frente(&app);
        return Ok(());
    }
    let rotulo = if workspace::mesmo_caminho(&ativa, &caminho) { "main".to_string() } else { rotulo_do_workspace(&caminho) };
    if let Some(w) = app.get_webview_window(&rotulo) {
        if rotulo == "main" {
            trazer_para_frente(&app);
        } else {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
        if let Some(c) = abrir {
            let _ = w.emit("atelier:link", if c.starts_with("conversa/") { format!("atelier://{c}") } else { format!("atelier://doc/{c}") });
        }
        return Ok(());
    }
    let mut url = format!("index.html?{}", seletores_da_janela(&api::codificar_workspace(&caminho)));
    if let Some(c) = abrir {
        // o código e, se for link de arquivo, o caminho (com espaço, & ou # codificados)
        url.push_str(&format!("&abrir={}", api::codificar_workspace(&c)));
    }
    let w = tauri::WebviewWindowBuilder::new(&app, &rotulo, tauri::WebviewUrl::App(url.into()))
        .title(format!("atelier · {nome}"))
        .inner_size(1320.0, 860.0)
        .min_inner_size(720.0, 480.0)
        .decorations(false)
        .build()
        .map_err(|e| e.to_string())?;
    preparar_janela(&w);
    let _ = w.set_focus();
    Ok(())
}

/// A janelinha destacada: uma aba numa janela pequena (`?solta=<rota em JSON>`), com o workspace da janela que pediu.
/// `x`/`y`: onde a aba foi solta ao ser arrastada para fora (posição na tela); sem eles, o sistema escolhe.
#[tauri::command]
/// `origem`: o rótulo da janela de onde saiu (o "devolver" manda a aba de volta para ela).
async fn abrir_janela_solta(app: tauri::AppHandle, rota: String, titulo: String, workspace: Option<String>, bancada: Option<String>, largura: Option<f64>, altura: Option<f64>, x: Option<f64>, y: Option<f64>, origem: Option<String>, de: Option<String>) -> Result<(), String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    // a rota vem codificada pela tela (encodeURIComponent): vai como está
    let mut url = format!("index.html?solta={rota}");
    if let Some(b) = workspace.filter(|b| !b.is_empty()).or_else(|| bancada.filter(|b| !b.is_empty())) {
        // já vem codificada (como a API recebe); na URL, o % vira %25
        url.push('&');
        url.push_str(&seletores_da_janela(&b));
    }
    if let Some(o) = origem.filter(|o| o.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
        url.push_str(&format!("&origem={o}"));
    }
    // de onde saiu (bancada, painel, aba seguinte): vem codificado pela tela (encodeURIComponent)
    if let Some(d) = de.filter(|d| d.chars().all(|c| c.is_ascii_alphanumeric() || "-_.!~*'()%".contains(c))) {
        url.push_str(&format!("&de={d}"));
    }
    let w = tauri::WebviewWindowBuilder::new(&app, format!("solta-{n}"), tauri::WebviewUrl::App(url.into()))
        .title(format!("{titulo} · atelier"))
        .inner_size(largura.unwrap_or(480.0).clamp(320.0, 2000.0), altura.unwrap_or(820.0).clamp(300.0, 2000.0))
        .min_inner_size(320.0, 300.0)
        // a barra de título é a do atelier (a mesma cara da janela principal), com "devolver" e "sempre por cima"
        .decorations(false);
    let w = match (x, y) {
        (Some(x), Some(y)) => w.position(x, y),
        _ => w,
    };
    let w = w
        .build()
        .map_err(|e| e.to_string())?;
    preparar_janela(&w);
    let _ = w.set_focus();
    Ok(())
}

/// Hash FNV-1a 64-bit estável (determinístico entre execuções e plataformas, sem dependência externa).
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Valida endereço externo para a janela nativa de site: aceita apenas `http://` e `https://` com host válido.
fn validar_url_site(url: &str) -> Result<tauri::Url, String> {
    let limpa = url.trim();
    let parsed = tauri::Url::parse(limpa).map_err(|_| format!("endereço inválido: {limpa}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("só aceito endereços http:// ou https:// (recebi {}://)", parsed.scheme()));
    }
    if parsed.host_str().is_none() {
        return Err(format!("endereço sem domínio: {limpa}"));
    }
    Ok(parsed)
}

/// Rótulo determinístico fora das capabilities de IPC (`site-*` não está em `capabilities/default.json`).
fn rotulo_do_site(url: &tauri::Url) -> String {
    format!("site-{:016x}", fnv1a_64(url.as_str().as_bytes()))
}

/// Navegações permitidas na janela isolada de site: bloqueia redirecionamentos para `file://`, `tauri://`,
/// `atelier://` e outros esquemas perigosos.
fn navegacao_site_permitida(destino: &tauri::Url) -> bool {
    matches!(destino.scheme(), "http" | "https" | "about" | "blob" | "data")
}

/// Título limpo para a janela nativa do site: usa o título informado ou cai para o host da URL.
fn titulo_janela_site(url: &tauri::Url, titulo: Option<&str>) -> String {
    let base = titulo
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .or_else(|| url.host_str())
        .unwrap_or("site");
    format!("{base} · atelier")
}

/// Abre um site externo numa janela nativa separada e isolada controlada pelo atelier.
/// - `async` (obrigatório: criar janela em comando síncrono trava o WebView2 no Windows).
/// - Rótulo `site-*`: fora de `capabilities/default.json` (sem acesso a nenhum comando/IPC do atelier).
/// - Não passa por `preparar_janela` (sem auto-grant de microfone/permissões, sem menu customizado e sem atalhos do app).
/// - Usa pasta de dados própria (`navegador-sites`) para manter login/cookies persistentes e separados do app.
#[tauri::command]
async fn abrir_janela_site(app: tauri::AppHandle, url: String, titulo: Option<String>) -> Result<(), String> {
    let destino = validar_url_site(&url)?;
    let rotulo = rotulo_do_site(&destino);
    if let Some(w) = app.get_webview_window(&rotulo) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    let titulo_janela = titulo_janela_site(&destino, titulo.as_deref());
    let mut builder = tauri::WebviewWindowBuilder::new(&app, &rotulo, tauri::WebviewUrl::External(destino))
        .title(titulo_janela)
        .inner_size(1180.0, 800.0)
        .min_inner_size(480.0, 360.0)
        .decorations(true)
        .on_navigation(navegacao_site_permitida);
    if let Ok(base) = app.path().app_local_data_dir() {
        let pasta = base.join("navegador-sites");
        if std::fs::create_dir_all(&pasta).is_ok() {
            builder = builder.data_directory(pasta);
        }
    }
    let w = builder.build().map_err(|e| e.to_string())?;
    let _ = w.set_focus();
    Ok(())
}

fn workspace_no_link(query: &str) -> Option<String> {
    let seletor = |prefixo| query.split('&')
        .filter_map(|p| p.strip_prefix(prefixo))
        .map(|v| api::decodificar_workspace(&v.replace('+', " ")))
        .find(|v| !v.trim().is_empty());
    seletor("workspace=").or_else(|| seletor("bancada="))
}

/// Abre links de workspace e resolve a janela de links de documento.
fn tratar_link(app: &tauri::AppHandle, url: &str) {
    let resto = url.trim().trim_start_matches("atelier://").trim_end_matches('/');
    if let Some(nome) = resto.strip_prefix("workspace/").or_else(|| resto.strip_prefix("bancada/")) {
        let nome = api::decodificar_workspace(nome);
        let cfg = workspace::carregar();
        if let Some(w) = cfg.workspaces.into_iter().find(|w| w.nome.eq_ignore_ascii_case(&nome)) {
            let _ = abrir_workspace_em_janela(app.clone(), w.caminho, w.nome, None);
            return;
        }
    }
    // `item/` é o alias legado de `doc/`.
    if let Some(parte) = resto.strip_prefix("doc/").or_else(|| resto.strip_prefix("item/")) {
        let (alvo, query) = parte.split_once('?').unwrap_or((parte, ""));
        let codigo = alvo.split('/').next().unwrap_or_default().trim_start_matches('#').to_lowercase();
        let pedida = workspace_no_link(query);
        let cfg = workspace::carregar();
        let ativa = cfg.ativa().map(|b| b.caminho.clone()).unwrap_or_default();
        let na_pedida = pedida.and_then(|n| cfg.workspaces.iter().find(|b| b.nome.eq_ignore_ascii_case(&n)).cloned());
        match na_pedida.or_else(|| workspace::achar_codigo(&codigo)) {
            Some(b) if !workspace::mesmo_caminho(&b.caminho, &ativa) => {
                let _ = abrir_workspace_em_janela(app.clone(), b.caminho, b.nome, Some(alvo.to_string()));
                return;
            }
            _ => {}
        }
    }
    trazer_para_frente(app);
    let _ = app.emit_to("main", "atelier:link", url.to_string());
}

/// O link com que o app foi aberto (a tela pede quando termina de carregar).
static LINK_INICIAL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// A tela manda seguir um link (o inicial, ou um clicado dentro do app). `async`: pode abrir janela.
#[tauri::command]
async fn seguir_link(app: tauri::AppHandle, url: String) {
    tratar_link(&app, &url);
}

/// A foto arrastada para a conversa, para entrar como a colada (miniatura e tudo). Só imagem, e até o limite do colar.
#[tauri::command]
async fn imagem_solta(caminho: std::path::PathBuf) -> Result<tauri::ipc::Response, String> {
    let ext = caminho.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let cabe = std::fs::metadata(&caminho).is_ok_and(|m| m.is_file() && m.len() <= 30 * 1024 * 1024);
    if !["png", "jpg", "jpeg", "gif", "webp"].contains(&ext.as_str()) || !cabe {
        return Err("não é uma imagem que caiba na mensagem".into());
    }
    std::fs::read(caminho).map(tauri::ipc::Response::new).map_err(|e| e.to_string())
}

/// Os arquivos copiados no gerenciador de arquivos, para colar na conversa: o WebKitGTK não conta o caminho à tela. Nos
/// outros sistemas a lista vem vazia (lá o próprio "colar" traz o arquivo).
#[tauri::command]
async fn arquivos_copiados(app: tauri::AppHandle) -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = app.run_on_main_thread(move || {
            gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).request_uris(move |_, uris| {
                let l = uris.iter().filter_map(|u| gtk::glib::filename_from_uri(u).ok()).map(|(p, _)| p.to_string_lossy().into_owned());
                let _ = tx.send(l.collect());
            });
        });
        // o programa de onde veio a cópia pode não responder
        tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap_or_default()).await.unwrap_or_default()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        vec![]
    }
}

/// O destaque (`:hover`) e a mãozinha no WebKitGTK: ele só os refaz quando o mouse se mexe. Se o conteúdo andou com o
/// ponteiro parado, o link de antes continua marcado longe do ponteiro (o 2.50 do AppImage não se corrige sozinho, e
/// sem o foco na janela nem a rolagem resolve). A tela (`src/ponteiro.ts`) percebe e pede: o WebKit recebe de novo a
/// posição do ponteiro, como se o mouse tivesse se mexido ali mesmo. Nos outros sistemas não faz nada.
#[tauri::command]
fn repor_ponteiro(janela: tauri::WebviewWindow, x: f64, y: f64) {
    #[cfg(target_os = "linux")]
    let _ = janela.with_webview(move |w| {
        use gtk::gdk;
        use gtk::glib::translate::{IntoGlibPtr, ToGlibPtrMut};
        use gtk::prelude::*;
        let wv = w.inner();
        let Some(win) = wv.window() else { return };
        let Some(mouse) = win.display().default_seat().and_then(|s| s.pointer()) else { return };
        let (_, ox, oy) = win.origin();
        let mut ev = gdk::Event::new(gdk::EventType::MotionNotify);
        ev.set_device(Some(&mouse));
        // o gdk não tem como montar este evento por fora do ffi; a janela vai com referência própria (o evento a solta)
        unsafe {
            let cru: *mut gdk::ffi::GdkEvent = ev.to_glib_none_mut().0;
            let m = &mut (*cru).motion;
            m.window = win.into_glib_ptr();
            m.send_event = 1;
            m.x = x;
            m.y = y;
            m.x_root = f64::from(ox) + x;
            m.y_root = f64::from(oy) + y;
        }
        wv.event(&ev);
    });
    #[cfg(not(target_os = "linux"))]
    let _ = (janela, x, y);
}

/// Token efêmero da sessão da janela para autenticar rotas mutantes `/api/rede/*`.
struct TokenRedeJanela(String);

#[tauri::command]
fn token_rede_janela(t: tauri::State<'_, TokenRedeJanela>) -> String {
    t.0.clone()
}

#[tauri::command]
fn link_inicial() -> Option<String> {
    LINK_INICIAL.lock().ok().and_then(|mut l| l.take())
}

/// O simulador do chat roda script numa moldura sem rede; o WebRTC passa por fora da CSP, então sai das molduras. Vai em
/// todos os quadros de todas as janelas (no WebView2 não há argumento que o desligue: o da política de IP barra o UDP e
/// deixa passar o TURN por TCP). Quem confere que valeu é a tela (`semWebRTC`, em moldura.ts).
fn moldura_sem_webrtc() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("moldura").js_init_script_on_all_frames(include_str!("sem_webrtc.js")).build()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // primeiro de tudo, antes de existir outra linha de execução: menos memória parada no Linux
    atelier_core::sistema::poupar_memoria();
    // AppImage no Linux: o WebKit da imagem cai com emoji COLRv1 (Fedora 45); esconde essas fontes antes do GTK
    atelier_core::sistema::fontes_sem_colrv1();
    // quando o núcleo cai (pânico, falta de memória), o motivo fica no ~/atelier/erros.log
    atelier_core::queda::registrar(env!("CARGO_PKG_VERSION"));
    // quanto demora cada etapa (só neste computador); aqui começa a contar o "abrir o app até pronto"
    atelier_core::telemetria::ligar(env!("CARGO_PKG_VERSION"));
    let estado = api::Estado::iniciar().unwrap_or_else(|e| panic!("não abri o workspace: {e}"));
    let token_rede = TokenRedeJanela(estado.rede.token_sessao_janela().to_string());

    tauri::Builder::default()
        .manage(token_rede)
        // um atelier só: abrir de novo traz para a frente o que já está aberto (vem primeiro, antes de tudo)
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            // abrir de novo (ou clicar num link atelier://) com o app já aberto: o link vem aqui
            match args.iter().find(|a| a.starts_with("atelier://")) {
                Some(link) => tratar_link(app, link),
                None => trazer_para_frente(app),
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(moldura_sem_webrtc())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(move |app| {
            tauri::async_runtime::spawn(api::servir(estado));
            // atelier:// registrado para este executável (o instalador também registra); aberto por um link, guarda
            {
                #[cfg(windows)]
                use tauri_plugin_deep_link::DeepLinkExt;
                #[cfg(windows)]
                let _ = app.deep_link().register_all();
                // no Linux, pelo núcleo: o do plugin roda o xdg-mime com as bibliotecas do AppImage
                #[cfg(target_os = "linux")]
                atelier_core::sistema::registrar_links_linux();
                if let Some(link) = std::env::args().find(|a| a.starts_with("atelier://")) {
                    *LINK_INICIAL.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
                }
            }
            if let Some(w) = app.get_webview_window("main") {
                preparar_janela(&w);
            }
            // aberto pelo sistema no início da sessão com "iniciar escondido": vai direto para a bandeja
            if std::env::args().any(|a| a == "--escondido") {
                esconder(app.handle());
            }
            // o instalador renomeia o MCP que estava em uso (windows/ganchos.nsh); o que ninguém usa mais sai aqui
            if let Some(pasta) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
                for f in std::fs::read_dir(pasta).into_iter().flatten().flatten() {
                    if f.file_name().to_string_lossy().starts_with("atelier-mcp.antigo-") {
                        let _ = std::fs::remove_file(f.path());
                    }
                }
            }

            // AppImage: o servidor MCP sai da montagem temporária para um caminho fixo (o que os agentes gravam)
            std::thread::spawn(|| {
                if let Err(e) = atelier_core::integracoes::tirar_servidor_da_imagem() {
                    eprintln!("atelier: não tirei o atelier-mcp da imagem: {e}");
                }
            });

            // bandeja: clique traz a janela; o menu tem Capturar, Abrir e Sair
            let capturar = MenuItem::with_id(app, "capturar", "Capturar…", true, None::<&str>)?;
            let abrir = MenuItem::with_id(app, "abrir", "Abrir o atelier", true, None::<&str>)?;
            let sair = MenuItem::with_id(app, "sair", "Sair", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&capturar, &abrir, &sair])?;
            let mut tray = TrayIconBuilder::with_id("atelier").tooltip("atelier").menu(&menu).show_menu_on_left_click(false)
                .on_tray_icon_event(|t, ev| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                        trazer_para_frente(t.app_handle());
                    }
                })
                .on_menu_event(|app, ev| match ev.id().as_ref() {
                "capturar" => {
                    trazer_para_frente(app);
                    let _ = app.emit("atelier:capturar", ());
                }
                "abrir" => trazer_para_frente(app),
                "sair" => app.exit(0),
                _ => {}
            });
            if let Some(icone) = app.default_window_icon() {
                tray = tray.icon(icone.clone());
            }
            tray.build(app)?;

            // teste da atualização sem clicar: ATELIER_ATUALIZAR_SOZINHO=1 procura, instala e reinicia sozinho,
            // anotando cada passo em %TEMP%/atelier-atualizacao.log (no uso normal, a tela pergunta antes)
            if std::env::var("ATELIER_ATUALIZAR_SOZINHO").is_ok() {
                let app = app.handle().clone();
                tauri::async_runtime::spawn(async move { atualizar_sozinho(app).await });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![abrir_janela_solta, abrir_janela_workspace, abrir_janela_bancada, abrir_janela_site, link_inicial, seguir_link, reiniciar_app, arquivos_copiados, imagem_solta, repor_ponteiro, colar_na_tela, token_rede_janela, teclas::atalhos_da_janela])
        .on_window_event(|janela, ev| match ev {
            // "fechar vai para a bandeja" (Configurações → Geral): o × só esconde; sair é pelo menu da bandeja.
            // As janelas de outros workspaces fecham de verdade.
            WindowEvent::CloseRequested { api, .. } => {
                if janela.label() == "main" && workspace::carregar().preferencias.captura.bandeja {
                    api.prevent_close();
                    esconder(janela.app_handle());
                }
            }
            // "minimizar vai para a bandeja": minimizada, some da barra de tarefas
            WindowEvent::Resized(_) => {
                if janela.label() == "main" && janela.is_minimized().unwrap_or(false) && workspace::carregar().preferencias.janela.minimizar_bandeja {
                    // esconde ainda minimizada (sem piscar); trazer_para_frente mostra e restaura
                    esconder(janela.app_handle());
                }
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("erro ao rodar o atelier")
        .run(|_, ev| {
            // o que a telemetria ainda não gravou
            if let tauri::RunEvent::Exit = ev {
                atelier_core::telemetria::despejar();
            }
        });
}

#[cfg(test)]
mod testes_site {
    use super::*;

    #[test]
    fn janelas_e_links_aceitam_os_seletores_de_workspace() {
        assert!(rotulo_do_workspace(r"C:\Projetos\atelier").starts_with("workspace-"));
        assert_eq!(seletores_da_janela("C:%5COficina%20A"), "workspace=C:%255COficina%2520A&bancada=C:%255COficina%2520A");
        assert_eq!(workspace_no_link("bancada=Oficina+Antiga&workspace=Oficina%20S%C3%A3o"), Some("Oficina São".into()));
        assert_eq!(workspace_no_link("workspace=&bancada=Oficina+Antiga"), Some("Oficina Antiga".into()));
    }

    #[test]
    fn valida_url_apenas_http_e_https() {
        assert!(validar_url_site("https://exemplo.com/caminho?a=1").is_ok());
        assert!(validar_url_site("  http://localhost:3000/app  ").is_ok());
        assert!(validar_url_site("HTTPS://EXEMPLO.COM").is_ok());

        for ruim in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<h1>oi</h1>",
            "atelier://doc/a3f9c21",
            "tauri://localhost",
            "ftp://exemplo.com/arquivo",
            "about:blank",
            "",
            "nao-e-url",
            "https://",
        ] {
            assert!(validar_url_site(ruim).is_err(), "deveria rejeitar {ruim}");
        }
    }

    #[test]
    fn rotulo_deterministico_com_prefixo_site() {
        let u1 = validar_url_site("https://exemplo.com/docs").unwrap();
        let u2 = validar_url_site("HTTPS://EXEMPLO.COM/docs").unwrap();
        let u3 = validar_url_site("https://exemplo.com/outro").unwrap();

        let r1 = rotulo_do_site(&u1);
        let r2 = rotulo_do_site(&u2);
        let r3 = rotulo_do_site(&u3);

        assert!(r1.starts_with("site-"));
        assert_eq!(r1.len(), "site-".len() + 16);
        assert!(r1["site-".len()..].chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(r1, r2);
        assert_ne!(r1, r3);
    }

    #[test]
    fn regra_de_navegacao_bloqueia_esquemas_internos_e_perigosos() {
        for permitida in [
            "https://exemplo.com/login",
            "http://127.0.0.1:8080/",
            "about:blank",
            "blob:https://exemplo.com/1234",
            "data:image/png;base64,AAAA",
        ] {
            let u = tauri::Url::parse(permitida).unwrap();
            assert!(navegacao_site_permitida(&u), "deveria permitir {permitida}");
        }

        for bloqueada in [
            "file:///etc/passwd",
            "tauri://localhost/index.html",
            "atelier://doc/a3f9c21",
            "javascript:alert(1)",
            "ftp://exemplo.com/x",
        ] {
            let u = tauri::Url::parse(bloqueada).unwrap();
            assert!(!navegacao_site_permitida(&u), "deveria bloquear {bloqueada}");
        }
    }

    #[test]
    fn titulo_usa_informado_ou_cai_para_host() {
        let u = validar_url_site("https://mail.google.com/mail/u/0/").unwrap();
        assert_eq!(titulo_janela_site(&u, Some("Gmail")), "Gmail · atelier");
        assert_eq!(titulo_janela_site(&u, Some("   ")), "mail.google.com · atelier");
        assert_eq!(titulo_janela_site(&u, None), "mail.google.com · atelier");
    }
}
