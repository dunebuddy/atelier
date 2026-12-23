//! Servidor e cliente do Portal Remoto de Tela/Janela (#150, Fatia 1A) sobre o canal mTLS `CANAL_TELA` (`0x03`).
//!
//! **Hospedeiro** ([`ServidorTela::atender_hospedeiro`]): o `RedeGerente` entrega o stream já autenticado (mTLS +
//! `K_rede` + atestado) e a identidade do peer. A sessão:
//! 1. espera `Abrir`, aplica a política fail-closed ([`avaliar_abertura`]) e abre o backend de captura;
//! 2. nasce em `SomenteVer`, manda `Aberta` + um quadro completo e depois só os tiles que mudaram, com no máximo
//!    [`JANELA_QUADROS_EM_VOO`] quadros sem `Ack` (nunca acumula fila);
//! 3. descarta **no servidor** toda entrada fora de `Controlar` e dentro da área protegida da pílula;
//! 4. a cada tick reconfere kill-switch, opt-in, lista de Companions e (a cada `reconferir_politica`) revogação;
//!    rebaixa sozinha após `decaimento_controle` sem entrada e encerra após `ociosidade` sem nada do cliente;
//! 5. emite `tela_sessao_aberta` / `tela_modo_mudou` / `tela_sessao_encerrada` (`acao: "rede"`) para a pílula e
//!    grava auditoria local.
//!
//! **Cliente desktop** ([`ServidorTela::abrir_cliente`]): abre a sessão num `Par`, guarda um `ws_token` efêmero e
//! faz a ponte com o WebSocket local (`/api/rede/tela/ws/{sessao_id}`): quadros binários (o próprio
//! [`QuadroTela::Quadro`] codificado) para o Canvas e comandos JSON ([`ComandoWsTela`]) de volta.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

use super::chaveiro::CofreChavesRede;
use super::tela::{
    EventoEntradaTela, InfoMonitor, JANELA_QUADROS_EM_VOO, ModoTela, QuadroTela, escrever_quadro_tela, ler_quadro_tela,
};
use super::tela_captura::{CodificadorTiles, FabricaBackendNativo, FabricaBackendTela, ProvedorTela, QuadroCodificado};
use super::tela_entrada::InjetorEntradaTela;
use super::tela_seguranca::{
    AreaProtegida, ArmazemConfigTela, AuditoriaTela, EstadoConfigTela, PedidoElevacaoCompanion, PeerTela, RegistroNonces,
    TemposTela, avaliar_abertura, avaliar_elevacao_par, verificar_elevacao_companion,
};
use super::tipos::{ErroRede, PapelDispositivo, ResRede};
use super::transporte::{hex_minusculo, igual_tempo_constante};

/// Prazo para o cliente mandar `Abrir` (e para o hospedeiro responder `Aberta`).
const PRAZO_ABERTURA: Duration = Duration::from_secs(10);
/// Prazo de uma escrita no canal (cliente que não lê não prende a sessão).
const PRAZO_ESCRITA: Duration = Duration::from_secs(5);
/// Prazo de uma captura + codificação.
const PRAZO_CAPTURA: Duration = Duration::from_secs(5);

/// O que o hospedeiro precisa do `RedeGerente` (sem acoplar o servidor ao gerente).
pub trait AmbienteHospedeiroTela: Send + Sync {
    /// Kill-switch local (`preferencias.rede.controle_remoto_bloqueado`).
    fn controle_remoto_bloqueado(&self) -> bool;
    /// Revalida o peer no log de confiança (revogado/suspenso/inativo = `Err`).
    fn revalidar_peer(&self, device_pub: &[u8; 32]) -> Result<(), String>;
    /// Chave P-256 já fixada para o Companion (fail-closed em arquivo corrompido).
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

struct RegistroSessao {
    info: InfoSessaoTela,
    derrubar: watch::Sender<Option<String>>,
}

/// Saída da ponte do cliente para o WebSocket local.
#[derive(Clone, Debug, PartialEq)]
pub enum SaidaClienteTela {
    /// Um [`QuadroTela::Quadro`] codificado (tag `0x03`, `geracao` u64 BE nos bytes `1..9`).
    Binario(Vec<u8>),
    /// Estado, erro ou encerramento em JSON.
    Texto(Value),
}

impl SaidaClienteTela {
    /// `geracao` de um quadro binário (para o `Ack` depois de entregue ao Canvas).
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

struct SessaoCliente {
    ws_token: zeroize::Zeroizing<String>,
    tx_cmd: mpsc::Sender<QuadroTela>,
    rx_saida: Option<mpsc::Receiver<SaidaClienteTela>>,
    tarefa: tokio::task::AbortHandle,
}

/// Resposta de `POST /api/rede/tela/abrir`.
#[derive(Clone, Debug, Serialize)]
pub struct RespostaAbrirTela {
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

/// Comandos JSON que a tela manda pelo WebSocket local.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum ComandoWsTela {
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

    /// Registra (ou limpa, com `None`) a área protegida da pílula.
    pub fn definir_area_protegida(&self, area: Option<AreaProtegida>) -> ResRede<()> {
        if let Some(a) = &area {
            a.retangulo.validar()?;
        }
        *self.area.write().unwrap_or_else(|e| e.into_inner()) = area;
        Ok(())
    }

    pub fn area_protegida(&self) -> Option<AreaProtegida> {
        self.area.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn sessoes(&self) -> Vec<InfoSessaoTela> {
        let mut v: Vec<InfoSessaoTela> =
            self.sessoes.lock().unwrap_or_else(|e| e.into_inner()).values().map(|r| r.info.clone()).collect();
        v.sort_by(|a, b| a.iniciada_em.cmp(&b.iniciada_em));
        v
    }

    /// Derruba uma sessão de hospedeiro; devolve se existia.
    pub fn derrubar(&self, sessao_id: &str, motivo: &str) -> bool {
        let g = self.sessoes.lock().unwrap_or_else(|e| e.into_inner());
        match g.get(sessao_id) {
            Some(r) => {
                let _ = r.derrubar.send(Some(motivo.to_string()));
                true
            }
            None => false,
        }
    }

    /// Derruba todas as sessões de hospedeiro; devolve quantas.
    pub fn derrubar_todas(&self, motivo: &str) -> usize {
        let g = self.sessoes.lock().unwrap_or_else(|e| e.into_inner());
        for r in g.values() {
            let _ = r.derrubar.send(Some(motivo.to_string()));
        }
        g.len()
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
        let recusar = |codigo: &str, mensagem: &str| QuadroTela::Erro { codigo: codigo.into(), mensagem: mensagem.into() };

        // 1. `Abrir`
        let (monitor_pedido, largura_max, fps_max) = match tokio::time::timeout(PRAZO_ABERTURA, ler_quadro_tela(&mut rd)).await {
            Ok(Ok(QuadroTela::Abrir { monitor_id, largura_max, fps_max })) => (monitor_id, largura_max, fps_max),
            _ => {
                let _ = escrever(&mut wr, &recusar("abrir_esperado", "a sessão começa com Abrir")).await;
                return;
            }
        };

        // 2. política fail-closed
        let cfg = self.config.carregar();
        if let Err(r) = avaliar_abertura(&cfg, amb.controle_remoto_bloqueado(), &ident.dono_id, &peer) {
            self.auditoria.registrar("recusa", "", &peer, Some(r.codigo), json!({}));
            let _ = escrever(&mut wr, &recusar(r.codigo, &r.mensagem)).await;
            let _ = wr.shutdown().await;
            return;
        }
        if let Err(m) = amb.revalidar_peer(&peer.device_pub) {
            self.auditoria.registrar("recusa", "", &peer, Some("dispositivo_revogado"), json!({}));
            let _ = escrever(&mut wr, &recusar("dispositivo_revogado", &m)).await;
            return;
        }

        // 3. backend de captura
        let fabrica = self.fabrica.read().unwrap_or_else(|e| e.into_inner()).clone();
        let aberto = tokio::task::spawn_blocking(move || {
            let mut p = fabrica.provedor()?;
            let ms = p.listar_monitores()?;
            Ok::<_, super::tela_captura::ErroBackendTela>((p, ms))
        })
        .await;
        let (provedor, monitores) = match aberto {
            Ok(Ok((p, ms))) if !ms.is_empty() => (p, ms),
            Ok(Ok(_)) => {
                let _ = escrever(&mut wr, &recusar("backend_tela_indisponivel", "nenhum monitor disponível")).await;
                return;
            }
            Ok(Err(e)) => {
                self.auditoria.registrar("recusa", "", &peer, Some(e.codigo), json!({ "mensagem": e.mensagem }));
                let _ = escrever(&mut wr, &recusar(e.codigo, &e.mensagem)).await;
                return;
            }
            Err(e) => {
                let _ = escrever(&mut wr, &recusar("backend_tela_indisponivel", &e.to_string())).await;
                return;
            }
        };
        let mut monitor_ativo = monitor_pedido
            .filter(|id| monitores.iter().any(|m| &m.id == id))
            .or_else(|| monitores.iter().find(|m| m.primario).map(|m| m.id.clone()))
            .unwrap_or_else(|| monitores[0].id.clone());
        let provedor: Compartilhado<Box<dyn ProvedorTela>> = Arc::new(Mutex::new(provedor));
        let codificador = Arc::new(Mutex::new(CodificadorTiles::novo(largura_max)));
        let primeiro = match capturar_codificar(provedor.clone(), codificador.clone(), monitor_ativo.clone(), true).await {
            Ok(q) => q,
            Err((c, m)) => {
                let _ = escrever(&mut wr, &recusar(c, &m)).await;
                return;
            }
        };

        // 4. sessão registrada
        let sessao_id = uuid::Uuid::new_v4().to_string();
        let (derrubar_tx, mut derrubar_rx) = watch::channel::<Option<String>>(None);
        let info = InfoSessaoTela {
            sessao_id: sessao_id.clone(),
            peer_nome: peer.nome.clone(),
            peer_device_id: peer.device_id.clone(),
            papel: peer.papel.as_str().to_string(),
            modo: ModoTela::SomenteVer,
            monitor_ativo: monitor_ativo.clone(),
            iniciada_em: crate::db::agora(),
            entradas_descartadas: 0,
            entradas_bloqueadas_pilula: 0,
        };
        self.sessoes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sessao_id.clone(), RegistroSessao { info, derrubar: derrubar_tx });
        Self::evento(amb.as_ref(), "tela_sessao_aberta", &sessao_id, &peer, ModoTela::SomenteVer, None);
        self.auditoria.registrar("inicio", &sessao_id, &peer, None, json!({ "monitor": monitor_ativo }));

        let mut geracao_enviada: u64 = 1;
        let mut acked: u64 = 0;
        let mut ok = escrever(
            &mut wr,
            &QuadroTela::Aberta {
                sessao_id: sessao_id.clone(),
                monitores: monitores.clone(),
                monitor_ativo: monitor_ativo.clone(),
                largura: primeiro.largura,
                altura: primeiro.altura,
                modo: ModoTela::SomenteVer,
            },
        )
        .await;
        if ok {
            ok = escrever(
                &mut wr,
                &QuadroTela::Quadro {
                    geracao: geracao_enviada,
                    largura: primeiro.largura,
                    altura: primeiro.altura,
                    completo: true,
                    tiles: primeiro.tiles,
                },
            )
            .await;
        }

        // leitor separado: `ler_quadro_tela` não é cancel-safe dentro do `select!`
        let (tx_in, mut rx_in) = mpsc::channel::<ResRede<QuadroTela>>(64);
        let leitor = tokio::spawn(async move {
            loop {
                let r = ler_quadro_tela(&mut rd).await;
                let fim = r.is_err();
                if tx_in.send(r).await.is_err() || fim {
                    break;
                }
            }
        });

        let tempos = *self.tempos.read().unwrap_or_else(|e| e.into_inner());
        let intervalo = Duration::from_millis(1000 / u64::from(fps_max.max(1)));
        let mut tick = tokio::time::interval(intervalo);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut modo = ModoTela::SomenteVer;
        let mut ultimo_contato = Instant::now();
        let mut ultima_entrada = Instant::now();
        let mut ultima_politica = Instant::now();
        let mut pedir_completo = false;
        let mut injetor: Option<Compartilhado<Box<dyn InjetorEntradaTela>>> = None;
        let mut botoes_pressionados: u8 = 0;
        let mut ultima_pos: (f32, f32) = (0.5, 0.5);
        let mut descartadas: u64 = 0;
        let mut bloqueadas: u64 = 0;

        macro_rules! enviar_ou_sair {
            ($l:lifetime, $q:expr) => {
                if !escrever(&mut wr, &$q).await {
                    break $l "conexao_perdida".to_string();
                }
            };
        }
        macro_rules! rebaixar {
            ($l:lifetime, $motivo:expr) => {{
                modo = ModoTela::SomenteVer;
                let motivo: &str = $motivo;
                self.atualizar_info(&sessao_id, |i| i.modo = ModoTela::SomenteVer);
                Self::evento(amb.as_ref(), "tela_modo_mudou", &sessao_id, &peer, modo, Some(motivo));
                self.auditoria.registrar("rebaixar", &sessao_id, &peer, Some(motivo), json!({}));
                enviar_ou_sair!($l, QuadroTela::Estado { modo, motivo: Some(motivo.to_string()), monitor_ativo: monitor_ativo.clone() });
            }};
        }

        let motivo_fim: String = 'sessao: loop {
            if !ok {
                break 'sessao "conexao_perdida".to_string();
            }
            tokio::select! {
                biased;
                mudou = derrubar_rx.changed() => {
                    let m = if mudou.is_ok() { derrubar_rx.borrow().clone() } else { None };
                    break 'sessao m.unwrap_or_else(|| "servidor_encerrou".to_string());
                }
                msg = rx_in.recv() => {
                    let q = match msg {
                        Some(Ok(q)) => q,
                        _ => break 'sessao "conexao_perdida".to_string(),
                    };
                    ultimo_contato = Instant::now();
                    match q {
                        QuadroTela::Ack { geracao } => {
                            if geracao <= geracao_enviada {
                                acked = acked.max(geracao);
                            }
                        }
                        QuadroTela::Entrada(mut ev) => {
                            if modo != ModoTela::Controlar {
                                descartadas += 1;
                                self.atualizar_info(&sessao_id, |i| i.entradas_descartadas = descartadas);
                                continue;
                            }
                            let area = self.area_protegida();
                            if let Some((x, y)) = ev.posicao()
                                && area.as_ref().is_some_and(|a| a.bloqueia(&monitor_ativo, x, y))
                            {
                                // soltar um botão já pressionado fora da pílula: solta na última posição permitida
                                match &mut ev {
                                    EventoEntradaTela::MouseBotao { botao, pressionado: false, x_norm, y_norm }
                                        if botoes_pressionados & (1 << *botao) != 0 =>
                                    {
                                        *x_norm = ultima_pos.0;
                                        *y_norm = ultima_pos.1;
                                    }
                                    _ => {
                                        bloqueadas += 1;
                                        self.atualizar_info(&sessao_id, |i| i.entradas_bloqueadas_pilula = bloqueadas);
                                        continue;
                                    }
                                }
                            }
                            ultima_entrada = Instant::now();
                            if let Some(p) = ev.posicao() {
                                ultima_pos = p;
                            }
                            if let EventoEntradaTela::MouseBotao { botao, pressionado, .. } = &ev {
                                if *pressionado {
                                    botoes_pressionados |= 1 << *botao;
                                } else {
                                    botoes_pressionados &= !(1 << *botao);
                                }
                            }
                            if let EventoEntradaTela::ColarTexto { texto } = &ev {
                                self.auditoria.registrar("colar_texto", &sessao_id, &peer, None, json!({ "bytes": texto.len() }));
                            }
                            if injetor.is_none() {
                                let f = self.fabrica.read().unwrap_or_else(|e| e.into_inner()).clone();
                                match tokio::task::spawn_blocking(move || f.injetor()).await {
                                    Ok(Ok(i)) => injetor = Some(Arc::new(Mutex::new(i))),
                                    Ok(Err(e)) => {
                                        enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: e.codigo.into(), mensagem: e.mensagem });
                                        rebaixar!('sessao, "backend_entrada_indisponivel");
                                        continue;
                                    }
                                    Err(e) => {
                                        enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: "backend_entrada_indisponivel".into(), mensagem: e.to_string() });
                                        rebaixar!('sessao, "backend_entrada_indisponivel");
                                        continue;
                                    }
                                }
                            }
                            let Some(inj) = injetor.clone() else { continue };
                            let Some(mon) = monitores.iter().find(|m| m.id == monitor_ativo).cloned() else { continue };
                            let prazo = if matches!(ev, EventoEntradaTela::ColarTexto { .. }) { Duration::from_secs(120) } else { PRAZO_ESCRITA };
                            let r = tokio::time::timeout(
                                prazo,
                                tokio::task::spawn_blocking(move || inj.lock().unwrap_or_else(|e| e.into_inner()).injetar(&mon, &ev)),
                            )
                            .await;
                            match r {
                                Ok(Ok(Ok(()))) => {}
                                Ok(Ok(Err(e))) => enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: e.codigo.into(), mensagem: e.mensagem }),
                                _ => enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: "falha_entrada".into(), mensagem: "injeção de entrada falhou ou excedeu o prazo".into() }),
                            }
                        }
                        QuadroTela::ElevarControle { nonce_cliente, expira_em, assinatura_p256_v2 } => {
                            let cfg = self.config.carregar();
                            let r = if amb.controle_remoto_bloqueado() {
                                Err(super::tela_seguranca::RecusaTela::nova("controle_remoto_bloqueado", "kill-switch ligado"))
                            } else {
                                match peer.papel {
                                    PapelDispositivo::Par => avaliar_elevacao_par(&cfg),
                                    PapelDispositivo::Companion => match amb.chave_p256_pinada(&peer.device_pub) {
                                        Ok(pinada) => {
                                            let pedido = PedidoElevacaoCompanion {
                                                sessao_id: &sessao_id,
                                                hospedeiro_device_id: &ident.device_id,
                                                nonce_cliente: &nonce_cliente,
                                                expira_em,
                                                assinatura: assinatura_p256_v2.as_ref(),
                                            };
                                            let mut n = self.nonces.lock().unwrap_or_else(|e| e.into_inner());
                                            verificar_elevacao_companion(&cfg, &peer, pinada.as_deref(), &pedido, &mut n, agora_unix())
                                        }
                                        Err(m) => Err(super::tela_seguranca::RecusaTela::nova("pins_p256_corrompido", m)),
                                    },
                                    PapelDispositivo::Librarian => {
                                        Err(super::tela_seguranca::RecusaTela::nova("librarian_bloqueado", "Librarian nunca controla"))
                                    }
                                }
                            };
                            match r {
                                Ok(()) => {
                                    modo = ModoTela::Controlar;
                                    ultima_entrada = Instant::now();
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
                            if modo == ModoTela::Controlar {
                                rebaixar!('sessao, "pedido_cliente");
                            } else {
                                enviar_ou_sair!('sessao, QuadroTela::Estado { modo, motivo: None, monitor_ativo: monitor_ativo.clone() });
                            }
                        }
                        QuadroTela::TrocarMonitor { monitor_id } => {
                            if monitores.iter().any(|m| m.id == monitor_id) {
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
                _ = tick.tick() => {
                    // política reconferida a cada tick (barato: stat do arquivo + leitura do kill-switch)
                    if amb.controle_remoto_bloqueado() {
                        break 'sessao "controle_remoto_bloqueado".to_string();
                    }
                    let cfg = self.config.carregar();
                    if cfg.aviso.is_some() || !cfg.config.habilitada {
                        break 'sessao "tela_desabilitada".to_string();
                    }
                    if peer.papel == PapelDispositivo::Companion
                        && !cfg.config.companions_permitidos.iter().any(|d| d == &peer.device_id)
                    {
                        break 'sessao "companion_nao_permitido".to_string();
                    }
                    if ultima_politica.elapsed() >= tempos.reconferir_politica {
                        ultima_politica = Instant::now();
                        if amb.revalidar_peer(&peer.device_pub).is_err() {
                            break 'sessao "dispositivo_revogado".to_string();
                        }
                    }
                    if modo == ModoTela::Controlar && !cfg.config.permitir_controle {
                        rebaixar!('sessao, "controle_desabilitado");
                    }
                    if modo == ModoTela::Controlar && ultima_entrada.elapsed() >= tempos.decaimento_controle {
                        rebaixar!('sessao, "inatividade");
                    }
                    if ultimo_contato.elapsed() >= tempos.ociosidade {
                        break 'sessao "ociosidade".to_string();
                    }
                    if geracao_enviada.saturating_sub(acked) >= JANELA_QUADROS_EM_VOO {
                        continue;
                    }
                    let forcar = std::mem::take(&mut pedir_completo);
                    match capturar_codificar(provedor.clone(), codificador.clone(), monitor_ativo.clone(), forcar).await {
                        Ok(q) if q.completo || !q.tiles.is_empty() => {
                            geracao_enviada += 1;
                            enviar_ou_sair!('sessao, QuadroTela::Quadro {
                                geracao: geracao_enviada,
                                largura: q.largura,
                                altura: q.altura,
                                completo: q.completo,
                                tiles: q.tiles,
                            });
                        }
                        Ok(_) => {} // nada mudou: 0 bytes
                        Err((c, m)) => {
                            enviar_ou_sair!('sessao, QuadroTela::Erro { codigo: c.into(), mensagem: m });
                            break 'sessao c.to_string();
                        }
                    }
                }
            }
        };

        leitor.abort();
        self.sessoes.lock().unwrap_or_else(|e| e.into_inner()).remove(&sessao_id);
        Self::evento(amb.as_ref(), "tela_sessao_encerrada", &sessao_id, &peer, modo, Some(&motivo_fim));
        self.auditoria.registrar("encerrar", &sessao_id, &peer, Some(&motivo_fim), json!({
            "entradas_descartadas": descartadas,
            "entradas_bloqueadas_pilula": bloqueadas,
        }));
        if motivo_fim != "conexao_perdida" {
            let _ = tokio::time::timeout(
                Duration::from_secs(1),
                escrever_quadro_tela(&mut wr, &QuadroTela::Encerrar { motivo: motivo_fim.clone() }),
            )
            .await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), wr.shutdown()).await;
    }

    // ---------- cliente desktop ----------

    /// Abre a sessão num hospedeiro (stream já autenticado no `CANAL_TELA`) e prepara a ponte do WebSocket local.
    pub async fn abrir_cliente<S>(
        self: &Arc<Self>,
        stream: S,
        abrir: QuadroTela,
        peer_device_id: String,
        peer_nome: String,
    ) -> ResRede<RespostaAbrirTela>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        if !matches!(abrir, QuadroTela::Abrir { .. }) {
            return Err(ErroRede::Invalido("a sessão de tela começa com Abrir".into()));
        }
        let (mut rd, mut wr) = tokio::io::split(stream);
        escrever_quadro_tela(&mut wr, &abrir).await?;
        let resposta = tokio::time::timeout(PRAZO_ABERTURA, ler_quadro_tela(&mut rd))
            .await
            .map_err(|_| ErroRede::Timeout("o hospedeiro não respondeu à abertura da tela".into()))??;
        let (sessao_id, monitores, monitor_ativo, largura, altura, modo) = match resposta {
            QuadroTela::Aberta { sessao_id, monitores, monitor_ativo, largura, altura, modo } => {
                (sessao_id, monitores, monitor_ativo, largura, altura, modo)
            }
            QuadroTela::Erro { codigo, mensagem } => {
                return Err(ErroRede::NaoAutorizado(format!("{codigo}: {mensagem}")));
            }
            outro => return Err(ErroRede::FormatoInvalido(format!("resposta inesperada do hospedeiro: {}", outro.nome()))),
        };
        let mut token = [0u8; 32];
        getrandom::getrandom(&mut token).map_err(|e| ErroRede::Cripto(format!("CSPRNG do ws_token: {e}")))?;
        let ws_token = hex_minusculo(&token);

        let (tx_cmd, mut rx_cmd) = mpsc::channel::<QuadroTela>(64);
        let (tx_saida, rx_saida) = mpsc::channel::<SaidaClienteTela>(2);
        let (tx_lido, mut rx_lido) = mpsc::channel::<ResRede<Vec<u8>>>(2);
        let leitor = tokio::spawn(async move {
            loop {
                let r = super::transporte::ler_frame(&mut rd, super::tela::MAX_QUADRO_TELA_BYTES).await;
                let fim = r.is_err();
                if tx_lido.send(r).await.is_err() || fim {
                    break;
                }
            }
        });
        let eu = Arc::clone(self);
        let sid = sessao_id.clone();
        let tarefa = tokio::spawn(async move {
            loop {
                tokio::select! {
                    cmd = rx_cmd.recv() => {
                        let Some(q) = cmd else {
                            let _ = escrever(&mut wr, &QuadroTela::Encerrar { motivo: "cliente_fechou".into() }).await;
                            break;
                        };
                        let encerrar = matches!(q, QuadroTela::Encerrar { .. });
                        if !escrever(&mut wr, &q).await || encerrar {
                            break;
                        }
                    }
                    lido = rx_lido.recv() => {
                        let Some(Ok(bytes)) = lido else {
                            let _ = tx_saida.send(SaidaClienteTela::Texto(json!({ "tipo": "encerrada", "motivo": "conexao_perdida" }))).await;
                            break;
                        };
                        let saida = match QuadroTela::decodificar(&bytes) {
                            Ok(QuadroTela::Quadro { .. }) => SaidaClienteTela::Binario(bytes),
                            Ok(QuadroTela::Estado { modo, motivo, monitor_ativo }) => SaidaClienteTela::Texto(json!({
                                "tipo": "estado", "modo": modo, "motivo": motivo, "monitor_ativo": monitor_ativo,
                            })),
                            Ok(QuadroTela::Erro { codigo, mensagem }) => SaidaClienteTela::Texto(json!({
                                "tipo": "erro", "codigo": codigo, "mensagem": mensagem,
                            })),
                            Ok(QuadroTela::Encerrar { motivo }) => {
                                let _ = tx_saida.send(SaidaClienteTela::Texto(json!({ "tipo": "encerrada", "motivo": motivo }))).await;
                                break;
                            }
                            _ => continue,
                        };
                        if tx_saida.send(saida).await.is_err() {
                            break;
                        }
                    }
                }
            }
            leitor.abort();
            let _ = wr.shutdown().await;
            eu.clientes.lock().unwrap_or_else(|e| e.into_inner()).remove(&sid);
        });
        self.clientes.lock().unwrap_or_else(|e| e.into_inner()).insert(
            sessao_id.clone(),
            SessaoCliente {
                ws_token: zeroize::Zeroizing::new(ws_token.clone()),
                tx_cmd,
                rx_saida: Some(rx_saida),
                tarefa: tarefa.abort_handle(),
            },
        );
        Ok(RespostaAbrirTela { sessao_id, ws_token, largura, altura, monitores, monitor_ativo, modo, peer_device_id, peer_nome })
    }

    /// Entrega (uma única vez, com `ws_token` válido em tempo constante) os canais da ponte ao WebSocket local.
    pub fn cliente_tomar_canal(
        &self,
        sessao_id: &str,
        ws_token: &str,
    ) -> ResRede<(mpsc::Sender<QuadroTela>, mpsc::Receiver<SaidaClienteTela>)> {
        let mut g = self.clientes.lock().unwrap_or_else(|e| e.into_inner());
        let s = g
            .get_mut(sessao_id)
            .ok_or_else(|| ErroRede::NaoAutorizado("sessão de tela inexistente".into()))?;
        if !igual_tempo_constante(s.ws_token.as_bytes(), ws_token.trim().as_bytes()) {
            return Err(ErroRede::NaoAutorizado("ws_token inválido".into()));
        }
        let rx = s
            .rx_saida
            .take()
            .ok_or_else(|| ErroRede::NaoAutorizado("o WebSocket desta sessão já foi aberto".into()))?;
        Ok((s.tx_cmd.clone(), rx))
    }

    /// Fecha uma sessão de cliente (manda `Encerrar` ao hospedeiro).
    pub fn cliente_fechar(&self, sessao_id: &str) -> bool {
        let s = self.clientes.lock().unwrap_or_else(|e| e.into_inner()).remove(sessao_id);
        match s {
            Some(s) => {
                if s.tx_cmd.try_send(QuadroTela::Encerrar { motivo: "cliente_fechou".into() }).is_err() {
                    s.tarefa.abort();
                }
                true
            }
            None => false,
        }
    }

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
        assert!(serde_json::from_str::<ComandoWsTela>(r#"{"tipo":"formatar_disco"}"#).is_err());
        let b = QuadroTela::Quadro { geracao: 42, largura: 1, altura: 1, completo: true, tiles: vec![] }.codificar().unwrap();
        assert_eq!(SaidaClienteTela::Binario(b).geracao(), Some(42));
    }
}
