//! Ponte do Portal Remoto de Tela/Janela (#150) no `companion-ffi`, sobre o canal mTLS dedicado
//! [`CanalTransporte::Tela`] (`0x03`), independente do canal urgente.

use std::sync::Arc;
use std::time::Duration;

use atelier_rede_protocolo::rede::tela::{
    AssinaturaTelaP256, DirecaoTela, EventoEntradaTela, FPS_MAX_TELA, MAX_ALTURA_TELA,
    MAX_ASSINATURA_DER, MAX_CHAVE_PUB_P256, MAX_LARGURA_TELA, MAX_PIXELS_TELA,
    MAX_TILES_POR_QUADRO, ModoTela, QuadroTela, bytes_para_assinar_elevacao_tela, dimensoes_webp,
    escrever_quadro_tela, ler_quadro_tela_na_direcao, validar_dimensoes_tela,
};
use atelier_rede_protocolo::rede::transporte::ConexaoAutenticada;
use atelier_rede_protocolo::rede::{ErroRede, ResRede};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::JoinHandle;

use crate::ErroCompanionFfi;

pub(crate) const PRAZO_CONEXAO_TELA: Duration = Duration::from_secs(8);
const PRAZO_ABERTURA_TELA: Duration = Duration::from_secs(10);
const PRAZO_ESCRITA_TELA: Duration = Duration::from_secs(5);
const CAPACIDADE_EVENTOS_TELA: usize = 8;
const CAPACIDADE_ENVIO_TELA: usize = 32;

/// Um monitor anunciado pelo hospedeiro ao abrir o Portal de Tela.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct InfoMonitorFfi {
    pub id: String,
    pub nome: String,
    pub x: i32,
    pub y: i32,
    pub largura: u16,
    pub altura: u16,
    pub primario: bool,
}

/// Metadados da sessão de tela aberta (nasce sempre em `"somente_ver"`).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SessaoTelaAbertaFfi {
    pub sessao_id: String,
    pub hospedeiro_device_id: String,
    pub monitor_ativo: String,
    pub monitores: Vec<InfoMonitorFfi>,
    pub largura: u16,
    pub altura: u16,
    pub modo: String,
}

/// Um tile WebP sem perdas (VP8L/VP8X) posicionado em `(x, y)` com `w × h` pixels.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TileWebpFfi {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub dados: Vec<u8>,
}

/// Eventos recebidos do hospedeiro no canal `CANAL_TELA`.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum EventoTelaFfi {
    Quadro {
        geracao: u64,
        largura: u16,
        altura: u16,
        completo: bool,
        tiles: Vec<TileWebpFfi>,
    },
    Estado {
        modo: String,
        motivo: Option<String>,
        monitor_ativo: String,
    },
    Encerrada {
        motivo: String,
    },
    Erro {
        codigo: String,
        mensagem: String,
    },
}

pub(crate) struct CanalTela {
    tx: mpsc::Sender<QuadroTela>,
    rx: Mutex<mpsc::Receiver<EventoTelaFfi>>,
    vida: watch::Receiver<()>,
}

impl CanalTela {
    /// Envia `Abrir`, aguarda `Aberta` (validando limites e modo inicial `SomenteVer`) e inicia
    /// as tasks independentes de leitura/escrita da sessão de tela.
    pub(crate) async fn abrir<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        conexao: ConexaoAutenticada<S>,
        hospedeiro_device_id: String,
        monitor_id: Option<String>,
        largura_max: u16,
        fps_max: u8,
    ) -> Result<(SessaoTelaAbertaFfi, Arc<Self>, JoinHandle<()>), ErroCompanionFfi> {
        let fps = fps_max.clamp(1, FPS_MAX_TELA);
        let monitor_limpo = monitor_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let abrir = QuadroTela::Abrir {
            monitor_id: monitor_limpo,
            largura_max,
            fps_max: fps,
        };
        let (mut rd, mut wr) = tokio::io::split(conexao.into_inner());

        // Se o hospedeiro recusou já na entrada (ex.: cota), pode ter fechado após mandar `Erro`.
        let err_envio = tokio::time::timeout(PRAZO_ESCRITA_TELA, escrever_quadro_tela(&mut wr, &abrir))
            .await
            .ok()
            .and_then(Result::err);

        let resposta = tokio::time::timeout(
            PRAZO_ABERTURA_TELA,
            ler_quadro_tela_na_direcao(&mut rd, DirecaoTela::HospedeiroParaCliente),
        )
        .await
        .map_err(|_| ErroCompanionFfi::PrazoEsgotado)?
        .map_err(|e| mapear_erro_rede(err_envio.unwrap_or(e)))?;

        let aberta = match resposta {
            QuadroTela::Aberta {
                sessao_id,
                monitores,
                monitor_ativo,
                largura,
                altura,
                modo,
            } => {
                // Fail-closed: dimensões válidas e sessão nasce SEMPRE em `SomenteVer`.
                if modo != ModoTela::SomenteVer {
                    return Err(ErroCompanionFfi::QuadroInvalido);
                }
                validar_limites_dimensoes(largura, altura)?;
                SessaoTelaAbertaFfi {
                    sessao_id,
                    hospedeiro_device_id,
                    monitor_ativo,
                    monitores: monitores
                        .into_iter()
                        .map(|m| InfoMonitorFfi {
                            id: m.id,
                            nome: m.nome,
                            x: m.x,
                            y: m.y,
                            largura: m.largura,
                            altura: m.altura,
                            primario: m.primario,
                        })
                        .collect(),
                    largura,
                    altura,
                    modo: ModoTela::SomenteVer.como_str().to_string(),
                }
            }
            QuadroTela::Erro { codigo, mensagem } => {
                return Err(ErroCompanionFfi::TelaRecusada(format!("{codigo}: {mensagem}")));
            }
            QuadroTela::Encerrar { motivo } => {
                return Err(ErroCompanionFfi::TelaRecusada(motivo));
            }
            _ => return Err(ErroCompanionFfi::QuadroInvalido),
        };

        let (tx_envio, mut rx_envio) = mpsc::channel::<QuadroTela>(CAPACIDADE_ENVIO_TELA);
        let (tx_eventos, rx_eventos) = mpsc::channel::<EventoTelaFfi>(CAPACIDADE_EVENTOS_TELA);
        let (vida_tx, vida) = watch::channel(());
        let canal = Arc::new(Self {
            tx: tx_envio,
            rx: Mutex::new(rx_eventos),
            vida,
        });

        let tarefa = tokio::spawn(async move {
            let _vida = vida_tx;
            let leitor = tokio::spawn(async move {
                loop {
                    let quadro = ler_quadro_tela_na_direcao(&mut rd, DirecaoTela::HospedeiroParaCliente).await;
                    match quadro {
                        Ok(QuadroTela::Quadro {
                            geracao,
                            largura,
                            altura,
                            completo,
                            tiles,
                        }) => {
                            if validar_quadro_recebido(largura, altura, &tiles).is_err() {
                                let _ = tx_eventos
                                    .send(EventoTelaFfi::Encerrada {
                                        motivo: "quadro_invalido".into(),
                                    })
                                    .await;
                                break;
                            }
                            let tiles_ffi = tiles
                                .into_iter()
                                .map(|t| TileWebpFfi {
                                    x: t.x,
                                    y: t.y,
                                    w: t.w,
                                    h: t.h,
                                    dados: t.dados,
                                })
                                .collect();
                            if tx_eventos
                                .send(EventoTelaFfi::Quadro {
                                    geracao,
                                    largura,
                                    altura,
                                    completo,
                                    tiles: tiles_ffi,
                                })
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(QuadroTela::Estado {
                            modo,
                            motivo,
                            monitor_ativo,
                        }) => {
                            if tx_eventos
                                .send(EventoTelaFfi::Estado {
                                    modo: modo.como_str().to_string(),
                                    motivo,
                                    monitor_ativo,
                                })
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(QuadroTela::Erro { codigo, mensagem }) => {
                            if tx_eventos
                                .send(EventoTelaFfi::Erro { codigo, mensagem })
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(QuadroTela::Encerrar { motivo }) => {
                            let _ = tx_eventos.send(EventoTelaFfi::Encerrada { motivo }).await;
                            break;
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            });

            let escritor = tokio::spawn(async move {
                while let Some(q) = rx_envio.recv().await {
                    let encerrando = matches!(q, QuadroTela::Encerrar { .. });
                    let ok = tokio::time::timeout(PRAZO_ESCRITA_TELA, escrever_quadro_tela(&mut wr, &q))
                        .await
                        .is_ok_and(|r| r.is_ok());
                    if !ok || encerrando {
                        break;
                    }
                }
                let _ = tokio::time::timeout(Duration::from_millis(400), wr.shutdown()).await;
            });

            let mut leitor = leitor;
            let mut escritor = escritor;
            tokio::select! {
                _ = &mut leitor => {
                    escritor.abort();
                }
                _ = &mut escritor => {
                    leitor.abort();
                }
            }
        });

        Ok((aberta, canal, tarefa))
    }

    pub(crate) fn conectado(&self) -> bool {
        self.vida.has_changed().is_ok()
    }

    pub(crate) async fn enviar(&self, quadro: QuadroTela) -> Result<(), ErroCompanionFfi> {
        // Valida localmente (faixas, limites, UTF-8) antes de enfileirar.
        quadro.codificar().map_err(|_| ErroCompanionFfi::QuadroInvalido)?;
        tokio::time::timeout(PRAZO_ESCRITA_TELA, self.tx.send(quadro))
            .await
            .map_err(|_| ErroCompanionFfi::PrazoEsgotado)?
            .map_err(|_| ErroCompanionFfi::Desconectado)
    }

    pub(crate) async fn receber(
        &self,
        prazo: Duration,
    ) -> Result<Option<EventoTelaFfi>, ErroCompanionFfi> {
        match tokio::time::timeout(prazo, async { self.rx.lock().await.recv().await }).await {
            Ok(Some(ev)) => Ok(Some(ev)),
            Ok(None) => Err(ErroCompanionFfi::Desconectado),
            Err(_) if !self.conectado() => Err(ErroCompanionFfi::Desconectado),
            Err(_) => Ok(None),
        }
    }

    pub(crate) fn tentar_encerrar(&self) {
        let _ = self.tx.try_send(QuadroTela::Encerrar {
            motivo: "cliente_fechou".into(),
        });
    }
}

pub(crate) fn mensagem_elevar_controle(
    sessao_id: &str,
    hospedeiro_device_id: &str,
    companion_device_id: &str,
    nonce_cliente: &str,
    expira_em: i64,
) -> Vec<u8> {
    bytes_para_assinar_elevacao_tela(
        sessao_id,
        hospedeiro_device_id,
        companion_device_id,
        nonce_cliente,
        expira_em,
    )
}

pub(crate) fn montar_elevar_controle(
    nonce_cliente: String,
    expira_em: i64,
    chave_pub_spki_b64: String,
    assinatura_der_b64: String,
) -> Result<QuadroTela, ErroCompanionFfi> {
    let ass_limpa = assinatura_der_b64.trim();
    let pub_limpa = chave_pub_spki_b64.trim();
    let assinatura_p256_v2 = if ass_limpa.is_empty() && pub_limpa.is_empty() {
        None
    } else {
        if ass_limpa.is_empty() {
            return Err(ErroCompanionFfi::QuadroInvalido);
        }
        let assinatura_der = BASE64
            .decode(ass_limpa)
            .map_err(|_| ErroCompanionFfi::QuadroInvalido)?;
        if assinatura_der.is_empty() || assinatura_der.len() > MAX_ASSINATURA_DER {
            return Err(ErroCompanionFfi::QuadroInvalido);
        }
        let chave_pub = if pub_limpa.is_empty() {
            None
        } else {
            let bytes = BASE64
                .decode(pub_limpa)
                .map_err(|_| ErroCompanionFfi::QuadroInvalido)?;
            if bytes.is_empty() || bytes.len() > MAX_CHAVE_PUB_P256 {
                return Err(ErroCompanionFfi::QuadroInvalido);
            }
            Some(bytes)
        };
        Some(AssinaturaTelaP256 {
            assinatura_der,
            chave_pub,
        })
    };
    Ok(QuadroTela::ElevarControle {
        nonce_cliente,
        expira_em,
        assinatura_p256_v2,
    })
}

pub(crate) fn quadro_mouse_move(x_norm: f32, y_norm: f32) -> QuadroTela {
    QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm, y_norm })
}

pub(crate) fn quadro_mouse_botao(
    botao: u8,
    pressionado: bool,
    x_norm: f32,
    y_norm: f32,
) -> QuadroTela {
    QuadroTela::Entrada(EventoEntradaTela::MouseBotao {
        botao,
        pressionado,
        x_norm,
        y_norm,
    })
}

pub(crate) fn quadro_roda(dx: i16, dy: i16) -> QuadroTela {
    QuadroTela::Entrada(EventoEntradaTela::Roda { dx, dy })
}

pub(crate) fn quadro_tecla(codigo: String, pressionado: bool, mods: u8) -> QuadroTela {
    QuadroTela::Entrada(EventoEntradaTela::Tecla {
        codigo,
        pressionado,
        mods,
    })
}

pub(crate) fn quadro_colar_texto(texto: String) -> QuadroTela {
    QuadroTela::Entrada(EventoEntradaTela::ColarTexto { texto })
}

fn validar_limites_dimensoes(largura: u16, altura: u16) -> Result<(), ErroCompanionFfi> {
    if largura == 0
        || altura == 0
        || largura > MAX_LARGURA_TELA
        || altura > MAX_ALTURA_TELA
        || u64::from(largura) * u64::from(altura) > MAX_PIXELS_TELA
    {
        return Err(ErroCompanionFfi::QuadroInvalido);
    }
    validar_dimensoes_tela(u32::from(largura), u32::from(altura))
        .map_err(|_| ErroCompanionFfi::QuadroInvalido)
}

fn validar_quadro_recebido(
    largura: u16,
    altura: u16,
    tiles: &[atelier_rede_protocolo::rede::tela::TileWebp],
) -> ResRede<()> {
    validar_dimensoes_tela(u32::from(largura), u32::from(altura))?;
    if tiles.len() > MAX_TILES_POR_QUADRO {
        return Err(ErroRede::FormatoInvalido("tiles acima do limite".into()));
    }
    for t in tiles {
        match dimensoes_webp(&t.dados) {
            Some((w, h)) if w <= u32::from(t.w) && h <= u32::from(t.h) => {}
            _ => {
                return Err(ErroRede::FormatoInvalido(
                    "cabeçalho WebP inválido no tile".into(),
                ));
            }
        }
    }
    Ok(())
}

fn mapear_erro_rede(erro: ErroRede) -> ErroCompanionFfi {
    match erro {
        ErroRede::FormatoInvalido(_) => ErroCompanionFfi::QuadroInvalido,
        ErroRede::Timeout(_) => ErroCompanionFfi::PrazoEsgotado,
        _ => ErroCompanionFfi::Desconectado,
    }
}
