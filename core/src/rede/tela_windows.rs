//! Backend Windows do Portal de Tela (#150, Fatia 1A), 100% user-space (sem administrador).
//!
//! - Monitores: `EnumDisplayMonitors` + `GetMonitorInfoW` (`MONITORINFOEXW`, coordenadas do desktop virtual).
//! - Captura: GDI `BitBlt` (`SRCCOPY | CAPTUREBLT`) do DC da tela para um bitmap compatível e `GetDIBits` 32 bpp
//!   top-down (BGRA → RGBA).
//! - Entrada: `SendInput` — mouse absoluto normalizado `0..65535` no desktop virtual (`MOUSEEVENTF_VIRTUALDESK`),
//!   botões, roda (`WHEEL`/`HWHEEL`), teclas por virtual-key e `ColarTexto` com `KEYEVENTF_UNICODE` (UTF-16).
//!
//! As coordenadas valem para o processo com DPI awareness por monitor (o app Tauri/WebView2 já é); a tela segura
//! (UAC/Ctrl+Alt+Del) não é capturada nem controlada a partir do user-space, por desenho.
//!
//! `ColarTexto` recusa caracteres de controle e confere o corte antes de cada caractere (um `SendInput` por
//! caractere). [`sessao_bloqueada`]: `OpenInputDesktop` falha quando o desktop de entrada não é o do usuário
//! (tela trancada, UAC, Ctrl+Alt+Del).

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
    MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MONITORINFOF_PRIMARY, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_SWITCHDESKTOP, OpenInputDesktop};
use windows::core::BOOL;

use std::sync::atomic::AtomicBool;

use super::tela::{BOTAO_DIREITO, BOTAO_ESQUERDO, EventoEntradaTela, InfoMonitor, validar_dimensoes_tela};
use super::tela_captura::{ErroBackendTela, ProvedorTela, QuadroRgba};
use super::tela_entrada::{InjetorEntradaTela, conferir_corte, normal_para_pixel, validar_texto_colar};

/// `true` se o desktop de entrada não é o do usuário (estação trancada, UAC, Ctrl+Alt+Del): nada é capturado nem
/// injetado e as sessões caem. Falha ao abrir = trancada (fail-closed).
pub(crate) fn sessao_bloqueada() -> bool {
    // SAFETY: `OpenInputDesktop` só devolve um handle, fechado logo em seguida por `CloseDesktop`.
    match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCHDESKTOP) } {
        Ok(h) => {
            // SAFETY: `h` veio de `OpenInputDesktop` e ainda não foi fechado.
            let _ = unsafe { CloseDesktop(h) };
            false
        }
        Err(_) => true,
    }
}

pub(crate) fn provedor_nativo() -> Result<Box<dyn ProvedorTela>, ErroBackendTela> {
    let p = ProvedorGdi;
    if listar().is_empty() {
        return Err(ErroBackendTela::indisponivel("nenhum monitor encontrado (sessão sem desktop interativo?)"));
    }
    Ok(Box::new(p))
}

pub(crate) fn injetor_nativo() -> Result<Box<dyn InjetorEntradaTela>, ErroBackendTela> {
    Ok(Box::new(InjetorSendInput))
}

unsafe extern "system" fn coletar(monitor: HMONITOR, _dc: HDC, _r: *mut RECT, dados: LPARAM) -> BOOL {
    // SAFETY: `dados` é o `&mut Vec<InfoMonitor>` passado por `listar`, vivo durante toda a enumeração.
    let lista = unsafe { &mut *(dados.0 as *mut Vec<InfoMonitor>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` é um MONITORINFOEXW válido com `cbSize` preenchido.
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) };
    if ok.as_bool() {
        let r = info.monitorInfo.rcMonitor;
        let fim = info.szDevice.iter().position(|c| *c == 0).unwrap_or(info.szDevice.len());
        let nome = String::from_utf16_lossy(&info.szDevice[..fim]);
        let (w, h) = (u16::try_from(r.right - r.left).unwrap_or(0), u16::try_from(r.bottom - r.top).unwrap_or(0));
        if w > 0 && h > 0 {
            let id = if nome.is_empty() { format!("monitor-{}", lista.len() + 1) } else { nome };
            lista.push(InfoMonitor {
                id: id.clone(),
                nome: id,
                x: r.left,
                y: r.top,
                largura: w,
                altura: h,
                primario: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
    }
    BOOL(1)
}

fn listar() -> Vec<InfoMonitor> {
    let mut lista: Vec<InfoMonitor> = Vec::new();
    // SAFETY: o callback só usa `lista` durante a chamada síncrona.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(coletar), LPARAM(&mut lista as *mut Vec<InfoMonitor> as isize));
    }
    lista
}

struct ProvedorGdi;

/// Libera DC/bitmap mesmo em erro.
struct RecursosGdi {
    tela: HDC,
    memoria: HDC,
    bitmap: HGDIOBJ,
    anterior: HGDIOBJ,
}

impl Drop for RecursosGdi {
    fn drop(&mut self) {
        // SAFETY: handles criados em `capturar` e ainda não liberados.
        unsafe {
            if !self.anterior.is_invalid() {
                SelectObject(self.memoria, self.anterior);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap);
            }
            if !self.memoria.is_invalid() {
                let _ = DeleteDC(self.memoria);
            }
            if !self.tela.is_invalid() {
                ReleaseDC(None, self.tela);
            }
        }
    }
}

impl ProvedorTela for ProvedorGdi {
    fn listar_monitores(&mut self) -> Result<Vec<InfoMonitor>, ErroBackendTela> {
        let l = listar();
        if l.is_empty() {
            return Err(ErroBackendTela::indisponivel("nenhum monitor encontrado"));
        }
        Ok(l)
    }

    fn capturar(&mut self, monitor_id: &str) -> Result<QuadroRgba, ErroBackendTela> {
        let m = listar()
            .into_iter()
            .find(|m| m.id == monitor_id)
            .ok_or_else(|| ErroBackendTela::novo("monitor_inexistente", format!("monitor '{monitor_id}' não existe")))?;
        // tetos do protocolo ANTES de criar bitmap/alocar o buffer BGRA
        validar_dimensoes_tela(u32::from(m.largura), u32::from(m.altura)).map_err(|_| {
            ErroBackendTela::novo("quadro_invalido", format!("tela {}x{} maior que o teto suportado", m.largura, m.altura))
        })?;
        let (w, h) = (i32::from(m.largura), i32::from(m.altura));
        let falha = |o: &str| ErroBackendTela::novo("falha_captura", format!("GDI: {o}"));
        // SAFETY: chamadas GDI com handles verificados; `RecursosGdi` libera tudo no fim.
        unsafe {
            let tela = GetDC(None);
            let mut rec = RecursosGdi { tela, memoria: HDC::default(), bitmap: HGDIOBJ::default(), anterior: HGDIOBJ::default() };
            if tela.is_invalid() {
                return Err(falha("GetDC"));
            }
            rec.memoria = CreateCompatibleDC(Some(tela));
            if rec.memoria.is_invalid() {
                return Err(falha("CreateCompatibleDC"));
            }
            let bmp = CreateCompatibleBitmap(tela, w, h);
            rec.bitmap = HGDIOBJ::from(bmp);
            if rec.bitmap.is_invalid() {
                return Err(falha("CreateCompatibleBitmap"));
            }
            rec.anterior = SelectObject(rec.memoria, rec.bitmap);
            BitBlt(rec.memoria, 0, 0, w, h, Some(tela), m.x, m.y, SRCCOPY | CAPTUREBLT).map_err(|e| falha(&format!("BitBlt: {e}")))?;
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
            // o bitmap não pode estar selecionado num DC durante GetDIBits
            SelectObject(rec.memoria, rec.anterior);
            rec.anterior = HGDIOBJ::default();
            let linhas = GetDIBits(
                rec.memoria,
                bmp,
                0,
                h as u32,
                Some(bgra.as_mut_ptr() as *mut core::ffi::c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if linhas != h {
                return Err(falha("GetDIBits"));
            }
            drop(rec);
            for px in bgra.chunks_exact_mut(4) {
                px.swap(0, 2);
                px[3] = 255;
            }
            Ok(QuadroRgba { largura: w as u32, altura: h as u32, pixels: bgra })
        }
    }
}

struct InjetorSendInput;

fn mouse(dx: i32, dy: i32, dados: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: dados as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn teclado(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn enviar(entradas: &[INPUT]) -> Result<(), ErroBackendTela> {
    if entradas.is_empty() {
        return Ok(());
    }
    // SAFETY: `entradas` é um slice de INPUT válido.
    let n = unsafe { SendInput(entradas, std::mem::size_of::<INPUT>() as i32) };
    if n as usize != entradas.len() {
        return Err(ErroBackendTela::novo(
            "falha_entrada",
            "SendInput recusado (UIPI: a janela em foco roda como administrador?)",
        ));
    }
    Ok(())
}

/// Ponto do monitor em `0..=65535` do desktop virtual.
fn absoluto(m: &InfoMonitor, xn: f32, yn: f32) -> (i32, i32) {
    let (px, py) = normal_para_pixel(xn, yn, u32::from(m.largura), u32::from(m.altura));
    // SAFETY: GetSystemMetrics só lê métricas.
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
        )
    };
    let gx = i64::from(m.x + px as i32 - vx);
    let gy = i64::from(m.y + py as i32 - vy);
    ((gx * 65535 / i64::from(vw - 1)) as i32, (gy * 65535 / i64::from(vh - 1)) as i32)
}

/// `KeyboardEvent.code` → (virtual-key, estendida).
fn codigo_para_vk(codigo: &str) -> Option<(u16, bool)> {
    if let Some(l) = codigo.strip_prefix("Key")
        && l.len() == 1
        && let Some(c) = l.chars().next().filter(|c| c.is_ascii_uppercase())
    {
        return Some((c as u16, false));
    }
    if let Some(d) = codigo.strip_prefix("Digit")
        && d.len() == 1
        && let Some(c) = d.chars().next().filter(|c| c.is_ascii_digit())
    {
        return Some((c as u16, false));
    }
    if let Some(d) = codigo.strip_prefix("Numpad")
        && d.len() == 1
        && let Some(n) = d.chars().next().and_then(|c| c.to_digit(10))
    {
        return Some((0x60 + n as u16, false));
    }
    if let Some(f) = codigo.strip_prefix('F')
        && let Ok(n) = f.parse::<u16>()
        && (1..=24).contains(&n)
    {
        return Some((0x6F + n, false));
    }
    Some(match codigo {
        "Backspace" => (0x08, false),
        "Tab" => (0x09, false),
        "Enter" => (0x0D, false),
        "NumpadEnter" => (0x0D, true),
        "ShiftLeft" => (0xA0, false),
        "ShiftRight" => (0xA1, false),
        "ControlLeft" => (0xA2, false),
        "ControlRight" => (0xA3, true),
        "AltLeft" => (0xA4, false),
        "AltRight" => (0xA5, true),
        "Pause" => (0x13, false),
        "CapsLock" => (0x14, false),
        "Escape" => (0x1B, false),
        "Space" => (0x20, false),
        "PageUp" => (0x21, true),
        "PageDown" => (0x22, true),
        "End" => (0x23, true),
        "Home" => (0x24, true),
        "ArrowLeft" => (0x25, true),
        "ArrowUp" => (0x26, true),
        "ArrowRight" => (0x27, true),
        "ArrowDown" => (0x28, true),
        "PrintScreen" => (0x2C, true),
        "Insert" => (0x2D, true),
        "Delete" => (0x2E, true),
        "MetaLeft" => (0x5B, true),
        "MetaRight" => (0x5C, true),
        "ContextMenu" => (0x5D, true),
        "NumpadMultiply" => (0x6A, false),
        "NumpadAdd" => (0x6B, false),
        "NumpadSubtract" => (0x6D, false),
        "NumpadDecimal" => (0x6E, false),
        "NumpadDivide" => (0x6F, true),
        "NumLock" => (0x90, true),
        "ScrollLock" => (0x91, false),
        "Semicolon" => (0xBA, false),
        "Equal" => (0xBB, false),
        "Comma" => (0xBC, false),
        "Minus" => (0xBD, false),
        "Period" => (0xBE, false),
        "Slash" => (0xBF, false),
        "Backquote" => (0xC0, false),
        "IntlRo" => (0xC1, false),
        "BracketLeft" => (0xDB, false),
        "Backslash" => (0xDC, false),
        "BracketRight" => (0xDD, false),
        "Quote" => (0xDE, false),
        "IntlBackslash" => (0xE2, false),
        _ => return None,
    })
}

impl InjetorEntradaTela for InjetorSendInput {
    fn injetar(&mut self, m: &InfoMonitor, ev: &EventoEntradaTela, cancelado: &AtomicBool) -> Result<(), ErroBackendTela> {
        conferir_corte(cancelado)?;
        let mover = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        match ev {
            EventoEntradaTela::MouseMove { x_norm, y_norm } => {
                let (x, y) = absoluto(m, *x_norm, *y_norm);
                enviar(&[mouse(x, y, 0, mover)])
            }
            EventoEntradaTela::MouseBotao { botao, pressionado, x_norm, y_norm } => {
                let (x, y) = absoluto(m, *x_norm, *y_norm);
                let f = match (*botao, *pressionado) {
                    (BOTAO_ESQUERDO, true) => MOUSEEVENTF_LEFTDOWN,
                    (BOTAO_ESQUERDO, false) => MOUSEEVENTF_LEFTUP,
                    (BOTAO_DIREITO, true) => MOUSEEVENTF_RIGHTDOWN,
                    (BOTAO_DIREITO, false) => MOUSEEVENTF_RIGHTUP,
                    (_, true) => MOUSEEVENTF_MIDDLEDOWN,
                    (_, false) => MOUSEEVENTF_MIDDLEUP,
                };
                enviar(&[mouse(x, y, 0, mover), mouse(x, y, 0, f | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)])
            }
            EventoEntradaTela::Roda { dx, dy } => {
                let mut v = Vec::new();
                if *dy != 0 {
                    // navegador: dy > 0 = rolar para baixo; Windows: WHEEL_DELTA positivo = para cima
                    v.push(mouse(0, 0, -i32::from(*dy), MOUSEEVENTF_WHEEL));
                }
                if *dx != 0 {
                    v.push(mouse(0, 0, i32::from(*dx), MOUSEEVENTF_HWHEEL));
                }
                enviar(&v)
            }
            EventoEntradaTela::Tecla { codigo, pressionado, .. } => {
                let Some((vk, estendida)) = codigo_para_vk(codigo) else {
                    return Err(ErroBackendTela::novo("tecla_desconhecida", format!("tecla '{codigo}' sem mapeamento")));
                };
                let mut f = KEYBD_EVENT_FLAGS(0);
                if estendida {
                    f = f | KEYEVENTF_EXTENDEDKEY;
                }
                if !*pressionado {
                    f = f | KEYEVENTF_KEYUP;
                }
                enviar(&[teclado(vk, 0, f)])
            }
            EventoEntradaTela::ColarTexto { texto } => {
                // nunca Enter/controles: o texto inteiro é recusado antes de digitar qualquer coisa
                validar_texto_colar(texto)?;
                let mut v: Vec<INPUT> = Vec::with_capacity(4);
                for c in texto.chars() {
                    // corte cooperativo: antes de CADA caractere (um SendInput por caractere)
                    conferir_corte(cancelado)?;
                    v.clear();
                    let mut buf = [0u16; 2];
                    for u in c.encode_utf16(&mut buf).iter() {
                        v.push(teclado(0, *u, KEYEVENTF_UNICODE));
                        v.push(teclado(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                    }
                    enviar(&v)?;
                }
                Ok(())
            }
        }
    }
}
