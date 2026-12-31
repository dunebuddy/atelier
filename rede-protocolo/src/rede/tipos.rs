//! Contratos e tipos compartilhados da Rede Pessoal do Atelier.

use serde::{Deserialize, Serialize};
use std::fmt;

use super::{
    CANAL_CARGA, CANAL_TELA, CANAL_URGENTE, TTL_VIGENCIA_COMPANION_SEGS, TTL_VIGENCIA_LIBRARIAN_SEGS,
    TTL_VIGENCIA_PAR_SEGS,
};

/// Erros do subsistema de rede, criptografia, identidade e transporte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErroRede {
    Cripto(String),
    ChaveiroIndisponivel(String),
    SementeInvalida(String),
    AssinaturaInvalida(String),
    VigenciaInvalida(String),
    DonoDivergente(String),
    AutenticacaoRecusada(String),
    DispositivoRevogado(String),
    ConflitoLog(String),
    NaoAutorizado(String),
    Transporte(String),
    Pareamento(String),
    Timeout(String),
    FormatoInvalido(String),
    Banco(String),
    Io(String),
    Invalido(String),
}

impl fmt::Display for ErroRede {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErroRede::Cripto(m) => write!(f, "erro de criptografia: {m}"),
            ErroRede::ChaveiroIndisponivel(m) => write!(f, "chaveiro do sistema indisponível: {m}"),
            ErroRede::SementeInvalida(m) => write!(f, "chave de recuperação inválida: {m}"),
            ErroRede::AssinaturaInvalida(m) => write!(f, "assinatura inválida: {m}"),
            ErroRede::VigenciaInvalida(m) => write!(f, "atestado de vigência inválido: {m}"),
            ErroRede::DonoDivergente(m) => write!(f, "dono divergente: {m}"),
            ErroRede::AutenticacaoRecusada(m) => write!(f, "autenticação recusada: {m}"),
            ErroRede::DispositivoRevogado(m) => write!(f, "dispositivo revogado: {m}"),
            ErroRede::ConflitoLog(m) => write!(f, "conflito no log de dispositivos: {m}"),
            ErroRede::NaoAutorizado(m) => write!(f, "não autorizado: {m}"),
            ErroRede::Transporte(m) => write!(f, "erro de transporte: {m}"),
            ErroRede::Pareamento(m) => write!(f, "erro de pareamento: {m}"),
            ErroRede::Timeout(m) => write!(f, "tempo esgotado: {m}"),
            ErroRede::FormatoInvalido(m) => write!(f, "formato inválido: {m}"),
            ErroRede::Banco(m) => write!(f, "erro no banco: {m}"),
            ErroRede::Io(m) => write!(f, "erro de entrada/saída: {m}"),
            ErroRede::Invalido(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for ErroRede {}

impl From<std::io::Error> for ErroRede {
    fn from(e: std::io::Error) -> Self {
        ErroRede::Io(e.to_string())
    }
}

#[cfg(feature = "sqlite")]
impl From<rusqlite::Error> for ErroRede {
    fn from(e: rusqlite::Error) -> Self {
        ErroRede::Banco(e.to_string())
    }
}

pub type ResRede<T> = Result<T, ErroRede>;

/// Perfil operacional de um dispositivo na Rede Pessoal.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PapelDispositivo {
    Par,
    Librarian,
    Companion,
}

impl PapelDispositivo {
    /// Teto máximo de validade (em segundos) do atestado de vigência para este papel.
    pub fn teto_vigencia_segs(&self) -> i64 {
        match self {
            PapelDispositivo::Par => TTL_VIGENCIA_PAR_SEGS,
            PapelDispositivo::Librarian => TTL_VIGENCIA_LIBRARIAN_SEGS,
            PapelDispositivo::Companion => TTL_VIGENCIA_COMPANION_SEGS,
        }
    }

    /// Apenas `par` pode deter capacidade `admin` (delegar e revogar dispositivos).
    pub fn pode_ser_admin(&self) -> bool {
        matches!(self, PapelDispositivo::Par)
    }

    /// `par` (admin) e `librarian` podem atuar como testemunha de renovação; `companion` nunca.
    pub fn pode_testemunhar(&self) -> bool {
        matches!(self, PapelDispositivo::Par | PapelDispositivo::Librarian)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            PapelDispositivo::Par => "par",
            PapelDispositivo::Librarian => "librarian",
            PapelDispositivo::Companion => "companion",
        }
    }
}

/// Estado de um dispositivo no log assinado.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EstadoDispositivo {
    Ativo,
    Revogado,
    Aposentado,
    Suspenso,
}

/// Estado do Worker Remoto opt-in entre pares (gancho da issue #134; sempre `Desligado` na v0.5.0).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum EstadoWorker {
    #[default]
    Desligado,
    Disponivel,
    Drenando,
    Pausado,
}

/// Domínio de uma chave operacional versionada distribuída em envelopes X25519.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TipoChave {
    Rede,
    Catalogo,
    #[serde(rename = "bancada")]
    Workspace,
    CofreSync,
    Canal,
}

/// Algoritmo de compressão aplicado ao payload antes da cifra AEAD.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum Compressao {
    #[default]
    Nenhuma,
    Deflate,
    Lz4,
    Zstd,
}

/// Cabeçalho autenticado e versionado de todo objeto cifrado trafegado ou armazenado.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CabecalhoObjeto {
    pub versao_formato: u8,
    pub chave_versao: u32,
    pub key_id: [u8; 8],
    pub compressao: Compressao,
    pub sinal_atencao: bool,
    pub objeto_tag: [u8; 32],
}

/// Dados Autenticados Associados (AAD) de objetos cifrados.
///
/// Propositalmente **não** inclui `dono_id` (§3.4), permitindo compartilhamento futuro
/// de bancadas ou canais entre múltiplos `dono_id`s sem reescrever objetos antigos.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AadObjeto {
    pub escopo_id: String,
    pub chave_versao: u32,
    pub tipo_objeto: String,
    pub id_objeto: String,
}

impl AadObjeto {
    /// Serialização binária determinística com prefixos de comprimento para uso direto no AEAD.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(
            32 + self.escopo_id.len() + self.tipo_objeto.len() + self.id_objeto.len(),
        );
        buf.extend_from_slice(b"atelier-aad-v1\0");
        escrever_str(&mut buf, &self.escopo_id);
        buf.extend_from_slice(&self.chave_versao.to_be_bytes());
        escrever_str(&mut buf, &self.tipo_objeto);
        escrever_str(&mut buf, &self.id_objeto);
        buf
    }
}

/// Referência à cabeça do log assinado de dispositivos (proteção anti-rollback).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct CabecaLog {
    pub seq: i64,
    pub hash: [u8; 32],
}

/// Assinatura Ed25519 individual em um atestado de vigência.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AssinaturaAtestado {
    pub assinante_pub: [u8; 32],
    pub assinatura: Vec<u8>,
}

/// Atestado de vigência operacional autorrenovável (separado do certificado TLS).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AtestadoVigencia {
    pub device_pub: [u8; 32],
    pub dono_id: String,
    pub papel: PapelDispositivo,
    pub capacidades: Vec<String>,
    pub emitido_em: i64,
    pub expira_em: i64,
    pub cabeca_log: CabecaLog,
    pub assinaturas: Vec<AssinaturaAtestado>,
}

impl AtestadoVigencia {
    /// Representação canônica e determinística dos campos cobertos pelas assinaturas Ed25519.
    ///
    /// Exclui o campo `assinaturas` e ordena `capacidades` lexicograficamente para que
    /// assinante e verificador obtenham exatamente os mesmos bytes.
    pub fn bytes_para_assinar(&self) -> Vec<u8> {
        let mut caps: Vec<&str> = self.capacidades.iter().map(String::as_str).collect();
        caps.sort_unstable();

        let mut buf = Vec::with_capacity(128 + self.dono_id.len());
        buf.extend_from_slice(b"atelier-atestado-vigencia-v1\0");
        buf.extend_from_slice(&self.device_pub);
        escrever_str(&mut buf, &self.dono_id);
        escrever_str(&mut buf, self.papel.as_str());
        buf.extend_from_slice(&(caps.len() as u32).to_be_bytes());
        for cap in caps {
            escrever_str(&mut buf, cap);
        }
        buf.extend_from_slice(&self.emitido_em.to_be_bytes());
        buf.extend_from_slice(&self.expira_em.to_be_bytes());
        buf.extend_from_slice(&self.cabeca_log.seq.to_be_bytes());
        buf.extend_from_slice(&self.cabeca_log.hash);
        buf
    }
}

/// Registro de um dispositivo em `catalogo_dono`, incluindo ganchos reservados para o Worker Remoto (#134).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RegistroDispositivo {
    pub device_id: String,
    pub device_pub: [u8; 32],
    pub x25519_pub: [u8; 32],
    pub nome: String,
    pub papel: PapelDispositivo,
    #[serde(default)]
    pub capacidades: Vec<String>,
    pub status: EstadoDispositivo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegado_por: Option<String>,
    #[serde(default)]
    pub enderecos: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visto_em: Option<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub agentes_disponiveis: Vec<String>,
    #[serde(default)]
    pub aceita_worker: bool,
    #[serde(default)]
    pub max_slots: u32,
    #[serde(default)]
    pub estado_worker: EstadoWorker,
    /// Timestamp unix em segundos do evento `Revogar`/`ArbitrarRaiz` que revogou este dispositivo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revogado_em: Option<i64>,
}

/// Envelope de chave operacional cifrado para a chave pública X25519 de um destinatário autorizado.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EnvelopeChave {
    pub escopo_id: String,
    pub chave_versao: u32,
    pub tipo_chave: TipoChave,
    pub destinatario_pub: [u8; 32],
    #[serde(with = "serde_bytes_b64")]
    pub ciphertext: Vec<u8>,
    pub hash_blake3: [u8; 32],
    pub criado_em: String,
}

/// Serialização JSON compacta em Base64 padrão para blobs `Vec<u8>` (evita inchaço de arrays JSON `[12, 234, ...]`),
/// aceitando na desserialização tanto string Base64 quanto array legado de inteiros.
pub mod serde_bytes_b64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::de::{self, SeqAccess, Visitor};
    use serde::{Deserializer, Serializer};
    use std::fmt;

    pub fn serialize<S>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct BytesB64Visitor;

        impl<'de> Visitor<'de> for BytesB64Visitor {
            type Value = Vec<u8>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("string base64 ou sequência de bytes")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                STANDARD
                    .decode(v)
                    .map_err(|e| E::custom(format!("base64 inválido: {e}")))
            }

            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                Ok(v.to_vec())
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(b) = seq.next_element::<u8>()? {
                    out.push(b);
                }
                Ok(out)
            }
        }

        deserializer.deserialize_any(BytesB64Visitor)
    }
}

/// Tipo de sinal de atenção autenticado propagável para Companion/notificações (v0.5.1/v0.6.0).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TipoSinalAtencao {
    PerguntaAgente,
    PedidoPermissao,
    PedidoAjudaChat,
    TarefaConcluida,
    ConflitoSalvo,
    SegurancaRede,
}

/// Evento estruturado de sinal de atenção da Rede Pessoal (contrato v0.5.1/v0.6.0).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EventoSinalAtencao {
    pub tipo: TipoSinalAtencao,
    #[serde(rename = "bancada_id")]
    pub workspace_id: Option<String>,
    pub entidade_uuid: Option<String>,
    pub resumo: String,
    pub criado_em: String,
}

/// Candidato a fonte de sincronização para ordenação determinística (`Par > Librarian`, LAN > RTT > pub).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FonteSync {
    pub device_pub: [u8; 32],
    pub papel: PapelDispositivo,
    pub rota_lan: bool,
    pub rtt_ms: u32,
}

/// Ordena fontes candidatas de sincronização com prioridade estrita `Par > Librarian`:
///
/// - Descarta [`PapelDispositivo::Companion`] (nunca atua como fonte de sync);
/// - Coloca todos os [`PapelDispositivo::Par`] estritamente antes de qualquer [`PapelDispositivo::Librarian`];
/// - Dentro do mesmo papel, ordena por `(!rota_lan, rtt_ms, device_pub)` (LAN primeiro, menor RTT,
///   desempate determinístico por `device_pub`).
pub fn ordenar_fontes_sync(candidatos: &[FonteSync]) -> Vec<FonteSync> {
    let mut out: Vec<FonteSync> = candidatos
        .iter()
        .copied()
        .filter(|c| c.papel != PapelDispositivo::Companion)
        .collect();
    out.sort_by_key(|c| {
        let prioridade_papel: u8 = match c.papel {
            PapelDispositivo::Par => 0,
            PapelDispositivo::Librarian => 1,
            PapelDispositivo::Companion => 2,
        };
        (prioridade_papel, !c.rota_lan, c.rtt_ms, c.device_pub)
    });
    out
}

/// Ordena fontes candidatas de sincronização **do Cofre**: aceita estritamente [`PapelDispositivo::Par`]
/// (jamais `Companion` nem `Librarian`), ordenando por `(!rota_lan, rtt_ms, device_pub)`.
pub fn ordenar_fontes_sync_cofre(candidatos: &[FonteSync]) -> Vec<FonteSync> {
    let mut out: Vec<FonteSync> = candidatos
        .iter()
        .copied()
        .filter(|c| c.papel == PapelDispositivo::Par)
        .collect();
    out.sort_by_key(|c| (!c.rota_lan, c.rtt_ms, c.device_pub));
    out
}

/// Tipo de canal selecionado no 1º byte após a autenticação mTLS.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum CanalTransporte {
    Urgente,
    Carga,
    /// Portal Remoto de Tela/Janela (#150): sessão dedicada de tiles WebP e entrada remota.
    Tela,
}

impl CanalTransporte {
    pub fn to_byte(&self) -> u8 {
        match self {
            CanalTransporte::Urgente => CANAL_URGENTE,
            CanalTransporte::Carga => CANAL_CARGA,
            CanalTransporte::Tela => CANAL_TELA,
        }
    }

    pub fn from_byte(b: u8) -> ResRede<Self> {
        match b {
            CANAL_URGENTE => Ok(CanalTransporte::Urgente),
            CANAL_CARGA => Ok(CanalTransporte::Carga),
            CANAL_TELA => Ok(CanalTransporte::Tela),
            outro => Err(ErroRede::FormatoInvalido(format!(
                "canal de transporte desconhecido: 0x{outro:02x}"
            ))),
        }
    }
}

fn escrever_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u32).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn papel_tetos_e_permissoes() {
        assert_eq!(PapelDispositivo::Par.teto_vigencia_segs(), 180 * 86_400);
        assert_eq!(PapelDispositivo::Librarian.teto_vigencia_segs(), 180 * 86_400);
        assert_eq!(PapelDispositivo::Companion.teto_vigencia_segs(), 90 * 86_400);

        assert!(PapelDispositivo::Par.pode_ser_admin());
        assert!(!PapelDispositivo::Librarian.pode_ser_admin());
        assert!(!PapelDispositivo::Companion.pode_ser_admin());

        assert!(PapelDispositivo::Par.pode_testemunhar());
        assert!(PapelDispositivo::Librarian.pode_testemunhar());
        assert!(!PapelDispositivo::Companion.pode_testemunhar());
    }

    #[test]
    fn atestado_bytes_para_assinar_e_deterministico_e_ignora_assinaturas() {
        let base = AtestadoVigencia {
            device_pub: [1u8; 32],
            dono_id: "dono-abc".into(),
            papel: PapelDispositivo::Par,
            capacidades: vec!["sync".into(), "admin".into()],
            emitido_em: 1_700_000_000,
            expira_em: 1_700_000_000 + TTL_VIGENCIA_PAR_SEGS,
            cabeca_log: CabecaLog { seq: 42, hash: [9u8; 32] },
            assinaturas: vec![],
        };

        let mut reordenado_com_assinatura = base.clone();
        reordenado_com_assinatura.capacidades = vec!["admin".into(), "sync".into()];
        reordenado_com_assinatura.assinaturas.push(AssinaturaAtestado {
            assinante_pub: [2u8; 32],
            assinatura: vec![7u8; 64],
        });

        assert_eq!(
            base.bytes_para_assinar(),
            reordenado_com_assinatura.bytes_para_assinar()
        );

        let mut alterado = base.clone();
        alterado.expira_em += 1;
        assert_ne!(base.bytes_para_assinar(), alterado.bytes_para_assinar());
    }

    #[test]
    fn aad_nao_tem_colisao_de_fronteira() {
        let a = AadObjeto {
            escopo_id: "ab".into(),
            chave_versao: 1,
            tipo_objeto: "cd".into(),
            id_objeto: "ef".into(),
        };
        let b = AadObjeto {
            escopo_id: "abc".into(),
            chave_versao: 1,
            tipo_objeto: "d".into(),
            id_objeto: "ef".into(),
        };
        assert_ne!(a.to_bytes(), b.to_bytes());
    }

    #[test]
    fn canal_transporte_vai_e_volta() {
        assert_eq!(CanalTransporte::from_byte(CanalTransporte::Urgente.to_byte()).unwrap(), CanalTransporte::Urgente);
        assert_eq!(CanalTransporte::from_byte(CanalTransporte::Carga.to_byte()).unwrap(), CanalTransporte::Carga);
        assert_eq!(CanalTransporte::from_byte(CanalTransporte::Tela.to_byte()).unwrap(), CanalTransporte::Tela);
        assert_eq!(CanalTransporte::Urgente.to_byte(), 0x01);
        assert_eq!(CanalTransporte::Carga.to_byte(), 0x02);
        assert_eq!(CanalTransporte::Tela.to_byte(), 0x03);
        assert_eq!(serde_json::to_string(&CanalTransporte::Tela).unwrap(), "\"tela\"");
        assert!(CanalTransporte::from_byte(0xFF).is_err());
    }

    #[test]
    fn registro_dispositivo_defaults_worker_desligado() {
        let device_pub = [0u8; 32];
        let x25519_pub = [1u8; 32];
        let json = serde_json::json!({
            "device_id": "dev-1",
            "device_pub": device_pub,
            "x25519_pub": x25519_pub,
            "nome": "Notebook",
            "papel": "par",
            "status": "ativo"
        });
        let reg: RegistroDispositivo = serde_json::from_value(json).unwrap();
        assert!(!reg.aceita_worker);
        assert_eq!(reg.max_slots, 0);
        assert_eq!(reg.estado_worker, EstadoWorker::Desligado);
    }

    #[test]
    fn envelope_chave_serializa_ciphertext_em_base64_compacto() {
        let env = EnvelopeChave {
            escopo_id: "rede".into(),
            chave_versao: 1,
            tipo_chave: TipoChave::Rede,
            destinatario_pub: [0x11; 32],
            ciphertext: vec![0xAA; 128],
            hash_blake3: [0x22; 32],
            criado_em: "2026-12-18T12:00:00Z".into(),
        };
        let json = serde_json::to_string(&env).unwrap();
        assert!(!json.contains("[170,170"), "ciphertext não deve ser array numérico JSON");
        let parsed: EnvelopeChave = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, env);
    }

    #[test]
    fn sinal_atencao_serializa_em_snake_case() {
        let ev = EventoSinalAtencao {
            tipo: TipoSinalAtencao::PedidoPermissao,
            workspace_id: Some("banc-1".into()),
            entidade_uuid: Some("ent-1".into()),
            resumo: "Permissão solicitada".into(),
            criado_em: "2026-12-19T12:00:00Z".into(),
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["tipo"], serde_json::json!("pedido_permissao"));
        let de: EventoSinalAtencao = serde_json::from_value(v).unwrap();
        assert_eq!(de, ev);

        for (variante, esperado) in [
            (TipoSinalAtencao::PerguntaAgente, "pergunta_agente"),
            (TipoSinalAtencao::PedidoPermissao, "pedido_permissao"),
            (TipoSinalAtencao::PedidoAjudaChat, "pedido_ajuda_chat"),
            (TipoSinalAtencao::TarefaConcluida, "tarefa_concluida"),
            (TipoSinalAtencao::ConflitoSalvo, "conflito_salvo"),
            (TipoSinalAtencao::SegurancaRede, "seguranca_rede"),
        ] {
            assert_eq!(serde_json::to_value(variante).unwrap(), serde_json::json!(esperado));
        }
    }

    #[test]
    fn ordenar_fontes_sync_prioriza_par_antes_de_librarian_e_descarta_companion() {
        let comp = FonteSync {
            device_pub: [0x01; 32],
            papel: PapelDispositivo::Companion,
            rota_lan: true,
            rtt_ms: 1,
        };
        let lib_lan_rapido = FonteSync {
            device_pub: [0x02; 32],
            papel: PapelDispositivo::Librarian,
            rota_lan: true,
            rtt_ms: 1,
        };
        let lib_wan = FonteSync {
            device_pub: [0x03; 32],
            papel: PapelDispositivo::Librarian,
            rota_lan: false,
            rtt_ms: 15,
        };
        let par_wan_lento = FonteSync {
            device_pub: [0x09; 32],
            papel: PapelDispositivo::Par,
            rota_lan: false,
            rtt_ms: 80,
        };
        let par_lan_b = FonteSync {
            device_pub: [0x05; 32],
            papel: PapelDispositivo::Par,
            rota_lan: true,
            rtt_ms: 5,
        };
        let par_lan_a = FonteSync {
            device_pub: [0x04; 32],
            papel: PapelDispositivo::Par,
            rota_lan: true,
            rtt_ms: 5,
        };
        let par_lan_mais_rapido = FonteSync {
            device_pub: [0x08; 32],
            papel: PapelDispositivo::Par,
            rota_lan: true,
            rtt_ms: 2,
        };

        let candidatos = vec![
            comp,
            lib_wan,
            par_wan_lento,
            lib_lan_rapido,
            par_lan_b,
            par_lan_a,
            par_lan_mais_rapido,
        ];

        let ord = ordenar_fontes_sync(&candidatos);
        assert_eq!(
            ord,
            vec![
                par_lan_mais_rapido,
                par_lan_a,
                par_lan_b,
                par_wan_lento,
                lib_lan_rapido,
                lib_wan,
            ]
        );
        assert!(ord.iter().all(|f| f.papel != PapelDispositivo::Companion));
    }

    #[test]
    fn ordenar_fontes_sync_cofre_aceita_estritamente_par() {
        let comp = FonteSync {
            device_pub: [0x01; 32],
            papel: PapelDispositivo::Companion,
            rota_lan: true,
            rtt_ms: 1,
        };
        let lib = FonteSync {
            device_pub: [0x02; 32],
            papel: PapelDispositivo::Librarian,
            rota_lan: true,
            rtt_ms: 1,
        };
        let par_wan = FonteSync {
            device_pub: [0x03; 32],
            papel: PapelDispositivo::Par,
            rota_lan: false,
            rtt_ms: 10,
        };
        let par_lan_b = FonteSync {
            device_pub: [0x05; 32],
            papel: PapelDispositivo::Par,
            rota_lan: true,
            rtt_ms: 4,
        };
        let par_lan_a = FonteSync {
            device_pub: [0x04; 32],
            papel: PapelDispositivo::Par,
            rota_lan: true,
            rtt_ms: 4,
        };

        let ord = ordenar_fontes_sync_cofre(&[comp, lib, par_wan, par_lan_b, par_lan_a]);
        assert_eq!(ord, vec![par_lan_a, par_lan_b, par_wan]);
    }
}
