//! Acesso **serializado** ao chaveiro do sistema operacional (hotfix v0.7.1).
//!
//! ## Por que existe
//!
//! Até a v0.7.0 cada leitura/gravação no chaveiro abria uma conexão D-Bus nova (e uma thread do zbus)
//! e, quando a coleção padrão estava trancada, chamava `Unlock` → `Prompt` sem timeout. Ao estourar o
//! timeout a thread órfã ficava para sempre segurando o socket no `dbus-broker`; o laço de
//! reconexão da Rede Pessoal repetia isso a cada 5s até estourar 1024 FDs e derrubar a sessão Linux.
//!
//! ## Garantias deste módulo
//!
//! - **Uma única thread** (`atelier-chaveiro`) executa 100% das chamadas ao chaveiro do SO, tanto da
//!   Rede Pessoal (`rede/chaveiro.rs`) quanto do cofre (`cofre.rs`). Nenhuma thread por chamada.
//! - Fila **limitada**: se o trabalhador está ocupado há mais que um tempo curto, ou a fila está
//!   cheia, a chamada falha na hora com [`ErroSo::Ocupado`]. Nunca empilha threads nem conexões.
//! - No Linux a thread mantém **uma única** conexão `secret_service::blocking::SecretService`,
//!   refeita só quando o barramento cai, e **nunca** chama `unlock()`/`Prompt`: item ou coleção
//!   trancados viram [`ErroSo::Trancado`] imediatamente. O usuário destranca o chaveiro por fora.
//! - Windows e macOS continuam com `keyring::Entry`, dentro da mesma thread.
//! - [`Disjuntor`]: cache negativo com backoff exponencial (30s → 60s → 120s → 300s) para os
//!   consumidores não martelarem um chaveiro trancado ou fora do ar.

use std::collections::HashMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Texto estável do erro de chaveiro trancado (os consumidores o reconhecem por ele).
pub const MSG_TRANCADO: &str =
    "chaveiro do sistema trancado; desbloqueie a coleção padrão do chaveiro";

/// Espera máxima de quem chama por uma resposta do trabalhador.
const TIMEOUT_CHAMADA: Duration = Duration::from_secs(12);
/// Se uma única operação já ocupa o trabalhador há mais que isto, novas chamadas falham na hora.
const LIMITE_OCUPADO: Duration = Duration::from_secs(5);
/// Pedidos que podem esperar na fila (além do que está executando).
const CAPACIDADE_FILA: usize = 4;

/// Degraus do cache negativo: 30s → 60s → 120s → 300s (teto de 5 minutos).
pub const PASSOS_DISJUNTOR: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(300),
];

/// Atributo `application` gravado pelo `keyring 3.6.3` (mantido para interoperar com itens antigos).
#[cfg(any(target_os = "linux", test))]
const APLICACAO_KEYRING: &str = "rust-keyring";
/// Versão do `keyring` cujo rótulo de item reproduzimos.
#[cfg(any(target_os = "linux", test))]
const VERSAO_KEYRING: &str = "3.6.3";

// ---------- erro ----------

/// Falha de uma operação no chaveiro do SO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErroSo {
    /// Item ou coleção padrão trancados. Nada foi tentado para destrancar (sem prompt).
    Trancado,
    /// O trabalhador está ocupado ou a fila está cheia: falha imediata, sem empilhar nada.
    Ocupado,
    /// Serviço ausente, barramento caído, tempo esgotado ou erro da plataforma.
    Indisponivel(String),
}

impl fmt::Display for ErroSo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErroSo::Trancado => f.write_str(MSG_TRANCADO),
            ErroSo::Ocupado => f.write_str(
                "chaveiro do sistema ocupado (outra operação ainda não terminou); tente de novo mais tarde",
            ),
            ErroSo::Indisponivel(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ErroSo {}

pub type ResSo<T> = Result<T, ErroSo>;

// ---------- contrato do acesso ----------

/// Operações do chaveiro do SO. Implementado pelo trabalhador real e por falsos nos testes.
pub trait ChaveiroSo: Send + Sync {
    fn ler(&self, servico: &str, conta: &str) -> ResSo<Option<Vec<u8>>>;
    fn gravar(&self, servico: &str, conta: &str, segredo: &[u8]) -> ResSo<()>;
    /// Idempotente: item inexistente é sucesso.
    fn apagar(&self, servico: &str, conta: &str) -> ResSo<()>;
    /// `Ok` somente se o chaveiro está acessível **e destrancado**.
    fn diagnosticar(&self) -> ResSo<()>;
}

/// Backend executado dentro da thread dedicada (por isso não precisa ser `Send`).
pub trait BackendSo {
    fn ler(&mut self, servico: &str, conta: &str) -> ResSo<Option<Vec<u8>>>;
    fn gravar(&mut self, servico: &str, conta: &str, segredo: &[u8]) -> ResSo<()>;
    fn apagar(&mut self, servico: &str, conta: &str) -> ResSo<()>;
    fn diagnosticar(&mut self) -> ResSo<()>;
    /// Chamado depois de um pânico numa operação: descarta qualquer conexão em cache.
    fn reiniciar(&mut self) {}
}

// ---------- trabalhador ----------

enum Operacao {
    Ler { servico: String, conta: String },
    Gravar { servico: String, conta: String, segredo: Vec<u8> },
    Apagar { servico: String, conta: String },
    Diagnosticar,
}

enum Resposta {
    Leitura(Option<Vec<u8>>),
    Feito,
}

struct Pedido {
    op: Operacao,
    /// Depois disto quem chamou já desistiu: o trabalhador descarta o pedido sem executar.
    prazo: Instant,
    resp: SyncSender<ResSo<Resposta>>,
}

/// Limites do trabalhador (ajustáveis nos testes).
#[derive(Debug, Clone, Copy)]
pub struct ConfigTrabalhador {
    pub capacidade_fila: usize,
    pub timeout_chamada: Duration,
    pub limite_ocupado: Duration,
}

impl Default for ConfigTrabalhador {
    fn default() -> Self {
        Self {
            capacidade_fila: CAPACIDADE_FILA,
            timeout_chamada: TIMEOUT_CHAMADA,
            limite_ocupado: LIMITE_OCUPADO,
        }
    }
}

/// Fila + thread dedicada que serializa o acesso ao chaveiro do SO.
pub struct TrabalhadorSo {
    tx: SyncSender<Pedido>,
    ocupado_desde: Arc<Mutex<Option<Instant>>>,
    threads_criadas: Arc<AtomicUsize>,
    cfg: ConfigTrabalhador,
}

impl TrabalhadorSo {
    /// Cria o trabalhador e sua única thread. `fabrica` constrói o backend **dentro** da thread.
    pub fn novo<B: BackendSo + 'static>(
        nome: &str,
        cfg: ConfigTrabalhador,
        fabrica: impl FnOnce() -> B + Send + 'static,
    ) -> Self {
        let (tx, rx) = sync_channel::<Pedido>(cfg.capacidade_fila);
        let ocupado_desde: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let threads_criadas = Arc::new(AtomicUsize::new(0));
        let ocupado = Arc::clone(&ocupado_desde);
        let spawn = std::thread::Builder::new().name(nome.to_string()).spawn(move || {
            let mut backend = fabrica();
            while let Ok(pedido) = rx.recv() {
                if Instant::now() >= pedido.prazo {
                    continue; // quem chamou já desistiu; não executa pedido velho
                }
                *ocupado.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                let res = catch_unwind(AssertUnwindSafe(|| executar_op(&mut backend, pedido.op)))
                    .unwrap_or_else(|_| {
                        backend.reiniciar();
                        Err(ErroSo::Indisponivel(
                            "falha interna ao acessar o chaveiro do sistema".into(),
                        ))
                    });
                *ocupado.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let _ = pedido.resp.send(res);
            }
        });
        if spawn.is_ok() {
            threads_criadas.fetch_add(1, Ordering::SeqCst);
        }
        // Se a thread não subiu, `rx` foi solto junto com a closure: toda chamada vira erro imediato.
        Self {
            tx,
            ocupado_desde,
            threads_criadas,
            cfg,
        }
    }

    /// Quantas threads este trabalhador criou na vida (sempre 1).
    pub fn threads_criadas(&self) -> usize {
        self.threads_criadas.load(Ordering::SeqCst)
    }

    fn executar(&self, op: Operacao) -> ResSo<Resposta> {
        let ocupado_ha = self
            .ocupado_desde
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|t| t.elapsed());
        if ocupado_ha.is_some_and(|d| d > self.cfg.limite_ocupado) {
            return Err(ErroSo::Ocupado);
        }
        let (resp_tx, resp_rx) = sync_channel(1);
        let pedido = Pedido {
            op,
            prazo: Instant::now() + self.cfg.timeout_chamada,
            resp: resp_tx,
        };
        match self.tx.try_send(pedido) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return Err(ErroSo::Ocupado),
            Err(TrySendError::Disconnected(_)) => {
                return Err(ErroSo::Indisponivel(
                    "a thread do chaveiro do sistema não está em execução".into(),
                ));
            }
        }
        match resp_rx.recv_timeout(self.cfg.timeout_chamada) {
            Ok(res) => res,
            Err(RecvTimeoutError::Timeout) => Err(ErroSo::Indisponivel(format!(
                "tempo esgotado ({}s) aguardando resposta do chaveiro do sistema",
                self.cfg.timeout_chamada.as_secs().max(1)
            ))),
            Err(RecvTimeoutError::Disconnected) => Err(ErroSo::Indisponivel(
                "a thread do chaveiro do sistema encerrou inesperadamente".into(),
            )),
        }
    }
}

fn executar_op<B: BackendSo>(backend: &mut B, op: Operacao) -> ResSo<Resposta> {
    match op {
        Operacao::Ler { servico, conta } => backend.ler(&servico, &conta).map(Resposta::Leitura),
        Operacao::Gravar { servico, conta, segredo } => backend
            .gravar(&servico, &conta, &segredo)
            .map(|()| Resposta::Feito),
        Operacao::Apagar { servico, conta } => {
            backend.apagar(&servico, &conta).map(|()| Resposta::Feito)
        }
        Operacao::Diagnosticar => backend.diagnosticar().map(|()| Resposta::Feito),
    }
}

impl ChaveiroSo for TrabalhadorSo {
    fn ler(&self, servico: &str, conta: &str) -> ResSo<Option<Vec<u8>>> {
        match self.executar(Operacao::Ler {
            servico: servico.into(),
            conta: conta.into(),
        })? {
            Resposta::Leitura(v) => Ok(v),
            Resposta::Feito => Ok(None),
        }
    }

    fn gravar(&self, servico: &str, conta: &str, segredo: &[u8]) -> ResSo<()> {
        self.executar(Operacao::Gravar {
            servico: servico.into(),
            conta: conta.into(),
            segredo: segredo.to_vec(),
        })
        .map(|_| ())
    }

    fn apagar(&self, servico: &str, conta: &str) -> ResSo<()> {
        self.executar(Operacao::Apagar {
            servico: servico.into(),
            conta: conta.into(),
        })
        .map(|_| ())
    }

    fn diagnosticar(&self) -> ResSo<()> {
        self.executar(Operacao::Diagnosticar).map(|_| ())
    }
}

static TRABALHADOR_GLOBAL: LazyLock<TrabalhadorSo> = LazyLock::new(|| {
    TrabalhadorSo::novo(
        "atelier-chaveiro",
        ConfigTrabalhador::default(),
        BackendReal::novo,
    )
});

/// Acesso ao trabalhador único do processo (use este em produção).
#[derive(Debug, Clone, Copy, Default)]
pub struct ChaveiroSoGlobal;

impl ChaveiroSo for ChaveiroSoGlobal {
    fn ler(&self, servico: &str, conta: &str) -> ResSo<Option<Vec<u8>>> {
        TRABALHADOR_GLOBAL.ler(servico, conta)
    }
    fn gravar(&self, servico: &str, conta: &str, segredo: &[u8]) -> ResSo<()> {
        TRABALHADOR_GLOBAL.gravar(servico, conta, segredo)
    }
    fn apagar(&self, servico: &str, conta: &str) -> ResSo<()> {
        TRABALHADOR_GLOBAL.apagar(servico, conta)
    }
    fn diagnosticar(&self) -> ResSo<()> {
        TRABALHADOR_GLOBAL.diagnosticar()
    }
}

// ---------- disjuntor (cache negativo com backoff) ----------

/// Teto do backoff quando o chaveiro está só trancado (`ErroSo::Trancado`).
pub const TETO_TRANCADO: Duration = Duration::from_secs(60);

#[derive(Default)]
struct EstadoDisjuntor {
    falhas: u32,
    aberto_ate: Option<Instant>,
    erro: Option<String>,
}

/// Cache negativo: depois de uma falha, bloqueia novas tentativas por 30s, 60s, 120s e 300s (teto).
pub struct Disjuntor {
    passos: Vec<Duration>,
    estado: Mutex<EstadoDisjuntor>,
}

impl Default for Disjuntor {
    fn default() -> Self {
        Self::com_passos(&PASSOS_DISJUNTOR)
    }
}

impl Disjuntor {
    pub fn novo() -> Self {
        Self::default()
    }

    pub fn com_passos(passos: &[Duration]) -> Self {
        assert!(!passos.is_empty(), "o disjuntor precisa de ao menos um degrau");
        Self {
            passos: passos.to_vec(),
            estado: Mutex::new(EstadoDisjuntor::default()),
        }
    }

    fn estado(&self) -> std::sync::MutexGuard<'_, EstadoDisjuntor> {
        self.estado.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Mensagem do erro cacheado enquanto o disjuntor está aberto; `None` se pode tentar.
    pub fn bloqueio(&self) -> Option<String> {
        let g = self.estado();
        match g.aberto_ate {
            Some(ate) if Instant::now() < ate => Some(g.erro.clone().unwrap_or_default()),
            _ => None,
        }
    }

    /// Quanto falta para o disjuntor fechar (para logs e testes).
    pub fn restante(&self) -> Option<Duration> {
        let g = self.estado();
        g.aberto_ate
            .and_then(|ate| ate.checked_duration_since(Instant::now()))
            .filter(|d| !d.is_zero())
    }

    /// Registra uma falha grave (transporte/daemon): 30s → 60s → 120s → 300s. Falhas dentro de uma janela já
    /// aberta não escalam o backoff.
    pub fn registrar_falha(&self, mensagem: String) {
        self.registrar_falha_com_teto(mensagem, None);
    }

    /// Falha do chaveiro, escolhendo o teto pelo erro: `Trancado` não passa de 60s (30s → 60s → 60s), porque a
    /// sondagem é barata (uma conexão D-Bus reaproveitada, sem prompt) e o Warp/Cofre se recuperam em até 1 minuto
    /// depois que o Paulo destranca. Os demais erros seguem a escada inteira.
    pub fn registrar_falha_de(&self, erro: &ErroSo, mensagem: String) {
        let teto = matches!(erro, ErroSo::Trancado).then_some(TETO_TRANCADO);
        self.registrar_falha_com_teto(mensagem, teto);
    }

    /// Como `registrar_falha`, com um teto opcional para o degrau.
    pub fn registrar_falha_com_teto(&self, mensagem: String, teto: Option<Duration>) {
        let mut g = self.estado();
        let agora = Instant::now();
        if g.aberto_ate.is_some_and(|ate| agora < ate) {
            g.erro = Some(mensagem);
            return;
        }
        g.falhas = g.falhas.saturating_add(1);
        let indice = (g.falhas as usize - 1).min(self.passos.len() - 1);
        let mut espera = self.passos[indice];
        if let Some(t) = teto {
            espera = espera.min(t);
        }
        g.aberto_ate = Some(agora + espera);
        g.erro = Some(mensagem);
    }

    /// Só para testes de outros módulos: expira a janela aberta sem zerar a contagem de falhas.
    #[cfg(test)]
    pub(crate) fn resetar_janela_para_teste(&self) {
        self.estado().aberto_ate = Some(Instant::now() - Duration::from_millis(1));
    }

    /// O chaveiro respondeu: fecha o disjuntor e zera o backoff.
    pub fn registrar_sucesso(&self) {
        *self.estado() = EstadoDisjuntor::default();
    }

    /// Libera uma nova tentativa já (usuário destrancou o chaveiro e pediu para tentar de novo).
    pub fn resetar(&self) {
        self.registrar_sucesso();
    }
}

// ---------- lógica do Secret Service (Linux), independente do transporte ----------

/// Item do Secret Service visto pela lógica de leitura/gravação. **Sem `unlock`:** é proposital.
#[cfg(any(target_os = "linux", test))]
pub(crate) trait ItemSs {
    fn trancado(&self) -> ResSo<bool>;
    fn segredo(&self) -> ResSo<Vec<u8>>;
    fn definir_segredo(&self, segredo: &[u8]) -> ResSo<()>;
    fn apagar(&self) -> ResSo<()>;
}

/// Serviço Secret Service visto pela lógica. Nenhum método destranca ou abre prompt.
#[cfg(any(target_os = "linux", test))]
pub(crate) trait ServicoSs {
    /// Busca em todas as coleções: `(desbloqueados, trancados)`.
    #[allow(clippy::type_complexity)]
    fn buscar(
        &self,
        atributos: &HashMap<&str, &str>,
    ) -> ResSo<(Vec<Box<dyn ItemSs + '_>>, Vec<Box<dyn ItemSs + '_>>)>;
    /// Busca na coleção padrão e entrega os itens a `f`. `false` se não existe coleção padrão.
    fn na_padrao(
        &self,
        atributos: &HashMap<&str, &str>,
        f: &mut dyn FnMut(Vec<Box<dyn ItemSs + '_>>) -> ResSo<()>,
    ) -> ResSo<bool>;
    /// `Some(trancada)` da coleção padrão; `None` se ela não existe.
    fn padrao_trancada(&self) -> ResSo<Option<bool>>;
    fn criar_na_padrao(
        &self,
        rotulo: &str,
        atributos: &HashMap<&str, &str>,
        segredo: &[u8],
    ) -> ResSo<()>;
}

/// Atributos de busca. Itens do `keyring 3.6.3` têm `target = "default"`; os do `keyring` 1.x não têm
/// `target` (busca legada, restrita à coleção padrão, só se a primeira não achar nada).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn atributos_busca<'a>(
    servico: &'a str,
    conta: &'a str,
    com_target: bool,
) -> HashMap<&'a str, &'a str> {
    let mut m = HashMap::new();
    if com_target {
        m.insert("target", "default");
    }
    m.insert("service", servico);
    m.insert("username", conta);
    m
}

/// Atributos de criação idênticos aos do `keyring 3.6.3` (`SsCredential::new_with_target`).
#[cfg(any(target_os = "linux", test))]
pub(crate) fn atributos_criacao<'a>(servico: &'a str, conta: &'a str) -> HashMap<&'a str, &'a str> {
    let mut m = atributos_busca(servico, conta, true);
    m.insert("application", APLICACAO_KEYRING);
    m
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn rotulo_item(servico: &str, conta: &str) -> String {
    format!("{conta}@{servico}:default (keyring v{VERSAO_KEYRING})")
}

/// Quantos itens casaram: os desbloqueados recebem a ação; os trancados são só contados.
#[cfg(any(target_os = "linux", test))]
struct Achados {
    aplicados: usize,
    trancados: usize,
}

/// Aplica `acao` a cada item desbloqueado de `servico`/`conta`. **Nunca destranca nada.**
#[cfg(any(target_os = "linux", test))]
fn aplicar<S: ServicoSs>(
    s: &S,
    servico: &str,
    conta: &str,
    acao: &mut dyn FnMut(&dyn ItemSs) -> ResSo<()>,
) -> ResSo<Achados> {
    let (desbloqueados, trancados) = s.buscar(&atributos_busca(servico, conta, true))?;
    if !desbloqueados.is_empty() || !trancados.is_empty() {
        for item in &desbloqueados {
            acao(item.as_ref())?;
        }
        return Ok(Achados {
            aplicados: desbloqueados.len(),
            trancados: trancados.len(),
        });
    }
    // Fallback legado: itens sem `target` na coleção padrão (só se a busca completa não achou nada).
    let mut achados = Achados {
        aplicados: 0,
        trancados: 0,
    };
    s.na_padrao(&atributos_busca(servico, conta, false), &mut |itens| {
        for item in &itens {
            if item.trancado()? {
                achados.trancados += 1;
            } else {
                acao(item.as_ref())?;
                achados.aplicados += 1;
            }
        }
        Ok(())
    })?;
    Ok(achados)
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn ler_ss<S: ServicoSs>(s: &S, servico: &str, conta: &str) -> ResSo<Option<Vec<u8>>> {
    let mut lido: Option<Vec<u8>> = None;
    let achados = aplicar(s, servico, conta, &mut |item| {
        if lido.is_none() {
            lido = Some(item.segredo()?);
        }
        Ok(())
    })?;
    if lido.is_some() {
        return Ok(lido);
    }
    if achados.trancados > 0 {
        return Err(ErroSo::Trancado); // sem item.unlock(): nunca abre prompt
    }
    // Nada achado: com a coleção padrão trancada não dá para afirmar que o item não existe.
    match s.padrao_trancada()? {
        Some(true) => Err(ErroSo::Trancado),
        _ => Ok(None),
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn gravar_ss<S: ServicoSs>(
    s: &S,
    servico: &str,
    conta: &str,
    segredo: &[u8],
) -> ResSo<()> {
    // Como o keyring: atualiza o item existente em vez de criar outro.
    let achados = aplicar(s, servico, conta, &mut |item| item.definir_segredo(segredo))?;
    if achados.aplicados > 0 {
        return Ok(());
    }
    if achados.trancados > 0 {
        return Err(ErroSo::Trancado);
    }
    match s.padrao_trancada()? {
        None => Err(ErroSo::Indisponivel(
            "não há coleção padrão no chaveiro do sistema; crie uma (ex.: Senhas e Chaves/Seahorse)".into(),
        )),
        Some(true) => Err(ErroSo::Trancado),
        Some(false) => s.criar_na_padrao(
            &rotulo_item(servico, conta),
            &atributos_criacao(servico, conta),
            segredo,
        ),
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn apagar_ss<S: ServicoSs>(s: &S, servico: &str, conta: &str) -> ResSo<()> {
    let achados = aplicar(s, servico, conta, &mut |item| item.apagar())?;
    if achados.aplicados > 0 {
        return Ok(());
    }
    if achados.trancados > 0 {
        return Err(ErroSo::Trancado);
    }
    match s.padrao_trancada()? {
        Some(true) => Err(ErroSo::Trancado),
        _ => Ok(()),
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn diagnosticar_ss<S: ServicoSs>(s: &S) -> ResSo<()> {
    match s.padrao_trancada()? {
        Some(true) => Err(ErroSo::Trancado),
        Some(false) => Ok(()),
        None => Err(ErroSo::Indisponivel(
            "não há coleção padrão no chaveiro do sistema (Secret Service)".into(),
        )),
    }
}

// ---------- backend real: Linux (Secret Service, uma conexão reutilizada) ----------

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use secret_service::blocking::{Item, SecretService};
    use secret_service::{EncryptionType, Error as ErroSs};
    use std::cell::Cell;

    /// Conexão D-Bus única, criada sob demanda e refeita só quando o barramento cai.
    pub(super) struct BackendReal {
        ss: Option<SecretService<'static>>,
    }

    impl BackendReal {
        pub(super) fn novo() -> Self {
            Self { ss: None }
        }

        fn com_servico<T>(&mut self, f: impl FnOnce(&ServicoReal<'_>) -> ResSo<T>) -> ResSo<T> {
            if self.ss.is_none() {
                let ss = SecretService::connect(EncryptionType::Dh).map_err(|e| {
                    ErroSo::Indisponivel(format!("não foi possível conectar ao Secret Service: {e}"))
                })?;
                self.ss = Some(ss);
            }
            let queda = Cell::new(false);
            let servico = ServicoReal {
                ss: self.ss.as_ref().expect("conexão criada acima"),
                queda: &queda,
            };
            let res = f(&servico);
            if queda.get() {
                self.ss = None; // barramento caiu: a próxima chamada reconecta (uma vez)
            }
            res
        }
    }

    struct ServicoReal<'a> {
        ss: &'a SecretService<'static>,
        queda: &'a Cell<bool>,
    }

    impl ServicoReal<'_> {
        fn mapear(&self, e: ErroSs) -> ErroSo {
            match e {
                ErroSs::Locked | ErroSs::Prompt => ErroSo::Trancado,
                ErroSs::NoResult => ErroSo::Indisponivel(
                    "o Secret Service não devolveu o objeto pedido".into(),
                ),
                outro => {
                    self.queda.set(true);
                    ErroSo::Indisponivel(format!("falha no Secret Service: {outro}"))
                }
            }
        }
    }

    fn embrulhar<'x>(v: Vec<Item<'x>>, queda: &'x Cell<bool>) -> Vec<Box<dyn ItemSs + 'x>> {
        v.into_iter()
            .map(|item| Box::new(ItemReal { item, queda }) as Box<dyn ItemSs + 'x>)
            .collect()
    }

    struct ItemReal<'a> {
        item: Item<'a>,
        queda: &'a Cell<bool>,
    }

    impl ItemReal<'_> {
        fn mapear(&self, e: ErroSs) -> ErroSo {
            match e {
                ErroSs::Locked | ErroSs::Prompt => ErroSo::Trancado,
                outro => {
                    self.queda.set(true);
                    ErroSo::Indisponivel(format!("falha no Secret Service: {outro}"))
                }
            }
        }
    }

    impl ItemSs for ItemReal<'_> {
        fn trancado(&self) -> ResSo<bool> {
            self.item.is_locked().map_err(|e| self.mapear(e))
        }
        fn segredo(&self) -> ResSo<Vec<u8>> {
            self.item.get_secret().map_err(|e| self.mapear(e))
        }
        fn definir_segredo(&self, segredo: &[u8]) -> ResSo<()> {
            self.item
                .set_secret(segredo, "text/plain")
                .map_err(|e| self.mapear(e))
        }
        fn apagar(&self) -> ResSo<()> {
            self.item.delete().map_err(|e| self.mapear(e))
        }
    }

    impl ServicoSs for ServicoReal<'_> {
        fn buscar(
            &self,
            atributos: &HashMap<&str, &str>,
        ) -> ResSo<(Vec<Box<dyn ItemSs + '_>>, Vec<Box<dyn ItemSs + '_>>)> {
            let r = self
                .ss
                .search_items(atributos.clone())
                .map_err(|e| self.mapear(e))?;
            let queda = self.queda;
            Ok((
                embrulhar(r.unlocked, queda),
                embrulhar(r.locked, queda),
            ))
        }

        fn na_padrao(
            &self,
            atributos: &HashMap<&str, &str>,
            f: &mut dyn FnMut(Vec<Box<dyn ItemSs + '_>>) -> ResSo<()>,
        ) -> ResSo<bool> {
            let colecao = match self.ss.get_default_collection() {
                Ok(c) => c,
                Err(ErroSs::NoResult) => return Ok(false),
                Err(e) => return Err(self.mapear(e)),
            };
            let itens = colecao
                .search_items(atributos.clone())
                .map_err(|e| self.mapear(e))?;
            let queda = self.queda;
            f(embrulhar(itens, queda))?;
            Ok(true)
        }

        fn padrao_trancada(&self) -> ResSo<Option<bool>> {
            match self.ss.get_default_collection() {
                Ok(c) => c.is_locked().map(Some).map_err(|e| self.mapear(e)),
                Err(ErroSs::NoResult) => Ok(None),
                Err(e) => Err(self.mapear(e)),
            }
        }

        fn criar_na_padrao(
            &self,
            rotulo: &str,
            atributos: &HashMap<&str, &str>,
            segredo: &[u8],
        ) -> ResSo<()> {
            let colecao = self.ss.get_default_collection().map_err(|e| self.mapear(e))?;
            colecao
                .create_item(rotulo, atributos.clone(), segredo, true, "text/plain")
                .map(|_| ())
                .map_err(|e| self.mapear(e))
        }
    }

    impl BackendSo for BackendReal {
        fn ler(&mut self, servico: &str, conta: &str) -> ResSo<Option<Vec<u8>>> {
            self.com_servico(|s| ler_ss(s, servico, conta))
        }
        fn gravar(&mut self, servico: &str, conta: &str, segredo: &[u8]) -> ResSo<()> {
            self.com_servico(|s| gravar_ss(s, servico, conta, segredo))
        }
        fn apagar(&mut self, servico: &str, conta: &str) -> ResSo<()> {
            self.com_servico(|s| apagar_ss(s, servico, conta))
        }
        fn diagnosticar(&mut self) -> ResSo<()> {
            self.com_servico(|s| diagnosticar_ss(s))
        }
        fn reiniciar(&mut self) {
            self.ss = None;
        }
    }
}

// ---------- backend real: Windows e macOS (keyring::Entry na mesma thread) ----------

#[cfg(not(target_os = "linux"))]
mod nao_linux {
    use super::*;

    /// Entrada usada só para sondar o chaveiro (ler item inexistente).
    const SERVICO_DIAGNOSTICO: &str = "atelier-rede";
    const CONTA_DIAGNOSTICO: &str = "__diagnostico_atelier_rede__";

    pub(super) struct BackendReal;

    impl BackendReal {
        pub(super) fn novo() -> Self {
            Self
        }
    }

    fn mapear(e: keyring::Error) -> ErroSo {
        match e {
            keyring::Error::NoStorageAccess(_) => ErroSo::Trancado,
            outro => ErroSo::Indisponivel(format!("falha no chaveiro do sistema: {outro}")),
        }
    }

    fn entrada(servico: &str, conta: &str) -> ResSo<keyring::Entry> {
        keyring::Entry::new(servico, conta).map_err(mapear)
    }

    impl BackendSo for BackendReal {
        fn ler(&mut self, servico: &str, conta: &str) -> ResSo<Option<Vec<u8>>> {
            match entrada(servico, conta)?.get_secret() {
                Ok(b) => Ok(Some(b)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(mapear(e)),
            }
        }
        fn gravar(&mut self, servico: &str, conta: &str, segredo: &[u8]) -> ResSo<()> {
            entrada(servico, conta)?.set_secret(segredo).map_err(mapear)
        }
        fn apagar(&mut self, servico: &str, conta: &str) -> ResSo<()> {
            match entrada(servico, conta)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(mapear(e)),
            }
        }
        fn diagnosticar(&mut self) -> ResSo<()> {
            self.ler(SERVICO_DIAGNOSTICO, CONTA_DIAGNOSTICO).map(|_| ())
        }
    }
}

#[cfg(target_os = "linux")]
use linux::BackendReal;
#[cfg(not(target_os = "linux"))]
use nao_linux::BackendReal;

// ---------- testes ----------

#[cfg(test)]
mod testes {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;

    /// Backend falso: conta chamadas, mede concorrência dentro do backend e pode atrasar/travar.
    #[derive(Default)]
    struct EstadoFalso {
        chamadas: AtomicUsize,
        dentro: AtomicUsize,
        max_dentro: AtomicUsize,
        trava: AtomicBool,
    }

    struct BackendFalso {
        estado: Arc<EstadoFalso>,
        atraso: Duration,
        resposta: ResSo<Option<Vec<u8>>>,
    }

    impl BackendFalso {
        fn passar(&self) -> ResSo<Option<Vec<u8>>> {
            self.estado.chamadas.fetch_add(1, Ordering::SeqCst);
            let n = self.estado.dentro.fetch_add(1, Ordering::SeqCst) + 1;
            self.estado.max_dentro.fetch_max(n, Ordering::SeqCst);
            let ate = Instant::now() + self.atraso;
            while Instant::now() < ate || self.estado.trava.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            self.estado.dentro.fetch_sub(1, Ordering::SeqCst);
            self.resposta.clone()
        }
    }

    impl BackendSo for BackendFalso {
        fn ler(&mut self, _: &str, _: &str) -> ResSo<Option<Vec<u8>>> {
            self.passar()
        }
        fn gravar(&mut self, _: &str, _: &str, _: &[u8]) -> ResSo<()> {
            self.passar().map(|_| ())
        }
        fn apagar(&mut self, _: &str, _: &str) -> ResSo<()> {
            self.passar().map(|_| ())
        }
        fn diagnosticar(&mut self) -> ResSo<()> {
            self.passar().map(|_| ())
        }
    }

    fn trabalhador_falso(
        cfg: ConfigTrabalhador,
        atraso: Duration,
        resposta: ResSo<Option<Vec<u8>>>,
    ) -> (TrabalhadorSo, Arc<EstadoFalso>) {
        let estado = Arc::new(EstadoFalso::default());
        let e2 = Arc::clone(&estado);
        let t = TrabalhadorSo::novo("atelier-chaveiro-teste", cfg, move || BackendFalso {
            estado: e2,
            atraso,
            resposta,
        });
        (t, estado)
    }

    #[test]
    fn vinte_chamadas_paralelas_entram_uma_por_vez_sem_criar_threads_nem_travar() {
        let cfg = ConfigTrabalhador {
            capacidade_fila: 2,
            timeout_chamada: Duration::from_secs(10),
            limite_ocupado: Duration::from_secs(5),
        };
        let (t, estado) = trabalhador_falso(cfg, Duration::from_millis(120), Ok(Some(vec![1])));
        let t = Arc::new(t);
        let largada = Arc::new(Barrier::new(20));
        let mut hs = Vec::new();
        for _ in 0..20 {
            let t = Arc::clone(&t);
            let largada = Arc::clone(&largada);
            hs.push(std::thread::spawn(move || {
                largada.wait();
                let ini = Instant::now();
                let r = t.ler("svc", "conta");
                (r, ini.elapsed())
            }));
        }
        let resultados: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();

        assert_eq!(estado.max_dentro.load(Ordering::SeqCst), 1, "só 1 chamada por vez no backend");
        assert_eq!(t.threads_criadas(), 1, "nenhuma thread extra além da dedicada");
        let ocupados: Vec<_> = resultados
            .iter()
            .filter(|(r, _)| matches!(r, Err(ErroSo::Ocupado)))
            .collect();
        assert!(!ocupados.is_empty(), "o excedente deve falhar com Ocupado");
        assert!(
            ocupados.iter().all(|(_, d)| *d < Duration::from_millis(100)),
            "as excedentes voltam rápido, sem esperar o backend"
        );
        // fila 2 + 1 executando (+ no máximo algumas que entraram depois que a fila andou)
        let chamadas = estado.chamadas.load(Ordering::SeqCst);
        assert!(chamadas <= 20 - ocupados.len(), "ocupados não chegam ao backend");
        assert!(resultados.iter().any(|(r, _)| matches!(r, Ok(Some(_)))));
    }

    #[test]
    fn trabalhador_travado_faz_novas_chamadas_falharem_na_hora_e_pedidos_velhos_nao_executam() {
        let cfg = ConfigTrabalhador {
            capacidade_fila: 4,
            timeout_chamada: Duration::from_millis(300),
            limite_ocupado: Duration::from_millis(60),
        };
        let (t, estado) = trabalhador_falso(cfg, Duration::ZERO, Ok(None));
        estado.trava.store(true, Ordering::SeqCst);
        let t = Arc::new(t);

        let t1 = Arc::clone(&t);
        let primeira = std::thread::spawn(move || t1.ler("svc", "a"));
        std::thread::sleep(Duration::from_millis(120)); // passa de limite_ocupado
        let ini = Instant::now();
        let r = t.ler("svc", "b");
        assert_eq!(r, Err(ErroSo::Ocupado));
        assert!(ini.elapsed() < Duration::from_millis(50), "falha imediata, sem esperar");

        // a primeira estoura o timeout de quem chama (não fica pendurada para sempre)
        assert!(matches!(primeira.join().unwrap(), Err(ErroSo::Indisponivel(_))));

        // destrava: pedidos cujo prazo passou não são executados
        estado.trava.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(estado.chamadas.load(Ordering::SeqCst), 1, "só a primeira chegou ao backend");
        assert_eq!(t.threads_criadas(), 1);
        assert_eq!(t.ler("svc", "c"), Ok(None), "volta a funcionar depois de destravar");
    }

    #[test]
    fn panico_no_backend_vira_erro_e_trabalhador_continua() {
        struct Panica(bool);
        impl BackendSo for Panica {
            fn ler(&mut self, _: &str, _: &str) -> ResSo<Option<Vec<u8>>> {
                if !self.0 {
                    self.0 = true;
                    panic!("boom");
                }
                Ok(Some(vec![7]))
            }
            fn gravar(&mut self, _: &str, _: &str, _: &[u8]) -> ResSo<()> {
                Ok(())
            }
            fn apagar(&mut self, _: &str, _: &str) -> ResSo<()> {
                Ok(())
            }
            fn diagnosticar(&mut self) -> ResSo<()> {
                Ok(())
            }
        }
        let t = TrabalhadorSo::novo("atelier-chaveiro-teste", ConfigTrabalhador::default(), || {
            Panica(false)
        });
        assert!(matches!(t.ler("s", "c"), Err(ErroSo::Indisponivel(_))));
        assert_eq!(t.ler("s", "c"), Ok(Some(vec![7])));
        assert_eq!(t.threads_criadas(), 1);
    }

    #[test]
    fn disjuntor_escala_30_60_120_300_e_reseta() {
        let d = Disjuntor::novo();
        assert!(d.bloqueio().is_none());
        let esperado = [30u64, 60, 120, 300, 300];
        for s in esperado {
            d.registrar_falha("trancado".into());
            let r = d.restante().expect("aberto").as_secs();
            assert!(r <= s && r + 2 >= s, "esperava ~{s}s, veio {r}s");
            assert_eq!(d.bloqueio().as_deref(), Some("trancado"));
            // expira a janela à força para a próxima falha escalar
            d.estado().aberto_ate = Some(Instant::now() - Duration::from_millis(1));
            assert!(d.bloqueio().is_none());
        }
        d.registrar_falha("x".into());
        d.resetar();
        assert!(d.bloqueio().is_none());
        d.registrar_falha("y".into());
        assert!(d.restante().unwrap().as_secs() <= 30, "depois do reset volta ao primeiro degrau");
    }

    #[test]
    fn disjuntor_erros_comuns_escalam_ate_300s() {
        let d = Disjuntor::novo();
        let comuns = [
            ErroSo::Indisponivel("bus".into()),
            ErroSo::Ocupado,
            ErroSo::Indisponivel("timeout".into()),
            ErroSo::Indisponivel("falha".into()),
            ErroSo::Ocupado,
        ];
        for (e, s) in comuns.iter().zip([30u64, 60, 120, 300, 300]) {
            d.registrar_falha_de(e, "x".into());
            let r = d.restante().expect("aberto").as_secs();
            assert!(r <= s && r + 2 >= s, "esperava ~{s}s, veio {r}s");
            d.estado().aberto_ate = Some(Instant::now() - Duration::from_millis(1));
        }
    }

    #[test]
    fn disjuntor_trancado_nunca_passa_de_60s_e_reseta_no_sucesso() {
        let d = Disjuntor::novo();
        for s in [30u64, 60, 60, 60] {
            d.registrar_falha_de(&ErroSo::Trancado, MSG_TRANCADO.into());
            let r = d.restante().expect("aberto").as_secs();
            assert!(r <= s && r + 2 >= s, "esperava ~{s}s, veio {r}s");
            d.estado().aberto_ate = Some(Instant::now() - Duration::from_millis(1));
        }
        // sucesso zera: volta ao primeiro degrau
        d.registrar_falha_de(&ErroSo::Trancado, MSG_TRANCADO.into());
        d.registrar_sucesso();
        assert!(d.bloqueio().is_none());
        d.registrar_falha_de(&ErroSo::Trancado, MSG_TRANCADO.into());
        assert!(d.restante().unwrap().as_secs() <= 30);
        // depois de falhas graves já escaladas, Trancado respeita o teto de 60s
        let d = Disjuntor::novo();
        for _ in 0..3 {
            d.registrar_falha("grave".into());
            d.estado().aberto_ate = Some(Instant::now() - Duration::from_millis(1));
        }
        d.registrar_falha_de(&ErroSo::Trancado, MSG_TRANCADO.into());
        assert!(d.restante().unwrap().as_secs() <= 60);
    }

    #[test]
    fn disjuntor_falhas_dentro_da_janela_nao_escalam() {
        let d = Disjuntor::novo();
        d.registrar_falha("a".into());
        d.registrar_falha("b".into());
        d.registrar_falha("c".into());
        assert!(d.restante().unwrap().as_secs() <= 30);
        assert_eq!(d.bloqueio().as_deref(), Some("c"));
    }

    // ----- lógica do Secret Service com um serviço falso -----

    #[derive(Default)]
    struct Log {
        segredos_lidos: AtomicUsize,
        criados: Mutex<Vec<(String, Vec<(String, String)>, Vec<u8>)>>,
        definidos: AtomicUsize,
        apagados: AtomicUsize,
    }

    struct ItemFalso {
        trancado: bool,
        segredo: Vec<u8>,
        log: Arc<Log>,
    }

    impl ItemSs for ItemFalso {
        fn trancado(&self) -> ResSo<bool> {
            Ok(self.trancado)
        }
        fn segredo(&self) -> ResSo<Vec<u8>> {
            assert!(!self.trancado, "item trancado nunca pode ter o segredo lido (exigiria unlock)");
            self.log.segredos_lidos.fetch_add(1, Ordering::SeqCst);
            Ok(self.segredo.clone())
        }
        fn definir_segredo(&self, _: &[u8]) -> ResSo<()> {
            assert!(!self.trancado, "item trancado nunca pode ser alterado");
            self.log.definidos.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn apagar(&self) -> ResSo<()> {
            assert!(!self.trancado, "item trancado nunca pode ser apagado");
            self.log.apagados.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// `(trancado, segredo)` dos itens com target e dos legados (sem target) + estado da coleção padrão.
    struct ServicoFalso {
        completo: Vec<(bool, Vec<u8>)>,
        legado: Vec<(bool, Vec<u8>)>,
        padrao: Option<bool>,
        log: Arc<Log>,
        buscas: Mutex<Vec<Vec<(String, String)>>>,
    }

    impl ServicoFalso {
        fn novo(completo: Vec<(bool, Vec<u8>)>, legado: Vec<(bool, Vec<u8>)>, padrao: Option<bool>) -> Self {
            Self {
                completo,
                legado,
                padrao,
                log: Arc::new(Log::default()),
                buscas: Mutex::new(Vec::new()),
            }
        }
        fn itens(&self, de: &[(bool, Vec<u8>)], trancado: bool) -> Vec<Box<dyn ItemSs + '_>> {
            de.iter()
                .filter(|(t, _)| *t == trancado)
                .map(|(t, s)| {
                    Box::new(ItemFalso {
                        trancado: *t,
                        segredo: s.clone(),
                        log: Arc::clone(&self.log),
                    }) as Box<dyn ItemSs + '_>
                })
                .collect()
        }
        fn anotar(&self, a: &HashMap<&str, &str>) {
            let mut v: Vec<(String, String)> =
                a.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            v.sort();
            self.buscas.lock().unwrap().push(v);
        }
    }

    impl ServicoSs for ServicoFalso {
        fn buscar(
            &self,
            a: &HashMap<&str, &str>,
        ) -> ResSo<(Vec<Box<dyn ItemSs + '_>>, Vec<Box<dyn ItemSs + '_>>)> {
            self.anotar(a);
            Ok((self.itens(&self.completo, false), self.itens(&self.completo, true)))
        }
        fn na_padrao(
            &self,
            a: &HashMap<&str, &str>,
            f: &mut dyn FnMut(Vec<Box<dyn ItemSs + '_>>) -> ResSo<()>,
        ) -> ResSo<bool> {
            self.anotar(a);
            if self.padrao.is_none() {
                return Ok(false);
            }
            let mut v = self.itens(&self.legado, false);
            v.extend(self.itens(&self.legado, true));
            f(v)?;
            Ok(true)
        }
        fn padrao_trancada(&self) -> ResSo<Option<bool>> {
            Ok(self.padrao)
        }
        fn criar_na_padrao(&self, rotulo: &str, a: &HashMap<&str, &str>, segredo: &[u8]) -> ResSo<()> {
            let mut v: Vec<(String, String)> =
                a.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            v.sort();
            self.log.criados.lock().unwrap().push((rotulo.to_string(), v, segredo.to_vec()));
            Ok(())
        }
    }

    #[test]
    fn atributos_de_busca_e_criacao_sao_os_do_keyring_3_6_3() {
        let busca = atributos_busca("atelier-rede", "perfil:meta", true);
        assert_eq!(busca.get("service"), Some(&"atelier-rede"));
        assert_eq!(busca.get("username"), Some(&"perfil:meta"));
        assert_eq!(busca.get("target"), Some(&"default"));
        assert_eq!(busca.len(), 3);

        let legado = atributos_busca("atelier-rede", "perfil:meta", false);
        assert!(!legado.contains_key("target"), "fallback legado não tem target");
        assert_eq!(legado.len(), 2);

        let criacao = atributos_criacao("atelier-rede", "perfil:meta");
        assert_eq!(criacao.get("application"), Some(&"rust-keyring"));
        assert_eq!(criacao.get("target"), Some(&"default"));
        assert_eq!(criacao.len(), 4);
        assert_eq!(
            rotulo_item("atelier-rede", "perfil:meta"),
            "perfil:meta@atelier-rede:default (keyring v3.6.3)"
        );
    }

    /// Prova contra o próprio `keyring` instalado: os atributos de um item novo são idênticos.
    #[cfg(target_os = "linux")]
    #[test]
    fn atributos_de_criacao_sao_identicos_aos_do_keyring_instalado() {
        let entry = keyring::Entry::new_with_target("default", "atelier-rede", "perfil:meta").unwrap();
        let cred = entry
            .get_credential()
            .downcast_ref::<keyring::secret_service::SsCredential>()
            .expect("backend secret-service");
        let nossos: HashMap<String, String> = atributos_criacao("atelier-rede", "perfil:meta")
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(nossos, cred.attributes);
        assert_eq!(rotulo_item("atelier-rede", "perfil:meta"), {
            // o rótulo do keyring termina com a versão da crate instalada
            cred.label.clone()
        });
    }

    #[test]
    fn ler_item_desbloqueado_devolve_o_segredo() {
        let s = ServicoFalso::novo(vec![(false, b"abc".to_vec())], vec![], Some(false));
        assert_eq!(ler_ss(&s, "svc", "c"), Ok(Some(b"abc".to_vec())));
    }

    #[test]
    fn ler_item_trancado_devolve_trancado_sem_unlock_nem_ler_segredo() {
        let s = ServicoFalso::novo(vec![(true, b"abc".to_vec())], vec![], Some(true));
        assert_eq!(ler_ss(&s, "svc", "c"), Err(ErroSo::Trancado));
        assert_eq!(s.log.segredos_lidos.load(Ordering::SeqCst), 0);
        assert_eq!(gravar_ss(&s, "svc", "c", b"x"), Err(ErroSo::Trancado));
        assert_eq!(apagar_ss(&s, "svc", "c"), Err(ErroSo::Trancado));
        assert_eq!(s.log.definidos.load(Ordering::SeqCst), 0);
        assert_eq!(s.log.apagados.load(Ordering::SeqCst), 0);
        assert!(s.log.criados.lock().unwrap().is_empty());
    }

    #[test]
    fn ler_item_legado_sem_target_e_achado_so_se_a_busca_completa_falha() {
        let s = ServicoFalso::novo(vec![], vec![(false, b"legado".to_vec())], Some(false));
        assert_eq!(ler_ss(&s, "svc", "c"), Ok(Some(b"legado".to_vec())));
        let buscas = s.buscas.lock().unwrap();
        assert_eq!(buscas.len(), 2, "busca completa e depois a legada");
        assert!(buscas[0].iter().any(|(k, v)| k == "target" && v == "default"));
        assert!(!buscas[1].iter().any(|(k, _)| k == "target"));
    }

    #[test]
    fn ler_inexistente_com_colecao_padrao_destrancada_e_none_e_trancada_e_erro() {
        let ok = ServicoFalso::novo(vec![], vec![], Some(false));
        assert_eq!(ler_ss(&ok, "svc", "c"), Ok(None));
        let trancada = ServicoFalso::novo(vec![], vec![], Some(true));
        assert_eq!(ler_ss(&trancada, "svc", "c"), Err(ErroSo::Trancado));
        let sem_padrao = ServicoFalso::novo(vec![], vec![], None);
        assert_eq!(ler_ss(&sem_padrao, "svc", "c"), Ok(None));
    }

    #[test]
    fn gravar_cria_item_com_atributos_do_keyring_e_atualiza_se_ja_existe() {
        let s = ServicoFalso::novo(vec![], vec![], Some(false));
        gravar_ss(&s, "atelier-rede", "perfil:meta", b"novo").unwrap();
        let criados = s.log.criados.lock().unwrap();
        assert_eq!(criados.len(), 1);
        let (rotulo, attrs, segredo) = &criados[0];
        assert_eq!(rotulo, "perfil:meta@atelier-rede:default (keyring v3.6.3)");
        assert_eq!(segredo, b"novo");
        for (k, v) in [
            ("application", "rust-keyring"),
            ("service", "atelier-rede"),
            ("target", "default"),
            ("username", "perfil:meta"),
        ] {
            assert!(attrs.contains(&(k.to_string(), v.to_string())), "faltou {k}={v}");
        }
        drop(criados);

        let existente = ServicoFalso::novo(vec![(false, b"velho".to_vec())], vec![], Some(false));
        gravar_ss(&existente, "svc", "c", b"novo").unwrap();
        assert_eq!(existente.log.definidos.load(Ordering::SeqCst), 1);
        assert!(existente.log.criados.lock().unwrap().is_empty(), "não duplica o item");
    }

    #[test]
    fn gravar_com_colecao_padrao_trancada_ou_ausente_falha_sem_criar() {
        let trancada = ServicoFalso::novo(vec![], vec![], Some(true));
        assert_eq!(gravar_ss(&trancada, "svc", "c", b"x"), Err(ErroSo::Trancado));
        assert!(trancada.log.criados.lock().unwrap().is_empty());
        let ausente = ServicoFalso::novo(vec![], vec![], None);
        assert!(matches!(gravar_ss(&ausente, "svc", "c", b"x"), Err(ErroSo::Indisponivel(_))));
    }

    #[test]
    fn apagar_item_desbloqueado_chama_delete_e_inexistente_e_idempotente() {
        let s = ServicoFalso::novo(vec![(false, b"a".to_vec())], vec![], Some(false));
        apagar_ss(&s, "svc", "c").unwrap();
        assert_eq!(s.log.apagados.load(Ordering::SeqCst), 1);
        let vazio = ServicoFalso::novo(vec![], vec![], Some(false));
        assert_eq!(apagar_ss(&vazio, "svc", "c"), Ok(()));
    }

    #[test]
    fn diagnostico_so_e_ok_com_colecao_padrao_destrancada() {
        assert_eq!(diagnosticar_ss(&ServicoFalso::novo(vec![], vec![], Some(false))), Ok(()));
        assert_eq!(
            diagnosticar_ss(&ServicoFalso::novo(vec![], vec![], Some(true))),
            Err(ErroSo::Trancado),
            "coleção trancada não pode dar falso positivo só porque o item não existe"
        );
        assert!(matches!(
            diagnosticar_ss(&ServicoFalso::novo(vec![], vec![], None)),
            Err(ErroSo::Indisponivel(_))
        ));
    }
}
