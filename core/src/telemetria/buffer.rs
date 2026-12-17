//! A espera antes do disco: tamanho fixo, e o mais velho sai quando enche.

use super::Evento;
use std::collections::VecDeque;

pub struct Buffer {
    fila: VecDeque<Evento>,
    cabem: usize,
    /// quantos saíram sem ser gravados desde a última retirada
    perdidos: u64,
}

impl Buffer {
    pub fn novo(cabem: usize) -> Self {
        Buffer { fila: VecDeque::new(), cabem: cabem.max(1), perdidos: 0 }
    }

    pub fn len(&self) -> usize {
        self.fila.len()
    }

    pub fn por(&mut self, e: Evento) {
        if self.fila.len() >= self.cabem {
            self.fila.pop_front();
            self.perdidos += 1;
        }
        self.fila.push_back(e);
    }

    /// Leva tudo (e a memória junto) e diz quantos se perderam.
    pub fn tirar(&mut self) -> (Vec<Evento>, u64) {
        (std::mem::take(&mut self.fila).into(), std::mem::take(&mut self.perdidos))
    }

    /// O que não foi para o disco volta para a frente; sem lugar, os mais velhos se perdem.
    pub fn devolver(&mut self, lote: Vec<Evento>) {
        let lugar = self.cabem - self.fila.len();
        let sobra = lote.len().saturating_sub(lugar);
        self.perdidos += sobra as u64;
        for e in lote.into_iter().skip(sobra).rev() {
            self.fila.push_front(e);
        }
    }
}
