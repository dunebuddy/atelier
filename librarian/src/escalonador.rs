//! Escalonamento de E/S *Ingestão > Servir* com piso mínimo anti-starvation (§8.2).
//!
//! Há `total_slots` slots de E/S concorrente. Uma fatia de `ceil(20%)` (mínimo 1) é
//! **reservada** a quem serve (leituras P0, restore de PC novo); só o Servir usa esses slots,
//! então uma rajada contínua de escrita nunca os ocupa. Nos slots **compartilhados** restantes
//! a Ingestão tem prioridade estrita: quando um slot compartilhado libera, quem está esperando
//! para ingerir passa na frente de quem está esperando para servir (o ACK de escrita sai antes
//! de o usuário fechar a tampa do notebook).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

/// Percentual mínimo de slots reservado ao Servir.
pub const PISO_SERVIR_PERCENTUAL: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Classe {
    Ingestao,
    ServirReservado,
    ServirCompartilhado,
}

struct Estado {
    ingestoes: usize,
    servir_reservado: usize,
    servir_compartilhado: usize,
    fila_ingestao: VecDeque<oneshot::Sender<Permissao>>,
    fila_servir: VecDeque<oneshot::Sender<Permissao>>,
}

/// Instantâneo das métricas atômicas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetricasEscalonador {
    pub ingestoes_ativas: u64,
    pub servicos_ativos: u64,
    pub ingestoes_total: u64,
    pub servicos_total: u64,
    pub ingestoes_esperando: u64,
    pub servicos_esperando: u64,
}

/// Controlador assíncrono de slots de E/S.
pub struct EscalonadorIo {
    total: usize,
    reservados_servir: usize,
    estado: Mutex<Estado>,
    ingestoes_ativas: AtomicU64,
    servicos_ativos: AtomicU64,
    ingestoes_total: AtomicU64,
    servicos_total: AtomicU64,
}

/// Slots reservados ao Servir para um total de slots: `ceil(20%)`, mínimo 1 e sempre deixando
/// ao menos 1 slot compartilhado para a Ingestão.
pub fn slots_reservados_servir(total: usize) -> usize {
    (total * PISO_SERVIR_PERCENTUAL)
        .div_ceil(100)
        .max(1)
        .min(total.saturating_sub(1).max(1))
}

impl EscalonadorIo {
    /// `total_slots` deve ser >= 2 (a config já garante); valores menores são elevados a 2.
    pub fn novo(total_slots: usize) -> Arc<Self> {
        let total = total_slots.max(2);
        Arc::new(Self {
            total,
            reservados_servir: slots_reservados_servir(total),
            estado: Mutex::new(Estado {
                ingestoes: 0,
                servir_reservado: 0,
                servir_compartilhado: 0,
                fila_ingestao: VecDeque::new(),
                fila_servir: VecDeque::new(),
            }),
            ingestoes_ativas: AtomicU64::new(0),
            servicos_ativos: AtomicU64::new(0),
            ingestoes_total: AtomicU64::new(0),
            servicos_total: AtomicU64::new(0),
        })
    }

    pub fn total_slots(&self) -> usize {
        self.total
    }

    /// Slots exclusivos do Servir (o piso garantido).
    pub fn slots_reservados_servir(&self) -> usize {
        self.reservados_servir
    }

    /// Slots disputados pelos dois (Ingestão tem prioridade estrita neles).
    pub fn slots_compartilhados(&self) -> usize {
        self.total - self.reservados_servir
    }

    pub fn metricas(&self) -> MetricasEscalonador {
        let e = self.estado.lock().unwrap_or_else(|p| p.into_inner());
        MetricasEscalonador {
            ingestoes_ativas: self.ingestoes_ativas.load(Ordering::SeqCst),
            servicos_ativos: self.servicos_ativos.load(Ordering::SeqCst),
            ingestoes_total: self.ingestoes_total.load(Ordering::SeqCst),
            servicos_total: self.servicos_total.load(Ordering::SeqCst),
            ingestoes_esperando: e.fila_ingestao.len() as u64,
            servicos_esperando: e.fila_servir.len() as u64,
        }
    }

    /// Adquire um slot de Ingestão (escrita). Espera na fila de ingestão se os compartilhados
    /// estiverem cheios; nunca toca nos slots reservados ao Servir.
    pub async fn adquirir_ingestao(self: &Arc<Self>) -> Permissao {
        let rx = {
            let mut e = self.estado.lock().unwrap_or_else(|p| p.into_inner());
            if e.fila_ingestao.is_empty() && self.compartilhados_usados(&e) < self.slots_compartilhados() {
                self.registrar_concessao(&mut e, Classe::Ingestao);
                return self.nova_permissao(Classe::Ingestao);
            }
            let (tx, rx) = oneshot::channel();
            e.fila_ingestao.push_back(tx);
            rx
        };
        rx.await.expect("o escalonador vive enquanto houver espera")
    }

    /// Adquire um slot de Servir (leitura). Usa primeiro os slots reservados; os compartilhados
    /// só se estiverem livres e ninguém estiver esperando para ingerir.
    pub async fn adquirir_servir(self: &Arc<Self>) -> Permissao {
        let rx = {
            let mut e = self.estado.lock().unwrap_or_else(|p| p.into_inner());
            if e.fila_servir.is_empty() && e.servir_reservado < self.reservados_servir {
                self.registrar_concessao(&mut e, Classe::ServirReservado);
                return self.nova_permissao(Classe::ServirReservado);
            }
            if e.fila_servir.is_empty()
                && e.fila_ingestao.is_empty()
                && self.compartilhados_usados(&e) < self.slots_compartilhados()
            {
                self.registrar_concessao(&mut e, Classe::ServirCompartilhado);
                return self.nova_permissao(Classe::ServirCompartilhado);
            }
            let (tx, rx) = oneshot::channel();
            e.fila_servir.push_back(tx);
            rx
        };
        rx.await.expect("o escalonador vive enquanto houver espera")
    }

    fn compartilhados_usados(&self, e: &Estado) -> usize {
        e.ingestoes + e.servir_compartilhado
    }

    fn nova_permissao(self: &Arc<Self>, classe: Classe) -> Permissao {
        Permissao {
            escalonador: Some(Arc::clone(self)),
            classe,
        }
    }

    fn registrar_concessao(&self, e: &mut Estado, classe: Classe) {
        match classe {
            Classe::Ingestao => {
                e.ingestoes += 1;
                self.ingestoes_ativas.fetch_add(1, Ordering::SeqCst);
                self.ingestoes_total.fetch_add(1, Ordering::SeqCst);
            }
            Classe::ServirReservado => {
                e.servir_reservado += 1;
                self.servicos_ativos.fetch_add(1, Ordering::SeqCst);
                self.servicos_total.fetch_add(1, Ordering::SeqCst);
            }
            Classe::ServirCompartilhado => {
                e.servir_compartilhado += 1;
                self.servicos_ativos.fetch_add(1, Ordering::SeqCst);
                self.servicos_total.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn desfazer_concessao(&self, e: &mut Estado, classe: Classe) {
        match classe {
            Classe::Ingestao => {
                e.ingestoes -= 1;
                self.ingestoes_ativas.fetch_sub(1, Ordering::SeqCst);
            }
            Classe::ServirReservado => {
                e.servir_reservado -= 1;
                self.servicos_ativos.fetch_sub(1, Ordering::SeqCst);
            }
            Classe::ServirCompartilhado => {
                e.servir_compartilhado -= 1;
                self.servicos_ativos.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    fn liberar(self: &Arc<Self>, classe: Classe) {
        let mut e = self.estado.lock().unwrap_or_else(|p| p.into_inner());
        self.desfazer_concessao(&mut e, classe);
        self.despachar(&mut e);
    }

    /// Entrega slots livres a quem espera: reservados só ao Servir; compartilhados primeiro à
    /// Ingestão e, na falta dela, ao Servir.
    fn despachar(self: &Arc<Self>, e: &mut Estado) {
        while e.servir_reservado < self.reservados_servir {
            let Some(tx) = e.fila_servir.pop_front() else { break };
            self.registrar_concessao(e, Classe::ServirReservado);
            if let Err(devolvida) = tx.send(self.nova_permissao(Classe::ServirReservado)) {
                self.desfazer_concessao(e, Classe::ServirReservado);
                devolvida.desarmar();
            }
        }
        while self.compartilhados_usados(e) < self.slots_compartilhados() {
            if let Some(tx) = e.fila_ingestao.pop_front() {
                self.registrar_concessao(e, Classe::Ingestao);
                if let Err(devolvida) = tx.send(self.nova_permissao(Classe::Ingestao)) {
                    self.desfazer_concessao(e, Classe::Ingestao);
                    devolvida.desarmar();
                }
                continue;
            }
            let Some(tx) = e.fila_servir.pop_front() else { break };
            self.registrar_concessao(e, Classe::ServirCompartilhado);
            if let Err(devolvida) = tx.send(self.nova_permissao(Classe::ServirCompartilhado)) {
                self.desfazer_concessao(e, Classe::ServirCompartilhado);
                devolvida.desarmar();
            }
        }
    }
}

/// Slot de E/S em uso; devolve o slot ao escalonador ao sair de escopo.
pub struct Permissao {
    escalonador: Option<Arc<EscalonadorIo>>,
    classe: Classe,
}

impl Permissao {
    /// `true` se a permissão ocupa um slot exclusivo do Servir (o piso).
    pub fn eh_slot_reservado(&self) -> bool {
        self.classe == Classe::ServirReservado
    }

    fn desarmar(mut self) {
        self.escalonador = None;
    }
}

impl Drop for Permissao {
    fn drop(&mut self) {
        if let Some(esc) = self.escalonador.take() {
            esc.liberar(self.classe);
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    #[test]
    fn piso_e_ceil_de_20_por_cento_com_minimo_1() {
        assert_eq!(slots_reservados_servir(10), 2);
        assert_eq!(slots_reservados_servir(16), 4);
        assert_eq!(slots_reservados_servir(7), 2);
        assert_eq!(slots_reservados_servir(5), 1);
        assert_eq!(slots_reservados_servir(2), 1);
    }

    #[tokio::test]
    async fn ingestao_nunca_ocupa_os_slots_reservados() {
        let esc = EscalonadorIo::novo(10);
        let mut presas = Vec::new();
        for _ in 0..8 {
            presas.push(timeout(Duration::from_millis(100), esc.adquirir_ingestao()).await.unwrap());
        }
        assert!(timeout(Duration::from_millis(50), esc.adquirir_ingestao()).await.is_err());
        let s1 = timeout(Duration::from_millis(100), esc.adquirir_servir()).await.unwrap();
        let s2 = timeout(Duration::from_millis(100), esc.adquirir_servir()).await.unwrap();
        assert!(s1.eh_slot_reservado() && s2.eh_slot_reservado());
        assert_eq!(esc.metricas().ingestoes_ativas, 8);
        assert_eq!(esc.metricas().servicos_ativos, 2);
    }

    #[tokio::test]
    async fn slot_compartilhado_liberado_vai_para_ingestao_antes_de_servir() {
        let esc = EscalonadorIo::novo(10);
        let ingestoes: Vec<Permissao> = {
            let mut v = Vec::new();
            for _ in 0..8 {
                v.push(esc.adquirir_ingestao().await);
            }
            v
        };
        let _s1 = esc.adquirir_servir().await;
        let _s2 = esc.adquirir_servir().await;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<&'static str>();
        let e1 = Arc::clone(&esc);
        let tx_serv = tx.clone();
        let servir_espera = tokio::spawn(async move {
            let p = e1.adquirir_servir().await;
            tx_serv.send("servir").unwrap();
            p
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let e2 = Arc::clone(&esc);
        let tx_ing = tx.clone();
        let ingestao_espera = tokio::spawn(async move {
            let p = e2.adquirir_ingestao().await;
            tx_ing.send("ingestao").unwrap();
            p
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(esc.metricas().servicos_esperando, 1);
        assert_eq!(esc.metricas().ingestoes_esperando, 1);

        let mut it = ingestoes.into_iter();
        drop(it.next());
        let primeiro = timeout(Duration::from_secs(1), rx.recv()).await.unwrap().unwrap();
        assert_eq!(primeiro, "ingestao", "Ingestão fura a fila do Servir nos slots compartilhados");
        drop(it.next());
        let segundo = timeout(Duration::from_secs(1), rx.recv()).await.unwrap().unwrap();
        assert_eq!(segundo, "servir");
        let _ = (servir_espera.await.unwrap(), ingestao_espera.await.unwrap());
    }

    #[tokio::test]
    async fn espera_cancelada_nao_vaza_slot() {
        let esc = EscalonadorIo::novo(4);
        let _a = esc.adquirir_ingestao().await;
        let _b = esc.adquirir_ingestao().await;
        let _c = esc.adquirir_ingestao().await;
        let e = Arc::clone(&esc);
        let espera = tokio::spawn(async move { e.adquirir_ingestao().await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        espera.abort();
        let _ = espera.await;
        drop(_a);
        let nova = timeout(Duration::from_millis(200), esc.adquirir_ingestao()).await.unwrap();
        drop(nova);
        assert_eq!(esc.metricas().ingestoes_ativas, 2);
    }
}
