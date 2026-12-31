use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use atelier_rede_protocolo::rede::cripto::{ChaveSimetrica, abrir_envelope_chave};
use atelier_rede_protocolo::rede::dono_id_de_pub;
use atelier_rede_protocolo::rede::ingresso_direto::{
    IngressoDiretoPendente, TTL_PEDIDO_PENDENTE, iniciar_ingresso_direto_cliente, motivo_de_erro,
};
use atelier_rede_protocolo::rede::log_dispositivos::{
    EstadoConfianca, EventoLogDispositivos, ResultadoMescla, mesclar_cadeias, reconstruir_estado,
};
use atelier_rede_protocolo::rede::pareamento::{
    PacoteBoasVindas, PayloadQrPareamento, SolicitacaoDelegacao,
    parear_cliente_por_qr_com_confirmacao,
};
use atelier_rede_protocolo::rede::transporte::{
    IdentidadeTransporte, LIMITE_FRAME_CONTROLE, LIMITE_FRAME_PADRAO, MensagemControleRede,
    ModoValidacaoPar, ValidadorConexao,
};
use atelier_rede_protocolo::rede::vigencia::{
    assinar_atestado, criar_atestado_renovacao, pode_aceitar_para_bootstrap_catalogo,
    precisa_renovar, verificar_atestado,
};
use atelier_rede_protocolo::rede::{
    AtestadoVigencia, CabecaLog, CanalTransporte, EnvelopeChave, ErroRede, EstadoDispositivo,
    PAREAMENTO_TTL_SEGS, PapelDispositivo, RegistroDispositivo, ResRede, TipoChave,
};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::enderecos::{self, Endereco};
use crate::{DesafioIngressoFfi, ErroCompanionFfi, EstadoPareadoFfi, ParRedeFfi, QrPareamentoFfi};

const TIMEOUT_CONEXAO_QR: Duration = Duration::from_secs(2);
const TIMEOUT_INGRESSO: Duration = Duration::from_secs(4);
const VERSAO_ESTADO: u8 = 1;

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
struct IdentidadeLocal {
    v: u8,
    device_id: String,
    nome: String,
    ed25519: [u8; 32],
    x25519: [u8; 32],
}

impl IdentidadeLocal {
    fn de_json(json: &str) -> Result<Self, ErroCompanionFfi> {
        if json.len() > LIMITE_FRAME_CONTROLE {
            return Err(ErroCompanionFfi::IdentidadeInvalida);
        }
        let id: Self =
            serde_json::from_str(json).map_err(|_| ErroCompanionFfi::IdentidadeInvalida)?;
        if id.v != VERSAO_ESTADO || Uuid::parse_str(&id.device_id).is_err() {
            return Err(ErroCompanionFfi::IdentidadeInvalida);
        }
        Ok(id)
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct IdentidadeRede {
    dono_id: String,
    raiz_pub: [u8; 32],
}

/// O Companion usa a projeção de confiança das boas-vindas e só abre o envelope de K_rede.
#[derive(Deserialize)]
struct BoasVindasRede {
    identidade: IdentidadeRede,
    log_eventos: Vec<EventoLogDispositivos>,
    /// Endereços de cada computador `Par` (`device_id` → endereços); ausente nos desktops antigos.
    #[serde(default)]
    pares_enderecos: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize, Clone, ZeroizeOnDrop)]
pub(crate) struct EstadoLocal {
    v: u8,
    ed25519: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) x25519: Option<[u8; 32]>,
    k_rede: (u32, [u8; 32]),
    #[zeroize(skip)]
    identidade_rede: IdentidadeRede,
    #[zeroize(skip)]
    log_eventos: Vec<EventoLogDispositivos>,
    #[zeroize(skip)]
    atestado: AtestadoVigencia,
    #[zeroize(skip)]
    mandatario_pub: [u8; 32],
    #[zeroize(skip)]
    pub enderecos: Vec<String>,
    /// Endereços por computador `Par` da rede (`device_id` → endereços). Estados antigos não têm.
    #[serde(default)]
    #[zeroize(skip)]
    pub pares_enderecos: BTreeMap<String, Vec<String>>,
}

pub(crate) struct ConfiancaMandatario {
    rede: IdentidadeRede,
    estado: EstadoConfianca,
    mandatario_pub: [u8; 32],
    /// `Some`: só este computador autentica (`conectar` e `conectar_par` com id).
    /// `None`: qualquer `Par` ativo e não revogado da mesma rede.
    par_exigido: Option<[u8; 32]>,
}

impl ValidadorConexao for ConfiancaMandatario {
    fn validar_par(&self, device_pub: &[u8; 32], atestado: &AtestadoVigencia) -> ResRede<()> {
        if atestado.device_pub != *device_pub {
            return Err(ErroRede::NaoAutorizado(
                "a chave do atestado diverge da chave autenticada".into(),
            ));
        }
        match self.par_exigido {
            Some(exigido) if exigido != *device_pub => {
                return Err(ErroRede::NaoAutorizado(
                    "a chave diverge do computador escolhido".into(),
                ));
            }
            Some(_) => {}
            None => {
                // Qualquer computador `Par` ativo (o log já recusa revogados/suspensos em `verificar_atestado`).
                self.registro(device_pub, PapelDispositivo::Par)?;
            }
        }
        self.validar_atestado(atestado)
    }

    fn validar_par_no_canal(
        &self,
        device_pub: &[u8; 32],
        atestado: &AtestadoVigencia,
        canal: CanalTransporte,
    ) -> ResRede<ModoValidacaoPar> {
        match self.validar_par(device_pub, atestado) {
            Ok(()) => Ok(ModoValidacaoPar::Completo),
            Err(err) => {
                if canal != CanalTransporte::Urgente || atestado.device_pub != *device_pub {
                    return Err(err);
                }
                if let Some(exigido) = self.par_exigido
                    && exigido != *device_pub
                {
                    return Err(ErroRede::NaoAutorizado(
                        "a chave diverge do computador escolhido".into(),
                    ));
                }
                if pode_aceitar_para_bootstrap_catalogo(
                    atestado,
                    &self.estado,
                    &self.rede.dono_id,
                    agora(),
                ) {
                    Ok(ModoValidacaoPar::BootstrapCatalogo)
                } else {
                    Err(err)
                }
            }
        }
    }
}

impl ConfiancaMandatario {
    fn validar_atestado(&self, atestado: &AtestadoVigencia) -> ResRede<()> {
        verificar_atestado(
            atestado,
            &self.estado,
            &self.rede.dono_id,
            &self.rede.raiz_pub,
            agora(),
        )
    }

    pub(crate) fn mandatario(&self) -> ResRede<&RegistroDispositivo> {
        self.registro(&self.mandatario_pub, PapelDispositivo::Par)
    }

    /// Registro do computador `Par` ativo com esta chave (o efetivamente conectado).
    pub(crate) fn par(&self, chave: &[u8; 32]) -> ResRede<&RegistroDispositivo> {
        self.registro(chave, PapelDispositivo::Par)
    }

    /// Chave pública de um `Par` ativo pelo `device_id`.
    pub(crate) fn pub_do_par(&self, device_id: &str) -> Option<[u8; 32]> {
        self.estado
            .dispositivos
            .values()
            .find(|r| {
                r.device_id == device_id
                    && r.papel == PapelDispositivo::Par
                    && r.status == EstadoDispositivo::Ativo
                    && !self.estado.revogados.contains(&r.device_pub)
            })
            .map(|r| r.device_pub)
    }

    /// Todos os computadores `Par` ativos e não revogados.
    pub(crate) fn pares_ativos(&self) -> Vec<&RegistroDispositivo> {
        let mut v: Vec<_> = self
            .estado
            .dispositivos
            .values()
            .filter(|r| {
                r.papel == PapelDispositivo::Par
                    && r.status == EstadoDispositivo::Ativo
                    && !self.estado.revogados.contains(&r.device_pub)
            })
            .collect();
        v.sort_by(|a, b| a.nome.to_lowercase().cmp(&b.nome.to_lowercase()));
        v
    }

    pub(crate) fn companion(&self, pub_companion: &[u8; 32]) -> ResRede<&RegistroDispositivo> {
        self.registro(pub_companion, PapelDispositivo::Companion)
    }

    fn registro(&self, chave: &[u8; 32], papel: PapelDispositivo) -> ResRede<&RegistroDispositivo> {
        self.estado
            .dispositivos
            .get(chave)
            .filter(|r| r.papel == papel && r.status == EstadoDispositivo::Ativo)
            .ok_or_else(pacote_invalido)
    }
}

impl EstadoLocal {
    pub(crate) fn de_json(json: &str) -> Result<Self, ErroCompanionFfi> {
        if json.len() > LIMITE_FRAME_PADRAO {
            return Err(ErroCompanionFfi::EstadoInvalido);
        }
        let estado: Self =
            serde_json::from_str(json).map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
        if estado.v != VERSAO_ESTADO {
            return Err(ErroCompanionFfi::EstadoInvalido);
        }
        Ok(estado)
    }

    /// Confiança presa ao mandatário do pareamento (comportamento de `conectar`).
    pub(crate) fn validar(
        &self,
    ) -> Result<(IdentidadeTransporte, ConfiancaMandatario), ErroCompanionFfi> {
        self.validar_para(Some(self.mandatario_pub))
    }

    /// `par_exigido = None` aceita qualquer `Par` ativo da rede; `Some` prende a um computador.
    pub(crate) fn validar_para(
        &self,
        par_exigido: Option<[u8; 32]>,
    ) -> Result<(IdentidadeTransporte, ConfiancaMandatario), ErroCompanionFfi> {
        self.validar_para_com_opcoes(par_exigido, false)
    }

    /// Variante usada ao discar: aceita atestado local vencido (para renovar em `SomenteRenovacao`),
    /// mas bloqueia imediatamente se o próprio dispositivo já consta revogado no log local.
    pub(crate) fn validar_para_conexao(
        &self,
        par_exigido: Option<[u8; 32]>,
    ) -> Result<(IdentidadeTransporte, ConfiancaMandatario), ErroCompanionFfi> {
        self.validar_para_com_opcoes(par_exigido, true)
    }

    fn validar_para_com_opcoes(
        &self,
        par_exigido: Option<[u8; 32]>,
        permitir_vencido: bool,
    ) -> Result<(IdentidadeTransporte, ConfiancaMandatario), ErroCompanionFfi> {
        let chave_privada = SigningKey::from_bytes(&self.ed25519);
        let proprio_pub = chave_privada.verifying_key().to_bytes();
        if self.atestado.device_pub != proprio_pub
            || self.atestado.papel != PapelDispositivo::Companion
        {
            return Err(ErroCompanionFfi::EstadoInvalido);
        }
        let estado_conf = reconstruir_estado(&self.identidade_rede.raiz_pub, &self.log_eventos)
            .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
        if estado_conf.revogados.contains(&proprio_pub) {
            return Err(ErroCompanionFfi::DispositivoRevogado);
        }
        let confianca = ConfiancaMandatario {
            estado: estado_conf,
            rede: IdentidadeRede {
                dono_id: self.identidade_rede.dono_id.clone(),
                raiz_pub: self.identidade_rede.raiz_pub,
            },
            mandatario_pub: self.mandatario_pub,
            par_exigido,
        };
        match confianca.validar_atestado(&self.atestado) {
            Ok(()) => {}
            Err(ErroRede::DispositivoRevogado(_)) => {
                return Err(ErroCompanionFfi::DispositivoRevogado);
            }
            Err(ErroRede::VigenciaInvalida(_))
                if permitir_vencido && self.atestado.expira_em <= agora() => {}
            Err(_) => return Err(ErroCompanionFfi::EstadoInvalido),
        }
        Ok((
            IdentidadeTransporte {
                chave_privada,
                atestado: self.atestado.clone(),
                k_rede_vigentes: vec![(self.k_rede.0, ChaveSimetrica::de_bytes(self.k_rede.1))],
            },
            confianca,
        ))
    }

    pub(crate) fn to_json(&self) -> Result<String, ErroCompanionFfi> {
        serde_json::to_string(self).map_err(|_| ErroCompanionFfi::FalhaLocal)
    }

    pub(crate) fn versao_k_rede(&self) -> u32 {
        self.k_rede.0
    }

    pub(crate) fn ultimo_seq_log(&self) -> i64 {
        self.log_eventos.last().map(|e| e.seq).unwrap_or(0)
    }

    pub(crate) fn precisa_renovar_ou_vencido(&self) -> bool {
        let now = agora();
        self.atestado.expira_em <= now || precisa_renovar(&self.atestado, now)
    }

    /// Preenche `self.x25519` retroativamente a partir de `identidade_json` para celulares legados
    /// já pareados na `rc.7` (onde `estado_pareado.bin` não persistia a chave X25519).
    pub(crate) fn preencher_x25519_de_identidade(
        &mut self,
        identidade_json: &str,
    ) -> Result<bool, ErroCompanionFfi> {
        if self.x25519.is_some() {
            return Ok(false);
        }
        let id = IdentidadeLocal::de_json(identidade_json)?;
        let pub_id = SigningKey::from_bytes(&id.ed25519)
            .verifying_key()
            .to_bytes();
        let pub_estado = SigningKey::from_bytes(&self.ed25519)
            .verifying_key()
            .to_bytes();
        if pub_id != pub_estado {
            return Err(ErroCompanionFfi::IdentidadeInvalida);
        }
        self.x25519 = Some(id.x25519);
        Ok(true)
    }

    /// Monta `MensagemControleRede::CredenciaisSyncPedido` para sincronizar log, `K_rede` e
    /// (quando vencido ou na janela de renovação) solicitar coassinatura do atestado.
    pub(crate) fn montar_credenciais_sync_pedido(
        &self,
        forcar_renovacao: bool,
    ) -> Result<MensagemControleRede, ErroCompanionFfi> {
        let ultimo_seq_log = self.ultimo_seq_log();
        let hash_cabeca = self.log_eventos.last().map(|e| e.hash);
        let renovar_atestado = if forcar_renovacao || self.precisa_renovar_ou_vencido() {
            let signing = SigningKey::from_bytes(&self.ed25519);
            let cabeca = CabecaLog {
                seq: ultimo_seq_log,
                hash: hash_cabeca.unwrap_or([0u8; 32]),
            };
            Some(
                criar_atestado_renovacao(
                    self.identidade_rede.dono_id.clone(),
                    PapelDispositivo::Companion,
                    self.atestado.capacidades.clone(),
                    cabeca,
                    agora(),
                    &signing,
                )
                .map_err(|_| ErroCompanionFfi::FalhaLocal)?,
            )
        } else {
            None
        };
        Ok(MensagemControleRede::CredenciaisSyncPedido {
            ultimo_seq_log,
            hash_cabeca,
            versao_k_rede: self.k_rede.0,
            renovar_atestado,
        })
    }

    /// Aplica os dados de `CredenciaisSyncResposta` sobre o estado local do Companion:
    /// 1. Mescla `eventos_log` via `mesclar_cadeias(&raiz_pub, ...)`;
    /// 2. Detecta auto-revogação → `Err(ErroCompanionFfi::DispositivoRevogado)`;
    /// 3. Revalida `par_atestado` (quando informado, ex. pós-bootstrap) contra o novo estado;
    /// 4. Valida e abre `envelope_k_rede` contra `hashes_envelopes_vigentes` + `chave_versao > self.k_rede.0`;
    /// 5. Valida e aplica `atestado_renovado` quando presente.
    ///
    /// Retorna `Ok(true)` se o estado foi alterado e deve ser persistido pelo app.
    pub(crate) fn aplicar_credenciais_sync(
        &mut self,
        eventos_log: &[EventoLogDispositivos],
        envelope_k_rede: Option<&EnvelopeChave>,
        atestado_renovado: Option<&AtestadoVigencia>,
        par_atestado: Option<&AtestadoVigencia>,
    ) -> Result<bool, ErroCompanionFfi> {
        let proprio_pub = SigningKey::from_bytes(&self.ed25519)
            .verifying_key()
            .to_bytes();
        let mut mudou = false;

        let mut eventos_candidatos = self.log_eventos.clone();
        if !eventos_log.is_empty() {
            let cadeia_remota = if eventos_log[0].seq == 1 {
                eventos_log.to_vec()
            } else if let Some(ultimo_loc) = self.log_eventos.last()
                && eventos_log[0].seq == ultimo_loc.seq + 1
                && eventos_log[0].hash_anterior == ultimo_loc.hash
            {
                let mut c = self.log_eventos.clone();
                c.extend(eventos_log.iter().cloned());
                c
            } else {
                return Err(ErroCompanionFfi::EstadoInvalido);
            };
            match mesclar_cadeias(
                &self.identidade_rede.raiz_pub,
                &self.log_eventos,
                &cadeia_remota,
            )
            .map_err(|_| ErroCompanionFfi::EstadoInvalido)?
            {
                ResultadoMescla::Convergiu { eventos, .. } => {
                    if eventos != self.log_eventos {
                        eventos_candidatos = eventos;
                        mudou = true;
                    }
                }
                ResultadoMescla::RebaseDisjunto {
                    cadeia_vencedora, ..
                } => {
                    if cadeia_vencedora != self.log_eventos {
                        eventos_candidatos = cadeia_vencedora;
                        mudou = true;
                    }
                }
                ResultadoMescla::Conflito { .. } => {
                    return Err(ErroCompanionFfi::EstadoInvalido);
                }
            }
        }

        let estado_novo = reconstruir_estado(&self.identidade_rede.raiz_pub, &eventos_candidatos)
            .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;

        if estado_novo.revogados.contains(&proprio_pub)
            || estado_novo
                .dispositivos
                .get(&proprio_pub)
                .is_some_and(|r| r.status == EstadoDispositivo::Revogado)
        {
            self.log_eventos = eventos_candidatos;
            return Err(ErroCompanionFfi::DispositivoRevogado);
        }

        if let Some(at_par) = par_atestado {
            verificar_atestado(
                at_par,
                &estado_novo,
                &self.identidade_rede.dono_id,
                &self.identidade_rede.raiz_pub,
                agora(),
            )
            .map_err(|_| ErroCompanionFfi::ConexaoIndisponivel)?;
        }

        let mut nova_k_rede = self.k_rede;
        if let Some(env) = envelope_k_rede {
            if env.tipo_chave != TipoChave::Rede || env.escopo_id != "rede" {
                return Err(ErroCompanionFfi::EstadoInvalido);
            }
            if !estado_novo.hashes_envelopes_vigentes.contains(&env.hash_blake3) {
                return Err(ErroCompanionFfi::EstadoInvalido);
            }
            if env.chave_versao > self.k_rede.0 {
                let x_priv = self.x25519.ok_or(ErroCompanionFfi::IdentidadeInvalida)?;
                let x_pub = PublicKey::from(&StaticSecret::from(x_priv)).to_bytes();
                if env.destinatario_pub != x_pub {
                    return Err(ErroCompanionFfi::EstadoInvalido);
                }
                let chave = abrir_envelope_chave(&x_priv, env)
                    .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
                nova_k_rede = (env.chave_versao, *chave.as_bytes());
                mudou = true;
            }
        }

        let mut novo_atestado = self.atestado.clone();
        if let Some(at_ren) = atestado_renovado
            && at_ren.device_pub == proprio_pub
            && at_ren.emitido_em >= self.atestado.emitido_em
        {
            verificar_atestado(
                at_ren,
                &estado_novo,
                &self.identidade_rede.dono_id,
                &self.identidade_rede.raiz_pub,
                agora(),
            )
            .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
            novo_atestado = at_ren.clone();
            mudou = true;
        }

        self.log_eventos = eventos_candidatos;
        self.k_rede = nova_k_rede;
        self.atestado = novo_atestado;
        Ok(mudou)
    }
}

pub(crate) fn validar_identidade_json(json: &str) -> Result<(), ErroCompanionFfi> {
    let _ = IdentidadeLocal::de_json(json)?;
    Ok(())
}

pub(crate) fn gerar_identidade(nome: &str) -> Result<String, ErroCompanionFfi> {
    let mut uuid = [0; 16];
    getrandom::getrandom(&mut uuid).map_err(|_| ErroCompanionFfi::FalhaLocal)?;
    let mut id = IdentidadeLocal {
        v: VERSAO_ESTADO,
        device_id: uuid::Builder::from_random_bytes(uuid)
            .into_uuid()
            .to_string(),
        nome: nome_valido(nome, "Android")?.to_owned(),
        ed25519: [0; 32],
        x25519: [0; 32],
    };
    for chave in [&mut id.ed25519, &mut id.x25519] {
        getrandom::getrandom(chave).map_err(|_| ErroCompanionFfi::FalhaLocal)?;
    }
    serde_json::to_string(&id).map_err(|_| ErroCompanionFfi::FalhaLocal)
}

fn nome_valido<'a>(nome: &'a str, padrao: &'a str) -> Result<&'a str, ErroCompanionFfi> {
    let nome = nome.trim();
    if nome.len() > 256 || nome.chars().any(char::is_control) {
        return Err(ErroCompanionFfi::IdentidadeInvalida);
    }
    Ok(if nome.is_empty() { padrao } else { nome })
}

fn interpretar_qr(texto: &str) -> Result<(PayloadQrPareamento, Vec<Endereco>), ErroCompanionFfi> {
    if texto.len() > LIMITE_FRAME_CONTROLE {
        return Err(ErroCompanionFfi::QrInvalido);
    }
    let qr = PayloadQrPareamento::from_json(texto).map_err(|_| ErroCompanionFfi::QrInvalido)?;
    let enderecos = enderecos::ordenar(&qr.enderecos).map_err(|_| ErroCompanionFfi::QrInvalido)?;
    Ok((qr, enderecos))
}

#[uniffi::export]
pub fn decodificar_qr_v1(texto: String) -> Result<QrPareamentoFfi, ErroCompanionFfi> {
    let texto = Zeroizing::new(texto);
    let (mut qr, enderecos) = interpretar_qr(&texto)?;
    qr.token.make_ascii_lowercase();
    Ok(QrPareamentoFfi {
        v: qr.v,
        fp_sha256: qr.fp_sha256.to_ascii_lowercase(),
        token: qr.token,
        enderecos: enderecos.iter().map(Endereco::texto).collect(),
    })
}

pub(crate) async fn parear(
    identidade_json: &str,
    qr_texto: &str,
    nome: &str,
) -> Result<EstadoPareadoFfi, ErroCompanionFfi> {
    let id = IdentidadeLocal::de_json(identidade_json)?;
    let (mut qr, enderecos) = interpretar_qr(qr_texto)?;
    let signing = SigningKey::from_bytes(&id.ed25519);
    let solicitacao = SolicitacaoDelegacao {
        device_id: id.device_id.clone(),
        device_pub: signing.verifying_key().to_bytes(),
        x25519_pub: PublicKey::from(&StaticSecret::from(id.x25519)).to_bytes(),
        nome: nome_valido(nome, &id.nome)?.to_owned(),
        papel: PapelDispositivo::Companion,
        os: "android".into(),
        agentes_disponiveis: Vec::new(),
    };
    let resultado = tokio::time::timeout(Duration::from_secs(PAREAMENTO_TTL_SEGS + 20), async {
        for endereco in &enderecos {
            for addr in endereco.resolver().await {
                match parear_cliente_por_qr_com_confirmacao(
                    addr,
                    &qr,
                    solicitacao.clone(),
                    TIMEOUT_CONEXAO_QR,
                    |boas_vindas| async {
                        preparar_estado(&id, &solicitacao, &signing, &enderecos, boas_vindas)
                    },
                )
                .await
                {
                    Ok((estado, _)) => return Ok(estado),
                    // Só tenta outro endereço antes de o servidor consumir o token QR.
                    Err(ErroRede::Transporte(m) | ErroRede::Timeout(m))
                        if m.starts_with("falha ao conectar TCP")
                            || m.starts_with("tempo esgotado ao conectar em") => {}
                    Err(_) => return Err(ErroCompanionFfi::PareamentoRecusado),
                }
            }
        }
        Err(ErroCompanionFfi::ConexaoIndisponivel)
    })
    .await;
    qr.token.zeroize();
    resultado.map_err(|_| ErroCompanionFfi::PrazoEsgotado)?
}

fn pacote_invalido() -> ErroRede {
    ErroRede::Pareamento("boas-vindas incompatíveis com a delegação do Companion".into())
}

fn preparar_estado(
    id: &IdentidadeLocal,
    solicitacao: &SolicitacaoDelegacao,
    signing: &SigningKey,
    enderecos_qr: &[Endereco],
    pacote: PacoteBoasVindas,
) -> ResRede<EstadoPareadoFfi> {
    let extra: BoasVindasRede =
        serde_json::from_slice(&pacote.payload_extra).map_err(|_| pacote_invalido())?;
    if extra.identidade.dono_id != pacote.dono_id
        || dono_id_de_pub(&extra.identidade.raiz_pub) != pacote.dono_id
    {
        return Err(pacote_invalido());
    }
    let mut atestado = pacote.atestado.ok_or_else(pacote_invalido)?;
    let estado = reconstruir_estado(&extra.identidade.raiz_pub, &extra.log_eventos)?;
    let reg = estado
        .dispositivos
        .get(&solicitacao.device_pub)
        .ok_or_else(pacote_invalido)?;
    if reg.papel != PapelDispositivo::Companion
        || reg.status != EstadoDispositivo::Ativo
        || reg.device_id != id.device_id
        || reg.x25519_pub != solicitacao.x25519_pub
        || atestado.device_pub != solicitacao.device_pub
    {
        return Err(pacote_invalido());
    }
    // O pareamento desktop pré-assina este atestado com a chave do admin que exibiu o QR.
    let mandatario_pub = atestado
        .assinaturas
        .first()
        .ok_or_else(pacote_invalido)?
        .assinante_pub;
    let mandatario = estado
        .dispositivos
        .get(&mandatario_pub)
        .filter(|reg| {
            reg.papel == PapelDispositivo::Par
                && reg.status == EstadoDispositivo::Ativo
                && reg.capacidades.iter().any(|c| c == "admin")
        })
        .ok_or_else(pacote_invalido)?;
    assinar_atestado(&mut atestado, signing);
    verificar_atestado(
        &atestado,
        &estado,
        &pacote.dono_id,
        &extra.identidade.raiz_pub,
        agora(),
    )?;

    let versao_rede = estado
        .chave_versao_vigente
        .get("rede")
        .ok_or_else(pacote_invalido)?;
    let envelope = pacote
        .envelopes
        .iter()
        .find(|env| {
            env.destinatario_pub == solicitacao.x25519_pub
                && env.tipo_chave == TipoChave::Rede
                && env.escopo_id == "rede"
                && env.chave_versao == *versao_rede
                && estado.hashes_envelopes_vigentes.contains(&env.hash_blake3)
        })
        .ok_or_else(pacote_invalido)?;
    let chave_rede = abrir_envelope_chave(&id.x25519, envelope)?;

    let mut candidatos: Vec<_> = enderecos_qr.iter().map(Endereco::texto).collect();
    for texto in &pacote.enderecos_pares {
        let endereco = Endereco::interpretar(texto)
            .map_err(|_| pacote_invalido())?
            .texto();
        if !candidatos.contains(&endereco) {
            candidatos.push(endereco);
        }
    }
    let enderecos: Vec<_> = enderecos::ordenar(&candidatos)
        .map_err(|_| pacote_invalido())?
        .iter()
        .map(Endereco::texto)
        .collect();
    let vigencia_ate = atestado.expira_em;
    let pares_enderecos = normalizar_pares_enderecos(&estado, &extra.pares_enderecos);
    let estado = EstadoLocal {
        v: VERSAO_ESTADO,
        ed25519: id.ed25519,
        x25519: Some(id.x25519),
        k_rede: (*versao_rede, *chave_rede.as_bytes()),
        identidade_rede: extra.identidade,
        log_eventos: extra.log_eventos,
        atestado,
        mandatario_pub,
        enderecos: enderecos.clone(),
        pares_enderecos,
    };
    let estado_json = serde_json::to_string(&estado).map_err(|_| pacote_invalido())?;
    let pares = estado.pares_ffi().map_err(|_| pacote_invalido())?;
    Ok(EstadoPareadoFfi {
        estado_json,
        device_id: id.device_id.clone(),
        mandatario_nome: mandatario.nome.clone(),
        mandatario_device_id: mandatario.device_id.clone(),
        vigencia_ate,
        enderecos,
        pares,
    })
}

/// Mantém só endereços válidos de computadores `Par` ativos do log (nada de id desconhecido).
fn normalizar_pares_enderecos(
    estado: &EstadoConfianca,
    bruto: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, Vec<String>> {
    let mut saida = BTreeMap::new();
    for (device_id, lista) in bruto {
        let conhecido = estado.dispositivos.values().any(|r| {
            r.device_id == *device_id
                && r.papel == PapelDispositivo::Par
                && r.status == EstadoDispositivo::Ativo
        });
        if !conhecido {
            continue;
        }
        let mut limpos: Vec<String> = Vec::new();
        for texto in lista {
            if let Ok(e) = Endereco::interpretar(texto) {
                let t = e.texto();
                if !limpos.contains(&t) && limpos.len() < 8 {
                    limpos.push(t);
                }
            }
        }
        if !limpos.is_empty() {
            saida.insert(device_id.clone(), limpos);
        }
    }
    saida
}

impl EstadoLocal {
    /// Computadores `Par` ativos do log com os endereços guardados.
    pub(crate) fn pares_ffi(&self) -> Result<Vec<ParRedeFfi>, ErroCompanionFfi> {
        let (_, confianca) = self.validar_para(None)?;
        Ok(confianca
            .pares_ativos()
            .into_iter()
            .map(|r| {
                let mut enderecos = self
                    .pares_enderecos
                    .get(&r.device_id)
                    .cloned()
                    .unwrap_or_default();
                if r.device_pub == self.mandatario_pub {
                    for e in &self.enderecos {
                        if !enderecos.contains(e) {
                            enderecos.push(e.clone());
                        }
                    }
                }
                ParRedeFfi {
                    device_id: r.device_id.clone(),
                    nome: r.nome.clone(),
                    enderecos,
                    mandatario: r.device_pub == self.mandatario_pub,
                }
            })
            .collect())
    }

    pub(crate) fn mandatario_pub(&self) -> [u8; 32] {
        self.mandatario_pub
    }

    pub(crate) fn enderecos_de(&self, device_id: &str) -> Vec<String> {
        self.pares_enderecos.get(device_id).cloned().unwrap_or_default()
    }

    /// Todos os endereços conhecidos da rede (mandatário primeiro), sem repetir.
    pub(crate) fn todos_os_enderecos(&self) -> Vec<String> {
        let mut v = self.enderecos.clone();
        for lista in self.pares_enderecos.values() {
            for e in lista {
                if !v.contains(e) {
                    v.push(e.clone());
                }
            }
        }
        v
    }

    /// Junta endereços descobertos (`companion_estado_rede`/`companion_hello_resp`) ao estado.
    pub(crate) fn mesclar_pares(&mut self, pares: &[ParRedeFfi]) -> Result<(), ErroCompanionFfi> {
        let (_, confianca) = self.validar_para(None)?;
        let ativos: Vec<(String, [u8; 32])> = confianca
            .pares_ativos()
            .into_iter()
            .map(|r| (r.device_id.clone(), r.device_pub))
            .collect();
        for par in pares {
            let Some((id, chave)) = ativos.iter().find(|(id, _)| *id == par.device_id) else {
                continue;
            };
            let mut limpos: Vec<String> = Vec::new();
            for texto in &par.enderecos {
                if let Ok(e) = Endereco::interpretar(texto) {
                    let t = e.texto();
                    if !limpos.contains(&t) && limpos.len() < 8 {
                        limpos.push(t);
                    }
                }
            }
            if limpos.is_empty() {
                continue;
            }
            if *chave == self.mandatario_pub {
                for e in &limpos {
                    if !self.enderecos.contains(e) && self.enderecos.len() < 32 {
                        self.enderecos.push(e.clone());
                    }
                }
            }
            self.pares_enderecos.insert(id.clone(), limpos);
        }
        Ok(())
    }

    pub(crate) fn para_ffi(&self, device_id: &str) -> Result<EstadoPareadoFfi, ErroCompanionFfi> {
        let (identidade, confianca) = self.validar()?;
        let mandatario = confianca
            .mandatario()
            .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
        Ok(EstadoPareadoFfi {
            estado_json: serde_json::to_string(self).map_err(|_| ErroCompanionFfi::FalhaLocal)?,
            device_id: device_id.to_owned(),
            mandatario_nome: mandatario.nome.clone(),
            mandatario_device_id: mandatario.device_id.clone(),
            vigencia_ate: identidade.atestado.expira_em,
            enderecos: self.enderecos.clone(),
            pares: self.pares_ffi()?,
        })
    }
}

pub(crate) fn atualizar_pares(
    estado_json: &str,
    pares: &[ParRedeFfi],
) -> Result<EstadoPareadoFfi, ErroCompanionFfi> {
    let mut estado = EstadoLocal::de_json(estado_json)?;
    estado.mesclar_pares(pares)?;
    let (_, confianca) = estado.validar_para(None)?;
    let device_id = confianca
        .estado
        .dispositivos
        .get(&estado.atestado.device_pub)
        .map(|r| r.device_id.clone())
        .ok_or(ErroCompanionFfi::EstadoInvalido)?;
    estado.para_ffi(&device_id)
}

// ---------- ingresso direto por Nome/IP ----------

/// Pedido direto entre as duas etapas (SAS mostrado, esperando o Aceitar no PC).
pub(crate) struct IngressoEmEspera {
    pendente: IngressoDiretoPendente,
    id: IdentidadeLocal,
    solicitacao: SolicitacaoDelegacao,
    signing: SigningKey,
    endereco: Endereco,
}

pub(crate) async fn iniciar_ingresso(
    identidade_json: &str,
    host_ou_ip: &str,
    nome: &str,
) -> Result<(DesafioIngressoFfi, IngressoEmEspera), ErroCompanionFfi> {
    let id = IdentidadeLocal::de_json(identidade_json)?;
    let endereco = Endereco::interpretar_host(host_ou_ip)?;
    let signing = SigningKey::from_bytes(&id.ed25519);
    let solicitacao = SolicitacaoDelegacao {
        device_id: id.device_id.clone(),
        device_pub: signing.verifying_key().to_bytes(),
        x25519_pub: PublicKey::from(&StaticSecret::from(id.x25519)).to_bytes(),
        nome: nome_valido(nome, &id.nome)?.to_owned(),
        papel: PapelDispositivo::Companion,
        os: "android".into(),
        agentes_disponiveis: Vec::new(),
    };
    let alvos = endereco.resolver().await;
    if alvos.is_empty() {
        return Err(ErroCompanionFfi::ConexaoIndisponivel);
    }
    for addr in alvos {
        match iniciar_ingresso_direto_cliente(addr, &solicitacao, &id.x25519, TIMEOUT_INGRESSO).await {
            Ok(pendente) => {
                let desafio = DesafioIngressoFfi {
                    sessao_id: pendente.sessao_id.clone(),
                    sas: pendente.sas.clone(),
                    nome_servidor: pendente.nome_servidor.clone(),
                    endereco_resolvido: addr.to_string(),
                };
                return Ok((
                    desafio,
                    IngressoEmEspera {
                        pendente,
                        id,
                        solicitacao,
                        signing,
                        endereco,
                    },
                ));
            }
            Err(e) if motivo_de_erro(&e).is_some() => return Err(ErroCompanionFfi::IngressoRecusado),
            // Falha de conexão/TLS: tenta o próximo endereço resolvido.
            Err(ErroRede::Transporte(_) | ErroRede::Timeout(_)) => {}
            Err(_) => return Err(ErroCompanionFfi::PareamentoRecusado),
        }
    }
    Err(ErroCompanionFfi::ConexaoIndisponivel)
}

pub(crate) async fn concluir_ingresso(
    espera: IngressoEmEspera,
) -> Result<EstadoPareadoFfi, ErroCompanionFfi> {
    let IngressoEmEspera {
        pendente,
        id,
        solicitacao,
        signing,
        endereco,
    } = espera;
    let enderecos = [endereco];
    let prazo = TTL_PEDIDO_PENDENTE + Duration::from_secs(10);
    pendente
        .aguardar_aprovacao(prazo, |boas_vindas| async {
            preparar_estado(&id, &solicitacao, &signing, &enderecos, boas_vindas)
        })
        .await
        .map_err(|e| match motivo_de_erro(&e) {
            Some(_) => ErroCompanionFfi::IngressoRecusado,
            None => match e {
                ErroRede::Timeout(_) => ErroCompanionFfi::PrazoEsgotado,
                _ => ErroCompanionFfi::PareamentoRecusado,
            },
        })
}

pub(crate) fn agora() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
