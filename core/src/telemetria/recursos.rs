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

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn amostrador_registra_cpu_nao_zero_na_segunda_amostra() {
        let queimar = |ms: u64| {
            let inicio = std::time::Instant::now();
            let mut acc = 0u64;
            while inicio.elapsed() < std::time::Duration::from_millis(ms) {
                for i in 0..10_000u64 {
                    acc = acc.wrapping_add(std::hint::black_box(i).wrapping_mul(17));
                }
            }
            std::hint::black_box(acc);
        };
        // garante >= 1 tick acumulado antes da 1ª amostra (sysinfo ignora quando old_utime == 0 && old_stime == 0)
        queimar(30);
        let mut amostrador = Amostrador::novo();
        let primeira = amostrador.amostra();
        assert!(!primeira.iter().any(|e| e.etapa == "recurso.cpu"), "primeira amostra não emite CPU");

        // garante tempo de CPU real acima do intervalo mínimo do sysinfo (200 ms)
        queimar(250);

        let segunda = amostrador.amostra();
        let cpu = segunda.iter().find(|e| e.etapa == "recurso.cpu").and_then(|e| e.valor).unwrap_or(-1.0);
        let cpu_total = segunda.iter().find(|e| e.etapa == "recurso.cpu_total").and_then(|e| e.valor).unwrap_or(-1.0);
        assert!(cpu > 0.0 && cpu <= 100.0, "recurso.cpu fora da faixa esperada: {cpu}");
        assert!(cpu_total > 0.0 && cpu_total <= 100.0, "recurso.cpu_total fora da faixa esperada: {cpu_total}");
        assert!(cpu_total >= cpu, "cpu_total ({cpu_total}) deveria ser >= cpu ({cpu})");
    }
}
