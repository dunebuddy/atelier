//! A amostra periódica de memória e CPU. Tem a sua própria leitura do sistema, para não atrapalhar a conta de CPU da
//! barra de status.

use super::{agora_ms, Evento};
use sysinfo::System;

pub struct Amostrador {
    sys: Option<System>,
    /// a CPU é a média desde a medição anterior: a primeira não diz nada
    ja_mediu: bool,
}

impl Amostrador {
    pub fn novo() -> Self {
        Amostrador { sys: System::new().ok(), ja_mediu: false }
    }

    /// Memória em MB (o app: núcleo e interface; o total: com os agentes e terminais abertos) e CPU em % da máquina.
    pub fn amostra(&mut self) -> Vec<Evento> {
        let Some(sys) = &mut self.sys else { return vec![] };
        let a = crate::sistema::amostrar(sys);
        let t = agora_ms();
        const MB: f64 = 1024.0 * 1024.0;
        let mut v = vec![
            Evento::valor(t, "recurso.memoria", a.ram as f64 / MB),
            Evento::valor(t, "recurso.memoria_total", a.ram_total as f64 / MB),
        ];
        if std::mem::replace(&mut self.ja_mediu, true) {
            v.push(Evento::valor(t, "recurso.cpu", f64::from(a.cpu)));
            v.push(Evento::valor(t, "recurso.cpu_total", f64::from(a.cpu_total)));
        }
        v
    }
}
