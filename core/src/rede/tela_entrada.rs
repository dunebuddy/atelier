//! Entrada remota do Portal de Tela (#150, Fatia 1A): o contrato [`InjetorEntradaTela`] e o backend simulado.
//!
//! O servidor só chama o injetor com a sessão em `Controlar` e fora da área protegida da pílula; aqui não há
//! política, só tradução. Coordenadas chegam normalizadas (`0.0..=1.0`) no monitor ativo e cada backend as leva
//! ao espaço dele (Wayland: `motion_absolute` no output; X11: XTEST no root; Windows: `SendInput` 0..65535 no
//! desktop virtual). Teclas chegam como `KeyboardEvent.code` e passam por [`codigo_para_evdev`] (Linux) ou pelo
//! mapa de virtual-keys do Windows.
//!
//! **Corte imediato:** todo `injetar` recebe o `cancelado` da sessão (um `Arc<AtomicBool>` que o servidor liga no
//! rebaixamento, no kill-switch, na revogação e no encerramento). Os backends conferem antes de cada evento e, no
//! `ColarTexto`, antes de **cada caractere/lote**: depois do corte nada mais é digitado.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::tela::{BOTAO_DIREITO, EventoEntradaTela, InfoMonitor};
use super::tela_captura::ErroBackendTela;

/// Código de erro de uma injeção interrompida pelo corte.
pub const ERRO_ENTRADA_CANCELADA: &str = "entrada_cancelada";

/// Código de erro de `ColarTexto` com caractere de controle.
pub const ERRO_TEXTO_COM_CONTROLE: &str = "texto_com_controle";

/// Injeta eventos de entrada no hospedeiro (user-space, sem privilégio de administrador).
pub trait InjetorEntradaTela: Send {
    /// Injeta um evento. `cancelado` ligado = parar já (antes de cada caractere de um `ColarTexto`).
    fn injetar(&mut self, monitor: &InfoMonitor, evento: &EventoEntradaTela, cancelado: &AtomicBool) -> Result<(), ErroBackendTela>;
}

/// `Err` se o corte já foi pedido.
pub fn conferir_corte(cancelado: &AtomicBool) -> Result<(), ErroBackendTela> {
    if cancelado.load(Ordering::Acquire) {
        return Err(ErroBackendTela::novo(ERRO_ENTRADA_CANCELADA, "entrada interrompida pelo corte da sessão"));
    }
    Ok(())
}

/// `true` para caracteres que um `ColarTexto` nunca digita: C0 (`\0`, `\r`, `\n`... menos `\t`), DEL, C1 e os
/// separadores de linha/parágrafo Unicode. Colar um `\n` submeteria formulários ou executaria um comando no terminal.
pub fn caractere_de_controle(c: char) -> bool {
    let u = c as u32;
    (u < 0x20 && c != '\t') || u == 0x7f || (0x80..=0x9f).contains(&u) || c == '\u{2028}' || c == '\u{2029}'
}

/// Recusa o texto inteiro se tiver caractere de controle (nada é digitado pela metade).
pub fn validar_texto_colar(texto: &str) -> Result<(), ErroBackendTela> {
    if let Some(c) = texto.chars().find(|c| caractere_de_controle(*c)) {
        return Err(ErroBackendTela::novo(
            ERRO_TEXTO_COM_CONTROLE,
            format!("texto colado tem caractere de controle (U+{:04X}); quebras de linha e Enter não são enviados", c as u32),
        ));
    }
    Ok(())
}

/// Teclas e botões que a sessão deixou **pressionados** no hospedeiro, para soltar tudo ao sair de `Controlar`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EstadoPressionado {
    teclas: BTreeSet<String>,
    botoes: u8,
}

/// Teto de teclas distintas lembradas (um teclado tem ~110; código vem do cliente).
const MAX_TECLAS_PRESSIONADAS: usize = 128;

impl EstadoPressionado {
    /// Registra um evento que **foi** entregue ao injetor. `false` = evento recusado (tecla demais presa).
    pub fn registrar(&mut self, ev: &EventoEntradaTela) -> bool {
        match ev {
            EventoEntradaTela::Tecla { codigo, pressionado: true, .. } => {
                if !self.teclas.contains(codigo) && self.teclas.len() >= MAX_TECLAS_PRESSIONADAS {
                    return false;
                }
                self.teclas.insert(codigo.clone());
            }
            EventoEntradaTela::Tecla { codigo, pressionado: false, .. } => {
                self.teclas.remove(codigo);
            }
            EventoEntradaTela::MouseBotao { botao, pressionado, .. } if *botao <= BOTAO_DIREITO => {
                if *pressionado {
                    self.botoes |= 1 << *botao;
                } else {
                    self.botoes &= !(1 << *botao);
                }
            }
            _ => {}
        }
        true
    }

    pub fn botao_pressionado(&self, botao: u8) -> bool {
        botao <= BOTAO_DIREITO && self.botoes & (1 << botao) != 0
    }

    pub fn vazio(&self) -> bool {
        self.teclas.is_empty() && self.botoes == 0
    }

    /// Eventos que soltam tudo (botões na última posição `pos`, teclas com `mods = 0`) e zera o estado.
    pub fn soltar_tudo(&mut self, pos: (f32, f32)) -> Vec<EventoEntradaTela> {
        let mut v = Vec::new();
        for botao in 0..=BOTAO_DIREITO {
            if self.botoes & (1 << botao) != 0 {
                v.push(EventoEntradaTela::MouseBotao { botao, pressionado: false, x_norm: pos.0, y_norm: pos.1 });
            }
        }
        for codigo in std::mem::take(&mut self.teclas) {
            v.push(EventoEntradaTela::Tecla { codigo, pressionado: false, mods: 0 });
        }
        self.botoes = 0;
        v
    }
}

/// Um evento que chegou ao injetor simulado.
#[derive(Clone, Debug, PartialEq)]
pub struct EntradaRegistrada {
    pub monitor_id: String,
    pub evento: EventoEntradaTela,
}

/// Injetor em memória: só registra o que chegou (testes determinísticos). `ColarTexto` "digita" um caractere por
/// vez (com [`Self::definir_atraso_por_caractere`]) conferindo o corte antes de cada um, como os backends reais.
#[derive(Clone, Default)]
pub struct EntradaSimulada {
    eventos: Arc<Mutex<Vec<EntradaRegistrada>>>,
    atraso_us: Arc<AtomicU64>,
    digitados: Arc<AtomicU64>,
}

impl EntradaSimulada {
    pub fn eventos(&self) -> Vec<EntradaRegistrada> {
        self.eventos.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn limpar(&self) {
        self.eventos.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.digitados.store(0, Ordering::Release);
    }

    /// Simula digitação lenta no `ColarTexto` (um caractere a cada `atraso`).
    pub fn definir_atraso_por_caractere(&self, atraso: Duration) {
        self.atraso_us.store(atraso.as_micros() as u64, Ordering::Release);
    }

    /// Caracteres de `ColarTexto` efetivamente "digitados" até agora.
    pub fn caracteres_digitados(&self) -> u64 {
        self.digitados.load(Ordering::Acquire)
    }
}

impl InjetorEntradaTela for EntradaSimulada {
    fn injetar(&mut self, monitor: &InfoMonitor, evento: &EventoEntradaTela, cancelado: &AtomicBool) -> Result<(), ErroBackendTela> {
        conferir_corte(cancelado)?;
        if let EventoEntradaTela::ColarTexto { texto } = evento {
            validar_texto_colar(texto)?;
            let atraso = Duration::from_micros(self.atraso_us.load(Ordering::Acquire));
            for _ in texto.chars() {
                conferir_corte(cancelado)?;
                if !atraso.is_zero() {
                    std::thread::sleep(atraso);
                }
                self.digitados.fetch_add(1, Ordering::AcqRel);
            }
        }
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

    fn monitor() -> InfoMonitor {
        InfoMonitor { id: "m".into(), nome: "m".into(), x: 0, y: 0, largura: 1, altura: 1, primario: true }
    }

    #[test]
    fn simulado_registra() {
        let mut e = EntradaSimulada::default();
        let livre = AtomicBool::new(false);
        e.injetar(&monitor(), &EventoEntradaTela::Roda { dx: 0, dy: 1 }, &livre).unwrap();
        assert_eq!(e.eventos().len(), 1);
        e.limpar();
        assert!(e.eventos().is_empty());
    }

    #[test]
    fn colar_texto_recusa_controles() {
        for ruim in ["a\nb", "a\rb", "\0", "x\u{1b}[2J", "\u{7f}", "\u{85}", "a\u{2028}b", "rm -rf /\r\n"] {
            assert_eq!(validar_texto_colar(ruim).unwrap_err().codigo, ERRO_TEXTO_COM_CONTROLE, "{ruim:?}");
        }
        assert!(validar_texto_colar("olá, mundo\tção 🎉").is_ok());
        let mut e = EntradaSimulada::default();
        let livre = AtomicBool::new(false);
        let r = e.injetar(&monitor(), &EventoEntradaTela::ColarTexto { texto: "ls\n".into() }, &livre);
        assert_eq!(r.unwrap_err().codigo, ERRO_TEXTO_COM_CONTROLE);
        assert_eq!(e.caracteres_digitados(), 0, "nada é digitado pela metade");
        assert!(e.eventos().is_empty());
    }

    #[test]
    fn colar_texto_para_no_corte_antes_do_proximo_caractere() {
        let e = EntradaSimulada::default();
        e.definir_atraso_por_caractere(Duration::from_millis(2));
        let corte = Arc::new(AtomicBool::new(false));
        let (mut inj, c2) = (e.clone(), Arc::clone(&corte));
        let h = std::thread::spawn(move || {
            inj.injetar(&monitor(), &EventoEntradaTela::ColarTexto { texto: "a".repeat(5000) }, &c2)
        });
        std::thread::sleep(Duration::from_millis(60));
        corte.store(true, std::sync::atomic::Ordering::Release);
        let t0 = std::time::Instant::now();
        let r = h.join().unwrap();
        assert!(t0.elapsed() < Duration::from_millis(50), "corte em poucos ms: {:?}", t0.elapsed());
        assert_eq!(r.unwrap_err().codigo, ERRO_ENTRADA_CANCELADA);
        let n = e.caracteres_digitados();
        assert!(n > 0 && n < 5000, "parou no meio: {n}");
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(e.caracteres_digitados(), n, "nada é digitado depois do corte");
        // corte já ligado: nem começa
        let mut inj = e.clone();
        assert!(inj.injetar(&monitor(), &EventoEntradaTela::Roda { dx: 0, dy: 1 }, &corte).is_err());
    }

    #[test]
    fn estado_pressionado_solta_tudo() {
        let mut p = EstadoPressionado::default();
        p.registrar(&EventoEntradaTela::Tecla { codigo: "ControlLeft".into(), pressionado: true, mods: 2 });
        p.registrar(&EventoEntradaTela::Tecla { codigo: "KeyA".into(), pressionado: true, mods: 2 });
        p.registrar(&EventoEntradaTela::Tecla { codigo: "KeyA".into(), pressionado: false, mods: 2 });
        p.registrar(&EventoEntradaTela::MouseBotao { botao: 0, pressionado: true, x_norm: 0.1, y_norm: 0.1 });
        p.registrar(&EventoEntradaTela::MouseBotao { botao: 2, pressionado: true, x_norm: 0.1, y_norm: 0.1 });
        p.registrar(&EventoEntradaTela::MouseBotao { botao: 2, pressionado: false, x_norm: 0.1, y_norm: 0.1 });
        assert!(p.botao_pressionado(0) && !p.botao_pressionado(2));
        let soltar = p.soltar_tudo((0.3, 0.4));
        assert_eq!(
            soltar,
            vec![
                EventoEntradaTela::MouseBotao { botao: 0, pressionado: false, x_norm: 0.3, y_norm: 0.4 },
                EventoEntradaTela::Tecla { codigo: "ControlLeft".into(), pressionado: false, mods: 0 },
            ]
        );
        assert!(p.vazio());
        assert!(p.soltar_tudo((0.0, 0.0)).is_empty());
    }
}
