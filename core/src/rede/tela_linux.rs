//! Backends Linux do Portal de Tela (#150, Fatia 1A), 100% user-space e Rust puro.
//!
//! Detecção a cada sessão:
//! 1. `WAYLAND_DISPLAY` presente: compositor wlroots/Niri com `zwlr_screencopy_manager_v1` (captura em `wl_shm`),
//!    `zwlr_virtual_pointer_manager_v1` e `zwp_virtual_keyboard_manager_v1` (entrada). Sem esses protocolos (ex.:
//!    GNOME/KDE ainda sem portal), `backend_tela_indisponivel` — **sem** cair para X11, que no XWayland só veria
//!    janelas X e devolveria tela preta.
//! 2. Só `DISPLAY`: X11 via `x11rb` (`RustConnection`): `get_image` (ZPixmap) no root e XTEST para mouse/teclado.
//! 3. Nenhum: `backend_tela_indisponivel`.
//!
//! O buffer `wl_shm` e o keymap do teclado virtual são arquivos anônimos em `$XDG_RUNTIME_DIR` (criados com
//! `0600` e apagados logo depois de abertos): o conteúdo é lido com `pread`, sem `mmap` e sem `unsafe`.
//!
//! Limitações conhecidas da 1A: escala/rotação do output não são compensadas na captura Wayland; o teclado
//! virtual usa o layout de `XKB_DEFAULT_LAYOUT` (padrão `us`) para teclas físicas; texto acentuado deve ir por
//! `ColarTexto`, que gera um keymap Unicode temporário.
//!
//! `ColarTexto` recusa caracteres de controle (`\n`, `\r`, `\0`...; ver [`validar_texto_colar`]) e confere o corte
//! (`cancelado`) antes de cada caractere. [`sessao_bloqueada`] pergunta ao logind (`LockedHint`) se a tela trancou.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::tela::{BOTAO_DIREITO, BOTAO_ESQUERDO, EventoEntradaTela, InfoMonitor, validar_dimensoes_tela};
use super::tela_captura::{ErroBackendTela, ProvedorTela, QuadroRgba};
use super::tela_entrada::{InjetorEntradaTela, codigo_para_evdev, conferir_corte, normal_para_pixel, validar_texto_colar};

/// Confere as dimensões de uma captura contra os tetos do protocolo **antes** de alocar qualquer buffer.
fn conferir_tamanho_captura(largura: u32, altura: u32) -> Result<(), ErroBackendTela> {
    validar_dimensoes_tela(largura, altura)
        .map_err(|_| ErroBackendTela::novo("quadro_invalido", format!("tela {largura}x{altura} maior que o teto suportado")))
}

/// Prazo da consulta ao logind.
const PRAZO_LOGINCTL: Duration = Duration::from_millis(800);

/// `true` se o logind diz que a sessão gráfica está trancada (`LockedHint=yes`). Consulta bloqueante, com prazo curto,
/// via `loginctl` (D-Bus `org.freedesktop.login1`); sem `loginctl`, sem logind ou estourando o prazo: `false`.
pub(crate) fn sessao_bloqueada() -> bool {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    let sessao = std::env::var("XDG_SESSION_ID")
        .ok()
        .filter(|s| !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or_else(|| "auto".into());
    let Ok(mut filho) = Command::new("loginctl")
        .args(["show-session", &sessao, "-p", "LockedHint", "--value"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let fim = Instant::now() + PRAZO_LOGINCTL;
    loop {
        match filho.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < fim => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = filho.kill();
                let _ = filho.wait();
                return false;
            }
        }
    }
    let mut saida = String::new();
    if let Some(mut s) = filho.stdout.take() {
        let _ = s.by_ref().take(64).read_to_string(&mut saida);
    }
    saida.trim() == "yes"
}

fn wayland_presente() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

fn x11_presente() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

pub(crate) fn provedor_nativo() -> Result<Box<dyn ProvedorTela>, ErroBackendTela> {
    if wayland_presente() {
        return wayland::ProvedorWayland::conectar().map(|p| Box::new(p) as Box<dyn ProvedorTela>);
    }
    if x11_presente() {
        return x11::ProvedorX11::conectar().map(|p| Box::new(p) as Box<dyn ProvedorTela>);
    }
    Err(ErroBackendTela::indisponivel("nenhuma sessão gráfica (WAYLAND_DISPLAY/DISPLAY) encontrada"))
}

pub(crate) fn injetor_nativo() -> Result<Box<dyn InjetorEntradaTela>, ErroBackendTela> {
    if wayland_presente() {
        return wayland::InjetorWayland::conectar().map(|p| Box::new(p) as Box<dyn InjetorEntradaTela>);
    }
    if x11_presente() {
        return x11::InjetorX11::conectar().map(|p| Box::new(p) as Box<dyn InjetorEntradaTela>);
    }
    Err(ErroBackendTela::indisponivel("nenhuma sessão gráfica (WAYLAND_DISPLAY/DISPLAY) encontrada"))
}

/// Arquivo anônimo (criado `0600` e já apagado do disco) para `wl_shm` e keymaps.
fn arquivo_anonimo(tamanho: u64) -> Result<File, ErroBackendTela> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| Some(PathBuf::from("/dev/shm")).filter(|p| p.is_dir()))
        .unwrap_or_else(std::env::temp_dir);
    let caminho = base.join(format!("atelier-tela-{}", uuid::Uuid::new_v4().simple()));
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&caminho)
        .map_err(|e| ErroBackendTela::novo("falha_captura", format!("arquivo temporário: {e}")))?;
    let _ = std::fs::remove_file(&caminho);
    f.set_len(tamanho)
        .map_err(|e| ErroBackendTela::novo("falha_captura", format!("arquivo temporário: {e}")))?;
    Ok(f)
}

/// Converte linhas com `stride` em RGBA. `bgr`: bytes na memória são B,G,R,X (ARGB/XRGB little-endian).
fn para_rgba(bytes: &[u8], largura: u32, altura: u32, stride: u32, bgr: bool, inverter_y: bool) -> Result<QuadroRgba, ErroBackendTela> {
    let (l, a, s) = (largura as usize, altura as usize, stride as usize);
    if s < l * 4 || bytes.len() < s * a {
        return Err(ErroBackendTela::novo("falha_captura", "buffer de captura menor que o esperado"));
    }
    let mut pixels = Vec::with_capacity(l * a * 4);
    for y in 0..a {
        let linha = if inverter_y { a - 1 - y } else { y };
        for px in bytes[linha * s..linha * s + l * 4].chunks_exact(4) {
            if bgr {
                pixels.extend_from_slice(&[px[2], px[1], px[0], 255]);
            } else {
                pixels.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
    }
    Ok(QuadroRgba { largura, altura, pixels })
}

/// Keysym XKB (nome) de um caractere para o keymap Unicode temporário.
fn nome_keysym(c: char) -> String {
    match c {
        '\t' => "Tab".into(),
        ' ' => "space".into(),
        _ => format!("U{:04X}", c as u32),
    }
}

/// Keymap XKB com um keycode por caractere (`<I9>` = 9 ...), para digitar texto arbitrário.
fn keymap_unicode(caracteres: &[char]) -> String {
    let mut codes = String::new();
    let mut simbolos = String::new();
    for (i, c) in caracteres.iter().enumerate() {
        let kc = 9 + i;
        codes.push_str(&format!("<I{kc}> = {kc};\n"));
        simbolos.push_str(&format!("key <I{kc}> {{ [ {} ] }};\n", nome_keysym(*c)));
    }
    format!(
        "xkb_keymap {{\nxkb_keycodes \"atelier\" {{ minimum = 8; maximum = 255;\n{codes}}};\nxkb_types \"atelier\" {{ include \"complete\" }};\nxkb_compat \"atelier\" {{ include \"complete\" }};\nxkb_symbols \"atelier\" {{\n{simbolos}}};\n}};\n"
    )
}

/// Keymap base (evdev + layout de `XKB_DEFAULT_LAYOUT`, padrão `us`) para teclas físicas.
fn keymap_base() -> String {
    let limpo = |v: Option<std::ffi::OsString>, padrao: &str| {
        v.and_then(|s| s.into_string().ok())
            .map(|s| s.split(',').next().unwrap_or("").trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or_else(|| padrao.to_string())
    };
    let layout = limpo(std::env::var_os("XKB_DEFAULT_LAYOUT"), "us");
    let variante = limpo(std::env::var_os("XKB_DEFAULT_VARIANT"), "");
    let simb = if variante.is_empty() { format!("pc+{layout}+inet(evdev)") } else { format!("pc+{layout}({variante})+inet(evdev)") };
    format!(
        "xkb_keymap {{\nxkb_keycodes {{ include \"evdev+aliases(qwerty)\" }};\nxkb_types {{ include \"complete\" }};\nxkb_compat {{ include \"complete\" }};\nxkb_symbols {{ include \"{simb}\" }};\nxkb_geometry {{ include \"pc(pc105)\" }};\n}};\n"
    )
}

/// Agrupa o texto em lotes de no máximo `max_unicos` caracteres distintos (um keymap por lote).
fn lotes_unicode(texto: &str, max_unicos: usize) -> Vec<(Vec<char>, Vec<usize>)> {
    let mut lotes = Vec::new();
    let mut unicos: Vec<char> = Vec::new();
    let mut seq: Vec<usize> = Vec::new();
    for c in texto.chars() {
        let idx = match unicos.iter().position(|u| *u == c) {
            Some(i) => i,
            None => {
                if unicos.len() >= max_unicos {
                    lotes.push((std::mem::take(&mut unicos), std::mem::take(&mut seq)));
                }
                unicos.push(c);
                unicos.len() - 1
            }
        };
        seq.push(idx);
    }
    if !seq.is_empty() {
        lotes.push((unicos, seq));
    }
    lotes
}

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

fn botao_evdev(botao: u8) -> u32 {
    match botao {
        BOTAO_ESQUERDO => BTN_LEFT,
        BOTAO_DIREITO => BTN_RIGHT,
        _ => BTN_MIDDLE,
    }
}

mod wayland {
    use super::*;
    use std::time::Instant;
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_buffer, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool};
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
    use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
        zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
    };
    use wayland_protocols_wlr::screencopy::v1::client::{
        zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
        zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    };
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };

    fn erro_wl(e: impl std::fmt::Display) -> ErroBackendTela {
        ErroBackendTela::novo("falha_captura", format!("Wayland: {e}"))
    }

    #[derive(Default, Clone)]
    struct Saida {
        nome: Option<String>,
        x: i32,
        y: i32,
        largura: i32,
        altura: i32,
    }

    #[derive(Default)]
    struct EstadoFrame {
        /// `(formato, largura, altura, stride)` dos buffers `wl_shm` oferecidos.
        ofertas: Vec<(wl_shm::Format, u32, u32, u32)>,
        buffer_done: bool,
        inverter_y: bool,
        pronto: bool,
        falhou: bool,
    }

    #[derive(Default)]
    struct Estado {
        saidas: HashMap<u32, Saida>,
        frame: EstadoFrame,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Estado {
        fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<wl_output::WlOutput, u32> for Estado {
        fn event(st: &mut Self, _: &wl_output::WlOutput, ev: wl_output::Event, nome: &u32, _: &Connection, _: &QueueHandle<Self>) {
            let s = st.saidas.entry(*nome).or_default();
            match ev {
                wl_output::Event::Geometry { x, y, .. } => {
                    s.x = x;
                    s.y = y;
                }
                wl_output::Event::Mode { flags, width, height, .. } => {
                    let atual = matches!(flags, WEnum::Value(f) if f.contains(wl_output::Mode::Current));
                    if atual || s.largura == 0 {
                        s.largura = width;
                        s.altura = height;
                    }
                }
                wl_output::Event::Name { name } => s.nome = Some(name),
                _ => {}
            }
        }
    }

    impl Dispatch<ZwlrScreencopyFrameV1, ()> for Estado {
        fn event(st: &mut Self, _: &ZwlrScreencopyFrameV1, ev: zwlr_screencopy_frame_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            match ev {
                zwlr_screencopy_frame_v1::Event::Buffer { format: WEnum::Value(f), width, height, stride } => {
                    st.frame.ofertas.push((f, width, height, stride));
                }
                zwlr_screencopy_frame_v1::Event::Flags { flags: WEnum::Value(f) } => {
                    st.frame.inverter_y = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
                }
                zwlr_screencopy_frame_v1::Event::BufferDone => st.frame.buffer_done = true,
                zwlr_screencopy_frame_v1::Event::Ready { .. } => st.frame.pronto = true,
                zwlr_screencopy_frame_v1::Event::Failed => st.frame.falhou = true,
                _ => {}
            }
        }
    }

    delegate_noop!(Estado: ignore wl_shm::WlShm);
    delegate_noop!(Estado: ignore wl_shm_pool::WlShmPool);
    delegate_noop!(Estado: ignore wl_buffer::WlBuffer);
    delegate_noop!(Estado: ignore wl_seat::WlSeat);
    delegate_noop!(Estado: ignore ZwlrScreencopyManagerV1);
    delegate_noop!(Estado: ignore ZwlrVirtualPointerManagerV1);
    delegate_noop!(Estado: ignore ZwlrVirtualPointerV1);
    delegate_noop!(Estado: ignore ZwpVirtualKeyboardManagerV1);
    delegate_noop!(Estado: ignore ZwpVirtualKeyboardV1);

    struct Base {
        conn: Connection,
        fila: EventQueue<Estado>,
        qh: QueueHandle<Estado>,
        estado: Estado,
        saidas: Vec<(u32, wl_output::WlOutput)>,
        globais: wayland_client::globals::GlobalList,
    }

    impl Base {
        fn conectar() -> Result<Self, ErroBackendTela> {
            let conn = Connection::connect_to_env()
                .map_err(|e| ErroBackendTela::indisponivel(format!("sem conexão Wayland: {e}")))?;
            let (globais, mut fila) =
                registry_queue_init::<Estado>(&conn).map_err(|e| ErroBackendTela::indisponivel(format!("registro Wayland: {e}")))?;
            let qh = fila.handle();
            let mut saidas = Vec::new();
            for g in globais.contents().clone_list() {
                if g.interface == wl_output::WlOutput::interface().name {
                    let v = g.version.min(4);
                    let o: wl_output::WlOutput = globais.registry().bind(g.name, v, &qh, g.name);
                    saidas.push((g.name, o));
                }
            }
            let mut estado = Estado::default();
            fila.roundtrip(&mut estado).map_err(erro_wl)?;
            fila.roundtrip(&mut estado).map_err(erro_wl)?;
            Ok(Self { conn, fila, qh, estado, saidas, globais })
        }

        fn monitores(&self) -> Vec<(InfoMonitor, wl_output::WlOutput)> {
            let mut v: Vec<(InfoMonitor, wl_output::WlOutput)> = self
                .saidas
                .iter()
                .filter_map(|(nome, o)| {
                    let s = self.estado.saidas.get(nome)?;
                    let (w, h) = (u16::try_from(s.largura).ok()?, u16::try_from(s.altura).ok()?);
                    if w == 0 || h == 0 {
                        return None;
                    }
                    let id = s.nome.clone().unwrap_or_else(|| format!("saida-{nome}"));
                    Some((
                        InfoMonitor { id: id.clone(), nome: id, x: s.x, y: s.y, largura: w, altura: h, primario: false },
                        o.clone(),
                    ))
                })
                .collect();
            v.sort_by_key(|(m, _)| (m.x, m.y));
            if let Some((m, _)) = v.first_mut() {
                m.primario = true;
            }
            v
        }

        fn esperar<F: Fn(&Estado) -> bool>(&mut self, cond: F, prazo: Duration) -> Result<(), ErroBackendTela> {
            let fim = Instant::now() + prazo;
            while !cond(&self.estado) {
                if Instant::now() > fim {
                    return Err(ErroBackendTela::novo("falha_captura", "compositor não respondeu à captura"));
                }
                self.fila.roundtrip(&mut self.estado).map_err(erro_wl)?;
                if !cond(&self.estado) {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            Ok(())
        }
    }

    struct BufferShm {
        chave: (u32, u32, u32, u32),
        arquivo: File,
        pool: wl_shm_pool::WlShmPool,
        buffer: wl_buffer::WlBuffer,
    }

    impl Drop for BufferShm {
        fn drop(&mut self) {
            self.buffer.destroy();
            self.pool.destroy();
        }
    }

    pub(super) struct ProvedorWayland {
        base: Base,
        gerente: ZwlrScreencopyManagerV1,
        shm: wl_shm::WlShm,
        buffer: Option<BufferShm>,
    }

    impl ProvedorWayland {
        pub(super) fn conectar() -> Result<Self, ErroBackendTela> {
            let base = Base::conectar()?;
            let gerente: ZwlrScreencopyManagerV1 = base.globais.bind(&base.qh, 1..=3, ()).map_err(|_| {
                ErroBackendTela::indisponivel("compositor Wayland sem zwlr_screencopy_manager_v1 (GNOME/KDE ainda sem portal)")
            })?;
            let shm: wl_shm::WlShm = base
                .globais
                .bind(&base.qh, 1..=1, ())
                .map_err(|_| ErroBackendTela::indisponivel("compositor Wayland sem wl_shm"))?;
            if base.monitores().is_empty() {
                return Err(ErroBackendTela::indisponivel("nenhum monitor Wayland encontrado"));
            }
            Ok(Self { base, gerente, shm, buffer: None })
        }
    }

    fn suportado(f: wl_shm::Format) -> Option<bool> {
        match f {
            wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888 => Some(true),
            wl_shm::Format::Abgr8888 | wl_shm::Format::Xbgr8888 => Some(false),
            _ => None,
        }
    }

    impl ProvedorTela for ProvedorWayland {
        fn listar_monitores(&mut self) -> Result<Vec<InfoMonitor>, ErroBackendTela> {
            self.base.fila.roundtrip(&mut self.base.estado).map_err(erro_wl)?;
            Ok(self.base.monitores().into_iter().map(|(m, _)| m).collect())
        }

        fn capturar(&mut self, monitor_id: &str) -> Result<QuadroRgba, ErroBackendTela> {
            let saida = self
                .base
                .monitores()
                .into_iter()
                .find(|(m, _)| m.id == monitor_id)
                .map(|(_, o)| o)
                .ok_or_else(|| ErroBackendTela::novo("monitor_inexistente", format!("monitor '{monitor_id}' não existe")))?;
            self.base.estado.frame = EstadoFrame::default();
            let frame = self.gerente.capture_output(1, &saida, &self.base.qh, ());
            let v3 = self.gerente.version() >= 3;
            let r = (|| {
                self.base.esperar(
                    |e| e.frame.falhou || (if v3 { e.frame.buffer_done } else { !e.frame.ofertas.is_empty() }),
                    Duration::from_secs(3),
                )?;
                if self.base.estado.frame.falhou {
                    return Err(ErroBackendTela::novo("falha_captura", "compositor recusou a captura"));
                }
                let (fmt, w, h, stride) = self
                    .base
                    .estado
                    .frame
                    .ofertas
                    .iter()
                    .copied()
                    .find(|(f, ..)| suportado(*f).is_some())
                    .ok_or_else(|| ErroBackendTela::novo("falha_captura", "nenhum formato wl_shm suportado"))?;
                let bgr = suportado(fmt).unwrap_or(true);
                // tetos do protocolo ANTES de criar o arquivo/alocar (compositor não escolhe o tamanho do buffer)
                conferir_tamanho_captura(w, h)?;
                if u64::from(stride) < u64::from(w) * 4 || u64::from(stride) > u64::from(w) * 4 + 4096 {
                    return Err(ErroBackendTela::novo("falha_captura", "stride wl_shm incoerente"));
                }
                let tamanho = u64::from(stride) * u64::from(h);
                let tam_i32 = i32::try_from(tamanho).map_err(|_| ErroBackendTela::novo("falha_captura", "tela grande demais"))?;
                let chave = (fmt as u32, w, h, stride);
                if self.buffer.as_ref().is_none_or(|b| b.chave != chave) {
                    self.buffer = None;
                    let arquivo = arquivo_anonimo(tamanho)?;
                    let pool = self.shm.create_pool(arquivo.as_fd(), tam_i32, &self.base.qh, ());
                    let wi = i32::try_from(w).map_err(|_| erro_wl("largura"))?;
                    let hi = i32::try_from(h).map_err(|_| erro_wl("altura"))?;
                    let si = i32::try_from(stride).map_err(|_| erro_wl("stride"))?;
                    let buffer = pool.create_buffer(0, wi, hi, si, fmt, &self.base.qh, ());
                    self.buffer = Some(BufferShm { chave, arquivo, pool, buffer });
                }
                let b = self.buffer.as_ref().ok_or_else(|| erro_wl("buffer"))?;
                frame.copy(&b.buffer);
                self.base.esperar(|e| e.frame.pronto || e.frame.falhou, Duration::from_secs(3))?;
                if self.base.estado.frame.falhou {
                    return Err(ErroBackendTela::novo("falha_captura", "compositor falhou ao copiar a tela"));
                }
                let mut bytes = vec![0u8; tamanho as usize];
                let b = self.buffer.as_ref().ok_or_else(|| erro_wl("buffer"))?;
                b.arquivo
                    .read_exact_at(&mut bytes, 0)
                    .map_err(|e| ErroBackendTela::novo("falha_captura", format!("leitura do buffer: {e}")))?;
                para_rgba(&bytes, w, h, stride, bgr, self.base.estado.frame.inverter_y)
            })();
            frame.destroy();
            let _ = self.base.conn.flush();
            r
        }
    }

    pub(super) struct InjetorWayland {
        base: Base,
        ponteiros: ZwlrVirtualPointerManagerV1,
        seat: Option<wl_seat::WlSeat>,
        por_saida: HashMap<String, ZwlrVirtualPointerV1>,
        teclado: ZwpVirtualKeyboardV1,
        inicio: Instant,
    }

    const XKB_V1: u32 = 1;

    impl InjetorWayland {
        pub(super) fn conectar() -> Result<Self, ErroBackendTela> {
            let base = Base::conectar()?;
            let ponteiros: ZwlrVirtualPointerManagerV1 = base
                .globais
                .bind(&base.qh, 1..=2, ())
                .map_err(|_| ErroBackendTela::indisponivel("compositor Wayland sem zwlr_virtual_pointer_manager_v1"))?;
            let teclados: ZwpVirtualKeyboardManagerV1 = base
                .globais
                .bind(&base.qh, 1..=1, ())
                .map_err(|_| ErroBackendTela::indisponivel("compositor Wayland sem zwp_virtual_keyboard_manager_v1"))?;
            let seat: wl_seat::WlSeat = base
                .globais
                .bind(&base.qh, 1..=1, ())
                .map_err(|_| ErroBackendTela::indisponivel("compositor Wayland sem wl_seat"))?;
            let teclado = teclados.create_virtual_keyboard(&seat, &base.qh, ());
            let mut s = Self { base, ponteiros, seat: Some(seat), por_saida: HashMap::new(), teclado, inicio: Instant::now() };
            s.enviar_keymap(&keymap_base())?;
            Ok(s)
        }

        fn agora(&self) -> u32 {
            self.inicio.elapsed().as_millis() as u32
        }

        fn enviar_keymap(&mut self, texto: &str) -> Result<(), ErroBackendTela> {
            let mut bytes = texto.as_bytes().to_vec();
            bytes.push(0);
            let mut f = arquivo_anonimo(bytes.len() as u64)?;
            f.write_all(&bytes).map_err(|e| erro_wl(format!("keymap: {e}")))?;
            self.teclado.keymap(XKB_V1, f.as_fd(), bytes.len() as u32);
            self.base.fila.roundtrip(&mut self.base.estado).map_err(erro_wl)?;
            Ok(())
        }

        fn ponteiro(&mut self, monitor: &InfoMonitor) -> Result<ZwlrVirtualPointerV1, ErroBackendTela> {
            if let Some(p) = self.por_saida.get(&monitor.id) {
                return Ok(p.clone());
            }
            let saida = self.base.monitores().into_iter().find(|(m, _)| m.id == monitor.id).map(|(_, o)| o);
            let p = if self.ponteiros.version() >= 2 {
                self.ponteiros.create_virtual_pointer_with_output(self.seat.as_ref(), saida.as_ref(), &self.base.qh, ())
            } else {
                self.ponteiros.create_virtual_pointer(self.seat.as_ref(), &self.base.qh, ())
            };
            self.por_saida.insert(monitor.id.clone(), p.clone());
            Ok(p)
        }

        /// `motion_absolute` no espaço do output (v2) ou do layout inteiro (v1).
        fn mover(&mut self, monitor: &InfoMonitor, x_norm: f32, y_norm: f32) -> Result<ZwlrVirtualPointerV1, ErroBackendTela> {
            let p = self.ponteiro(monitor)?;
            let t = self.agora();
            if self.ponteiros.version() >= 2 {
                let (px, py) = normal_para_pixel(x_norm, y_norm, u32::from(monitor.largura), u32::from(monitor.altura));
                p.motion_absolute(t, px, py, u32::from(monitor.largura), u32::from(monitor.altura));
            } else {
                let ms = self.base.monitores();
                let x0 = ms.iter().map(|(m, _)| m.x).min().unwrap_or(0);
                let y0 = ms.iter().map(|(m, _)| m.y).min().unwrap_or(0);
                let x1 = ms.iter().map(|(m, _)| m.x + i32::from(m.largura)).max().unwrap_or(1);
                let y1 = ms.iter().map(|(m, _)| m.y + i32::from(m.altura)).max().unwrap_or(1);
                let (px, py) = normal_para_pixel(x_norm, y_norm, u32::from(monitor.largura), u32::from(monitor.altura));
                let gx = (monitor.x - x0).max(0) as u32 + px;
                let gy = (monitor.y - y0).max(0) as u32 + py;
                p.motion_absolute(t, gx, gy, (x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32);
            }
            Ok(p)
        }

        fn digitar(&mut self, texto: &str, cancelado: &AtomicBool) -> Result<(), ErroBackendTela> {
            validar_texto_colar(texto)?;
            let r = (|| {
                for (unicos, seq) in lotes_unicode(texto, 200) {
                    conferir_corte(cancelado)?;
                    self.enviar_keymap(&keymap_unicode(&unicos))?;
                    for idx in seq {
                        // corte cooperativo: antes de CADA caractere
                        conferir_corte(cancelado)?;
                        let kc = 1 + idx as u32; // xkb 9 + idx, evdev = xkb - 8
                        let t = self.agora();
                        self.teclado.key(t, kc, 1);
                        self.teclado.key(t, kc, 0);
                        self.base.conn.flush().map_err(erro_wl)?;
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    self.base.fila.roundtrip(&mut self.base.estado).map_err(erro_wl)?;
                }
                Ok(())
            })();
            // o keymap de teclas físicas volta mesmo depois do corte
            let base = self.enviar_keymap(&keymap_base());
            r.and(base)
        }
    }

    impl InjetorEntradaTela for InjetorWayland {
        fn injetar(&mut self, monitor: &InfoMonitor, ev: &EventoEntradaTela, cancelado: &AtomicBool) -> Result<(), ErroBackendTela> {
            conferir_corte(cancelado)?;
            match ev {
                EventoEntradaTela::MouseMove { x_norm, y_norm } => {
                    let p = self.mover(monitor, *x_norm, *y_norm)?;
                    p.frame();
                }
                EventoEntradaTela::MouseBotao { botao, pressionado, x_norm, y_norm } => {
                    let p = self.mover(monitor, *x_norm, *y_norm)?;
                    let estado = if *pressionado { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
                    p.button(self.agora(), botao_evdev(*botao), estado);
                    p.frame();
                }
                EventoEntradaTela::Roda { dx, dy } => {
                    let p = self.ponteiro(monitor)?;
                    let t = self.agora();
                    p.axis_source(wl_pointer::AxisSource::Wheel);
                    if *dy != 0 {
                        let passos = i32::from(*dy).signum() * (i32::from(dy.unsigned_abs()) / 120).max(1);
                        p.axis_discrete(t, wl_pointer::Axis::VerticalScroll, f64::from(passos) * 15.0, passos);
                    }
                    if *dx != 0 {
                        let passos = i32::from(*dx).signum() * (i32::from(dx.unsigned_abs()) / 120).max(1);
                        p.axis_discrete(t, wl_pointer::Axis::HorizontalScroll, f64::from(passos) * 15.0, passos);
                    }
                    p.frame();
                }
                EventoEntradaTela::Tecla { codigo, pressionado, mods } => {
                    let Some(kc) = codigo_para_evdev(codigo) else {
                        return Err(ErroBackendTela::novo("tecla_desconhecida", format!("tecla '{codigo}' sem mapeamento")));
                    };
                    // máscaras do keymap pc/evdev: Shift=1, Control=4, Mod1(Alt)=8, Mod4(Super)=64
                    let mut m = 0u32;
                    if mods & super::super::tela::MOD_SHIFT != 0 {
                        m |= 1;
                    }
                    if mods & super::super::tela::MOD_CTRL != 0 {
                        m |= 4;
                    }
                    if mods & super::super::tela::MOD_ALT != 0 {
                        m |= 8;
                    }
                    if mods & super::super::tela::MOD_META != 0 {
                        m |= 64;
                    }
                    self.teclado.modifiers(m, 0, 0, 0);
                    self.teclado.key(self.agora(), kc, u32::from(*pressionado));
                }
                EventoEntradaTela::ColarTexto { texto } => self.digitar(texto, cancelado)?,
            }
            self.base.conn.flush().map_err(erro_wl)?;
            Ok(())
        }
    }

    impl Drop for InjetorWayland {
        fn drop(&mut self) {
            for (_, p) in self.por_saida.drain() {
                p.destroy();
            }
            self.teclado.destroy();
            let _ = self.base.conn.flush();
        }
    }
}

mod x11 {
    use super::*;
    use x11rb::connection::Connection as _;
    use x11rb::connection::RequestConnection as _;
    use x11rb::wrapper::ConnectionExt as _;
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::{self, ConnectionExt as _, ImageFormat};
    use x11rb::protocol::xtest::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    fn erro_x(e: impl std::fmt::Display) -> ErroBackendTela {
        ErroBackendTela::novo("falha_captura", format!("X11: {e}"))
    }

    struct Base {
        conn: RustConnection,
        root: xproto::Window,
        largura: u16,
        altura: u16,
    }

    impl Base {
        fn conectar() -> Result<Self, ErroBackendTela> {
            let (conn, tela) =
                x11rb::connect(None).map_err(|e| ErroBackendTela::indisponivel(format!("sem conexão X11: {e}")))?;
            let s = conn
                .setup()
                .roots
                .get(tela)
                .ok_or_else(|| ErroBackendTela::indisponivel("tela X11 inexistente"))?;
            let (root, largura, altura) = (s.root, s.width_in_pixels, s.height_in_pixels);
            Ok(Self { conn, root, largura, altura })
        }

        fn monitores(&self) -> Vec<InfoMonitor> {
            let lista = self
                .conn
                .randr_get_monitors(self.root, true)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.monitors)
                .unwrap_or_default();
            let mut v: Vec<InfoMonitor> = lista
                .iter()
                .filter(|m| m.width > 0 && m.height > 0)
                .map(|m| {
                    let nome = self
                        .conn
                        .get_atom_name(m.name)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .and_then(|r| String::from_utf8(r.name).ok())
                        .unwrap_or_else(|| format!("monitor-{}", m.name));
                    InfoMonitor {
                        id: nome.clone(),
                        nome,
                        x: i32::from(m.x),
                        y: i32::from(m.y),
                        largura: m.width,
                        altura: m.height,
                        primario: m.primary,
                    }
                })
                .collect();
            if v.is_empty() {
                v.push(InfoMonitor {
                    id: "tela".into(),
                    nome: "Tela".into(),
                    x: 0,
                    y: 0,
                    largura: self.largura,
                    altura: self.altura,
                    primario: true,
                });
            }
            if !v.iter().any(|m| m.primario)
                && let Some(m) = v.first_mut()
            {
                m.primario = true;
            }
            v
        }
    }

    pub(super) struct ProvedorX11 {
        base: Base,
    }

    impl ProvedorX11 {
        pub(super) fn conectar() -> Result<Self, ErroBackendTela> {
            Ok(Self { base: Base::conectar()? })
        }
    }

    impl ProvedorTela for ProvedorX11 {
        fn listar_monitores(&mut self) -> Result<Vec<InfoMonitor>, ErroBackendTela> {
            Ok(self.base.monitores())
        }

        fn capturar(&mut self, monitor_id: &str) -> Result<QuadroRgba, ErroBackendTela> {
            let m = self
                .base
                .monitores()
                .into_iter()
                .find(|m| m.id == monitor_id)
                .ok_or_else(|| ErroBackendTela::novo("monitor_inexistente", format!("monitor '{monitor_id}' não existe")))?;
            conferir_tamanho_captura(u32::from(m.largura), u32::from(m.altura))?;
            let x = i16::try_from(m.x).map_err(erro_x)?;
            let y = i16::try_from(m.y).map_err(erro_x)?;
            let r = self
                .base
                .conn
                .get_image(ImageFormat::Z_PIXMAP, self.base.root, x, y, m.largura, m.altura, u32::MAX)
                .map_err(erro_x)?
                .reply()
                .map_err(erro_x)?;
            if r.depth != 24 && r.depth != 32 {
                return Err(ErroBackendTela::novo("falha_captura", format!("profundidade X11 não suportada: {}", r.depth)));
            }
            let (w, h) = (u32::from(m.largura), u32::from(m.altura));
            para_rgba(&r.data, w, h, w * 4, true, false)
        }
    }

    pub(super) struct InjetorX11 {
        base: Base,
        keycode_livre: Option<u8>,
    }

    impl InjetorX11 {
        pub(super) fn conectar() -> Result<Self, ErroBackendTela> {
            let base = Base::conectar()?;
            base.conn
                .extension_information(x11rb::protocol::xtest::X11_EXTENSION_NAME)
                .map_err(erro_x)?
                .ok_or_else(|| ErroBackendTela::indisponivel("servidor X11 sem a extensão XTEST"))?;
            Ok(Self { base, keycode_livre: None })
        }

        fn falso(&self, tipo: u8, detalhe: u8, x: i16, y: i16) -> Result<(), ErroBackendTela> {
            self.base
                .conn
                .xtest_fake_input(tipo, detalhe, x11rb::CURRENT_TIME, self.base.root, x, y, 0)
                .map_err(erro_x)?;
            Ok(())
        }

        fn mover(&self, m: &InfoMonitor, xn: f32, yn: f32) -> Result<(), ErroBackendTela> {
            let (px, py) = normal_para_pixel(xn, yn, u32::from(m.largura), u32::from(m.altura));
            let gx = i16::try_from(m.x + px as i32).map_err(erro_x)?;
            let gy = i16::try_from(m.y + py as i32).map_err(erro_x)?;
            self.falso(xproto::MOTION_NOTIFY_EVENT, 0, gx, gy)
        }

        /// Keycode sem nenhum keysym (para mapear caracteres de `ColarTexto`, como o xdotool).
        fn keycode_livre(&mut self) -> Result<(u8, u8), ErroBackendTela> {
            let setup = self.base.conn.setup();
            let (min, max) = (setup.min_keycode, setup.max_keycode);
            let r = self
                .base
                .conn
                .get_keyboard_mapping(min, max - min + 1)
                .map_err(erro_x)?
                .reply()
                .map_err(erro_x)?;
            let por = r.keysyms_per_keycode.max(1);
            if let Some(k) = self.keycode_livre {
                return Ok((k, por));
            }
            for (i, grupo) in r.keysyms.chunks(por as usize).enumerate().rev() {
                if grupo.iter().all(|k| *k == 0) {
                    let kc = min.saturating_add(i as u8);
                    self.keycode_livre = Some(kc);
                    return Ok((kc, por));
                }
            }
            Err(ErroBackendTela::novo("falha_entrada", "nenhum keycode livre para digitar texto"))
        }

        fn digitar(&mut self, texto: &str, cancelado: &AtomicBool) -> Result<(), ErroBackendTela> {
            validar_texto_colar(texto)?;
            let (kc, por) = self.keycode_livre()?;
            let r = (|| {
                for c in texto.chars() {
                    // corte cooperativo: antes de CADA caractere (e de novo depois da espera do remapeamento)
                    conferir_corte(cancelado)?;
                    let ks: u32 = match c {
                        '\t' => 0xff09,
                        c if (0x20..=0x7e).contains(&(c as u32)) || (0xa0..=0xff).contains(&(c as u32)) => c as u32,
                        c => 0x0100_0000 | c as u32,
                    };
                    let syms = vec![ks; por as usize];
                    self.base.conn.change_keyboard_mapping(1, kc, por, &syms).map_err(erro_x)?;
                    self.base.conn.sync().map_err(erro_x)?;
                    std::thread::sleep(Duration::from_millis(4));
                    conferir_corte(cancelado)?;
                    self.falso(xproto::KEY_PRESS_EVENT, kc, 0, 0)?;
                    self.falso(xproto::KEY_RELEASE_EVENT, kc, 0, 0)?;
                    self.base.conn.sync().map_err(erro_x)?;
                }
                Ok(())
            })();
            let vazio = vec![0u32; por as usize];
            let limpo = self.base.conn.change_keyboard_mapping(1, kc, por, &vazio).map(|_| ()).map_err(erro_x);
            r.and(limpo)
        }
    }

    impl InjetorEntradaTela for InjetorX11 {
        fn injetar(&mut self, m: &InfoMonitor, ev: &EventoEntradaTela, cancelado: &AtomicBool) -> Result<(), ErroBackendTela> {
            conferir_corte(cancelado)?;
            match ev {
                EventoEntradaTela::MouseMove { x_norm, y_norm } => self.mover(m, *x_norm, *y_norm)?,
                EventoEntradaTela::MouseBotao { botao, pressionado, x_norm, y_norm } => {
                    self.mover(m, *x_norm, *y_norm)?;
                    let b = match *botao {
                        BOTAO_ESQUERDO => 1,
                        BOTAO_DIREITO => 3,
                        _ => 2,
                    };
                    let tipo = if *pressionado { xproto::BUTTON_PRESS_EVENT } else { xproto::BUTTON_RELEASE_EVENT };
                    self.falso(tipo, b, 0, 0)?;
                }
                EventoEntradaTela::Roda { dx, dy } => {
                    let cliques = |valor: i16, neg: u8, pos: u8| -> Result<(), ErroBackendTela> {
                        let n = (i32::from(valor.unsigned_abs()) / 120).max(1);
                        let b = if valor < 0 { neg } else { pos };
                        for _ in 0..n {
                            self.falso(xproto::BUTTON_PRESS_EVENT, b, 0, 0)?;
                            self.falso(xproto::BUTTON_RELEASE_EVENT, b, 0, 0)?;
                        }
                        Ok(())
                    };
                    // roda para cima = botão 4; para baixo = 5; esquerda = 6; direita = 7
                    if *dy != 0 {
                        cliques(*dy, 4, 5)?;
                    }
                    if *dx != 0 {
                        cliques(*dx, 6, 7)?;
                    }
                }
                EventoEntradaTela::Tecla { codigo, pressionado, .. } => {
                    let Some(kc) = codigo_para_evdev(codigo) else {
                        return Err(ErroBackendTela::novo("tecla_desconhecida", format!("tecla '{codigo}' sem mapeamento")));
                    };
                    let tipo = if *pressionado { xproto::KEY_PRESS_EVENT } else { xproto::KEY_RELEASE_EVENT };
                    self.falso(tipo, (kc + 8).min(255) as u8, 0, 0)?;
                }
                EventoEntradaTela::ColarTexto { texto } => self.digitar(texto, cancelado)?,
            }
            self.base.conn.flush().map_err(erro_x)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn conversao_bgr_e_inversao() {
        // 2x2, stride 12 (4 bytes de folga por linha)
        let bytes = [
            1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, //
            7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9,
        ];
        let q = para_rgba(&bytes, 2, 2, 12, true, false).unwrap();
        assert_eq!(&q.pixels[0..4], &[3, 2, 1, 255]);
        assert_eq!(&q.pixels[12..16], &[12, 11, 10, 255]);
        let inv = para_rgba(&bytes, 2, 2, 12, false, true).unwrap();
        assert_eq!(&inv.pixels[0..4], &[7, 8, 9, 255]);
        assert!(para_rgba(&bytes[..10], 2, 2, 12, true, false).is_err());
    }

    #[test]
    fn keymap_unicode_e_lotes() {
        let k = keymap_unicode(&['ç', '\t', 'a']);
        assert!(k.contains("<I9> = 9;"));
        assert!(k.contains("key <I9> { [ U00E7 ] };"));
        assert!(k.contains("key <I10> { [ Tab ] };"));
        assert!(!k.contains("Return"), "Enter nunca entra no keymap do colar");
        let l = lotes_unicode("abca\t", 2);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0], (vec!['a', 'b'], vec![0, 1]));
        assert_eq!(l[1], (vec!['c', 'a'], vec![0, 1]));
        assert_eq!(l[2], (vec!['\t'], vec![0]));
        assert!(keymap_base().contains("evdev"));
    }

    #[test]
    fn captura_acima_do_teto_e_recusada_antes_de_alocar() {
        assert!(conferir_tamanho_captura(1920, 1080).is_ok());
        assert_eq!(conferir_tamanho_captura(16_000, 16_000).unwrap_err().codigo, "quadro_invalido");
        assert!(conferir_tamanho_captura(8192, 8192).is_err());
    }

    #[test]
    fn consulta_de_bloqueio_nao_entra_em_panico() {
        // com ou sem logind nesta máquina: devolve um bool dentro do prazo
        let t0 = Instant::now();
        let _ = sessao_bloqueada();
        assert!(t0.elapsed() < PRAZO_LOGINCTL + Duration::from_millis(500));
    }

    #[test]
    fn arquivo_anonimo_nao_fica_no_disco() {
        let f = arquivo_anonimo(64).unwrap();
        assert_eq!(f.metadata().unwrap().len(), 64);
    }
}
