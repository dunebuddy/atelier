//! Servidor e cliente do Portal Remoto de Tela/Janela (#150, Fatia 1A) sobre o canal mTLS `CANAL_TELA` (`0x03`).
//!
//! **Hospedeiro** ([`ServidorTela::atender_hospedeiro`]): o `RedeGerente` entrega o stream já autenticado (mTLS +
//! `K_rede` + atestado) e a identidade do peer. A sessão:
//! 1. é **reservada já na entrada** (cota de [`MAX_SESSOES_HOSPEDEIRO`] no total e [`MAX_SESSOES_POR_DISPOSITIVO`]
//!    por dispositivo, antes de abrir a captura): kill-switch, pausa e revogação alcançam também quem está abrindo;
//! 2. espera `Abrir`, aplica a política fail-closed ([`avaliar_abertura`]) e abre o backend de captura;
//! 3. nasce em `SomenteVer`, manda `Aberta` + um quadro completo e depois só os tiles que mudaram, com no máximo
//!    [`JANELA_QUADROS_EM_VOO`] quadros sem `Ack` (nunca acumula fila);
//! 4. descarta **no servidor** toda entrada fora de `Controlar` e todo ponteiro (inclusive a roda, pela última posição
//!    pedida) dentro da área protegida da pílula;
//! 5. o laço usa `select! { biased; }`: corte → ociosidade (600 s) → decaimento (120 s) → revalidação (2 s, em
//!    `spawn_blocking`: kill-switch, opt-in, Companions, revogação, tela trancada) → entrada → captura. Leitura,
//!    escrita, captura e injeção correm fora do laço, então nenhuma delas atrasa um corte;
//! 6. a entrada vai para um *worker* bloqueante com o `cancelado` da elevação: rebaixar, decair, derrubar, kill-switch
//!    ou revogar liga o corte na hora (um `ColarTexto` para antes do próximo caractere) e depois **solta** toda tecla
//!    e botão que a sessão deixou pressionados;
//! 7. emite `tela_sessao_aberta` / `tela_modo_mudou` / `tela_sessao_encerrada` (`acao: "rede"`) para a pílula e
//!    grava auditoria local (fora da task async).
//!
//! **Cliente desktop** ([`ServidorTela::abrir_cliente`]): a ponte é registrada **antes** de discar, com um id local
//! (`ponte_id`, nunca o `sessao_id` que vem do hospedeiro), abre a sessão num `Par`, guarda um `ws_token` efêmero
//! (30 s, zerado no consumo) e faz a ponte com o WebSocket local (`/api/rede/tela/ws/{ponte_id}`): quadros binários
//! (o próprio [`QuadroTela::Quadro`] já validado: dimensões, grade e WebP) para o Canvas e comandos JSON
//! ([`ComandoWsTela`]) de volta, inclusive o `Ack` que o visor manda **depois de desenhar** (backpressure de ponta a
//! ponta).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

use super::chaveiro::CofreChavesRede;
use super::tela::{
    DirecaoTela, EventoEntradaTela, InfoMonitor, JANELA_QUADROS_EM_VOO, MAX_QUADRO_TELA_BYTES, ModoTela, QuadroTela,
    escrever_quadro_tela,
};
use super::tela_captura::{CodificadorTiles, FabricaBackendNativo, FabricaBackendTela, ProvedorTela, QuadroCodificado};
use super::tela_entrada::{ERRO_ENTRADA_CANCELADA, EstadoPressionado, InjetorEntradaTela, validar_texto_colar};
use super::tela_seguranca::{
    AreaProtegida, ArmazemConfigTela, AuditoriaTela, EstadoConfigTela, PedidoElevacaoCompanion, PeerTela, RecusaTela,
    RegistroNonces, TemposTela, avaliar_abertura, avaliar_elevacao_par, verificar_elevacao_companion,
};
use super::tipos::{ErroRede, PapelDispositivo, ResRede};
use super::transporte::{hex_minusculo, igual_tempo_constante, ler_frame};

/// Prazo para o cliente mandar `Abrir` (e para o hospedeiro responder `Aberta`).
const PRAZO_ABERTURA: Duration = Duration::from_secs(10);
/// Prazo de uma escrita no canal (cliente que não lê não prende a sessão).
const PRAZO_ESCRITA: Duration = Duration::from_secs(5);
/// Prazo de uma captura + codificação.
const PRAZO_CAPTURA: Duration = Duration::from_secs(5);
/// Prazo para o worker de entrada soltar teclas/botões ao fim da sessão.
const PRAZO_SOLTAR: Duration = Duration::from_secs(2);

/// Sessões de hospedeiro simultâneas (no total), conferido **antes** de abrir a captura.
pub const MAX_SESSOES_HOSPEDEIRO: usize = 2;
/// Sessões de hospedeiro simultâneas de um mesmo dispositivo.
pub const MAX_SESSOES_POR_DISPOSITIVO: usize = 1;
/// Quadros do cliente lidos e ainda não tratados (o leitor para de ler quando enche).
const CAPACIDADE_FILA_ENTRADA: usize = 8;
/// Orçamento de bytes lidos e ainda não tratados por sessão (o maior frame do cliente tem ~33 KiB).
pub const ORCAMENTO_ENTRADA_BYTES: usize = 4 * 1024 * 1024;
/// Mensagens para o cliente ainda não escritas (cheio = cliente não lê: a sessão cai).
const CAPACIDADE_FILA_SAIDA: usize = 8;
/// Eventos de entrada à espera do injetor (cheio = descarta).
const CAPACIDADE_FILA_INJECAO: usize = 64;
/// Validade do `ws_token` de uma ponte de cliente.
pub const TTL_WS_TOKEN: Duration = Duration::from_secs(30);

/// O que o hospedeiro precisa do `RedeGerente` (sem acoplar o servidor ao gerente).
pub trait AmbienteHospedeiroTela: Send + Sync {
    /// Kill-switch local (`preferencias.rede.controle_remoto_bloqueado`).
    fn controle_remoto_bloqueado(&self) -> bool;
    /// Revalida o peer no log de confiança (revogado/suspenso/inativo = `Err`). **Bloqueante** (catálogo SQLite).
    fn revalidar_peer(&self, device_pub: &[u8; 32]) -> Result<(), String>;
    /// Chave P-256 já fixada para o Companion (fail-closed em arquivo corrompido). **Bloqueante** (disco).
    fn chave_p256_pinada(&self, device_pub: &[u8; 32]) -> Result<Option<Vec<u8>>, String>;
    /// Evento para a tela (WebSocket `atelier:rede`).
    fn emitir(&self, ev: Value);
}

/// Identidade deste hospedeiro.
#[derive(Clone, Debug)]
pub struct IdentidadeHospedeiro {
    pub device_id: String,
    pub dono_id: String,
}

/// Uma sessão de hospedeiro ativa (para `GET /api/rede/tela/sessoes` e a pílula).
#[derive(Clone, Debug, Serialize)]
pub struct InfoSessaoTela {
    pub sessao_id: String,
    pub peer_nome: String,
    pub peer_device_id: String,
    pub papel: String,
    pub modo: ModoTela,
    pub monitor_ativo: String,
    pub iniciada_em: String,
    pub entradas_descartadas: u64,
    pub entradas_bloqueadas_pilula: u64,
}

/// Corte de entrada da elevação atual: o servidor troca por um novo a cada `Controlar` e liga o antigo ao sair.
type CorteCompartilhado = Arc<Mutex<Arc<AtomicBool>>>;

struct RegistroSessao {
    info: InfoSessaoTela,
    device_pub: [u8; 32],
    /// `false` enquanto ainda está abrindo (conta na cota e recebe corte, mas não aparece na pílula).
    aberta: bool,
    derrubar: watch::Sender<Option<String>>,
    corte: CorteCompartilhado,
}

fn ligar_corte(corte: &CorteCompartilhado) {
    corte.lock().unwrap_or_else(|e| e.into_inner()).store(true, Ordering::Release);
}

/// Saída da ponte do cliente para o WebSocket local.
#[derive(Clone, Debug, PartialEq)]
pub enum SaidaClienteTela {
    /// Um [`QuadroTela::Quadro`] codificado e já validado (tag `0x03`, `geracao` u64 BE nos bytes `1..9`).
    Binario(Vec<u8>),
    /// Estado, erro ou encerramento em JSON.
    Texto(Value),
}

impl SaidaClienteTela {
    /// `geracao` de um quadro binário.
    pub fn geracao(&self) -> Option<u64> {
        match self {
            SaidaClienteTela::Binario(b) if b.len() >= 9 && b[0] == 0x03 => {
                let mut g = [0u8; 8];
                g.copy_from_slice(&b[1..9]);
                Some(u64::from_be_bytes(g))
            }
            _ => None,
        }
    }
}

/// Uma ponte de cliente desktop (registrada antes de discar).
struct SessaoCliente {
    peer_pub: [u8; 32],
    /// `sessao_id` que o hospedeiro deu (só informativo: a chave do mapa é o `ponte_id` local).
    sessao_hospedeiro: Option<String>,
    ws_token: Option<zeroize::Zeroizing<String>>,
    token_expira: Instant,
    tx_cmd: Option<mpsc::Sender<QuadroTela>>,
    rx_saida: Option<mpsc::Receiver<SaidaClienteTela>>,
    /// Corte da ponte (fora da fila de comandos: nunca espera fila cheia).
    cancelar: watch::Sender<Option<String>>,
    consumido: Arc<AtomicBool>,
}

/// Resposta de `POST /api/rede/tela/abrir`.
#[derive(Clone, Serialize)]
pub struct RespostaAbrirTela {
    /// Id local da ponte: é o que vai na URL do WebSocket e no `desconectar`.
    pub ponte_id: String,
    /// Id da sessão no hospedeiro (informativo).
    pub sessao_id: String,
    pub ws_token: String,
    pub largura: u16,
    pub altura: u16,
    pub monitores: Vec<InfoMonitor>,
    pub monitor_ativo: String,
    pub modo: ModoTela,
    pub peer_device_id: String,
    pub peer_nome: String,
}

impl std::fmt::Debug for RespostaAbrirTela {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RespostaAbrirTela")
            .field("ponte_id", &self.ponte_id)
            .field("sessao_id", &self.sessao_id)
            .field("ws_token", &"<redigido>")
            .field("largura", &self.largura)
            .field("altura", &self.altura)
            .field("monitores", &self.monitores)
            .field("monitor_ativo", &self.monitor_ativo)
            .field("modo", &self.modo)
            .field("peer_device_id", &self.peer_device_id)
            .field("peer_nome", &self.peer_nome)
            .finish()
    }
}

/// Comandos JSON que a tela manda pelo WebSocket local.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum ComandoWsTela {
    /// O visor desenhou o quadro `geracao` (libera a janela de backpressure do hospedeiro).
    Ack { geracao: u64 },
    Elevar,
    Rebaixar,
    TrocarMonitor { monitor_id: String },
    MouseMove { x: f32, y: f32 },
    MouseBotao { botao: u8, pressionado: bool, x: f32, y: f32 },
    Roda { dx: i16, dy: i16 },
    Tecla { codigo: String, pressionado: bool, #[serde(default)] mods: u8 },
    Colar { texto: String },
    Fechar,
}

impl ComandoWsTela {
    pub fn para_quadro(self) -> QuadroTela {
        match self {
            ComandoWsTela::Ack { geracao } => QuadroTela::Ack { geracao },
            ComandoWsTela::Elevar => QuadroTela::ElevarControle {
                nonce_cliente: uuid::Uuid::new_v4().simple().to_string(),
                expira_em: agora_unix() + 60,
                assinatura_p256_v2: None,
            },
            ComandoWsTela::Rebaixar => QuadroTela::RebaixarVer,
            ComandoWsTela::TrocarMonitor { monitor_id } => QuadroTela::TrocarMonitor { monitor_id },
            ComandoWsTela::MouseMove { x, y } => QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm: x, y_norm: y }),
            ComandoWsTela::MouseBotao { botao, pressionado, x, y } => {
                QuadroTela::Entrada(EventoEntradaTela::MouseBotao { botao, pressionado, x_norm: x, y_norm: y })
            }
            ComandoWsTela::Roda { dx, dy } => QuadroTela::Entrada(EventoEntradaTela::Roda { dx, dy }),
            ComandoWsTela::Tecla { codigo, pressionado, mods } => {
                QuadroTela::Entrada(EventoEntradaTela::Tecla { codigo, pressionado, mods })
            }
            ComandoWsTela::Colar { texto } => QuadroTela::Entrada(EventoEntradaTela::ColarTexto { texto }),
            ComandoWsTela::Fechar => QuadroTela::Encerrar { motivo: "cliente_fechou".into() },
        }
    }
}

fn agora_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Portal de Tela de uma instância do `RedeGerente` (hospedeiro e cliente).
pub struct ServidorTela {
    config: ArmazemConfigTela,
    auditoria: AuditoriaTela,
    fabrica: RwLock<Arc<dyn FabricaBackendTela>>,
    tempos: RwLock<TemposTela>,
    sessoes: Mutex<HashMap<String, RegistroSessao>>,
    area: RwLock<Option<AreaProtegida>>,
    nonces: Mutex<RegistroNonces>,
    clientes: Mutex<HashMap<String, SessaoCliente>>,
    /// Rede pausada: nenhuma sessão (de hospedeiro ou ponte) abre nem continua.
    rede_pausada: AtomicBool,
}

type Compartilhado<T> = Arc<Mutex<T>>;

/// Captura + codificação fora do runtime async (com prazo).
async fn capturar_codificar(
    provedor: Compartilhado<Box<dyn ProvedorTela>>,
    codificador: Compartilhado<CodificadorTiles>,
    monitor: String,
    forcar: bool,
) -> Result<QuadroCodificado, (&'static str, String)> {
    let tarefa = tokio::task::spawn_blocking(move || {
        let q = provedor.lock().unwrap_or_else(|e| e.into_inner()).capturar(&monitor)?;
        codificador.lock().unwrap_or_else(|e| e.into_inner()).codificar(&q, forcar)
    });
    match tokio::time::timeout(PRAZO_CAPTURA, tarefa).await {
        Ok(Ok(Ok(q))) => Ok(q),
        Ok(Ok(Err(e))) => Err((e.codigo, e.mensagem)),
        Ok(Err(e)) => Err(("falha_captura", format!("tarefa de captura: {e}"))),
        Err(_) => Err(("falha_captura", "captura excedeu o prazo".into())),
    }
}

async fn escrever<W: AsyncWrite + Unpin>(w: &mut W, q: &QuadroTela) -> bool {
    matches!(tokio::time::timeout(PRAZO_ESCRITA, escrever_quadro_tela(w, q)).await, Ok(Ok(())))
}

/// Aborta a task ao sair do escopo (leitores de stream não podem sobreviver à sessão).
struct AbortarAoSair(tokio::task::AbortHandle);

impl Drop for AbortarAoSair {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reserva de uma sessão de hospedeiro: some do mapa (e libera a cota) ao sair do escopo, em qualquer caminho.
struct ReservaSessao {
    servidor: Arc<ServidorTela>,
    id: String,
}

impl Drop for ReservaSessao {
    fn drop(&mut self) {
        self.servidor.sessoes.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
    }
}

/// Um evento para o worker de entrada.
struct PedidoInjecao {
    monitor: InfoMonitor,
    evento: EventoEntradaTela,
    corte: Arc<AtomicBool>,
}

/// Resposta do worker (só falhas).
struct FalhaInjecao {
    codigo: &'static str,
    mensagem: String,
    /// O injetor nem abriu (sem protocolo de entrada): a sessão volta para `SomenteVer`.
    indisponivel: bool,
}

/// Worker bloqueante da entrada: cria o injetor no primeiro evento e injeta em ordem, conferindo o corte antes de
/// cada evento (e o backend, antes de cada caractere de `ColarTexto`).
fn iniciar_worker_entrada(
    fabrica: Arc<dyn FabricaBackendTela>,
    mut rx: mpsc::Receiver<PedidoInjecao>,
    tx_falha: mpsc::Sender<FalhaInjecao>,
) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        let mut injetor: Option<Box<dyn InjetorEntradaTela>> = None;
        let mut indisponivel = false;
        while let Some(p) = rx.blocking_recv() {
            if p.corte.load(Ordering::Acquire) || indisponivel {
                continue;
            }
            if injetor.is_none() {
                match fabrica.injetor() {
                    Ok(i) => injetor = Some(i),
                    Err(e) => {
                        indisponivel = true;
                        let _ = tx_falha.try_send(FalhaInjecao { codigo: e.codigo, mensagem: e.mensagem, indisponivel: true });
                        continue;
                    }
                }
            }
            let Some(inj) = injetor.as_mut() else { continue };
            if let Err(e) = inj.injetar(&p.monitor, &p.evento, &p.corte)
                && e.codigo != ERRO_ENTRADA_CANCELADA
            {
                let _ = tx_falha.try_send(FalhaInjecao { codigo: e.codigo, mensagem: e.mensagem, indisponivel: false });
            }
        }
    })
}

/// Resultado da revalidação periódica (feita em `spawn_blocking`).
struct Veredicto {
    encerrar: Option<&'static str>,
    permitir_controle: bool,
}

impl ServidorTela {
    pub fn novo(pasta_atelier: &std::path::Path, chaveiro: Arc<dyn CofreChavesRede>) -> Self {
        Self {
            config: ArmazemConfigTela::novo(pasta_atelier, chaveiro),
            auditoria: AuditoriaTela::nova(pasta_atelier),
            fabrica: RwLock::new(Arc::new(FabricaBackendNativo)),
            tempos: RwLock::new(TemposTela::default()),
            sessoes: Mutex::new(HashMap::new()),
            area: RwLock::new(None),
            nonces: Mutex::new(RegistroNonces::default()),
            clientes: Mutex::new(HashMap::new()),
            rede_pausada: AtomicBool::new(false),
        }
    }

    /// Troca o backend de captura/entrada (o `Simulado` nos testes).
    pub fn definir_fabrica(&self, fabrica: Arc<dyn FabricaBackendTela>) {
        *self.fabrica.write().unwrap_or_else(|e| e.into_inner()) = fabrica;
    }

    /// Troca os tempos de decaimento/ociosidade (testes).
    pub fn definir_tempos(&self, tempos: TemposTela) {
        *self.tempos.write().unwrap_or_else(|e| e.into_inner()) = tempos;
    }

    /// Configuração efetiva. **Bloqueante** (disco + chaveiro).
    pub fn config(&self) -> EstadoConfigTela {
        self.config.carregar()
    }

    pub fn armazem_config(&self) -> &ArmazemConfigTela {
        &self.config
    }

    pub fn auditoria(&self) -> &AuditoriaTela {
        &self.auditoria
    }

    /// Grava a configuração selada; desligar derruba na hora as sessões abertas.
    pub fn salvar_config(&self, cfg: super::tela_seguranca::ConfigTelaRemota) -> ResRede<EstadoConfigTela> {
        let est = self.config.salvar(cfg)?;
        if !est.config.habilitada {
            self.derrubar_todas("tela_desabilitada");
        }
        Ok(est)
    }

    /// Marca a rede como pausada (ou retomada). Pausar derruba sessões e pontes, inclusive as que estão abrindo.
    pub fn definir_rede_pausada(&self, pausada: bool) {
        self.rede_pausada.store(pausada, Ordering::Release);
        if pausada {
            self.derrubar_todas("rede_pausada");
            self.encerrar_pontes("rede_pausada");
        }
    }

    fn pausada(&self) -> bool {
        self.rede_pausada.load(Ordering::Acquire)
    }

    fn ha_sessao_em_controle(&self) -> bool {
        self.sessoes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|r| r.info.modo == ModoTela::Controlar)
    }

    /// Registra (ou limpa, com `None`) a área protegida da pílula. O retângulo tem de ser normalizado e válido
    /// (`0 <= x0 < x1 <= 1`, `0 <= y0 < y1 <= 1`, finito); com uma sessão em `Controlar`, a área não pode ser
    /// limpa (a pílula nunca fica desprotegida no meio do controle).
    pub fn definir_area_protegida(&self, area: Option<AreaProtegida>) -> ResRede<()> {
        match &area {
            Some(a) => a.retangulo.validar()?,
            None if self.ha_sessao_em_controle() => {
                return Err(ErroRede::Invalido(
                    "a área da pílula não pode ser limpa com uma sessão em Controlar".into(),
                ));
            }
            None => {}
        }
        *self.area.write().unwrap_or_else(|e| e.into_inner()) = area;
        Ok(())
    }

    pub fn area_protegida(&self) -> Option<AreaProtegida> {
        self.area.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Sessões de hospedeiro já abertas (as que ainda estão abrindo não aparecem na pílula).
    pub fn sessoes(&self) -> Vec<InfoSessaoTela> {
        let mut v: Vec<InfoSessaoTela> = self
            .sessoes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|r| r.aberta)
            .map(|r| r.info.clone())
            .collect();
        v.sort_by(|a, b| a.iniciada_em.cmp(&b.iniciada_em));
        v
    }

    /// Quantas sessões de hospedeiro existem agora (abertas ou abrindo).
    pub fn sessoes_reservadas(&self) -> usize {
        self.sessoes.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    fn sinalizar(r: &RegistroSessao, motivo: &str) {
        // primeiro o corte de entrada (o worker para antes do próximo caractere), depois o laço
        ligar_corte(&r.corte);
        let _ = r.derrubar.send(Some(motivo.to_string()));
    }

    /// Derruba uma sessão de hospedeiro; devolve se existia.
    pub fn derrubar(&self, sessao_id: &str, motivo: &str) -> bool {
        let g = self.sessoes.lock().unwrap_or_else(|e| e.into_inner());
        match g.get(sessao_id) {
            Some(r) => {
                Self::sinalizar(r, motivo);
                true
            }
            None => false,
        }
    }

    /// Derruba todas as sessões de hospedeiro (inclusive as que estão abrindo); devolve quantas.
    pub fn derrubar_todas(&self, motivo: &str) -> usize {
        let g = self.sessoes.lock().unwrap_or_else(|e| e.into_inner());
        for r in g.values() {
            Self::sinalizar(r, motivo);
        }
        g.len()
    }

    /// Derruba na hora tudo o que envolve um dispositivo (revogação): sessões de hospedeiro dele e pontes de cliente
    /// para ele. Devolve quantas.
    pub fn desconectar_por_device(&self, device_pub: &[u8; 32], motivo: &str) -> usize {
        let mut n = 0;
        for r in self.sessoes.lock().unwrap_or_else(|e| e.into_inner()).values() {
            if &r.device_pub == device_pub {
                Self::sinalizar(r, motivo);
                n += 1;
            }
        }
        for c in self.clientes.lock().unwrap_or_else(|e| e.into_inner()).values() {
            if &c.peer_pub == device_pub {
                let _ = c.cancelar.send(Some(motivo.to_string()));
                n += 1;
            }
        }
        n
    }

    /// Dispositivos com sessão de hospedeiro ou ponte agora (para reconferir revogações aplicadas pelo log).
    pub fn dispositivos_envolvidos(&self) -> Vec<[u8; 32]> {
        let mut v: Vec<[u8; 32]> =
            self.sessoes.lock().unwrap_or_else(|e| e.into_inner()).values().map(|r| r.device_pub).collect();
        v.extend(self.clientes.lock().unwrap_or_else(|e| e.into_inner()).values().map(|c| c.peer_pub));
        v.sort();
        v.dedup();
        v
    }

    fn atualizar_info(&self, sessao_id: &str, f: impl FnOnce(&mut InfoSessaoTela)) {
        if let Some(r) = self.sessoes.lock().unwrap_or_else(|e| e.into_inner()).get_mut(sessao_id) {
            f(&mut r.info);
        }
    }

    fn evento(amb: &dyn AmbienteHospedeiroTela, nome: &str, sessao_id: &str, peer: &PeerTela, modo: ModoTela, motivo: Option<&str>) {
        amb.emitir(json!({
            "acao": "rede",
            "evento": nome,
            "sessao_id": sessao_id,
            "peer_nome": peer.nome,
            "peer_device_id": peer.device_id,
            "papel": peer.papel.as_str(),
            "modo": modo,
            "motivo": motivo,
        }));
    }

    /// Reserva uma vaga (cota global e por dispositivo) já na entrada da conexão.
    fn reservar(
        self: &Arc<Self>,
        peer: &PeerTela,
    ) -> Result<(ReservaSessao, watch::Receiver<Option<String>>, CorteCompartilhado), RecusaTela> {
        let mut g = self.sessoes.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() >= MAX_SESSOES_HOSPEDEIRO {
            return Err(RecusaTela::nova(
                "limite_sessoes_tela",
                format!("no máximo {MAX_SESSOES_HOSPEDEIRO} sessões de tela ao mesmo tempo neste computador"),
            ));
        }
        if g.values().filter(|r| r.device_pub == peer.device_pub).count() >= MAX_SESSOES_POR_DISPOSITIVO {
            return Err(RecusaTela::nova("limite_sessoes_tela", "este dispositivo já tem uma sessão de tela aberta aqui"));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let (derrubar_tx, derrubar_rx) = watch::channel::<Option<String>>(None);
        let corte: CorteCompartilhado = Arc::new(Mutex::new(Arc::new(AtomicBool::new(true))));
        g.insert(
            id.clone(),
            RegistroSessao {
                info: InfoSessaoTela {
                    sessao_id: id.clone(),
                    peer_nome: peer.nome.clone(),
                    peer_device_id: peer.device_id.clone(),
                    papel: peer.papel.as_str().to_string(),
                    modo: ModoTela::SomenteVer,
                    monitor_ativo: String::new(),
                    iniciada_em: crate::db::agora(),
                    entradas_descartadas: 0,
                    entradas_bloqueadas_pilula: 0,
                },
                device_pub: peer.device_pub,
                aberta: false,
                derrubar: derrubar_tx,
                corte: Arc::clone(&corte),
            },
        );
        Ok((ReservaSessao { servidor: Arc::clone(self), id }, derrubar_rx, corte))
    }

    /// Revalidação periódica (bloqueante: disco, chaveiro, catálogo, logind).
    fn veredicto(&self, amb: &dyn AmbienteHospedeiroTela, peer: &PeerTela) -> Veredicto {
        let fechar = |m| Veredicto { encerrar: Some(m), permitir_controle: false };
        if self.pausada() {
            return fechar("rede_pausada");
        }
        if amb.controle_remoto_bloqueado() {
            return fechar("controle_remoto_bloqueado");
        }
        let cfg = self.config.carregar();
        if cfg.aviso.is_some() || !cfg.config.habilitada {
            return fechar("tela_desabilitada");
        }
        if peer.papel == PapelDispositivo::Companion && !cfg.config.companions_permitidos.iter().any(|d| d == &peer.device_id)
        {
            return fechar("companion_nao_permitido");
        }
        if amb.revalidar_peer(&peer.device_pub).is_err() {
            return fechar("dispositivo_revogado");
        }
        let fabrica = self.fabrica.read().unwrap_or_else(|e| e.into_inner()).clone();
        if fabrica.tela_bloqueada() {
            return fechar("tela_bloqueada");
        }
        Veredicto { encerrar: None, permitir_controle: cfg.config.permitir_controle }
    }

    /// Atende uma sessão de hospedeiro até o fim (o stream já passou pela prova mútua mTLS no `CANAL_TELA`).
    pub async fn atender_hospedeiro<S>(
        self: Arc<Self>,
        amb: Arc<dyn AmbienteHospedeiroTela>,
        ident: IdentidadeHospedeiro,
        peer: PeerTela,
        stream: S,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut rd, mut wr) = tokio::io::split(stream);
        let recusa = |codigo: &str, mensagem: &str| QuadroTela::Erro { codigo: codigo.into(), mensagem: mensagem.into() };

        // 0. reserva ANTES de tudo (cota + alcance de kill-switch/pausa/revogação durante a abertura)
        let (reserva, mut derrubar_rx, corte_compartilhado) = match self.reservar(&peer) {
            Ok(r) => r,
            Err(r) => {
                self.auditoria.registrar("recusa", "", &peer, Some(r.codigo), json!({}));
                let _ = escrever(&mut wr, &recusa(r.codigo, &r.mensagem)).await;
                let _ = tokio::time::timeout(Duration::from_secs(1), wr.shutdown()).await;
                // drena brevemente um eventual `Abrir` em voo para o kernel não enviar RST antes do cliente ler o `Erro`
                let mut lixo = [0u8; 64];
                let _ = tokio::time::timeout(Duration::from_millis(50), rd.read(&mut lixo)).await;
                return;
            }
        };
        let sessao_id = reserva.id.clone();
        macro_rules! recusar {
            ($codigo:expr, $mensagem:expr) => {{
                drop(reserva);
                let _ = escrever(&mut wr, &recusa($codigo, $mensagem)).await;
                let _ = tokio::time::timeout(Duration::from_secs(1), wr.shutdown()).await;
                return;
            }};
        }
        macro_rules! ou_derrubado {
            ($fut:expr) => {{
                let ja = derrubar_rx.borrow().clone();
                if let Some(m) = ja {
                    recusar!("sessao_derrubada", &m);
                }
                tokio::select! {
                    biased;
                    _ = derrubar_rx.changed() => {
                        let m = derrubar_rx.borrow().clone().unwrap_or_else(|| "servidor_encerrou".into());
                        recusar!("sessao_derrubada", &m);
                    }
                    r = $fut => r,
                }
            }};
        }

        // 1. `Abrir` (só o sentido cliente → hospedeiro, com teto de frame pequeno)
        let leitura = tokio::time::timeout(
            PRAZO_ABERTURA,
            super::tela::ler_quadro_tela_na_direcao(&mut rd, DirecaoTela::ClienteParaHospedeiro),
        );
        let (monitor_pedido, largura_max, fps_max) = match ou_derrubado!(leitura) {
            Ok(Ok(QuadroTela::Abrir { monitor_id, largura_max, fps_max })) => (monitor_id, largura_max, fps_max),
            _ => recusar!("abrir_esperado", "a sessão começa com Abrir"),
        };

        // 2. política fail-closed (disco/chaveiro/catálogo fora da task async)
        let (eu, amb2, peer2, dono) = (Arc::clone(&self), Arc::clone(&amb), peer.clone(), ident.dono_id.clone());
        let politica = tokio::task::spawn_blocking(move || {
            let cfg = eu.config.carregar();
            if eu.pausada() {
                return Err(RecusaTela::nova("rede_pausada", "a Rede Pessoal está pausada"));
            }
            avaliar_abertura(&cfg, amb2.controle_remoto_bloqueado(), &dono, &peer2)?;
            amb2.revalidar_peer(&peer2.device_pub).map_err(|m| RecusaTela::nova("dispositivo_revogado", m))?;
            if eu.fabrica.read().unwrap_or_else(|e| e.into_inner()).clone().tela_bloqueada() {
                return Err(RecusaTela::nova("tela_bloqueada", "a tela deste computador está trancada"));
            }
            Ok(())
        });
        match ou_derrubado!(politica) {
            Ok(Ok(())) => {}
            Ok(Err(r)) => {
                self.auditoria.registrar("recusa", "", &peer, Some(r.codigo), json!({}));
                recusar!(r.codigo, &r.mensagem);
            }
            Err(e) => recusar!("falha_politica", &e.to_string()),
        }

        // 3. backend de captura (só depois da cota e da política)
        let fabrica = self.fabrica.read().unwrap_or_else(|e| e.into_inner()).clone();
        let f2 = Arc::clone(&fabrica);
        let aberto = tokio::task::spawn_blocking(move || {
            let mut p = f2.provedor()?;
            let ms = p.listar_monitores()?;
            Ok::<_, super::tela_captura::ErroBackendTela>((p, ms))
        });
        let (provedor, monitores) = match ou_derrubado!(aberto) {
            Ok(Ok((p, ms))) if !ms.is_empty() => (p, ms),
            Ok(Ok(_)) => recusar!("backend_tela_indisponivel", "nenhum monitor disponível"),
            Ok(Err(e)) => {
                self.auditoria.registrar("recusa", "", &peer, Some(e.codigo), json!({ "mensagem": e.mensagem }));
                recusar!(e.codigo, &e.mensagem);
            }
            Err(e) => recusar!("backend_tela_indisponivel", &e.to_string()),
        };
        let mut monitor_ativo = monitor_pedido
            .filter(|id| monitores.iter().any(|m| &m.id == id))
            .or_else(|| monitores.iter().find(|m| m.primario).map(|m| m.id.clone()))
            .unwrap_or_else(|| monitores[0].id.clone());
        let provedor: Compartilhado<Box<dyn ProvedorTela>> = Arc::new(Mutex::new(provedor));
        let codificador = Arc::new(Mutex::new(CodificadorTiles::novo(largura_max)));
        let primeiro = match ou_derrubado!(capturar_codificar(provedor.clone(), codificador.clone(), monitor_ativo.clone(), true)) {
            Ok(q) => q,
            Err((c, m)) => recusar!(c, &m),
        };

        // 4. sessão aberta: aparece na pílula
        {
            let mut g = self.sessoes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = g.get_mut(&sessao_id) {
                r.aberta = true;
                r.info.monitor_ativo = monitor_ativo.clone();
            }
        }
        let ja = derrubar_rx.borrow().clone();
        if let Some(m) = ja {
            recusar!("sessao_derrubada", &m);
        }
        Self::evento(amb.as_ref(), "tela_sessao_aberta", &sessao_id, &peer, ModoTela::SomenteVer, None);
        self.auditoria.registrar("inicio", &sessao_id, &peer, None, json!({ "monitor": monitor_ativo }));

        // escritor separado: o laço nunca espera I/O de escrita (fila cheia = cliente não lê = fim)
        let (tx_out, mut rx_out) = mpsc::channel::<QuadroTela>(CAPACIDADE_FILA_SAIDA);
        let escritor = tokio::spawn(async move {
            while let Some(q) = rx_out.recv().await {
                if !escrever(&mut wr, &q).await {
                    break;
                }
            }
            wr
        });

        // leitor separado (`ler_frame` não é cancel-safe no `select!`): fila pequena + orçamento de bytes
        let (tx_in, mut rx_in) = mpsc::channel::<(usize, ResRede<QuadroTela>)>(CAPACIDADE_FILA_ENTRADA);
        let bytes_pendentes = Arc::new(AtomicUsize::new(0));
        let bp = Arc::clone(&bytes_pendentes);
        let leitor = tokio::spawn(async move {
            loop {
                let r = ler_frame(&mut rd, DirecaoTela::ClienteParaHospedeiro.teto_bytes()).await;
                let (n, q) = match r {
                    Ok(b) => {
                        let n = b.len();
                        (n, QuadroTela::decodificar_na_direcao(&b, DirecaoTela::ClienteParaHospedeiro))
                    }
                    Err(e) => (0, Err(e)),
                };
                let fim = q.is_err();
                if bp.fetch_add(n, Ordering::AcqRel) + n > ORCAMENTO_ENTRADA_BYTES {
                    let _ = tx_in.send((n, Err(ErroRede::FormatoInvalido("orçamento de entrada excedido".into())))).await;
                    break;
                }
                if tx_in.send((n, q)).await.is_err() || fim {
                    break;
                }
            }
        });
        let _leitor_guarda = AbortarAoSair(leitor.abort_handle());

        let tempos = *self.tempos.read().unwrap_or_else(|e| e.into_inner());
        let intervalo = Duration::from_millis(1000 / u64::from(fps_max.max(1)));
        let mut tick = tokio::time::interval(intervalo);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut revalidar = tokio::time::interval(tempos.reconferir_politica);
        revalidar.set_missed_tick_behavior(MissedTickBehavior::Delay);
        revalidar.reset();

        let mut geracao_enviada: u64 = 1;
        let mut acked: u64 = 0;
        let mut modo = ModoTela::SomenteVer;
        let mut ultimo_contato = tokio::time::Instant::now();
        let mut ultima_entrada = tokio::time::Instant::now();
        let mut pedir_completo = false;
        let mut pressionado = EstadoPressionado::default();
        let mut ultima_pos_permitida: (f32, f32) = (0.5, 0.5);
        let mut ultima_pos_pedida: (f32, f32) = (0.5, 0.5);
        let mut descartadas: u64 = 0;
        let mut bloqueadas: u64 = 0;
        let mut captura_em_voo: Option<tokio::task::JoinHandle<Result<QuadroCodificado, (&'static str, String)>>> = None;
        let mut politica_em_voo: Option<tokio::task::JoinHandle<Veredicto>> = None;
        let (tx_falha, mut rx_falha) = mpsc::channel::<FalhaInjecao>(8);
        let mut tx_inj: Option<mpsc::Sender<PedidoInjecao>> = None;
        let mut worker: Option<tokio::task::JoinHandle<()>> = None;

        let corte_atual = || corte_compartilhado.lock().unwrap_or_else(|e| e.into_inner()).clone();

        macro_rules! enviar_ou_sair {
            ($l:lifetime, $q:expr) => {
                if tx_out.try_send($q).is_err() {
                    break $l "conexao_perdida".to_string();
                }
            };
        }
        // saída de `Controlar` (qualquer motivo): corte na hora, solta tudo, avisa
        macro_rules! soltar_tudo {
            () => {{
                ligar_corte(&corte_compartilhado);
                let soltar = pressionado.soltar_tudo(ultima_pos_permitida);
                if let Some(tx) = tx_inj.as_ref()
                    && let Some(mon) = monitores.iter().find(|m| m.id == monitor_ativo)
                {
                    let livre = Arc::new(AtomicBool::new(false));
                    for ev in soltar {
                        let _ = tx.try_send(PedidoInjecao { monitor: mon.clone(), evento: ev, corte: Arc::clone(&livre) });
                    }
                }
            }};
        }
        macro_rules! rebaixar {
            ($l:lifetime, $motivo:expr) => {{
                soltar_tudo!();
                modo = ModoTela::SomenteVer;
                let motivo: &str = $motivo;
                self.atualizar_info(&sessao_id, |i| i.modo = ModoTela::SomenteVer);
                Self::evento(amb.as_ref(), "tela_modo_mudou", &sessao_id, &peer, modo, Some(motivo));
                self.auditoria.registrar("rebaixar", &sessao_id, &peer, Some(motivo), json!({}));
                enviar_ou_sair!($l, QuadroTela::Estado { modo, motivo: Some(motivo.to_string()), monitor_ativo: monitor_ativo.clone() });
            }};
        }

        let motivo_fim: String = 'sessao: {
            if tx_out
                .try_send(QuadroTela::Aberta {
                    sessao_id: sessao_id.clone(),
                    monitores: monitores.clone(),
                    monitor_ativo: monitor_ativo.clone(),
                    largura: primeiro.largura,
                    altura: primeiro.altura,
                    modo: ModoTela::SomenteVer,
                })
                .is_err()
                || tx_out
                    .try_send(QuadroTela::Quadro {
                        geracao: geracao_enviada,
                        largura: primeiro.largura,
                        altura: primeiro.altura,
                        completo: true,
                        tiles: primeiro.tiles,
                    })
                    .is_err()
            {
                break 'sessao "conexao_perdida".to_string();
            }
            loop {
                let prazo_ociosidade = ultimo_contato + tempos.ociosidade;
                let prazo_decaimento = ultima_entrada + tempos.decaimento_controle;
                tokio::select! {
                    biased;
                    // corte: sempre primeiro
                    mudou = derrubar_rx.changed() => {
                        let m = if mudou.is_ok() { derrubar_rx.borrow().clone() } else { None };
                        break 'sessao m.unwrap_or_else(|| "servidor_encerrou".to_string());
                    }
                    // prazos independentes, acima da fila de entrada (entrada inválida não os adia)
                    _ = tokio::time::sleep_until(prazo_ociosidade) => break 'sessao "ociosidade".to_string(),
                    _ = tokio::time::sleep_until(prazo_decaimento), if modo == ModoTela::Controlar => {
                        rebaixar!('sessao, "inatividade");
                    }
                    v = async { politica_em_voo.as_mut().expect("guardado pelo if").await }, if politica_em_voo.is_some() => {
                        politica_em_voo = None;
                        let v = v.unwrap_or(Veredicto { encerrar: Some("falha_politica"), permitir_controle: false });
                        if let Some(m) = v.encerrar {
                            break 'sessao m.to_string();
                        }
                        if modo == ModoTela::Controlar && !v.permitir_controle {
                            rebaixar!('sessao, "controle_desabilitado");
                        }
                    }
                    _ = revalidar.tick(), if politica_em_voo.is_none() => {
                        let (eu, amb2, peer2) = (Arc::clone(&self), Arc::clone(&amb), peer.clone());
                        politica_em_voo = Some(tokio::task::spawn_blocking(move || eu.veredicto(amb2.as_ref(), &peer2)));
                    }
                    falha = rx_falha.recv() => {
                        let Some(f) = falha else { continue };
                        enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: f.codigo.into(), mensagem: f.mensagem });
                        if f.indisponivel && modo == ModoTela::Controlar {
                            rebaixar!('sessao, "backend_entrada_indisponivel");
                        }
                    }
                    msg = rx_in.recv() => {
                        let q = match msg {
                            Some((n, Ok(q))) => {
                                bytes_pendentes.fetch_sub(n, Ordering::AcqRel);
                                q
                            }
                            _ => break 'sessao "conexao_perdida".to_string(),
                        };
                        match q {
                            QuadroTela::Ack { geracao } => {
                                if geracao > acked && geracao <= geracao_enviada {
                                    acked = geracao;
                                    ultimo_contato = tokio::time::Instant::now();
                                }
                            }
                            QuadroTela::Entrada(mut ev) => {
                                if modo != ModoTela::Controlar {
                                    descartadas += 1;
                                    self.atualizar_info(&sessao_id, |i| i.entradas_descartadas = descartadas);
                                    continue;
                                }
                                if let EventoEntradaTela::ColarTexto { texto } = &ev
                                    && let Err(e) = validar_texto_colar(texto)
                                {
                                    descartadas += 1;
                                    self.atualizar_info(&sessao_id, |i| i.entradas_descartadas = descartadas);
                                    self.auditoria.registrar("recusa_colar", &sessao_id, &peer, Some(e.codigo), json!({ "bytes": texto.len() }));
                                    enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: e.codigo.into(), mensagem: e.mensagem });
                                    continue;
                                }
                                // a roda age onde o cursor está: confere a última posição pedida
                                let pos = match &ev {
                                    EventoEntradaTela::Roda { .. } => Some(ultima_pos_pedida),
                                    outro => outro.posicao(),
                                };
                                if let Some(p) = ev.posicao() {
                                    ultima_pos_pedida = p;
                                }
                                let area = self.area_protegida();
                                if let Some((x, y)) = pos
                                    && area.as_ref().is_some_and(|a| a.bloqueia(&monitor_ativo, x, y))
                                {
                                    // soltar um botão já pressionado fora da pílula: solta na última posição permitida
                                    match &mut ev {
                                        EventoEntradaTela::MouseBotao { botao, pressionado: false, x_norm, y_norm }
                                            if pressionado.botao_pressionado(*botao) =>
                                        {
                                            *x_norm = ultima_pos_permitida.0;
                                            *y_norm = ultima_pos_permitida.1;
                                        }
                                        _ => {
                                            bloqueadas += 1;
                                            self.atualizar_info(&sessao_id, |i| i.entradas_bloqueadas_pilula = bloqueadas);
                                            continue;
                                        }
                                    }
                                }
                                let Some(mon) = monitores.iter().find(|m| m.id == monitor_ativo).cloned() else { continue };
                                if tx_inj.is_none() {
                                    let (tx, rx) = mpsc::channel::<PedidoInjecao>(CAPACIDADE_FILA_INJECAO);
                                    worker = Some(iniciar_worker_entrada(Arc::clone(&fabrica), rx, tx_falha.clone()));
                                    tx_inj = Some(tx);
                                }
                                let Some(tx) = tx_inj.as_ref() else { continue };
                                if !pressionado.registrar(&ev) {
                                    descartadas += 1;
                                    self.atualizar_info(&sessao_id, |i| i.entradas_descartadas = descartadas);
                                    continue;
                                }
                                if let Some(p) = ev.posicao() {
                                    ultima_pos_permitida = p;
                                }
                                if let EventoEntradaTela::ColarTexto { texto } = &ev {
                                    self.auditoria.registrar("colar_texto", &sessao_id, &peer, None, json!({ "bytes": texto.len() }));
                                }
                                let corte = corte_atual();
                                if tx.try_send(PedidoInjecao { monitor: mon, evento: ev, corte }).is_err() {
                                    descartadas += 1;
                                    self.atualizar_info(&sessao_id, |i| i.entradas_descartadas = descartadas);
                                    continue;
                                }
                                ultima_entrada = tokio::time::Instant::now();
                                ultimo_contato = ultima_entrada;
                            }
                            QuadroTela::ElevarControle { nonce_cliente, expira_em, assinatura_p256_v2 } => {
                                ultimo_contato = tokio::time::Instant::now();
                                let (eu, amb2, peer2, sid, hid) =
                                    (Arc::clone(&self), Arc::clone(&amb), peer.clone(), sessao_id.clone(), ident.device_id.clone());
                                let avaliacao = tokio::task::spawn_blocking(move || {
                                    if eu.pausada() || amb2.controle_remoto_bloqueado() {
                                        return Err(RecusaTela::nova("controle_remoto_bloqueado", "kill-switch ligado"));
                                    }
                                    let cfg = eu.config.carregar();
                                    match peer2.papel {
                                        PapelDispositivo::Par => avaliar_elevacao_par(&cfg),
                                        PapelDispositivo::Companion => match amb2.chave_p256_pinada(&peer2.device_pub) {
                                            Ok(pinada) => {
                                                let pedido = PedidoElevacaoCompanion {
                                                    sessao_id: &sid,
                                                    hospedeiro_device_id: &hid,
                                                    nonce_cliente: &nonce_cliente,
                                                    expira_em,
                                                    assinatura: assinatura_p256_v2.as_ref(),
                                                };
                                                let mut n = eu.nonces.lock().unwrap_or_else(|e| e.into_inner());
                                                verificar_elevacao_companion(&cfg, &peer2, pinada.as_deref(), &pedido, &mut n, agora_unix())
                                            }
                                            Err(m) => Err(RecusaTela::nova("pins_p256_corrompido", m)),
                                        },
                                        PapelDispositivo::Librarian => {
                                            Err(RecusaTela::nova("librarian_bloqueado", "Librarian nunca controla"))
                                        }
                                    }
                                })
                                .await
                                .unwrap_or_else(|e| Err(RecusaTela::nova("falha_politica", e.to_string())));
                                // o corte pode ter chegado durante a avaliação: ele vence
                                if derrubar_rx.borrow().is_some() {
                                    continue;
                                }
                                match avaliacao {
                                    Ok(()) => {
                                        if modo != ModoTela::Controlar {
                                            // corte novo para esta elevação (o anterior já está ligado)
                                            *corte_compartilhado.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(AtomicBool::new(false));
                                        }
                                        modo = ModoTela::Controlar;
                                        ultima_entrada = tokio::time::Instant::now();
                                        self.atualizar_info(&sessao_id, |i| i.modo = ModoTela::Controlar);
                                        Self::evento(amb.as_ref(), "tela_modo_mudou", &sessao_id, &peer, modo, None);
                                        self.auditoria.registrar("elevar_controlar", &sessao_id, &peer, None, json!({}));
                                        enviar_ou_sair!('sessao, QuadroTela::Estado { modo, motivo: None, monitor_ativo: monitor_ativo.clone() });
                                    }
                                    Err(rec) => {
                                        self.auditoria.registrar("recusa_elevacao", &sessao_id, &peer, Some(rec.codigo), json!({}));
                                        enviar_ou_sair!('sessao, QuadroTela::Estado { modo, motivo: Some(rec.codigo.to_string()), monitor_ativo: monitor_ativo.clone() });
                                    }
                                }
                            }
                            QuadroTela::RebaixarVer => {
                                ultimo_contato = tokio::time::Instant::now();
                                if modo == ModoTela::Controlar {
                                    rebaixar!('sessao, "pedido_cliente");
                                } else {
                                    enviar_ou_sair!('sessao, QuadroTela::Estado { modo, motivo: None, monitor_ativo: monitor_ativo.clone() });
                                }
                            }
                            QuadroTela::TrocarMonitor { monitor_id } => {
                                if monitores.iter().any(|m| m.id == monitor_id) {
                                    ultimo_contato = tokio::time::Instant::now();
                                    if modo == ModoTela::Controlar && monitor_id != monitor_ativo {
                                        // nada fica preso no monitor anterior
                                        soltar_tudo!();
                                        *corte_compartilhado.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(AtomicBool::new(false));
                                    }
                                    monitor_ativo = monitor_id;
                                    codificador.lock().unwrap_or_else(|e| e.into_inner()).invalidar();
                                    pedir_completo = true;
                                    let ma = monitor_ativo.clone();
                                    self.atualizar_info(&sessao_id, |i| i.monitor_ativo = ma);
                                    enviar_ou_sair!('sessao, QuadroTela::Estado { modo, motivo: None, monitor_ativo: monitor_ativo.clone() });
                                } else {
                                    enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: "monitor_inexistente".into(), mensagem: format!("monitor '{monitor_id}' não existe") });
                                }
                            }
                            QuadroTela::Encerrar { .. } => break 'sessao "cliente_encerrou".to_string(),
                            outro => {
                                enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: "quadro_inesperado".into(), mensagem: format!("o hospedeiro não aceita '{}'", outro.nome()) });
                            }
                        }
                    }
                    r = async { captura_em_voo.as_mut().expect("guardado pelo if").await }, if captura_em_voo.is_some() => {
                        captura_em_voo = None;
                        match r {
                            Ok(Ok(q)) if q.completo || !q.tiles.is_empty() => {
                                geracao_enviada += 1;
                                enviar_ou_sair!('sessao, QuadroTela::Quadro {
                                    geracao: geracao_enviada,
                                    largura: q.largura,
                                    altura: q.altura,
                                    completo: q.completo,
                                    tiles: q.tiles,
                                });
                            }
                            Ok(Ok(_)) => {} // nada mudou: 0 bytes
                            Ok(Err((c, m))) => {
                                let _ = tx_out.try_send(QuadroTela::Erro { codigo: c.into(), mensagem: m });
                                break 'sessao c.to_string();
                            }
                            Err(e) => break 'sessao format!("falha_captura: {e}"),
                        }
                    }
                    _ = tick.tick(), if captura_em_voo.is_none() => {
                        // o kill-switch é lido da memória a cada tick (barato); o resto vai na revalidação
                        if amb.controle_remoto_bloqueado() {
                            break 'sessao "controle_remoto_bloqueado".to_string();
                        }
                        if geracao_enviada.saturating_sub(acked) >= JANELA_QUADROS_EM_VOO {
                            continue;
                        }
                        let forcar = std::mem::take(&mut pedir_completo);
                        captura_em_voo = Some(tokio::spawn(capturar_codificar(provedor.clone(), codificador.clone(), monitor_ativo.clone(), forcar)));
                    }
                }
            }
        };

        // fim: corte, solta tudo o que ficou pressionado e espera o worker (com prazo)
        soltar_tudo!();
        if let Some(c) = captura_em_voo.take() {
            c.abort();
        }
        if let Some(p) = politica_em_voo.take() {
            p.abort();
        }
        drop(tx_inj.take());
        if let Some(w) = worker.take() {
            let _ = tokio::time::timeout(PRAZO_SOLTAR, w).await;
        }
        drop(reserva);
        Self::evento(amb.as_ref(), "tela_sessao_encerrada", &sessao_id, &peer, ModoTela::SomenteVer, Some(&motivo_fim));
        self.auditoria.registrar("encerrar", &sessao_id, &peer, Some(&motivo_fim), json!({
            "entradas_descartadas": descartadas,
            "entradas_bloqueadas_pilula": bloqueadas,
        }));
        if motivo_fim != "conexao_perdida" {
            let _ = tx_out.try_send(QuadroTela::Encerrar { motivo: motivo_fim.clone() });
        }
        drop(tx_out);
        if let Ok(Ok(mut wr)) = tokio::time::timeout(Duration::from_secs(1), escritor).await {
            let _ = tokio::time::timeout(Duration::from_secs(1), wr.shutdown()).await;
        }
    }

    // ---------- cliente desktop ----------

    /// Registra uma ponte de cliente **antes** de discar (pausa e revogação a alcançam desde já). Devolve o
    /// `ponte_id` local e o receptor do corte.
    pub fn registrar_ponte(&self, peer_pub: [u8; 32]) -> ResRede<(String, watch::Receiver<Option<String>>)> {
        if self.pausada() {
            return Err(ErroRede::Invalido("a Rede Pessoal está pausada".into()));
        }
        let ponte_id = uuid::Uuid::new_v4().to_string();
        let (cancelar, rx) = watch::channel::<Option<String>>(None);
        self.clientes.lock().unwrap_or_else(|e| e.into_inner()).insert(
            ponte_id.clone(),
            SessaoCliente {
                peer_pub,
                sessao_hospedeiro: None,
                ws_token: None,
                token_expira: Instant::now() + PRAZO_ABERTURA + TTL_WS_TOKEN,
                tx_cmd: None,
                rx_saida: None,
                cancelar,
                consumido: Arc::new(AtomicBool::new(false)),
            },
        );
        Ok((ponte_id, rx))
    }

    /// Abre a sessão num hospedeiro (stream já autenticado no `CANAL_TELA`) na ponte `ponte_id` (de
    /// [`Self::registrar_ponte`]) e prepara o WebSocket local.
    pub async fn abrir_cliente<S>(
        self: &Arc<Self>,
        ponte_id: String,
        mut cancelar_rx: watch::Receiver<Option<String>>,
        stream: S,
        abrir: QuadroTela,
        peer_device_id: String,
        peer_nome: String,
    ) -> ResRede<RespostaAbrirTela>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        // qualquer saída antes do fim tira a ponte do mapa
        struct Desfazer<'a>(&'a ServidorTela, &'a str, bool);
        impl Drop for Desfazer<'_> {
            fn drop(&mut self) {
                if !self.2 {
                    self.0.clientes.lock().unwrap_or_else(|e| e.into_inner()).remove(self.1);
                }
            }
        }
        let mut desfazer = Desfazer(self.as_ref(), &ponte_id, false);
        if !matches!(abrir, QuadroTela::Abrir { .. }) {
            return Err(ErroRede::Invalido("a sessão de tela começa com Abrir".into()));
        }
        let cancelada = |rx: &watch::Receiver<Option<String>>| rx.borrow().clone();
        if let Some(m) = cancelada(&cancelar_rx) {
            return Err(ErroRede::Invalido(format!("ponte de tela cancelada ({m})")));
        }
        let (mut rd, mut wr) = tokio::io::split(stream);
        let abertura = async {
            // se o hospedeiro recusou na entrada (ex.: cota), pode ter fechado após mandar `Erro`; lemos antes de falhar
            let err_envio = escrever_quadro_tela(&mut wr, &abrir).await.err();
            match tokio::time::timeout(PRAZO_ABERTURA, ler_frame(&mut rd, MAX_QUADRO_TELA_BYTES)).await {
                Ok(Ok(bytes)) => QuadroTela::decodificar_na_direcao(&bytes, DirecaoTela::HospedeiroParaCliente),
                Ok(Err(e)) => Err(err_envio.unwrap_or(e)),
                Err(_) => Err(err_envio.unwrap_or_else(|| ErroRede::Timeout("o hospedeiro não respondeu à abertura da tela".into()))),
            }
        };
        let resposta = tokio::select! {
            biased;
            _ = cancelar_rx.changed() => {
                let m = cancelada(&cancelar_rx).unwrap_or_else(|| "cancelada".into());
                return Err(ErroRede::Invalido(format!("ponte de tela cancelada ({m})")));
            }
            r = abertura => r?,
        };
        let (sessao_id, monitores, monitor_ativo, largura, altura, modo) = match resposta {
            QuadroTela::Aberta { sessao_id, monitores, monitor_ativo, largura, altura, modo } => {
                (sessao_id, monitores, monitor_ativo, largura, altura, modo)
            }
            QuadroTela::Erro { codigo, mensagem } => {
                return Err(ErroRede::NaoAutorizado(format!("{codigo}: {mensagem}")));
            }
            outro => return Err(ErroRede::FormatoInvalido(format!("resposta inesperada do hospedeiro: {}", outro.nome()))),
        };
        let mut token = zeroize::Zeroizing::new([0u8; 32]);
        getrandom::getrandom(&mut token[..]).map_err(|e| ErroRede::Cripto(format!("CSPRNG do ws_token: {e}")))?;
        let ws_token = hex_minusculo(&token[..]);

        let (tx_cmd, mut rx_cmd) = mpsc::channel::<QuadroTela>(64);
        let (tx_saida, rx_saida) = mpsc::channel::<SaidaClienteTela>(2);
        let consumido = {
            let mut g = self.clientes.lock().unwrap_or_else(|e| e.into_inner());
            let Some(s) = g.get_mut(&ponte_id) else {
                return Err(ErroRede::Invalido("ponte de tela cancelada".into()));
            };
            s.sessao_hospedeiro = Some(sessao_id.clone());
            s.ws_token = Some(zeroize::Zeroizing::new(ws_token.clone()));
            s.token_expira = Instant::now() + TTL_WS_TOKEN;
            s.tx_cmd = Some(tx_cmd);
            s.rx_saida = Some(rx_saida);
            Arc::clone(&s.consumido)
        };
        // a ponte já está no mapa: a partir daqui quem tira é a task
        desfazer.2 = true;
        drop(desfazer);

        let (tx_lido, mut rx_lido) = mpsc::channel::<ResRede<Vec<u8>>>(2);
        let leitor = tokio::spawn(async move {
            loop {
                let r = ler_frame(&mut rd, MAX_QUADRO_TELA_BYTES).await;
                let fim = r.is_err();
                if tx_lido.send(r).await.is_err() || fim {
                    break;
                }
            }
        });
        let eu = Arc::clone(self);
        let pid = ponte_id.clone();
        let expira_token = tokio::time::Instant::now() + TTL_WS_TOKEN;
        tokio::spawn(async move {
            let _leitor = AbortarAoSair(leitor.abort_handle());
            let motivo_fim: Option<String> = loop {
                tokio::select! {
                    biased;
                    _ = cancelar_rx.changed() => {
                        break Some(cancelar_rx.borrow().clone().unwrap_or_else(|| "cliente_fechou".into()));
                    }
                    _ = tokio::time::sleep_until(expira_token), if !consumido.load(Ordering::Acquire) => {
                        break Some("ws_token_expirado".into());
                    }
                    cmd = rx_cmd.recv() => {
                        let Some(q) = cmd else { break Some("cliente_fechou".into()) };
                        if let QuadroTela::Encerrar { motivo } = &q {
                            break Some(motivo.clone());
                        }
                        if !escrever(&mut wr, &q).await {
                            let _ = tx_saida.try_send(SaidaClienteTela::Texto(json!({ "tipo": "encerrada", "motivo": "conexao_perdida" })));
                            break None;
                        }
                    }
                    lido = rx_lido.recv() => {
                        let Some(Ok(bytes)) = lido else {
                            let _ = tx_saida.send(SaidaClienteTela::Texto(json!({ "tipo": "encerrada", "motivo": "conexao_perdida" }))).await;
                            break None;
                        };
                        // tudo validado (sentido, dimensões, grade, WebP) antes de chegar ao visor
                        let saida = match QuadroTela::decodificar_na_direcao(&bytes, DirecaoTela::HospedeiroParaCliente) {
                            Ok(QuadroTela::Quadro { .. }) => SaidaClienteTela::Binario(bytes),
                            Ok(QuadroTela::Estado { modo, motivo, monitor_ativo }) => SaidaClienteTela::Texto(json!({
                                "tipo": "estado", "modo": modo, "motivo": motivo, "monitor_ativo": monitor_ativo,
                            })),
                            Ok(QuadroTela::Erro { codigo, mensagem }) => SaidaClienteTela::Texto(json!({
                                "tipo": "erro", "codigo": codigo, "mensagem": mensagem,
                            })),
                            Ok(QuadroTela::Encerrar { motivo }) => {
                                let _ = tx_saida.send(SaidaClienteTela::Texto(json!({ "tipo": "encerrada", "motivo": motivo }))).await;
                                break None;
                            }
                            Ok(_) => continue,
                            Err(e) => {
                                let _ = tx_saida.try_send(SaidaClienteTela::Texto(json!({
                                    "tipo": "encerrada", "motivo": "quadro_invalido", "mensagem": e.to_string(),
                                })));
                                break Some("quadro_invalido".into());
                            }
                        };
                        if tx_saida.send(saida).await.is_err() {
                            break Some("cliente_fechou".into());
                        }
                    }
                }
            };
            if let Some(m) = motivo_fim {
                let _ = escrever(&mut wr, &QuadroTela::Encerrar { motivo: m.clone() }).await;
                let _ = tx_saida.try_send(SaidaClienteTela::Texto(json!({ "tipo": "encerrada", "motivo": m })));
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), wr.shutdown()).await;
            eu.clientes.lock().unwrap_or_else(|e| e.into_inner()).remove(&pid);
        });
        Ok(RespostaAbrirTela {
            ponte_id,
            sessao_id,
            ws_token,
            largura,
            altura,
            monitores,
            monitor_ativo,
            modo,
            peer_device_id,
            peer_nome,
        })
    }

    /// Entrega (uma única vez, com `ws_token` válido em tempo constante e dentro de [`TTL_WS_TOKEN`]) os canais da
    /// ponte `ponte_id` ao WebSocket local. O token é zerado no consumo.
    pub fn cliente_tomar_canal(
        &self,
        ponte_id: &str,
        ws_token: &str,
    ) -> ResRede<(mpsc::Sender<QuadroTela>, mpsc::Receiver<SaidaClienteTela>)> {
        let mut g = self.clientes.lock().unwrap_or_else(|e| e.into_inner());
        let s = g
            .get_mut(ponte_id)
            .ok_or_else(|| ErroRede::NaoAutorizado("sessão de tela inexistente".into()))?;
        if s.ws_token.is_some() && Instant::now() > s.token_expira {
            s.ws_token = None;
            return Err(ErroRede::NaoAutorizado("ws_token expirado".into()));
        }
        let confere = match s.ws_token.as_ref() {
            Some(esperado) => igual_tempo_constante(esperado.as_bytes(), ws_token.trim().as_bytes()),
            None => {
                return Err(ErroRede::NaoAutorizado("o WebSocket desta sessão já foi aberto (ou ainda não abriu)".into()));
            }
        };
        if !confere {
            return Err(ErroRede::NaoAutorizado("ws_token inválido".into()));
        }
        // uso único: o token some (e é zerado) já no consumo
        s.ws_token = None;
        let (Some(tx), Some(rx)) = (s.tx_cmd.clone(), s.rx_saida.take()) else {
            return Err(ErroRede::NaoAutorizado("o WebSocket desta sessão já foi aberto".into()));
        };
        s.consumido.store(true, Ordering::Release);
        Ok((tx, rx))
    }

    /// Fecha uma ponte de cliente (o corte vai fora da fila de comandos; a task manda `Encerrar` ao hospedeiro).
    pub fn cliente_fechar(&self, ponte_id: &str) -> bool {
        let g = self.clientes.lock().unwrap_or_else(|e| e.into_inner());
        match g.get(ponte_id) {
            Some(s) => {
                let _ = s.cancelar.send(Some("cliente_fechou".into()));
                true
            }
            None => false,
        }
    }

    /// Tira do mapa uma ponte que nunca chegou a abrir (falhou ao discar).
    pub fn descartar_ponte(&self, ponte_id: &str) {
        let mut g = self.clientes.lock().unwrap_or_else(|e| e.into_inner());
        if g.get(ponte_id).is_some_and(|s| s.sessao_hospedeiro.is_none()) {
            g.remove(ponte_id);
        }
    }

    /// Fecha todas as pontes de cliente (pausa da rede); devolve quantas.
    pub fn encerrar_pontes(&self, motivo: &str) -> usize {
        let g = self.clientes.lock().unwrap_or_else(|e| e.into_inner());
        for s in g.values() {
            let _ = s.cancelar.send(Some(motivo.to_string()));
        }
        g.len()
    }

    /// `ponte_id` das pontes de cliente vivas (abrindo ou abertas).
    pub fn sessoes_cliente(&self) -> Vec<String> {
        self.clientes.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn comandos_ws_viram_quadros() {
        let c: ComandoWsTela = serde_json::from_str(r#"{"tipo":"mouse_move","x":0.5,"y":0.25}"#).unwrap();
        assert_eq!(c.para_quadro(), QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm: 0.5, y_norm: 0.25 }));
        let c: ComandoWsTela = serde_json::from_str(r#"{"tipo":"tecla","codigo":"KeyA","pressionado":true}"#).unwrap();
        assert!(matches!(c.para_quadro(), QuadroTela::Entrada(EventoEntradaTela::Tecla { mods: 0, .. })));
        let c: ComandoWsTela = serde_json::from_str(r#"{"tipo":"elevar"}"#).unwrap();
        match c.para_quadro() {
            QuadroTela::ElevarControle { expira_em, assinatura_p256_v2: None, .. } => assert!(expira_em > agora_unix()),
            outro => panic!("{outro:?}"),
        }
        let c: ComandoWsTela = serde_json::from_str(r#"{"tipo":"ack","geracao":7}"#).unwrap();
        assert_eq!(c.para_quadro(), QuadroTela::Ack { geracao: 7 });
        assert!(serde_json::from_str::<ComandoWsTela>(r#"{"tipo":"formatar_disco"}"#).is_err());
        let b = QuadroTela::Quadro { geracao: 42, largura: 1, altura: 1, completo: true, tiles: vec![] }.codificar().unwrap();
        assert_eq!(SaidaClienteTela::Binario(b).geracao(), Some(42));
    }

    #[test]
    fn debug_da_resposta_nunca_mostra_o_ws_token() {
        let r = RespostaAbrirTela {
            ponte_id: "p".into(),
            sessao_id: "s".into(),
            ws_token: "segredo-do-ws-token-0123456789".into(),
            largura: 1,
            altura: 1,
            monitores: vec![],
            monitor_ativo: "m".into(),
            modo: ModoTela::SomenteVer,
            peer_device_id: "d".into(),
            peer_nome: "n".into(),
        };
        let d = format!("{r:?}");
        assert!(!d.contains("segredo-do-ws-token"), "{d}");
        assert!(d.contains("<redigido>"));
        // a tela continua recebendo o token (é para ela que ele existe)
        assert_eq!(serde_json::to_value(&r).unwrap()["ws_token"], "segredo-do-ws-token-0123456789");
    }

    fn webp_minimo(w: u32, h: u32) -> Vec<u8> {
        let mut corpo = vec![0x2f];
        corpo.extend_from_slice(&((w - 1) | ((h - 1) << 14)).to_le_bytes());
        corpo.extend_from_slice(&[0, 0, 0]);
        let mut b = b"RIFF".to_vec();
        b.extend_from_slice(&((12 + corpo.len()) as u32).to_le_bytes());
        b.extend_from_slice(b"WEBPVP8L");
        b.extend_from_slice(&(corpo.len() as u32).to_le_bytes());
        b.extend_from_slice(&corpo);
        b
    }

    fn aberta(largura: u16, altura: u16) -> Vec<u8> {
        QuadroTela::Aberta {
            sessao_id: "id-do-hospedeiro".into(),
            monitores: vec![],
            monitor_ativo: "m1".into(),
            largura,
            altura,
            modo: ModoTela::Controlar,
        }
        .codificar()
        .unwrap()
    }

    /// Hospedeiro falso: lê o `Abrir` e responde com os frames crus dados.
    fn hospedeiro_falso(frames: Vec<Vec<u8>>) -> tokio::io::DuplexStream {
        use super::super::transporte::escrever_frame;
        let (cli, mut host) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move {
            let _ = ler_frame(&mut host, 1 << 16).await;
            for f in frames {
                if escrever_frame(&mut host, &f, MAX_QUADRO_TELA_BYTES).await.is_err() {
                    return;
                }
            }
            // segura a conexão aberta até o outro lado fechar
            let _ = ler_frame(&mut host, 1 << 16).await;
            let _ = ler_frame(&mut host, 1 << 16).await;
        });
        cli
    }

    fn servidor() -> (Arc<ServidorTela>, std::path::PathBuf) {
        let pasta = std::env::temp_dir().join(format!("atelier-tela-srv-{}", uuid::Uuid::new_v4()));
        (Arc::new(ServidorTela::novo(&pasta, Arc::new(super::super::chaveiro::ChaveiroMemoria::novo()))), pasta)
    }

    const ABRIR: QuadroTela = QuadroTela::Abrir { monitor_id: None, largura_max: 0, fps_max: 10 };

    #[tokio::test]
    async fn ponte_recusa_dimensoes_e_tiles_invalidos_do_hospedeiro() {
        let (s, pasta) = servidor();
        // 1. `Aberta` com tela acima do teto: a abertura falha e a ponte some do mapa
        let mut grande = aberta(100, 100);
        let n = grande.len();
        grande[n - 5..n - 3].copy_from_slice(&9000u16.to_be_bytes());
        let (pid, rx) = s.registrar_ponte([1; 32]).unwrap();
        let r = s.abrir_cliente(pid, rx, hospedeiro_falso(vec![grande]), ABRIR, "d".into(), "n".into()).await;
        assert!(r.is_err(), "{r:?}");
        assert!(s.sessoes_cliente().is_empty());

        // 2. `Aberta` boa e depois um quadro com tile duplicado: nunca chega ao visor
        let mut ruim = vec![0x03];
        ruim.extend_from_slice(&1u64.to_be_bytes());
        ruim.extend_from_slice(&300u16.to_be_bytes());
        ruim.extend_from_slice(&200u16.to_be_bytes());
        ruim.push(1);
        ruim.extend_from_slice(&2u32.to_be_bytes());
        for _ in 0..2 {
            for v in [0u16, 0, 128, 128] {
                ruim.extend_from_slice(&v.to_be_bytes());
            }
            let w = webp_minimo(128, 128);
            ruim.extend_from_slice(&(w.len() as u32).to_be_bytes());
            ruim.extend_from_slice(&w);
        }
        let (pid, rx) = s.registrar_ponte([2; 32]).unwrap();
        let resp = s.abrir_cliente(pid, rx, hospedeiro_falso(vec![aberta(300, 200), ruim]), ABRIR, "d".into(), "n".into()).await.unwrap();
        assert_eq!(resp.modo, ModoTela::Controlar, "o modo inicial vem do hospedeiro; o visor ignora (ver PortalTela)");
        assert_ne!(resp.ponte_id, "id-do-hospedeiro");
        let (_tx, mut rx) = s.cliente_tomar_canal(&resp.ponte_id, &resp.ws_token).unwrap();
        let saida = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
        match saida {
            SaidaClienteTela::Texto(v) => {
                assert_eq!(v["tipo"], "encerrada");
                assert_eq!(v["motivo"], "quadro_invalido");
            }
            outro => panic!("quadro inválido chegou ao visor: {outro:?}"),
        }
        let fim = Instant::now() + Duration::from_secs(5);
        while !s.sessoes_cliente().is_empty() {
            assert!(Instant::now() < fim, "a ponte encerra");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // 3. pausa durante a abertura: cancela sem esperar o hospedeiro responder
        let (pid, rx) = s.registrar_ponte([3; 32]).unwrap();
        let (cli, _host) = tokio::io::duplex(1 << 16);
        let s2 = Arc::clone(&s);
        let h = tokio::spawn(async move { s2.abrir_cliente(pid, rx, cli, ABRIR, "d".into(), "n".into()).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let t0 = Instant::now();
        s.definir_rede_pausada(true);
        assert!(h.await.unwrap().is_err());
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert!(s.sessoes_cliente().is_empty());
        let _ = std::fs::remove_dir_all(&pasta);
    }

    #[test]
    fn cota_de_sessoes_global_e_por_dispositivo() {
        let pasta = std::env::temp_dir().join(format!("atelier-tela-cota-{}", uuid::Uuid::new_v4()));
        let s = Arc::new(ServidorTela::novo(&pasta, Arc::new(super::super::chaveiro::ChaveiroMemoria::novo())));
        let peer = |b: u8| PeerTela {
            device_pub: [b; 32],
            device_id: format!("d{b}"),
            nome: "x".into(),
            papel: PapelDispositivo::Par,
            dono_id: "dono".into(),
        };
        let r1 = s.reservar(&peer(1)).ok().unwrap();
        assert_eq!(s.reservar(&peer(1)).err().unwrap().codigo, "limite_sessoes_tela", "1 por dispositivo");
        let r2 = s.reservar(&peer(2)).ok().unwrap();
        assert_eq!(s.reservar(&peer(3)).err().unwrap().codigo, "limite_sessoes_tela", "2 no total");
        assert_eq!(s.sessoes_reservadas(), 2);
        assert!(s.sessoes().is_empty(), "abrindo não aparece na pílula");
        // revogação/derrubada alcançam quem ainda está abrindo, e o corte de entrada liga na hora
        let (_g1, rx1, corte1) = &r1;
        *corte1.lock().unwrap() = Arc::new(AtomicBool::new(false));
        assert_eq!(s.desconectar_por_device(&[1; 32], "dispositivo_revogado"), 1);
        assert_eq!(rx1.borrow().as_deref(), Some("dispositivo_revogado"));
        assert!(corte1.lock().unwrap().load(Ordering::Acquire));
        drop(r1);
        assert_eq!(s.sessoes_reservadas(), 1, "a reserva some ao sair do escopo");
        let r3 = s.reservar(&peer(3)).ok().unwrap();
        assert_eq!(s.derrubar_todas("controle_remoto_bloqueado"), 2);
        assert_eq!(r3.1.borrow().as_deref(), Some("controle_remoto_bloqueado"));
        drop((r2, r3));
        assert_eq!(s.sessoes_reservadas(), 0);
        // pausa: nem ponte nova
        s.definir_rede_pausada(true);
        assert!(s.registrar_ponte([9; 32]).is_err());
        s.definir_rede_pausada(false);
        let (pid, rx) = s.registrar_ponte([9; 32]).unwrap();
        assert_eq!(s.desconectar_por_device(&[9; 32], "dispositivo_revogado"), 1);
        assert_eq!(rx.borrow().as_deref(), Some("dispositivo_revogado"));
        assert!(s.sessoes_cliente().contains(&pid));
        let _ = std::fs::remove_dir_all(&pasta);
    }

    #[tokio::test]
    async fn ws_token_expirado_e_recusado() {
        let (s, pasta) = servidor();
        let (pid, rx) = s.registrar_ponte([7; 32]).unwrap();
        let resp = s.abrir_cliente(pid, rx, hospedeiro_falso(vec![aberta(100, 100)]), ABRIR, "d".into(), "n".into()).await.unwrap();
        {
            let mut g = s.clientes.lock().unwrap();
            let reg = g.get_mut(&resp.ponte_id).unwrap();
            reg.token_expira = Instant::now() - Duration::from_secs(1);
        }
        let err = s.cliente_tomar_canal(&resp.ponte_id, &resp.ws_token).unwrap_err();
        assert!(err.to_string().contains("ws_token expirado"), "{err}");
        assert!(s.cliente_tomar_canal(&resp.ponte_id, &resp.ws_token).is_err(), "token expirado foi zerado");
        s.cliente_fechar(&resp.ponte_id);
        let _ = std::fs::remove_dir_all(&pasta);
    }
}
