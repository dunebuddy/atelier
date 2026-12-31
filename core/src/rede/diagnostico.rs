//! Diagnóstico real por par do Warp (rc.8, Pilar 2): em vez de um silencioso `Online · 0 pares`,
//! cada falha de conexão (saída) vira um motivo classificado que a UI mostra por par, e as recusas
//! de entrada de quem não se identificou aparecem só por IP.
//!
//! Tudo aqui é lógica pura e síncrona (sem socket, sem catálogo, sem chaveiro): o `RedeGerente`
//! apenas chama [`DiagnosticoRede`] nos pontos de falha/sucesso. Duas garantias:
//!
//! - **Anti-enumeração intacta:** nada do que é registrado aqui vai para o fio; quem tenta conectar
//!   continua levando encerramento silencioso (0 bytes).
//! - **`erros.log` sem ruído nem segredo:** cada `(par, código)` loga na 1ª ocorrência, quando o código
//!   muda, ou no máximo uma vez a cada 10 min (com `+N suprimidas`). Só entram o código, a direção, a
//!   gravidade e uma abreviação de 8 hex da chave do par; nunca o texto bruto do erro (que pode trazer
//!   `dono_id`), mensagem de protocolo, token nem chave inteira.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use serde_json::json;

use super::gerente::RedeGerente;
use super::tipos::ErroRede;

/// Máximo de IPs distintos guardados em [`DiagnosticoEntradaUi`].
pub const LIMITE_FALHAS_ENTRADA: usize = 16;
/// Quanto tempo uma recusa de entrada fica visível.
pub const TTL_FALHA_ENTRADA: Duration = Duration::from_secs(10 * 60);
/// Intervalo mínimo entre duas linhas de log do mesmo `(par, código)`.
pub const INTERVALO_LOG_FALHA: Duration = Duration::from_secs(10 * 60);
/// Tentativas seguidas com o mesmo código para `recusado_pelo_par` virar `"atencao"`.
pub const TENTATIVAS_ATENCAO_RECUSA: u32 = 3;
/// Teto duro da tabela de limite de log (poda vencidos e, se cheia, descarta a entrada mais antiga).
const TETO_TABELA_LOG: usize = 128;
/// Intervalo mínimo global entre eventos `estado_mudou` gerados por falhas de entrada anônimas
/// (evita flood de eventos na UI em redes IPv6 com múltiplos endereços temporários).
pub const INTERVALO_UI_FALHA_ENTRADA: Duration = Duration::from_secs(2);

pub const SEM_RESPOSTA: &str = "sem_resposta";
pub const PORTA_RECUSADA: &str = "porta_recusada";
pub const RECUSADO_PELO_PAR: &str = "recusado_pelo_par";
pub const DONO_DIVERGENTE: &str = "dono_divergente";
pub const AUTENTICACAO_RECUSADA: &str = "autenticacao_recusada";
pub const CHAVE_REDE_DIVERGENTE: &str = "chave_rede_divergente";
pub const DISPOSITIVO_REVOGADO: &str = "dispositivo_revogado";
pub const VIGENCIA_INVALIDA: &str = "vigencia_invalida";
pub const CONFLITO_LOG: &str = "conflito_log";
pub const VERSAO_INCOMPATIVEL: &str = "versao_incompativel";
pub const ERRO_TRANSPORTE: &str = "erro_transporte";

pub const DIRECAO_SAIDA: &str = "saida";
pub const DIRECAO_ENTRADA: &str = "entrada";

pub const GRAVIDADE_INFO: &str = "info";
pub const GRAVIDADE_ATENCAO: &str = "atencao";

/// Último erro de conexão com um par (campo `ultimo_erro` de `DispositivoUi`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct DiagnosticoParUi {
    /// `sem_resposta | porta_recusada | recusado_pelo_par | chave_rede_divergente | dispositivo_revogado |
    /// dono_divergente | autenticacao_recusada | vigencia_invalida | conflito_log | versao_incompativel | erro_transporte`.
    pub codigo: String,
    pub texto: String,
    /// Unix (segundos) da última ocorrência.
    pub em: i64,
    pub tentativas: u32,
    /// `"saida"` (nós tentamos conectar) ou `"entrada"`.
    pub direcao: String,
    /// `"info"` ou `"atencao"`.
    pub gravidade: String,
}

/// Recusa de entrada de quem não se identificou: só o IP de origem (campo `falhas_entrada_recentes`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct DiagnosticoEntradaUi {
    pub origem: String,
    pub codigo: String,
    pub texto: String,
    pub em: i64,
    pub tentativas: u32,
}

/// O que o chamador deve fazer depois de registrar/limpar: emitir `estado_mudou` e/ou gravar no log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EfeitoDiagnostico {
    /// `true` quando `codigo`/`gravidade` (ou a presença do diagnóstico) mudou: a UI deve revalidar.
    pub mudou_ui: bool,
    /// Linha para o `erros.log` (já sem segredo), quando o limite de taxa deixa logar.
    pub linha_log: Option<String>,
}

impl EfeitoDiagnostico {
    /// Grava a linha (se houver) no `erros.log` (stderr) e devolve se a UI deve ser revalidada.
    pub fn emitir_log(self) -> bool {
        if let Some(l) = &self.linha_log {
            eprintln!("{l}");
        }
        self.mudou_ui
    }
}

// ---------- classificação ----------

/// Códigos que denunciam um problema de identidade/chave: viram `"atencao"` já na 1ª tentativa.
fn codigo_forte(codigo: &str) -> bool {
    matches!(
        codigo,
        CHAVE_REDE_DIVERGENTE
            | DONO_DIVERGENTE
            | AUTENTICACAO_RECUSADA
            | DISPOSITIVO_REVOGADO
            | VIGENCIA_INVALIDA
            | CONFLITO_LOG
    )
}

/// Porta (`7478`) extraída de mensagens do tipo `"... conectar TCP em 192.168.0.5:7478: ..."`.
fn porta_da_mensagem(msg: &str) -> Option<u16> {
    let resto = msg.split_once(" em ")?.1;
    let alvo = resto.split_whitespace().next()?.trim_end_matches(':');
    alvo.rsplit_once(':')?.1.parse().ok()
}

fn io_recusou(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("refused")
        || m.contains("recusad")
        || m.contains("recusou")
        || m.contains("os error 111")
        || m.contains("os error 10061")
}

/// Texto curto e sem segredo para a UI/log. `porta` só entra em `sem_resposta`/`porta_recusada`.
fn texto_de(codigo: &str, direcao: &str, porta: Option<u16>) -> String {
    let entrada = direcao == DIRECAO_ENTRADA;
    match codigo {
        SEM_RESPOSTA => match porta {
            Some(p) => format!("Sem resposta na porta {p}"),
            None => "Sem resposta do aparelho".to_string(),
        },
        PORTA_RECUSADA => match porta {
            Some(p) => format!("Porta {p} recusada (Warp pausado, desligado ou bloqueado por firewall)"),
            None => "Porta recusada (Warp pausado, desligado ou bloqueado por firewall)".to_string(),
        },
        RECUSADO_PELO_PAR if entrada => {
            "Conexão recebida e recusada pelas regras deste aparelho".to_string()
        }
        RECUSADO_PELO_PAR => {
            "O outro aparelho recusou a conexão (pode ter removido este aparelho ou estar em outro Warp)"
                .to_string()
        }
        CHAVE_REDE_DIVERGENTE if entrada => {
            "Um aparelho tentou conectar com a chave de outro Warp".to_string()
        }
        CHAVE_REDE_DIVERGENTE => {
            "Chave do Warp diferente: os dois aparelhos estão em Warps distintos".to_string()
        }
        DONO_DIVERGENTE if entrada => "Um aparelho de outro Warp tentou conectar".to_string(),
        DONO_DIVERGENTE => "Este dispositivo pertence a outro Warp (precisa re-parear)".to_string(),
        AUTENTICACAO_RECUSADA => {
            "Autenticação recusada pelo par (chave desatualizada ou dispositivo revogado)".to_string()
        }
        DISPOSITIVO_REVOGADO if entrada => {
            "Um aparelho revogado tentou conectar".to_string()
        }
        DISPOSITIVO_REVOGADO => "Aparelho revogado no Warp".to_string(),
        VIGENCIA_INVALIDA => {
            "Vigência do aparelho inválida ou vencida (confira o relógio dos dois)".to_string()
        }
        CONFLITO_LOG => "Conflito no registro de dispositivos do Warp".to_string(),
        VERSAO_INCOMPATIVEL if entrada => {
            "Conexão com protocolo não suportado ou com o pareamento fechado".to_string()
        }
        VERSAO_INCOMPATIVEL => "Versão do protocolo incompatível".to_string(),
        _ => "Falha de transporte na conexão".to_string(),
    }
}

/// Classifica uma falha de conexão: `(codigo, texto, gravidade_base)`.
///
/// A gravidade devolvida é a **base** (`"atencao"` para identidade/chave/revogação/vigência/conflito,
/// `"info"` para o resto); a elevação por repetição fica em [`gravidade_efetiva`]. Falha de TCP (nem
/// chegou ao TLS) nunca passa de `"info"`.
pub fn classificar_falha(erro: &ErroRede, direcao: &str) -> (&'static str, String, &'static str) {
    let (codigo, porta): (&'static str, Option<u16>) = match erro {
        ErroRede::Timeout(m) => {
            if m.contains("aguardando autenticação") {
                (RECUSADO_PELO_PAR, None)
            } else {
                (SEM_RESPOSTA, porta_da_mensagem(m))
            }
        }
        ErroRede::Transporte(m) if m.contains("conectar TCP") => {
            let p = porta_da_mensagem(m);
            if io_recusou(m) {
                (PORTA_RECUSADA, p)
            } else {
                (SEM_RESPOSTA, p)
            }
        }
        ErroRede::Transporte(m) => {
            let l = m.to_lowercase();
            if l.contains("protocol version") || l.contains("alert") && l.contains("version") {
                (VERSAO_INCOMPATIVEL, None)
            } else if m.contains("handshake TLS") || m.contains("ler cabeçalho do frame") || m.contains("ler corpo do frame")
            {
                // O par atendeu o TCP e depois fechou: é recusa dele, não falta de rede.
                (RECUSADO_PELO_PAR, None)
            } else {
                (ERRO_TRANSPORTE, None)
            }
        }
        ErroRede::NaoAutorizado(m) => {
            if m.contains("ALPN") {
                (VERSAO_INCOMPATIVEL, None)
            } else if m.contains("K_rede") || m.contains("HMAC") {
                (CHAVE_REDE_DIVERGENTE, None)
            } else {
                (RECUSADO_PELO_PAR, None)
            }
        }
        ErroRede::AssinaturaInvalida(_) => (RECUSADO_PELO_PAR, None),
        ErroRede::DonoDivergente(_) => (DONO_DIVERGENTE, None),
        ErroRede::AutenticacaoRecusada(_) => (AUTENTICACAO_RECUSADA, None),
        ErroRede::DispositivoRevogado(_) => (DISPOSITIVO_REVOGADO, None),
        // `ValidadorCatalogo` devolve `VigenciaInvalida("dono_id divergente ...")` quando o par é de outra rede.
        ErroRede::VigenciaInvalida(m) if m.contains("dono_id divergente") => {
            (CHAVE_REDE_DIVERGENTE, None)
        }
        ErroRede::VigenciaInvalida(_) => (VIGENCIA_INVALIDA, None),
        ErroRede::ConflitoLog(_) => (CONFLITO_LOG, None),
        ErroRede::FormatoInvalido(_) => (VERSAO_INCOMPATIVEL, None),
        _ => (ERRO_TRANSPORTE, None),
    };
    let gravidade = if codigo_forte(codigo) {
        GRAVIDADE_ATENCAO
    } else {
        GRAVIDADE_INFO
    };
    (codigo, texto_de(codigo, direcao, porta), gravidade)
}

/// Gravidade final exibida: os códigos fortes sobem a `"atencao"` na 1ª tentativa; `recusado_pelo_par`
/// e `versao_incompativel` só depois de [`TENTATIVAS_ATENCAO_RECUSA`] tentativas seguidas (um par que
/// acabou de reiniciar não deve acender alerta).
pub fn gravidade_efetiva(codigo: &str, base: &str, tentativas: u32) -> &'static str {
    if codigo_forte(codigo) && tentativas >= 1 {
        return GRAVIDADE_ATENCAO;
    }
    if matches!(codigo, RECUSADO_PELO_PAR | VERSAO_INCOMPATIVEL)
        && tentativas >= TENTATIVAS_ATENCAO_RECUSA
    {
        return GRAVIDADE_ATENCAO;
    }
    if base == GRAVIDADE_ATENCAO {
        GRAVIDADE_ATENCAO
    } else {
        GRAVIDADE_INFO
    }
}

/// Quanto mais alto, mais informativo: numa rodada com vários endereços vence o erro de maior peso.
fn peso(codigo: &str) -> u8 {
    match codigo {
        DISPOSITIVO_REVOGADO | DONO_DIVERGENTE | CHAVE_REDE_DIVERGENTE => 9,
        AUTENTICACAO_RECUSADA => 8,
        CONFLITO_LOG | VIGENCIA_INVALIDA => 8,
        VERSAO_INCOMPATIVEL => 7,
        RECUSADO_PELO_PAR => 6,
        PORTA_RECUSADA => 4,
        ERRO_TRANSPORTE => 3,
        _ => 2,
    }
}

/// Acrescenta o endereço tentado a um timeout que não o cita (o de handshake), para a UI mostrar a porta.
pub fn anotar_endereco(erro: ErroRede, addr: std::net::SocketAddr) -> ErroRede {
    match erro {
        ErroRede::Timeout(m) if !m.contains(" em ") => ErroRede::Timeout(format!("{m} em {addr}")),
        outro => outro,
    }
}

/// Abreviação de 8 hex da chave pública (nunca a chave inteira) para o log.
pub fn abreviar_pub(pk: &[u8; 32]) -> String {
    pk.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

// ---------- estado ----------

struct RegistroPar {
    codigo: &'static str,
    texto: String,
    em: i64,
    tentativas: u32,
    direcao: &'static str,
    base: &'static str,
    /// Esta sequência de falhas chegou a ser escrita no log (só então a recuperação também loga).
    logada: bool,
}

impl RegistroPar {
    fn gravidade(&self) -> &'static str {
        gravidade_efetiva(self.codigo, self.base, self.tentativas)
    }

    fn para_ui(&self) -> DiagnosticoParUi {
        DiagnosticoParUi {
            codigo: self.codigo.to_string(),
            texto: self.texto.clone(),
            em: self.em,
            tentativas: self.tentativas,
            direcao: self.direcao.to_string(),
            gravidade: self.gravidade().to_string(),
        }
    }
}

struct RegistroEntrada {
    codigo: &'static str,
    texto: String,
    em: i64,
    tentativas: u32,
    visto: Instant,
}

struct EntradaLimiteLog {
    ultimo: Instant,
    suprimidas: u32,
}

/// Diagnóstico em RAM de um `RedeGerente`: nunca persiste nada e some junto com o processo.
#[derive(Default)]
pub struct DiagnosticoRede {
    pares: Mutex<HashMap<[u8; 32], RegistroPar>>,
    entradas: Mutex<HashMap<String, RegistroEntrada>>,
    limite_log: Mutex<HashMap<String, EntradaLimiteLog>>,
    ultimo_ui_entrada: Mutex<Option<Instant>>,
}

fn agora_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl DiagnosticoRede {
    /// Decide se `chave` pode ir ao log agora. `Some(n)` = loga, com `n` ocorrências suprimidas antes.
    fn decidir_log(&self, chave: String, forcar: bool, agora: Instant) -> Option<u32> {
        let mut t = self.limite_log.lock().unwrap_or_else(|e| e.into_inner());
        if !t.contains_key(&chave) && t.len() >= TETO_TABELA_LOG {
            t.retain(|_, e| agora.saturating_duration_since(e.ultimo) < INTERVALO_LOG_FALHA);
            while t.len() >= TETO_TABELA_LOG {
                let Some(mais_antiga) = t
                    .iter()
                    .min_by_key(|(_, e)| e.ultimo)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                t.remove(&mais_antiga);
            }
        }
        match t.get_mut(&chave) {
            None => {
                t.insert(
                    chave,
                    EntradaLimiteLog {
                        ultimo: agora,
                        suprimidas: 0,
                    },
                );
                Some(0)
            }
            Some(e) => {
                if forcar || agora.saturating_duration_since(e.ultimo) >= INTERVALO_LOG_FALHA {
                    let n = e.suprimidas;
                    e.ultimo = agora;
                    e.suprimidas = 0;
                    Some(n)
                } else {
                    e.suprimidas = e.suprimidas.saturating_add(1);
                    None
                }
            }
        }
    }

    /// Registra o resultado de uma rodada de reconexão sem sucesso com `par_pub`: `erros` traz o erro de
    /// cada endereço tentado e vence o mais informativo (uma tentativa por rodada, não por endereço).
    pub fn registrar_falhas_par(
        &self,
        par_pub: [u8; 32],
        direcao: &'static str,
        erros: &[ErroRede],
    ) -> EfeitoDiagnostico {
        self.registrar_falhas_par_em(par_pub, direcao, erros, Instant::now(), agora_unix())
    }

    pub(crate) fn registrar_falhas_par_em(
        &self,
        par_pub: [u8; 32],
        direcao: &'static str,
        erros: &[ErroRede],
        agora: Instant,
        unix: i64,
    ) -> EfeitoDiagnostico {
        let Some((codigo, texto, base)) = erros
            .iter()
            .map(|e| classificar_falha(e, direcao))
            .max_by_key(|(c, _, _)| peso(c))
        else {
            return EfeitoDiagnostico::default();
        };
        let mut pares = self.pares.lock().unwrap_or_else(|e| e.into_inner());
        let anterior = pares.get(&par_pub);
        let (tentativas, codigo_mudou, grav_antes, logada) = match anterior {
            Some(r) if r.codigo == codigo && r.direcao == direcao => {
                (r.tentativas.saturating_add(1), false, Some(r.gravidade()), r.logada)
            }
            Some(r) => (1, true, Some(r.gravidade()), false),
            None => (1, true, None, false),
        };
        let mut reg = RegistroPar {
            codigo,
            texto,
            em: unix,
            tentativas,
            direcao,
            base,
            logada,
        };
        let grav_depois = reg.gravidade();
        let mudou_ui = codigo_mudou || grav_antes != Some(grav_depois);

        let abrev = abreviar_pub(&par_pub);
        let linha_log = self
            .decidir_log(format!("par:{abrev}:{codigo}"), grav_antes.is_some() && codigo_mudou, agora)
            .map(|suprimidas| {
                reg.logada = true;
                let extra = if suprimidas > 0 {
                    format!(" +{suprimidas} suprimidas")
                } else {
                    String::new()
                };
                format!(
                    "[atelier-rede] par {abrev}: {codigo} ({grav_depois}, {direcao}), tentativa {tentativas}{extra}"
                )
            });
        pares.insert(par_pub, reg);
        EfeitoDiagnostico {
            mudou_ui,
            linha_log,
        }
    }

    /// O par voltou a conectar: limpa o diagnóstico (e loga a recuperação se a falha tinha sido logada).
    pub fn limpar_par(&self, par_pub: &[u8; 32]) -> EfeitoDiagnostico {
        let removido = self
            .pares
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(par_pub);
        let Some(r) = removido else {
            return EfeitoDiagnostico::default();
        };
        let linha_log = r.logada.then(|| {
            format!(
                "[atelier-rede] par {}: voltou a conectar (após {} tentativa(s) com {})",
                abreviar_pub(par_pub),
                r.tentativas,
                r.codigo
            )
        });
        EfeitoDiagnostico {
            mudou_ui: true,
            linha_log,
        }
    }

    /// `ultimo_erro` de um par para a UI (`None` se não há falha registrada).
    pub fn ultimo_erro_par(&self, par_pub: &[u8; 32]) -> Option<DiagnosticoParUi> {
        self.pares
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(par_pub)
            .map(RegistroPar::para_ui)
    }

    /// Esquece o diagnóstico de pares que saíram do catálogo/ficaram revogados.
    pub fn manter_apenas<F: Fn(&[u8; 32]) -> bool>(&self, manter: F) {
        self.pares
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|pk, _| manter(pk));
    }

    /// Registra uma recusa de entrada de quem não se identificou (só o IP). Falhas que são só
    /// "alguém abriu o TCP e fechou" (`erro_transporte`) ficam de fora para não poluir UI nem log.
    pub fn registrar_falha_entrada(&self, origem_ip: &str, erro: &ErroRede) -> EfeitoDiagnostico {
        self.registrar_falha_entrada_em(origem_ip, erro, Instant::now(), agora_unix())
    }

    pub(crate) fn registrar_falha_entrada_em(
        &self,
        origem_ip: &str,
        erro: &ErroRede,
        agora: Instant,
        unix: i64,
    ) -> EfeitoDiagnostico {
        let (codigo, texto, _) = classificar_falha(erro, DIRECAO_ENTRADA);
        if codigo == ERRO_TRANSPORTE {
            return EfeitoDiagnostico::default();
        }
        let mut mapa = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        mapa.retain(|_, r| agora.saturating_duration_since(r.visto) < TTL_FALHA_ENTRADA);
        let (tentativas, codigo_mudou, mudou_de_codigo) = match mapa.get(origem_ip) {
            Some(r) if r.codigo == codigo => (r.tentativas.saturating_add(1), false, false),
            Some(_) => (1, true, true),
            None => (1, true, false),
        };
        if codigo_mudou && !mapa.contains_key(origem_ip) && mapa.len() >= LIMITE_FALHAS_ENTRADA {
            if let Some(mais_velho) = mapa
                .iter()
                .min_by_key(|(_, r)| r.visto)
                .map(|(k, _)| k.clone())
            {
                mapa.remove(&mais_velho);
            }
        }
        mapa.insert(
            origem_ip.to_string(),
            RegistroEntrada {
                codigo,
                texto,
                em: unix,
                tentativas,
                visto: agora,
            },
        );
        let linha_log = self
            .decidir_log(format!("ip:{origem_ip}:{codigo}"), mudou_de_codigo, agora)
            .map(|suprimidas| {
                let extra = if suprimidas > 0 {
                    format!(" +{suprimidas} suprimidas")
                } else {
                    String::new()
                };
                format!(
                    "[atelier-rede] entrada recusada de {origem_ip}: {codigo}, tentativa {tentativas}{extra}"
                )
            });
        let mudou_ui = if codigo_mudou {
            let mut ult = self
                .ultimo_ui_entrada
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let pode_emitir = ult
                .is_none_or(|t| agora.saturating_duration_since(t) >= INTERVALO_UI_FALHA_ENTRADA);
            if pode_emitir {
                *ult = Some(agora);
                true
            } else {
                false
            }
        } else {
            false
        };
        EfeitoDiagnostico {
            mudou_ui,
            linha_log,
        }
    }

    /// Recusas de entrada ainda dentro do TTL, da mais recente para a mais antiga (máx. 16).
    pub fn falhas_entrada_recentes(&self) -> Vec<DiagnosticoEntradaUi> {
        self.falhas_entrada_recentes_em(Instant::now())
    }

    pub(crate) fn falhas_entrada_recentes_em(&self, agora: Instant) -> Vec<DiagnosticoEntradaUi> {
        let mapa = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        let mut lista: Vec<(&String, &RegistroEntrada)> = mapa
            .iter()
            .filter(|(_, r)| agora.saturating_duration_since(r.visto) < TTL_FALHA_ENTRADA)
            .collect();
        lista.sort_by(|a, b| b.1.em.cmp(&a.1.em).then_with(|| a.0.cmp(b.0)));
        lista
            .into_iter()
            .take(LIMITE_FALHAS_ENTRADA)
            .map(|(ip, r)| DiagnosticoEntradaUi {
                origem: ip.clone(),
                codigo: r.codigo.to_string(),
                texto: r.texto.clone(),
                em: r.em,
                tentativas: r.tentativas,
            })
            .collect()
    }

    /// Zera tudo (usado ao sair do Warp).
    pub fn limpar_tudo(&self) {
        self.pares.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.entradas.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.limite_log.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *self
            .ultimo_ui_entrada
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}

// ---------- cola com o RedeGerente ----------

impl RedeGerente {
    /// Resultado de uma rodada de reconexão sem sucesso com `par_pub` (um erro por endereço tentado).
    pub(super) fn diag_registrar_rodada(&self, par_pub: [u8; 32], erros: &[ErroRede]) {
        let ef = self.diag.registrar_falhas_par(par_pub, DIRECAO_SAIDA, erros);
        self.aplicar_efeito_diagnostico(ef);
    }

    /// O par voltou a conectar (por saída, entrada ou descoberta): limpa o diagnóstico dele.
    pub(super) fn diag_par_conectou(&self, par_pub: &[u8; 32]) {
        let ef = self.diag.limpar_par(par_pub);
        self.aplicar_efeito_diagnostico(ef);
    }

    /// Recusa de entrada de quem não se identificou: só o IP. Nada vai para o fio (0 bytes).
    pub(super) fn diag_entrada_recusada(&self, origem_ip: &str, erro: &ErroRede) {
        let ef = self.diag.registrar_falha_entrada(origem_ip, erro);
        self.aplicar_efeito_diagnostico(ef);
    }

    /// Grava o log (já limitado) e só avisa a UI quando `codigo`/`gravidade` mudaram.
    fn aplicar_efeito_diagnostico(&self, ef: EfeitoDiagnostico) {
        if ef.emitir_log() {
            self.emitir_tela(json!({ "acao": "rede", "evento": "estado_mudou" }));
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn pk(n: u8) -> [u8; 32] {
        [n; 32]
    }

    fn tcp_recusado() -> ErroRede {
        ErroRede::Transporte(
            "falha ao conectar TCP em 192.168.0.5:7478: Connection refused (os error 111)".into(),
        )
    }

    fn tcp_timeout() -> ErroRede {
        ErroRede::Timeout("tempo esgotado ao conectar TCP em 192.168.0.5:7478".into())
    }

    #[test]
    fn classifica_falha_de_tcp_como_info_e_distingue_porta_recusada() {
        let (c, t, g) = classificar_falha(&tcp_timeout(), DIRECAO_SAIDA);
        assert_eq!((c, g), (SEM_RESPOSTA, GRAVIDADE_INFO));
        assert_eq!(t, "Sem resposta na porta 7478");

        let (c, t, g) = classificar_falha(&tcp_recusado(), DIRECAO_SAIDA);
        assert_eq!((c, g), (PORTA_RECUSADA, GRAVIDADE_INFO));
        assert!(t.contains("7478"));

        let inalcancavel = ErroRede::Transporte(
            "falha ao conectar TCP em [fe80::1]:7478: No route to host (os error 113)".into(),
        );
        let (c, t, _) = classificar_falha(&inalcancavel, DIRECAO_SAIDA);
        assert_eq!(c, SEM_RESPOSTA);
        assert!(t.contains("7478"));
    }

    #[test]
    fn classifica_recusa_pos_tls_prova_revogacao_vigencia_e_conflito() {
        let casos: Vec<(ErroRede, &str, &str)> = vec![
            (
                ErroRede::Transporte("falha ao ler cabeçalho do frame: eof".into()),
                RECUSADO_PELO_PAR,
                GRAVIDADE_INFO,
            ),
            (
                ErroRede::Transporte("falha no handshake TLS do cliente: eof".into()),
                RECUSADO_PELO_PAR,
                GRAVIDADE_INFO,
            ),
            (
                ErroRede::NaoAutorizado("HMAC do servidor inválido na prova mútua".into()),
                CHAVE_REDE_DIVERGENTE,
                GRAVIDADE_ATENCAO,
            ),
            (
                ErroRede::NaoAutorizado("prova K_rede inválida".into()),
                CHAVE_REDE_DIVERGENTE,
                GRAVIDADE_ATENCAO,
            ),
            (
                ErroRede::VigenciaInvalida("dono_id divergente no atestado: esperado 'a', recebido 'b'".into()),
                CHAVE_REDE_DIVERGENTE,
                GRAVIDADE_ATENCAO,
            ),
            (
                ErroRede::DispositivoRevogado("x".into()),
                DISPOSITIVO_REVOGADO,
                GRAVIDADE_ATENCAO,
            ),
            (
                ErroRede::VigenciaInvalida("expirado".into()),
                VIGENCIA_INVALIDA,
                GRAVIDADE_ATENCAO,
            ),
            (
                ErroRede::ConflitoLog("fork".into()),
                CONFLITO_LOG,
                GRAVIDADE_ATENCAO,
            ),
            (
                ErroRede::NaoAutorizado("ALPN não suportado".into()),
                VERSAO_INCOMPATIVEL,
                GRAVIDADE_INFO,
            ),
            (
                ErroRede::Io("pipe quebrado".into()),
                ERRO_TRANSPORTE,
                GRAVIDADE_INFO,
            ),
        ];
        for (erro, cod, grav) in casos {
            let (c, _, g) = classificar_falha(&erro, DIRECAO_SAIDA);
            assert_eq!((c, g), (cod, grav), "erro: {erro:?}");
        }
    }

    #[test]
    fn falhas_de_dono_e_autenticacao_prevalecem_sobre_tcp_com_atencao_imediata() {
        for (erro, codigo, texto) in [
            (
                ErroRede::DonoDivergente("dono diferente".into()),
                "dono_divergente",
                "Este dispositivo pertence a outro Warp (precisa re-parear)",
            ),
            (
                ErroRede::AutenticacaoRecusada("chaves recusadas".into()),
                "autenticacao_recusada",
                "Autenticação recusada pelo par (chave desatualizada ou dispositivo revogado)",
            ),
        ] {
            let d = DiagnosticoRede::default();
            d.registrar_falhas_par_em(
                pk(1),
                DIRECAO_SAIDA,
                &[tcp_timeout(), erro],
                Instant::now(),
                1,
            );
            let ui = d.ultimo_erro_par(&pk(1)).unwrap();
            assert_eq!((ui.codigo.as_str(), ui.texto.as_str()), (codigo, texto));
            assert_eq!(ui.tentativas, 1);
            assert_eq!(ui.gravidade, GRAVIDADE_ATENCAO);
        }
    }

    #[test]
    fn texto_nunca_carrega_a_mensagem_bruta_do_erro() {
        let (_, t, _) = classificar_falha(
            &ErroRede::VigenciaInvalida("dono_id divergente: esperado 'SEGREDO-A', recebido 'SEGREDO-B'".into()),
            DIRECAO_SAIDA,
        );
        assert!(!t.contains("SEGREDO"));
    }

    #[test]
    fn recusado_pelo_par_so_vira_atencao_na_terceira_tentativa() {
        let d = DiagnosticoRede::default();
        let erro = ErroRede::Transporte("falha ao ler cabeçalho do frame: eof".into());
        let t0 = Instant::now();
        for n in 1..=4u32 {
            d.registrar_falhas_par_em(pk(1), DIRECAO_SAIDA, std::slice::from_ref(&erro), t0, 100);
            let ui = d.ultimo_erro_par(&pk(1)).unwrap();
            assert_eq!(ui.tentativas, n);
            let esperado = if n >= 3 { GRAVIDADE_ATENCAO } else { GRAVIDADE_INFO };
            assert_eq!(ui.gravidade, esperado, "tentativa {n}");
        }
    }

    #[test]
    fn codigos_fortes_sao_atencao_na_primeira_tentativa() {
        for erro in [
            ErroRede::DispositivoRevogado("x".into()),
            ErroRede::NaoAutorizado("prova K_rede inválida".into()),
            ErroRede::VigenciaInvalida("expirado".into()),
            ErroRede::ConflitoLog("fork".into()),
        ] {
            let d = DiagnosticoRede::default();
            d.registrar_falhas_par_em(pk(2), DIRECAO_SAIDA, &[erro.clone()], Instant::now(), 1);
            let ui = d.ultimo_erro_par(&pk(2)).unwrap();
            assert_eq!(ui.tentativas, 1);
            assert_eq!(ui.gravidade, GRAVIDADE_ATENCAO, "{erro:?}");
        }
    }

    #[test]
    fn mudou_ui_so_quando_codigo_ou_gravidade_mudam() {
        let d = DiagnosticoRede::default();
        let t0 = Instant::now();
        let e = |x: &ErroRede| vec![x.clone()];
        let sem = tcp_timeout();
        assert!(d.registrar_falhas_par_em(pk(3), DIRECAO_SAIDA, &e(&sem), t0, 1).mudou_ui);
        // mesma falha de novo: UI não precisa revalidar
        assert!(!d.registrar_falhas_par_em(pk(3), DIRECAO_SAIDA, &e(&sem), t0, 2).mudou_ui);
        assert!(!d.registrar_falhas_par_em(pk(3), DIRECAO_SAIDA, &e(&sem), t0, 3).mudou_ui);
        // código muda
        assert!(
            d.registrar_falhas_par_em(pk(3), DIRECAO_SAIDA, &e(&tcp_recusado()), t0, 4)
                .mudou_ui
        );
        // gravidade muda na 3ª recusa
        let rec = ErroRede::Transporte("falha ao ler cabeçalho do frame: eof".into());
        assert!(d.registrar_falhas_par_em(pk(3), DIRECAO_SAIDA, &e(&rec), t0, 5).mudou_ui);
        assert!(!d.registrar_falhas_par_em(pk(3), DIRECAO_SAIDA, &e(&rec), t0, 6).mudou_ui);
        assert!(d.registrar_falhas_par_em(pk(3), DIRECAO_SAIDA, &e(&rec), t0, 7).mudou_ui);
        assert!(!d.registrar_falhas_par_em(pk(3), DIRECAO_SAIDA, &e(&rec), t0, 8).mudou_ui);
    }

    #[test]
    fn rodada_com_varios_enderecos_conta_uma_tentativa_e_vence_o_erro_mais_informativo() {
        let d = DiagnosticoRede::default();
        let erros = [
            tcp_timeout(),
            ErroRede::NaoAutorizado("prova K_rede inválida".into()),
            tcp_recusado(),
        ];
        d.registrar_falhas_par_em(pk(4), DIRECAO_SAIDA, &erros, Instant::now(), 9);
        let ui = d.ultimo_erro_par(&pk(4)).unwrap();
        assert_eq!(ui.codigo, CHAVE_REDE_DIVERGENTE);
        assert_eq!(ui.tentativas, 1);
        assert_eq!(ui.em, 9);
        assert_eq!(ui.direcao, DIRECAO_SAIDA);
    }

    #[test]
    fn rate_limit_do_log_primeira_mudanca_de_codigo_e_a_cada_dez_minutos_com_suprimidas() {
        let d = DiagnosticoRede::default();
        let t0 = Instant::now();
        let sem = tcp_timeout();
        let um = |t: Instant, e: &ErroRede| {
            d.registrar_falhas_par_em(pk(5), DIRECAO_SAIDA, std::slice::from_ref(e), t, 0)
                .linha_log
        };
        // 1ª ocorrência loga
        let l = um(t0, &sem).expect("1ª ocorrência deve logar");
        assert!(l.contains(&abreviar_pub(&pk(5))) && l.contains(SEM_RESPOSTA));
        assert!(!l.contains("suprimidas"));
        // repetições dentro de 10 min ficam quietas
        assert!(um(t0 + Duration::from_secs(5), &sem).is_none());
        assert!(um(t0 + Duration::from_secs(60), &sem).is_none());
        assert!(um(t0 + Duration::from_secs(599), &sem).is_none());
        // passou de 10 min: loga trazendo as suprimidas
        let l = um(t0 + Duration::from_secs(601), &sem).expect("depois de 10 min deve logar");
        assert!(l.contains("+3 suprimidas"), "{l}");
        // mudou o código: loga na hora
        let l = um(t0 + Duration::from_secs(602), &tcp_recusado()).expect("código novo deve logar");
        assert!(l.contains(PORTA_RECUSADA));
    }

    #[test]
    fn log_nunca_traz_mensagem_bruta_nem_chave_inteira() {
        let d = DiagnosticoRede::default();
        let erro = ErroRede::VigenciaInvalida(
            "dono_id divergente no atestado: esperado 'DONO-SECRETO-1', recebido 'DONO-SECRETO-2'".into(),
        );
        let l = d
            .registrar_falhas_par_em(pk(0xab), DIRECAO_SAIDA, &[erro], Instant::now(), 0)
            .linha_log
            .unwrap();
        assert!(!l.contains("SECRETO"), "{l}");
        assert!(l.contains("abababab"));
        assert!(!l.contains(&"ab".repeat(32)), "chave inteira vazou: {l}");
    }

    #[test]
    fn limpar_par_remove_diagnostico_e_loga_recuperacao_so_se_a_falha_foi_logada() {
        let d = DiagnosticoRede::default();
        let t0 = Instant::now();
        d.registrar_falhas_par_em(pk(6), DIRECAO_SAIDA, &[tcp_timeout()], t0, 1);
        let ef = d.limpar_par(&pk(6));
        assert!(ef.mudou_ui);
        assert!(ef.linha_log.as_deref().is_some_and(|l| l.contains("voltou a conectar")));
        assert!(d.ultimo_erro_par(&pk(6)).is_none());
        // limpar de novo é no-op
        assert_eq!(d.limpar_par(&pk(6)), EfeitoDiagnostico::default());

        // falha suprimida pelo rate-limit (já logada há pouco) → recuperação silenciosa
        d.registrar_falhas_par_em(pk(6), DIRECAO_SAIDA, &[tcp_timeout()], t0 + Duration::from_secs(10), 2);
        let ef = d.limpar_par(&pk(6));
        assert!(ef.mudou_ui);
        assert!(ef.linha_log.is_none());
    }

    #[test]
    fn falhas_de_entrada_tem_ttl_teto_e_ignoram_ruido_de_transporte() {
        let d = DiagnosticoRede::default();
        let t0 = Instant::now();
        let prova = ErroRede::NaoAutorizado("prova K_rede inválida".into());
        // ruído (abriu o TCP e fechou) não entra
        let ef = d.registrar_falha_entrada_em(
            "10.0.0.9",
            &ErroRede::Transporte("falha ao ler ClientHello TLS: eof".into()),
            t0,
            1,
        );
        assert_eq!(ef, EfeitoDiagnostico::default());
        assert!(d.falhas_entrada_recentes_em(t0).is_empty());

        // 20 IPs distintos: fica no máximo 16
        for i in 0..20u32 {
            d.registrar_falha_entrada_em(&format!("10.0.1.{i}"), &prova, t0 + Duration::from_secs(i as u64), i as i64);
        }
        let lista = d.falhas_entrada_recentes_em(t0 + Duration::from_secs(20));
        assert_eq!(lista.len(), LIMITE_FALHAS_ENTRADA);
        assert!(lista.iter().all(|e| e.codigo == CHAVE_REDE_DIVERGENTE));
        // mais recente primeiro
        assert_eq!(lista[0].origem, "10.0.1.19");

        // mesmo IP repetido incrementa tentativas
        d.registrar_falha_entrada_em("10.0.1.19", &prova, t0 + Duration::from_secs(21), 21);
        let lista = d.falhas_entrada_recentes_em(t0 + Duration::from_secs(22));
        assert_eq!(lista[0].tentativas, 2);

        // depois do TTL de 10 min some tudo
        assert!(d.falhas_entrada_recentes_em(t0 + Duration::from_secs(60 * 11)).is_empty());
    }

    #[test]
    fn entrada_loga_com_rate_limit_por_ip_e_codigo() {
        let d = DiagnosticoRede::default();
        let t0 = Instant::now();
        let prova = ErroRede::NaoAutorizado("prova K_rede inválida".into());
        let a = d.registrar_falha_entrada_em("10.0.0.7", &prova, t0, 1);
        assert!(a.mudou_ui && a.linha_log.is_some());
        let b = d.registrar_falha_entrada_em("10.0.0.7", &prova, t0 + Duration::from_secs(3), 2);
        assert!(!b.mudou_ui && b.linha_log.is_none());
        let c = d.registrar_falha_entrada_em("10.0.0.8", &prova, t0 + Duration::from_secs(4), 3);
        assert!(c.mudou_ui && c.linha_log.is_some());
    }

    #[test]
    fn serde_retrocompativel_aceita_json_sem_os_campos_novos() {
        let ui: DiagnosticoParUi = serde_json::from_str("{}").unwrap();
        assert_eq!(ui, DiagnosticoParUi::default());
        let ui: DiagnosticoParUi =
            serde_json::from_str(r#"{"codigo":"sem_resposta","texto":"x","campo_futuro":1}"#).unwrap();
        assert_eq!(ui.codigo, "sem_resposta");
        assert_eq!(ui.tentativas, 0);
        let ent: DiagnosticoEntradaUi = serde_json::from_str(r#"{"origem":"1.2.3.4"}"#).unwrap();
        assert_eq!(ent.origem, "1.2.3.4");
        // ida e volta
        let d = DiagnosticoParUi {
            codigo: "sem_resposta".into(),
            texto: "t".into(),
            em: 5,
            tentativas: 2,
            direcao: "saida".into(),
            gravidade: "info".into(),
        };
        let v: DiagnosticoParUi = serde_json::from_value(serde_json::to_value(&d).unwrap()).unwrap();
        assert_eq!(v, d);
    }

    #[test]
    fn manter_apenas_e_limpar_tudo() {
        let d = DiagnosticoRede::default();
        d.registrar_falhas_par_em(pk(7), DIRECAO_SAIDA, &[tcp_timeout()], Instant::now(), 1);
        d.registrar_falhas_par_em(pk(8), DIRECAO_SAIDA, &[tcp_timeout()], Instant::now(), 1);
        d.manter_apenas(|p| *p == pk(7));
        assert!(d.ultimo_erro_par(&pk(7)).is_some());
        assert!(d.ultimo_erro_par(&pk(8)).is_none());
        d.registrar_falha_entrada_em(
            "1.1.1.1",
            &ErroRede::NaoAutorizado("prova K_rede inválida".into()),
            Instant::now(),
            1,
        );
        d.limpar_tudo();
        assert!(d.ultimo_erro_par(&pk(7)).is_none());
        assert!(d.falhas_entrada_recentes().is_empty());
    }

    #[test]
    fn teto_duro_tabela_log_e_throttle_global_ui_entradas_anonimas() {
        let d = DiagnosticoRede::default();
        let t0 = Instant::now();
        let prova = ErroRede::NaoAutorizado("prova K_rede inválida".into());

        // 1. Teto duro de TETO_TABELA_LOG (128) mesmo com 200 chaves distintas no mesmo segundo.
        for i in 0..200u32 {
            let _ = d.decidir_log(
                format!("ip:fe80::{i:x}:chave"),
                false,
                t0 + Duration::from_millis(i as u64),
            );
        }
        let tam = d
            .limite_log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        assert!(
            tam <= TETO_TABELA_LOG,
            "tabela de rate-limit passou do teto duro: {tam} > {TETO_TABELA_LOG}"
        );

        // 2. Flood de IPs IPv6 distintos na mesma janela sofre throttle global de `mudou_ui`.
        let mut ui_disparos = 0u32;
        for i in 0..30u32 {
            let ef = d.registrar_falha_entrada_em(
                &format!("fe80::beef:{i:x}"),
                &prova,
                t0 + Duration::from_millis((i * 20) as u64),
                100 + i as i64,
            );
            if ef.mudou_ui {
                ui_disparos += 1;
            }
        }
        assert_eq!(
            ui_disparos, 1,
            "flood de entradas anônimas dentro da janela deve emitir no máximo 1 estado_mudou"
        );

        // Após `INTERVALO_UI_FALHA_ENTRADA`, novo IP volta a disparar `mudou_ui`.
        let depois = d.registrar_falha_entrada_em(
            "fe80::cafe:1",
            &prova,
            t0 + INTERVALO_UI_FALHA_ENTRADA + Duration::from_millis(100),
            200,
        );
        assert!(depois.mudou_ui);
    }
}
