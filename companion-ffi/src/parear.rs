use std::time::{Duration, SystemTime, UNIX_EPOCH};

use atelier_rede_protocolo::rede::cripto::{ChaveSimetrica, abrir_envelope_chave};
use atelier_rede_protocolo::rede::dono_id_de_pub;
use atelier_rede_protocolo::rede::log_dispositivos::{
    EstadoConfianca, EventoLogDispositivos, reconstruir_estado,
};
use atelier_rede_protocolo::rede::pareamento::{
    PacoteBoasVindas, PayloadQrPareamento, SolicitacaoDelegacao,
    parear_cliente_por_qr_com_confirmacao,
};
use atelier_rede_protocolo::rede::transporte::{
    IdentidadeTransporte, LIMITE_FRAME_CONTROLE, LIMITE_FRAME_PADRAO, ValidadorConexao,
};
use atelier_rede_protocolo::rede::vigencia::{assinar_atestado, verificar_atestado};
use atelier_rede_protocolo::rede::{
    AtestadoVigencia, ErroRede, EstadoDispositivo, PAREAMENTO_TTL_SEGS, PapelDispositivo,
    RegistroDispositivo, ResRede, TipoChave,
};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::enderecos::{self, Endereco};
use crate::{ErroCompanionFfi, EstadoPareadoFfi, QrPareamentoFfi};

const TIMEOUT_CONEXAO_QR: Duration = Duration::from_secs(2);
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

#[derive(Serialize, Deserialize)]
struct IdentidadeRede {
    dono_id: String,
    raiz_pub: [u8; 32],
}

/// O Companion usa a projeção de confiança das boas-vindas e só abre o envelope de K_rede.
#[derive(Deserialize)]
struct BoasVindasRede {
    identidade: IdentidadeRede,
    log_eventos: Vec<EventoLogDispositivos>,
}

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
pub(crate) struct EstadoLocal {
    v: u8,
    ed25519: [u8; 32],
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
}

pub(crate) struct ConfiancaMandatario {
    rede: IdentidadeRede,
    estado: EstadoConfianca,
    mandatario_pub: [u8; 32],
}

impl ValidadorConexao for ConfiancaMandatario {
    fn validar_par(&self, device_pub: &[u8; 32], atestado: &AtestadoVigencia) -> ResRede<()> {
        if *device_pub != self.mandatario_pub || atestado.device_pub != self.mandatario_pub {
            return Err(ErroRede::NaoAutorizado(
                "a chave diverge do mandatário pareado".into(),
            ));
        }
        self.validar_atestado(atestado)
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

    pub(crate) fn validar(
        &self,
    ) -> Result<(IdentidadeTransporte, ConfiancaMandatario), ErroCompanionFfi> {
        let chave_privada = SigningKey::from_bytes(&self.ed25519);
        if self.atestado.device_pub != chave_privada.verifying_key().to_bytes()
            || self.atestado.papel != PapelDispositivo::Companion
        {
            return Err(ErroCompanionFfi::EstadoInvalido);
        }
        let confianca = ConfiancaMandatario {
            estado: reconstruir_estado(&self.identidade_rede.raiz_pub, &self.log_eventos)
                .map_err(|_| ErroCompanionFfi::EstadoInvalido)?,
            rede: IdentidadeRede {
                dono_id: self.identidade_rede.dono_id.clone(),
                raiz_pub: self.identidade_rede.raiz_pub,
            },
            mandatario_pub: self.mandatario_pub,
        };
        confianca
            .validar_atestado(&self.atestado)
            .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
        Ok((
            IdentidadeTransporte {
                chave_privada,
                atestado: self.atestado.clone(),
                k_rede_vigentes: vec![(self.k_rede.0, ChaveSimetrica::de_bytes(self.k_rede.1))],
            },
            confianca,
        ))
    }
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
    let estado = EstadoLocal {
        v: VERSAO_ESTADO,
        ed25519: id.ed25519,
        k_rede: (*versao_rede, *chave_rede.as_bytes()),
        identidade_rede: extra.identidade,
        log_eventos: extra.log_eventos,
        atestado,
        mandatario_pub,
        enderecos: enderecos.clone(),
    };
    let estado_json = serde_json::to_string(&estado).map_err(|_| pacote_invalido())?;
    Ok(EstadoPareadoFfi {
        estado_json,
        device_id: id.device_id.clone(),
        mandatario_nome: mandatario.nome.clone(),
        mandatario_device_id: mandatario.device_id.clone(),
        vigencia_ate,
        enderecos,
    })
}

pub(crate) fn agora() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
