//! A parte de `teclas.rs` que fala com o WebView2 (sem depender do Tauri).

use webview2_com::AcceleratorKeyPressedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RMENU, VK_RWIN, VK_SHIFT};

pub struct Apertada {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub scan: u32,
    pub estendida: bool,
    pub repete: bool,
}

/// `pegar` devolve `true` quando a tecla é do atelier: aí a página (e o navegador embutido) não a recebem.
pub fn ligar(controller: &ICoreWebView2Controller, pegar: impl Fn(Apertada) -> bool + 'static) {
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            let mut tipo = COREWEBVIEW2_KEY_EVENT_KIND::default();
            args.KeyEventKind(&mut tipo)?;
            // com Alt apertado o Windows manda como tecla "de sistema"
            if tipo != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && tipo != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
                return Ok(());
            }
            let apertado = |vk: u16| GetKeyState(i32::from(vk)) < 0;
            if apertado(VK_LWIN.0) || apertado(VK_RWIN.0) {
                return Ok(());
            }
            let (ctrl, alt, shift) = (apertado(VK_CONTROL.0), apertado(VK_MENU.0), apertado(VK_SHIFT.0));
            let mut fisica = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
            args.PhysicalKeyStatus(&mut fisica)?;
            // AltGr chega como Ctrl + Alt da direita: nas teclas de escrever é letra (°, ¹, ?...), não atalho
            let de_escrever = !fisica.IsExtendedKey.as_bool() && matches!(fisica.ScanCode, 0x02..=0x0D | 0x10..=0x1B | 0x1E..=0x29 | 0x2B..=0x35 | 0x56 | 0x73);
            if de_escrever && ctrl && !shift && apertado(VK_RMENU.0) {
                return Ok(());
            }
            let tecla = Apertada { ctrl, alt, shift, scan: fisica.ScanCode, estendida: fisica.IsExtendedKey.as_bool(), repete: fisica.WasKeyDown.as_bool() };
            if pegar(tecla) {
                args.SetHandled(true)?;
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    let _ = unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) };
}
