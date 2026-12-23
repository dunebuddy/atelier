//! Entrada remota do Portal de Tela (#150, Fatia 1A): o contrato [`InjetorEntradaTela`] e o backend simulado.
//!
//! O servidor só chama o injetor com a sessão em `Controlar` e fora da área protegida da pílula; aqui não há
//! política, só tradução. Coordenadas chegam normalizadas (`0.0..=1.0`) no monitor ativo e cada backend as leva
//! ao espaço dele (Wayland: `motion_absolute` no output; X11: XTEST no root; Windows: `SendInput` 0..65535 no
//! desktop virtual). Teclas chegam como `KeyboardEvent.code` e passam por [`codigo_para_evdev`] (Linux) ou pelo
//! mapa de virtual-keys do Windows.

use std::sync::{Arc, Mutex};

use super::tela::{EventoEntradaTela, InfoMonitor};
use super::tela_captura::ErroBackendTela;

/// Injeta eventos de entrada no hospedeiro (user-space, sem privilégio de administrador).
pub trait InjetorEntradaTela: Send {
    fn injetar(&mut self, monitor: &InfoMonitor, evento: &EventoEntradaTela) -> Result<(), ErroBackendTela>;
}

/// Um evento que chegou ao injetor simulado.
#[derive(Clone, Debug, PartialEq)]
pub struct EntradaRegistrada {
    pub monitor_id: String,
    pub evento: EventoEntradaTela,
}

/// Injetor em memória: só registra o que chegou (testes determinísticos).
#[derive(Clone, Default)]
pub struct EntradaSimulada {
    eventos: Arc<Mutex<Vec<EntradaRegistrada>>>,
}

impl EntradaSimulada {
    pub fn eventos(&self) -> Vec<EntradaRegistrada> {
        self.eventos.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn limpar(&self) {
        self.eventos.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

impl InjetorEntradaTela for EntradaSimulada {
    fn injetar(&mut self, monitor: &InfoMonitor, evento: &EventoEntradaTela) -> Result<(), ErroBackendTela> {
        self.eventos
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(EntradaRegistrada { monitor_id: monitor.id.clone(), evento: evento.clone() });
        Ok(())
    }
}

/// `KeyboardEvent.code` → código evdev do Linux (`linux/input-event-codes.h`). X11 com evdev = este + 8.
pub fn codigo_para_evdev(codigo: &str) -> Option<u32> {
    let letras = "QWERTYUIOP";
    let letras2 = "ASDFGHJKL";
    let letras3 = "ZXCVBNM";
    if let Some(l) = codigo.strip_prefix("Key")
        && l.len() == 1
    {
        let c = l.chars().next()?;
        if let Some(i) = letras.find(c) {
            return Some(16 + i as u32);
        }
        if let Some(i) = letras2.find(c) {
            return Some(30 + i as u32);
        }
        if let Some(i) = letras3.find(c) {
            return Some(44 + i as u32);
        }
        return None;
    }
    if let Some(d) = codigo.strip_prefix("Digit")
        && d.len() == 1
    {
        let n = d.chars().next()?.to_digit(10)?;
        return Some(if n == 0 { 11 } else { 1 + n });
    }
    if let Some(f) = codigo.strip_prefix('F')
        && let Ok(n) = f.parse::<u32>()
    {
        return match n {
            1..=10 => Some(58 + n),
            11 => Some(87),
            12 => Some(88),
            _ => None,
        };
    }
    if let Some(d) = codigo.strip_prefix("Numpad")
        && d.len() == 1
        && let Some(n) = d.chars().next().and_then(|c| c.to_digit(10))
    {
        const NUM: [u32; 10] = [82, 79, 80, 81, 75, 76, 77, 71, 72, 73];
        return Some(NUM[n as usize]);
    }
    Some(match codigo {
        "Escape" => 1,
        "Minus" => 12,
        "Equal" => 13,
        "Backspace" => 14,
        "Tab" => 15,
        "BracketLeft" => 26,
        "BracketRight" => 27,
        "Enter" => 28,
        "ControlLeft" => 29,
        "Semicolon" => 39,
        "Quote" => 40,
        "Backquote" => 41,
        "ShiftLeft" => 42,
        "Backslash" => 43,
        "Comma" => 51,
        "Period" => 52,
        "Slash" => 53,
        "ShiftRight" => 54,
        "NumpadMultiply" => 55,
        "AltLeft" => 56,
        "Space" => 57,
        "CapsLock" => 58,
        "NumLock" => 69,
        "ScrollLock" => 70,
        "NumpadSubtract" => 74,
        "NumpadAdd" => 78,
        "NumpadDecimal" => 83,
        "IntlBackslash" => 86,
        "IntlRo" => 89,
        "NumpadEnter" => 96,
        "ControlRight" => 97,
        "NumpadDivide" => 98,
        "PrintScreen" => 99,
        "AltRight" => 100,
        "Home" => 102,
        "ArrowUp" => 103,
        "PageUp" => 104,
        "ArrowLeft" => 105,
        "ArrowRight" => 106,
        "End" => 107,
        "ArrowDown" => 108,
        "PageDown" => 109,
        "Insert" => 110,
        "Delete" => 111,
        "Pause" => 119,
        "MetaLeft" => 125,
        "MetaRight" => 126,
        "ContextMenu" => 127,
        _ => return None,
    })
}

/// Posição em pixels de um ponto normalizado dentro de `(largura, altura)` (borda inclusiva, sem estourar).
pub fn normal_para_pixel(x_norm: f32, y_norm: f32, largura: u32, altura: u32) -> (u32, u32) {
    let fx = (x_norm.clamp(0.0, 1.0) * largura.saturating_sub(1) as f32).round() as u32;
    let fy = (y_norm.clamp(0.0, 1.0) * altura.saturating_sub(1) as f32).round() as u32;
    (fx.min(largura.saturating_sub(1)), fy.min(altura.saturating_sub(1)))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn mapa_evdev_das_teclas_comuns() {
        assert_eq!(codigo_para_evdev("KeyA"), Some(30));
        assert_eq!(codigo_para_evdev("KeyQ"), Some(16));
        assert_eq!(codigo_para_evdev("KeyM"), Some(50));
        assert_eq!(codigo_para_evdev("Digit1"), Some(2));
        assert_eq!(codigo_para_evdev("Digit0"), Some(11));
        assert_eq!(codigo_para_evdev("F1"), Some(59));
        assert_eq!(codigo_para_evdev("F12"), Some(88));
        assert_eq!(codigo_para_evdev("Enter"), Some(28));
        assert_eq!(codigo_para_evdev("ArrowLeft"), Some(105));
        assert_eq!(codigo_para_evdev("Numpad0"), Some(82));
        assert_eq!(codigo_para_evdev("Numpad7"), Some(71));
        assert_eq!(codigo_para_evdev("KeyÇ"), None);
        assert_eq!(codigo_para_evdev("Nada"), None);
        assert_eq!(codigo_para_evdev("F99"), None);
    }

    #[test]
    fn normal_para_pixel_nas_bordas() {
        assert_eq!(normal_para_pixel(0.0, 0.0, 1920, 1080), (0, 0));
        assert_eq!(normal_para_pixel(1.0, 1.0, 1920, 1080), (1919, 1079));
        assert_eq!(normal_para_pixel(0.5, 0.5, 101, 101), (50, 50));
        assert_eq!(normal_para_pixel(2.0, -1.0, 10, 10), (9, 0));
    }

    #[test]
    fn simulado_registra() {
        let mut e = EntradaSimulada::default();
        let m = InfoMonitor { id: "m".into(), nome: "m".into(), x: 0, y: 0, largura: 1, altura: 1, primario: true };
        e.injetar(&m, &EventoEntradaTela::Roda { dx: 0, dy: 1 }).unwrap();
        assert_eq!(e.eventos().len(), 1);
        e.limpar();
        assert!(e.eventos().is_empty());
    }
}
