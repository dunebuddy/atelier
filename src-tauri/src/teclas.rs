//! Atalhos do atelier com o foco numa moldura que não repassa a tecla (um site, um HTML da bancada): a página do app
//! não recebe nada, então a tecla é pega na janela do sistema, antes do navegador embutido. Só a janela do atelier:
//! nada de atalho global.
//!
//! A tela manda a lista (`atalhos_da_janela`) só enquanto o foco está numa moldura dessas; com o foco no app a lista
//! fica vazia e a tecla segue o caminho de sempre. Tecla pega é engolida, então nunca dispara duas vezes.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use tauri::Emitter;

/// Rótulo da janela → as combinações ("Ctrl+Shift+O") a pegar agora.
static PEGAR: Mutex<Option<HashMap<String, HashSet<String>>>> = Mutex::new(None);

#[tauri::command]
pub fn atalhos_da_janela(janela: tauri::WebviewWindow, lista: Vec<String>) {
    let mut m = PEGAR.lock().unwrap_or_else(|e| e.into_inner());
    m.get_or_insert_default().insert(janela.label().to_string(), lista.into_iter().collect());
}

#[derive(Clone, serde::Serialize)]
struct Tecla {
    combo: String,
    repete: bool,
}

/// A tecla apertada é de um atalho da lista desta janela? Então avisa a tela e devolve `true` (engolir).
fn pegar(janela: &tauri::WebviewWindow, ctrl: bool, alt: bool, shift: bool, evdev: u32, repete: bool) -> bool {
    let Some(tecla) = nome(evdev) else { return false };
    let combo = combinacao(ctrl, alt, shift, tecla);
    let rotulo = janela.label();
    let da_lista = PEGAR.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(rotulo)).is_some_and(|l| l.contains(&combo));
    if da_lista {
        let _ = janela.emit_to(tauri::EventTarget::webview_window(rotulo), "atelier:tecla", Tecla { combo, repete });
    }
    da_lista
}

/// No mesmo formato do `comboDe` de src/atalhos.ts.
fn combinacao(ctrl: bool, alt: bool, shift: bool, tecla: &str) -> String {
    let mut s = String::new();
    for (tem, nome) in [(ctrl, "Ctrl+"), (alt, "Alt+"), (shift, "Shift+")] {
        if tem {
            s.push_str(nome);
        }
    }
    s + tecla
}

/// O nome que a tela dá à tecla física (o `e.code` de src/atalhos.ts), pelo código evdev do Linux. No X11 e no Wayland
/// é o `hardware_keycode - 8`; no Windows vem do scan code (`do_scancode`).
fn nome(evdev: u32) -> Option<&'static str> {
    const LINHA_1: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
    const LINHA_Q: [&str; 10] = ["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"];
    const LINHA_A: [&str; 9] = ["A", "S", "D", "F", "G", "H", "J", "K", "L"];
    const LINHA_Z: [&str; 7] = ["Z", "X", "C", "V", "B", "N", "M"];
    const F: [&str; 10] = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10"];
    let i = evdev as usize;
    Some(match evdev {
        1 => "Esc",
        2..=11 => LINHA_1[i - 2],
        12 | 74 => "-",
        13 | 78 => "=",
        14 => "Backspace",
        15 => "Tab",
        16..=25 => LINHA_Q[i - 16],
        26 => "[",
        27 => "]",
        28 | 96 => "Enter",
        30..=38 => LINHA_A[i - 30],
        39 => ";",
        40 => "'",
        41 => "`",
        43 | 86 => "\\",
        44..=50 => LINHA_Z[i - 44],
        51 => ",",
        52 => ".",
        53 | 89 | 98 => "/",
        55 => "*",
        57 => "Espaço",
        59..=68 => F[i - 59],
        // o teclado numérico vale pelo número, com o NumLock ligado ou não
        71..=73 => LINHA_1[i - 65],
        75..=77 => LINHA_1[i - 72],
        79..=81 => LINHA_1[i - 79],
        82 => "0",
        87 => "F11",
        88 => "F12",
        102 => "Home",
        103 => "↑",
        104 => "PgUp",
        105 => "←",
        106 => "→",
        107 => "End",
        108 => "↓",
        109 => "PgDn",
        110 => "Insert",
        111 => "Delete",
        _ => return None,
    })
}

/// Scan code do teclado no Windows → código evdev (no bloco principal são o mesmo número).
#[cfg(any(windows, test))]
fn do_scancode(scan: u32, estendida: bool) -> u32 {
    match (estendida, scan) {
        (false, 0x73) => 89,
        (false, s) => s,
        (true, 0x1C) => 96,
        (true, 0x35) => 98,
        (true, 0x47) => 102,
        (true, 0x48) => 103,
        (true, 0x49) => 104,
        (true, 0x4B) => 105,
        (true, 0x4D) => 106,
        (true, 0x4F) => 107,
        (true, 0x50) => 108,
        (true, 0x51) => 109,
        (true, 0x52) => 110,
        (true, 0x53) => 111,
        (true, _) => 0,
    }
}

/// Linux: o `key-press-event` do widget do WebKitGTK, que roda antes de ele tratar a tecla.
#[cfg(target_os = "linux")]
pub fn ligar(janela: &tauri::WebviewWindow) {
    use std::cell::Cell;
    use std::rc::Rc;

    let dona = janela.clone();
    let _ = janela.with_webview(move |w| {
        use gtk::gdk::ModifierType as M;
        use gtk::glib::Propagation;
        use gtk::prelude::*;
        let wv = w.inner();
        // o GDK não marca a repetição: é a mesma tecla apertada de novo sem ter soltado
        let apertada = Rc::new(Cell::new(0u16));
        let a = apertada.clone();
        wv.connect_key_press_event(move |_, ev| {
            let codigo = ev.hardware_keycode();
            let repete = a.replace(codigo) == codigo;
            let estado = ev.state();
            // AltGr (MOD5) é para digitar, e o Super é do sistema
            if estado.intersects(M::MOD5_MASK | M::SUPER_MASK | M::MOD4_MASK) {
                return Propagation::Proceed;
            }
            let (ctrl, alt, shift) = (estado.contains(M::CONTROL_MASK), estado.contains(M::MOD1_MASK), estado.contains(M::SHIFT_MASK));
            match pegar(&dona, ctrl, alt, shift, u32::from(codigo).saturating_sub(8), repete) {
                true => Propagation::Stop,
                false => Propagation::Proceed,
            }
        });
        let a = apertada.clone();
        wv.connect_key_release_event(move |_, _| {
            a.set(0);
            Propagation::Proceed
        });
        wv.connect_focus_out_event(move |_, _| {
            apertada.set(0);
            Propagation::Proceed
        });
    });
}

/// Windows: o `AcceleratorKeyPressed` do WebView2 (teclas com Ctrl ou Alt e as F1–F12, de qualquer moldura da página).
#[cfg(windows)]
pub fn ligar(janela: &tauri::WebviewWindow) {
    let dona = janela.clone();
    let _ = janela.with_webview(move |w| {
        crate::teclas_windows::ligar(&w.controller(), move |a| pegar(&dona, a.ctrl, a.alt, a.shift, do_scancode(a.scan, a.estendida), a.repete));
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn ligar(_janela: &tauri::WebviewWindow) {}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn nomes_iguais_aos_da_tela() {
        let de = |ctrl, alt, shift, evdev| combinacao(ctrl, alt, shift, nome(evdev).unwrap());
        assert_eq!(de(true, false, true, 24), "Ctrl+Shift+O");
        assert_eq!(de(true, false, false, 19), "Ctrl+R");
        assert_eq!(de(true, true, true, 36), "Ctrl+Alt+Shift+J");
        assert_eq!(de(false, false, false, 67), "F9");
        assert_eq!(de(false, false, false, 87), "F11");
        assert_eq!(de(true, false, true, 41), "Ctrl+Shift+`");
        assert_eq!(de(false, true, false, 105), "Alt+←");
        assert_eq!([71, 72, 73, 75, 76, 77, 79, 80, 81, 82].map(|c| nome(c).unwrap()).concat(), "7894561230");
    }

    #[test]
    fn scancode_do_windows() {
        assert_eq!(nome(do_scancode(0x18, false)), Some("O"));
        assert_eq!(nome(do_scancode(0x49, true)), Some("PgUp"));
        assert_eq!(nome(do_scancode(0x49, false)), Some("9"));
        assert_eq!(nome(do_scancode(0x73, false)), Some("/"));
    }
}
