//! Log append-only assinado de dispositivos, delegações, revogações e arbitragem (§3.2).
//!
//! O HLC **nunca** ordena nem arbitra decisões de segurança: toda a confiança deriva
//! desta cadeia linear encadeada por `BLAKE3` (`hash_anterior`) e assinada em `Ed25519`.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use super::tipos::{
    AtestadoVigencia, CabecaLog, ErroRede, EstadoDispositivo, EstadoWorker, PapelDispositivo,
    RegistroDispositivo, ResRede,
};

/// Prefixo dos escopos de chave de canal de chat (`"canal:<uuid>"`).
pub const PREFIXO_ESCOPO_CANAL: &str = super::contratos_v1::ESCOPO_PREFIXO_CANAL_WIRE;

/// Tipos de eventos suportados no log append-only de dispositivos.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TipoEventoLog {
    Delegar,
    Aposentar,
    Revogar,
    Rotacionar,
    ArbitrarRaiz,
}

impl TipoEventoLog {
    pub fn as_str(&self) -> &'static str {
        match self {
            TipoEventoLog::Delegar => "delegar",
            TipoEventoLog::Aposentar => "aposentar",
            TipoEventoLog::Revogar => "revogar",
            TipoEventoLog::Rotacionar => "rotacionar",
            TipoEventoLog::ArbitrarRaiz => "arbitrar_raiz",
        }
    }

    pub fn from_str_tipo(s: &str) -> ResRede<Self> {
        match s {
            "delegar" => Ok(TipoEventoLog::Delegar),
            "aposentar" => Ok(TipoEventoLog::Aposentar),
            "revogar" => Ok(TipoEventoLog::Revogar),
            "rotacionar" => Ok(TipoEventoLog::Rotacionar),
            "arbitrar_raiz" => Ok(TipoEventoLog::ArbitrarRaiz),
            outro => Err(ErroRede::FormatoInvalido(format!(
                "tipo de evento de log desconhecido: {outro}"
            ))),
        }
    }
}

/// Payload estruturado de um evento `Delegar` (inclui ganchos reservados do Worker Remoto #134).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PayloadDelegar {
    pub device_id: String,
    pub x25519_pub: [u8; 32],
    pub nome: String,
    pub papel: PapelDispositivo,
    #[serde(default)]
    pub capacidades: Vec<String>,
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
    #[serde(default)]
    pub envelopes_hashes: Vec<[u8; 32]>,
    #[serde(default)]
    pub chaves_versao: BTreeMap<String, u32>,
}

/// Payload estruturado de uma aposentadoria voluntária assinada pelo próprio dispositivo.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PayloadAposentar {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motivo: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ultimo_seq_por_escopo: BTreeMap<String, i64>,
}

/// Payload estruturado de um evento `Revogar`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PayloadRevogar {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motivo: Option<String>,
    #[serde(default)]
    pub nova_chave_versao: BTreeMap<String, u32>,
    #[serde(default)]
    pub envelopes_hashes: Vec<[u8; 32]>,
    #[serde(default)]
    pub envelopes_removidos: Vec<[u8; 32]>,
    #[serde(default)]
    pub substituir_envelopes: bool,
}

/// Payload estruturado de um evento `Rotacionar`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PayloadRotacionar {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motivo: Option<String>,
    #[serde(default)]
    pub nova_chave_versao: BTreeMap<String, u32>,
    #[serde(default)]
    pub envelopes_hashes: Vec<[u8; 32]>,
    #[serde(default)]
    pub envelopes_removidos: Vec<[u8; 32]>,
    #[serde(default)]
    pub substituir_envelopes: bool,
}

/// Payload estruturado de um evento `ArbitrarRaiz` (assinado exclusivamente pela `raiz_pub`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PayloadArbitrarRaiz {
    #[serde(default)]
    pub motivo: String,
    #[serde(default)]
    pub revogar_dispositivos: Vec<[u8; 32]>,
    #[serde(default)]
    pub liberar_dispositivos: Vec<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ramo_descartado_hash: Option<[u8; 32]>,
    #[serde(default)]
    pub nova_chave_versao: BTreeMap<String, u32>,
    #[serde(default)]
    pub envelopes_hashes: Vec<[u8; 32]>,
    #[serde(default)]
    pub envelopes_removidos: Vec<[u8; 32]>,
    #[serde(default)]
    pub substituir_envelopes: bool,
}

/// Evento imutável do log append-only de dispositivos.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EventoLogDispositivos {
    pub seq: i64,
    pub hash_anterior: [u8; 32],
    pub hash: [u8; 32],
    pub tipo: TipoEventoLog,
    pub ator_pub: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alvo_pub: Option<[u8; 32]>,
    pub payload_json: String,
    pub assinatura: Vec<u8>,
    pub criado_em: String,
}

impl EventoLogDispositivos {
    /// Calcula o hash `BLAKE3` canônico de todos os campos sem `hash` e `assinatura`.
    pub fn calcular_hash(&self) -> [u8; 32] {
        let mut buf = Vec::with_capacity(160 + self.payload_json.len() + self.criado_em.len());
        buf.extend_from_slice(b"atelier-log-dispositivos-v1\0");
        buf.extend_from_slice(&self.seq.to_be_bytes());
        buf.extend_from_slice(&self.hash_anterior);
        escrever_str(&mut buf, self.tipo.as_str());
        buf.extend_from_slice(&self.ator_pub);
        match &self.alvo_pub {
            Some(pub_alvo) => {
                buf.push(1);
                buf.extend_from_slice(pub_alvo);
            }
            None => buf.push(0),
        }
        escrever_str(&mut buf, &self.payload_json);
        escrever_str(&mut buf, &self.criado_em);
        *blake3::hash(&buf).as_bytes()
    }

    /// Constrói e assina em Ed25519 um novo evento encadeado sobre `hash_anterior`.
    pub fn criar_assinado(
        seq: i64,
        hash_anterior: [u8; 32],
        tipo: TipoEventoLog,
        alvo_pub: Option<[u8; 32]>,
        payload_json: String,
        criado_em: String,
        chave_ator: &SigningKey,
    ) -> Self {
        let ator_pub = chave_ator.verifying_key().to_bytes();
        let mut evento = Self {
            seq,
            hash_anterior,
            hash: [0u8; 32],
            tipo,
            ator_pub,
            alvo_pub,
            payload_json,
            assinatura: Vec::new(),
            criado_em,
        };
        evento.hash = evento.calcular_hash();
        let sig = chave_ator.sign(&evento.hash);
        evento.assinatura = sig.to_bytes().to_vec();
        evento
    }

    /// Helper para criar um evento `Delegar` com payload tipado.
    pub fn criar_delegar(
        seq: i64,
        hash_anterior: [u8; 32],
        alvo_pub: [u8; 32],
        payload: &PayloadDelegar,
        criado_em: impl Into<String>,
        chave_ator: &SigningKey,
    ) -> ResRede<Self> {
        let json = serde_json::to_string(payload)
            .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando Delegar: {e}")))?;
        Ok(Self::criar_assinado(
            seq,
            hash_anterior,
            TipoEventoLog::Delegar,
            Some(alvo_pub),
            json,
            criado_em.into(),
            chave_ator,
        ))
    }

    /// Helper para criar um evento `Aposentar` voluntário assinado pelo próprio dispositivo.
    pub fn criar_aposentar(
        seq: i64,
        hash_anterior: [u8; 32],
        payload: &PayloadAposentar,
        criado_em: impl Into<String>,
        chave_propria: &SigningKey,
    ) -> ResRede<Self> {
        let proprio_pub = chave_propria.verifying_key().to_bytes();
        let json = serde_json::to_string(payload)
            .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando Aposentar: {e}")))?;
        Ok(Self::criar_assinado(
            seq,
            hash_anterior,
            TipoEventoLog::Aposentar,
            Some(proprio_pub),
            json,
            criado_em.into(),
            chave_propria,
        ))
    }

    /// Helper para criar um evento `Revogar`.
    pub fn criar_revogar(
        seq: i64,
        hash_anterior: [u8; 32],
        alvo_pub: [u8; 32],
        payload: &PayloadRevogar,
        criado_em: impl Into<String>,
        chave_ator: &SigningKey,
    ) -> ResRede<Self> {
        let json = serde_json::to_string(payload)
            .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando Revogar: {e}")))?;
        Ok(Self::criar_assinado(
            seq,
            hash_anterior,
            TipoEventoLog::Revogar,
            Some(alvo_pub),
            json,
            criado_em.into(),
            chave_ator,
        ))
    }

    /// Helper para criar um evento `Rotacionar`.
    pub fn criar_rotacionar(
        seq: i64,
        hash_anterior: [u8; 32],
        payload: &PayloadRotacionar,
        criado_em: impl Into<String>,
        chave_ator: &SigningKey,
    ) -> ResRede<Self> {
        let json = serde_json::to_string(payload)
            .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando Rotacionar: {e}")))?;
        Ok(Self::criar_assinado(
            seq,
            hash_anterior,
            TipoEventoLog::Rotacionar,
            None,
            json,
            criado_em.into(),
            chave_ator,
        ))
    }

    /// Helper para criar um evento `ArbitrarRaiz`.
    pub fn criar_arbitrar_raiz(
        seq: i64,
        hash_anterior: [u8; 32],
        payload: &PayloadArbitrarRaiz,
        criado_em: impl Into<String>,
        chave_raiz: &SigningKey,
    ) -> ResRede<Self> {
        let json = serde_json::to_string(payload).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando ArbitrarRaiz: {e}"))
        })?;
        Ok(Self::criar_assinado(
            seq,
            hash_anterior,
            TipoEventoLog::ArbitrarRaiz,
            None,
            json,
            criado_em.into(),
            chave_raiz,
        ))
    }
}

/// Evento estruturado de atenção de segurança (dispositivo revogado/suspenso tentando operar).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SinalAtencaoRede {
    pub device_pub: [u8; 32],
    pub motivo: String,
}

/// Projeção determinística do estado de confiança construída a partir do log assinado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstadoConfianca {
    pub raiz_pub: [u8; 32],
    pub cabeca_log: CabecaLog,
    pub chave_versao_vigente: BTreeMap<String, u32>,
    /// Snapshot de `chave_versao_vigente` no instante do corte de cada dispositivo `Revogado`
    /// (antes da rotação do evento `Revogar`/`ArbitrarRaiz`, propagado também em cascata) ou
    /// `Aposentado` (no instante do evento `Aposentar`).
    pub chave_versao_corte: BTreeMap<[u8; 32], BTreeMap<String, u32>>,
    /// Teto opcional de `seq` por escopo declarado voluntariamente no evento `Aposentar`.
    pub ultimo_seq_aposentado: BTreeMap<[u8; 32], BTreeMap<String, i64>>,
    pub hashes_envelopes_vigentes: BTreeSet<[u8; 32]>,
    pub dispositivos: BTreeMap<[u8; 32], RegistroDispositivo>,
    pub revogados: BTreeSet<[u8; 32]>,
    /// Histórico `{ seq -> hash }` para validação anti-rollback de cabeças de log.
    pub historico_hashes: BTreeMap<i64, [u8; 32]>,
    /// Mapa `{ dispositivo -> conjunto de endossantes (raiz ou admins que assinaram Delegar) }`.
    pub endossantes: BTreeMap<[u8; 32], BTreeSet<[u8; 32]>>,
    /// Piso mínimo de versão de `K_rede` comprovadamente alcançado por cada dispositivo no log
    /// (anti-downgrade: atualizado em `Delegar` para o alvo e em qualquer evento assinado por `ator_pub != raiz_pub`).
    pub piso_k_rede_dispositivo: BTreeMap<[u8; 32], u32>,
    /// Conjunto de `admin`s removidos por `Revogar` assinado por outro `admin` (não pela raiz).
    /// Enquanto não vazio, bloqueia permanentemente o modo solo até intervenção da `raiz_pub`.
    pub admins_revogados_por_admin: BTreeSet<[u8; 32]>,
    /// Sequência do último evento `ArbitrarRaiz` aplicado nesta cadeia, se houver.
    pub ultimo_arbitrar_seq: Option<i64>,
    /// Sinaliza condição de atenção de segurança (ex.: fork/conflito detectado).
    pub sinal_atencao: bool,
    pub motivo_atencao: Option<String>,
}

impl EstadoConfianca {
    pub fn vazio(raiz_pub: [u8; 32]) -> Self {
        Self {
            raiz_pub,
            cabeca_log: CabecaLog {
                seq: 0,
                hash: [0u8; 32],
            },
            chave_versao_vigente: BTreeMap::new(),
            chave_versao_corte: BTreeMap::new(),
            ultimo_seq_aposentado: BTreeMap::new(),
            hashes_envelopes_vigentes: BTreeSet::new(),
            dispositivos: BTreeMap::new(),
            revogados: BTreeSet::new(),
            historico_hashes: BTreeMap::new(),
            endossantes: BTreeMap::new(),
            piso_k_rede_dispositivo: BTreeMap::new(),
            admins_revogados_por_admin: BTreeSet::new(),
            ultimo_arbitrar_seq: None,
            sinal_atencao: false,
            motivo_atencao: None,
        }
    }

    /// Retorna a versão máxima de chave (`chave_versao`) permitida para operações históricas
    /// de um dispositivo `Revogado` ou `Aposentado` no escopo `escopo_id`.
    /// Retorna `0` se o escopo não existia no momento do corte (ou se não há corte registrado).
    pub fn versao_corte_para(&self, device_pub: &[u8; 32], escopo_id: &str) -> u32 {
        self.chave_versao_corte
            .get(device_pub)
            .and_then(|versoes| versoes.get(escopo_id))
            .copied()
            .unwrap_or(0)
    }

    /// Informa se `device_pub` é um `par` ativo com capacidade `"admin"`.
    pub fn eh_admin_ativo(&self, device_pub: &[u8; 32]) -> bool {
        self.dispositivos.get(device_pub).is_some_and(|reg| {
            reg.status == EstadoDispositivo::Ativo
                && reg.papel == PapelDispositivo::Par
                && reg.capacidades.iter().any(|c| c == "admin")
        })
    }

    /// Informa se `assinante_pub` pode atuar como testemunha de renovação para um alvo
    /// com `papel_alvo` (`raiz_pub`, `admin` ativo ou `librarian` ativo).
    ///
    /// Regras:
    /// - `companion` nunca pode testemunhar;
    /// - `librarian` NÃO pode testemunhar outro `librarian` (apenas `admin` de um `par` ou
    ///   `raiz_pub` pode testemunhar um `librarian`);
    /// - `par` e `companion` podem ser testemunhados por `admin` ativo, `librarian` ativo ou `raiz_pub`.
    pub fn pode_ser_testemunha_para(
        &self,
        assinante_pub: &[u8; 32],
        papel_alvo: PapelDispositivo,
    ) -> bool {
        if assinante_pub == &self.raiz_pub {
            return true;
        }
        self.dispositivos.get(assinante_pub).is_some_and(|reg| {
            if reg.status != EstadoDispositivo::Ativo {
                return false;
            }
            match reg.papel {
                PapelDispositivo::Par => reg.capacidades.iter().any(|c| c == "admin"),
                PapelDispositivo::Librarian => papel_alvo != PapelDispositivo::Librarian,
                PapelDispositivo::Companion => false,
            }
        })
    }

    /// Informa se `device_pub` pode atuar como testemunha de renovação em geral (`raiz_pub`,
    /// `admin` ativo ou `librarian` ativo). Prefira [`Self::pode_ser_testemunha_para`] ao
    /// validar testemunhas de um papel específico.
    pub fn pode_ser_testemunha(&self, assinante_pub: &[u8; 32]) -> bool {
        self.pode_ser_testemunha_para(assinante_pub, PapelDispositivo::Par)
    }

    /// Regra exata de modo solo (§3.2):
    ///
    /// Só retorna `true` quando:
    /// 1. `device_pub` é um `par` `Ativo` com capacidade `"admin"`;
    /// 2. É o **único** `admin` não-revogado e não-aposentado (nem outro `Ativo`, nem `Suspenso`);
    /// 3. **Não** há nenhum `librarian` ativo (ou suspenso);
    /// 4. Nenhum `admin` foi removido por `Revogar` assinado por outro `admin` (revogar outro
    ///    `admin` por `admin` **nunca** habilita modo solo — apenas aposentadoria voluntária
    ///    assinada pelo próprio aparelho ou `Revogar`/`ArbitrarRaiz` pela `raiz_pub`).
    pub fn modo_solo_permitido(&self, device_pub: &[u8; 32]) -> bool {
        if !self.eh_admin_ativo(device_pub) {
            return false;
        }
        if !self.admins_revogados_por_admin.is_empty() {
            return false;
        }

        for (pub_key, reg) in &self.dispositivos {
            if pub_key == device_pub {
                continue;
            }
            let vivo_ou_suspenso = matches!(
                reg.status,
                EstadoDispositivo::Ativo | EstadoDispositivo::Suspenso
            );
            if !vivo_ou_suspenso {
                continue;
            }
            let eh_admin =
                reg.papel == PapelDispositivo::Par && reg.capacidades.iter().any(|c| c == "admin");
            let eh_librarian = reg.papel == PapelDispositivo::Librarian;
            if eh_admin || eh_librarian {
                return false;
            }
        }

        true
    }

    /// Verifica se uma `CabecaLog` apresentada por um par/atestado contradiz a cadeia conhecida.
    pub fn verificar_cabeca_log(&self, cabeca: &CabecaLog) -> ResRede<()> {
        if cabeca.seq < 0 {
            return Err(ErroRede::ConflitoLog(format!(
                "seq negativo em cabeca_log: {}",
                cabeca.seq
            )));
        }
        if cabeca.seq == 0 {
            if self.cabeca_log.seq > 0 {
                return Err(ErroRede::ConflitoLog(format!(
                    "rollback de cabeca_log: recebido seq=0, conhecido seq={}",
                    self.cabeca_log.seq
                )));
            }
            if cabeca.hash != [0u8; 32] {
                return Err(ErroRede::ConflitoLog(
                    "cabeca_log com seq=0 deve ter hash zerado".into(),
                ));
            }
            return Ok(());
        }
        if let Some(hash_conhecido) = self.historico_hashes.get(&cabeca.seq)
            && *hash_conhecido != cabeca.hash
        {
            return Err(ErroRede::ConflitoLog(format!(
                "cabeca_log contradiz a cadeia conhecida no seq={}",
                cabeca.seq
            )));
        }
        Ok(())
    }

    /// Emite um `SinalAtencaoRede` caso `device_pub` esteja revogado ou suspenso (ex.: tentativa
    /// de reconexão/autenticação de aparelho revogado).
    pub fn sinal_atencao_dispositivo(&self, device_pub: &[u8; 32]) -> Option<SinalAtencaoRede> {
        if self.revogados.contains(device_pub) {
            let nome = self
                .dispositivos
                .get(device_pub)
                .map(|d| d.nome.as_str())
                .unwrap_or("desconhecido");
            return Some(SinalAtencaoRede {
                device_pub: *device_pub,
                motivo: format!(
                    "dispositivo revogado ({nome}) tentou autenticar ou apareceu em atestado"
                ),
            });
        }
        if let Some(reg) = self.dispositivos.get(device_pub)
            && reg.status == EstadoDispositivo::Suspenso
        {
            return Some(SinalAtencaoRede {
                device_pub: *device_pub,
                motivo: format!(
                    "dispositivo suspenso por conflito no log ({}) tentou operar",
                    reg.nome
                ),
            });
        }
        None
    }

    /// Avalia um `AtestadoVigencia` e retorna `Some(SinalAtencaoRede)` se o dispositivo ou qualquer
    /// assinante/testemunha estiver revogado ou suspenso.
    pub fn sinal_atencao_atestado(&self, atestado: &AtestadoVigencia) -> Option<SinalAtencaoRede> {
        if let Some(sinal) = self.sinal_atencao_dispositivo(&atestado.device_pub) {
            return Some(sinal);
        }
        for sig in &atestado.assinaturas {
            if sig.assinante_pub != self.raiz_pub
                && let Some(sinal) = self.sinal_atencao_dispositivo(&sig.assinante_pub)
            {
                return Some(sinal);
            }
        }
        None
    }

    /// Recalcula a invalidação em cascata a partir da `raiz_pub`.
    ///
    /// Todo dispositivo não-revogado que perdeu todos os caminhos válidos até `raiz_pub`
    /// (sem atravessar nós revogados) é automaticamente revogado em cascata.
    /// Retorna os dispositivos recém-revogados em cascata.
    fn aplicar_cascata_revogacao(
        &mut self,
        causado_por_admin: bool,
        revogado_em: Option<i64>,
    ) -> Vec<[u8; 32]> {
        // BFS a partir da raiz sobre nós que não estão revogados nem suspensos.
        let mut alcancaveis: BTreeSet<[u8; 32]> = BTreeSet::new();
        let mut fila: VecDeque<[u8; 32]> = VecDeque::new();
        alcancaveis.insert(self.raiz_pub);
        fila.push_back(self.raiz_pub);

        while let Some(atual) = fila.pop_front() {
            for (dev_pub, pais) in &self.endossantes {
                if alcancaveis.contains(dev_pub) || self.revogados.contains(dev_pub) {
                    continue;
                }
                if let Some(reg) = self.dispositivos.get(dev_pub)
                    && reg.status == EstadoDispositivo::Suspenso
                {
                    continue;
                }
                if pais.contains(&atual) {
                    alcancaveis.insert(*dev_pub);
                    fila.push_back(*dev_pub);
                }
            }
        }

        let mut revogados_cascata = Vec::new();
        for (&dev_pub, reg) in &mut self.dispositivos {
            if self.revogados.contains(&dev_pub)
                || matches!(reg.status, EstadoDispositivo::Aposentado | EstadoDispositivo::Suspenso)
            {
                continue;
            }
            if !alcancaveis.contains(&dev_pub) {
                reg.status = EstadoDispositivo::Revogado;
                if reg.revogado_em.is_none() {
                    reg.revogado_em = revogado_em;
                }
                let eh_admin = reg.papel == PapelDispositivo::Par
                    && reg.capacidades.iter().any(|c| c == "admin");
                self.revogados.insert(dev_pub);
                if causado_por_admin && eh_admin {
                    self.admins_revogados_por_admin.insert(dev_pub);
                }
                revogados_cascata.push(dev_pub);
            } else if let Some(pais) = self.endossantes.get(&dev_pub) {
                // Se o `delegado_por` original foi revogado mas há outro endossante vivo,
                // atualiza o metadado informativo `delegado_por` para um endossante vivo.
                if let Some(vivo) = pais.iter().find(|p| alcancaveis.contains(*p)) {
                    let precisa_trocar = reg
                        .delegado_por
                        .as_deref()
                        .and_then(parse_hex_chave)
                        .is_none_or(|orig| !alcancaveis.contains(&orig));
                    if precisa_trocar {
                        reg.delegado_por = Some(hex_chave(vivo));
                    }
                }
            }
        }

        revogados_cascata
    }
}

/// Resultado da mescla entre duas cadeias de log de dispositivos (local e remota).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultadoMescla {
    /// Cadeias compatíveis (uma é prefixo da outra, ou uma contém `ArbitrarRaiz` resolvendo o fork).
    Convergiu {
        eventos: Vec<EventoLogDispositivos>,
        estado: EstadoConfianca,
    },
    /// Divergência exclusivamente causada por `Rotacionar` de escopos estritamente disjuntos
    /// (ex.: criação concorrente de bancadas `bancada:<uuid_A>` vs `bancada:<uuid_B>`).
    ///
    /// Desempate 100% simétrico para ambos os nós concordarem em `cadeia_vencedora`:
    /// se o ramo local perdeu, `eventos_reaplicar_locais` contém os eventos locais que devem ser
    /// reassinados no topo de `cadeia_vencedora`; se o ramo remoto perdeu, `eventos_reaplicar_locais`
    /// vem vazio e o nó remoto fará o rebase ao receber `cadeia_vencedora`.
    RebaseDisjunto {
        cadeia_vencedora: Vec<EventoLogDispositivos>,
        eventos_reaplicar_locais: Vec<EventoLogDispositivos>,
    },
    /// Fork incompatível / revogação mútua detectada: dispositivos conflitantes suspensos
    /// automaticamente até arbitragem assinada pela `raiz_pub` (`ArbitrarRaiz`).
    Conflito {
        ponto_divergencia_seq: i64,
        estado_suspenso: EstadoConfianca,
        dispositivos_suspensos: BTreeSet<[u8; 32]>,
        revogacao_mutua: bool,
        motivo: String,
    },
}

/// Verifica hash `BLAKE3` e assinatura `Ed25519` estrita de um evento individual.
pub fn verificar_evento_assinatura(evento: &EventoLogDispositivos) -> ResRede<()> {
    let esperado = evento.calcular_hash();
    if evento.hash != esperado {
        return Err(ErroRede::AssinaturaInvalida(format!(
            "hash BLAKE3 divergente no evento seq={}",
            evento.seq
        )));
    }
    let sig_bytes: [u8; 64] = evento.assinatura.as_slice().try_into().map_err(|_| {
        ErroRede::AssinaturaInvalida(format!(
            "assinatura Ed25519 com tamanho inválido ({} bytes) no evento seq={}",
            evento.assinatura.len(),
            evento.seq
        ))
    })?;
    let vk = VerifyingKey::from_bytes(&evento.ator_pub).map_err(|e| {
        ErroRede::AssinaturaInvalida(format!(
            "chave pública Ed25519 inválida no evento seq={}: {e}",
            evento.seq
        ))
    })?;
    let sig = Signature::from_bytes(&sig_bytes);
    vk.verify_strict(&evento.hash, &sig).map_err(|e| {
        ErroRede::AssinaturaInvalida(format!(
            "assinatura Ed25519 inválida no evento seq={}: {e}",
            evento.seq
        ))
    })?;
    Ok(())
}

const CAPACIDADE_CACHE_ESTADO_CONFIANCA: usize = 128;

struct CacheEstadoConfianca {
    entradas: HashMap<[u8; 32], EstadoConfianca>,
    ordem: VecDeque<[u8; 32]>,
}

fn cache_estado_confianca() -> &'static Mutex<CacheEstadoConfianca> {
    static CACHE: OnceLock<Mutex<CacheEstadoConfianca>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(CacheEstadoConfianca {
            entradas: HashMap::new(),
            ordem: VecDeque::new(),
        })
    })
}

fn chave_cache_reconstruir_estado(
    raiz_pub: &[u8; 32],
    eventos: &[EventoLogDispositivos],
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"atelier-log-estado-cache-v1\0");
    hasher.update(raiz_pub);
    hasher.update(&(eventos.len() as u64).to_be_bytes());
    for ev in eventos {
        hasher.update(&ev.seq.to_be_bytes());
        hasher.update(&ev.hash_anterior);
        hasher.update(&ev.hash);
        let tipo = ev.tipo.as_str().as_bytes();
        hasher.update(&(tipo.len() as u32).to_be_bytes());
        hasher.update(tipo);
        hasher.update(&ev.ator_pub);
        match &ev.alvo_pub {
            Some(pub_alvo) => {
                hasher.update(&[1]);
                hasher.update(pub_alvo);
            }
            None => {
                hasher.update(&[0]);
            }
        }
        let payload = ev.payload_json.as_bytes();
        hasher.update(&(payload.len() as u64).to_be_bytes());
        hasher.update(payload);
        hasher.update(&(ev.assinatura.len() as u32).to_be_bytes());
        hasher.update(&ev.assinatura);
        let criado = ev.criado_em.as_bytes();
        hasher.update(&(criado.len() as u32).to_be_bytes());
        hasher.update(criado);
    }
    *hasher.finalize().as_bytes()
}

/// Reconstrói e valida deterministicamente o `EstadoConfianca` a partir de uma sequência
/// completa de eventos encadeados (`seq = 1..N`).
///
/// Usa cache criptográfico em RAM indexado por BLAKE3 sobre `raiz_pub` e todos os campos
/// (incluindo assinaturas Ed25519) de cada evento; somente cadeias 100% válidas entram no
/// cache, evitando re-verificar assinaturas idênticas repetidamente em caminhos quentes.
pub fn reconstruir_estado(
    raiz_pub: &[u8; 32],
    eventos: &[EventoLogDispositivos],
) -> ResRede<EstadoConfianca> {
    if eventos.is_empty() {
        return Ok(EstadoConfianca::vazio(*raiz_pub));
    }

    let chave = chave_cache_reconstruir_estado(raiz_pub, eventos);
    {
        let cache = cache_estado_confianca()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.entradas.get(&chave) {
            return Ok(hit.clone());
        }
    }

    let estado = reconstruir_estado_sem_cache(raiz_pub, eventos)?;

    {
        let mut cache = cache_estado_confianca()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !cache.entradas.contains_key(&chave) {
            if cache.ordem.len() >= CAPACIDADE_CACHE_ESTADO_CONFIANCA
                && let Some(antiga) = cache.ordem.pop_front()
            {
                cache.entradas.remove(&antiga);
            }
            cache.ordem.push_back(chave);
            cache.entradas.insert(chave, estado.clone());
        }
    }

    Ok(estado)
}

fn reconstruir_estado_sem_cache(
    raiz_pub: &[u8; 32],
    eventos: &[EventoLogDispositivos],
) -> ResRede<EstadoConfianca> {
    let mut estado = EstadoConfianca::vazio(*raiz_pub);

    for (idx, evento) in eventos.iter().enumerate() {
        let idx_i64 = i64::try_from(idx).map_err(|_| {
            ErroRede::FormatoInvalido("estouro de índice ao reconstruir log de dispositivos".into())
        })?;
        let seq_esperado = idx_i64.checked_add(1).ok_or_else(|| {
            ErroRede::FormatoInvalido("estouro de seq ao reconstruir log de dispositivos".into())
        })?;
        if evento.seq != seq_esperado {
            return Err(ErroRede::ConflitoLog(format!(
                "sequência descontínua no log: esperado seq={seq_esperado}, recebido seq={}",
                evento.seq
            )));
        }

        let hash_ant_esperado = if seq_esperado == 1 {
            [0u8; 32]
        } else {
            estado.cabeca_log.hash
        };
        if evento.hash_anterior != hash_ant_esperado {
            return Err(ErroRede::ConflitoLog(format!(
                "hash_anterior inválido no evento seq={seq_esperado}"
            )));
        }

        verificar_evento_assinatura(evento)?;

        // Regra de gênese: seq = 1 é sempre assinado pela raiz delegando o 1º `par` `admin`.
        if seq_esperado == 1 {
            if evento.ator_pub != *raiz_pub {
                return Err(ErroRede::NaoAutorizado(
                    "evento inicial (seq=1) deve ser assinado pela chave raiz Ed25519".into(),
                ));
            }
            if evento.tipo != TipoEventoLog::Delegar {
                return Err(ErroRede::Invalido(
                    "evento inicial (seq=1) deve ser do tipo Delegar".into(),
                ));
            }
        }

        aplicar_evento(&mut estado, evento, seq_esperado == 1)?;

        estado.cabeca_log = CabecaLog {
            seq: evento.seq,
            hash: evento.hash,
        };
        estado.historico_hashes.insert(evento.seq, evento.hash);
    }

    Ok(estado)
}

fn aplicar_evento(
    estado: &mut EstadoConfianca,
    evento: &EventoLogDispositivos,
    eh_genese: bool,
) -> ResRede<()> {
    let eh_raiz = evento.ator_pub == estado.raiz_pub;

    if !eh_raiz
        && estado
            .dispositivos
            .get(&evento.ator_pub)
            .is_some_and(|r| r.status == EstadoDispositivo::Suspenso)
    {
        return Err(ErroRede::ConflitoLog(format!(
            "autor suspenso por conflito/fork no log não pode produzir eventos (seq={}); exige ArbitrarRaiz",
            evento.seq
        )));
    }

    match evento.tipo {
        TipoEventoLog::Delegar => {
            if !eh_raiz && !estado.eh_admin_ativo(&evento.ator_pub) {
                return Err(ErroRede::NaoAutorizado(format!(
                    "somente a raiz ou um par admin ativo pode emitir Delegar (seq={})",
                    evento.seq
                )));
            }
            let alvo_pub = evento.alvo_pub.ok_or_else(|| {
                ErroRede::FormatoInvalido(format!(
                    "evento Delegar seq={} sem alvo_pub",
                    evento.seq
                ))
            })?;
            if alvo_pub == estado.raiz_pub {
                return Err(ErroRede::Invalido(
                    "alvo_pub de Delegar não pode ser igual à raiz_pub".into(),
                ));
            }
            let payload: PayloadDelegar =
                serde_json::from_str(&evento.payload_json).map_err(|e| {
                    ErroRede::FormatoInvalido(format!(
                        "payload Delegar inválido no seq={}: {e}",
                        evento.seq
                    ))
                })?;

            // Regra dura v0.5.0: Worker Remoto (#134) é gancho reservado (sempre desligado).
            if payload.aceita_worker || payload.max_slots > 0 {
                return Err(ErroRede::NaoAutorizado(format!(
                    "worker remoto (aceita_worker/max_slots) é proibido na v0.5.0 (seq={})",
                    evento.seq
                )));
            }

            // Regra dura: librarian e companion NUNCA podem ter capacidade `admin`.
            let tem_admin = payload.capacidades.iter().any(|c| c == "admin");
            if tem_admin && !payload.papel.pode_ser_admin() {
                return Err(ErroRede::NaoAutorizado(format!(
                    "papel '{}' não pode receber capacidade 'admin' (seq={})",
                    payload.papel.as_str(),
                    evento.seq
                )));
            }
            if eh_genese && (payload.papel != PapelDispositivo::Par || !tem_admin) {
                return Err(ErroRede::Invalido(
                    "evento inicial (seq=1) deve delegar o primeiro par com capacidade 'admin'"
                        .into(),
                ));
            }

            if estado.revogados.contains(&alvo_pub) {
                return Err(ErroRede::DispositivoRevogado(format!(
                    "não é permitido re-delegar chave revogada (seq={})",
                    evento.seq
                )));
            }

            if let Some(existente) = estado.dispositivos.get_mut(&alvo_pub) {
                match existente.status {
                    EstadoDispositivo::Ativo => {
                        if !eh_raiz {
                            // Reendosso por admin (não-raiz) NUNCA pode alterar papel, capacidades,
                            // x25519_pub, aceita_worker ou max_slots — apenas acrescenta endossante.
                            let caps_atuais: BTreeSet<&str> =
                                existente.capacidades.iter().map(String::as_str).collect();
                            let caps_novas: BTreeSet<&str> =
                                payload.capacidades.iter().map(String::as_str).collect();
                            if payload.papel != existente.papel
                                || caps_novas != caps_atuais
                                || payload.x25519_pub != existente.x25519_pub
                                || payload.aceita_worker != existente.aceita_worker
                                || payload.max_slots != existente.max_slots
                            {
                                return Err(ErroRede::NaoAutorizado(format!(
                                    "reendosso por admin não-raiz não pode alterar papel, capacidades, x25519_pub ou worker de dispositivo ativo (seq={})",
                                    evento.seq
                                )));
                            }
                            if !payload.nome.is_empty() {
                                existente.nome = payload.nome;
                            }
                            if !payload.os.is_empty() {
                                existente.os = payload.os;
                            }
                            existente.agentes_disponiveis = payload.agentes_disponiveis;
                        } else {
                            existente.nome = payload.nome;
                            existente.papel = payload.papel;
                            existente.capacidades = payload.capacidades;
                            existente.x25519_pub = payload.x25519_pub;
                            existente.os = payload.os;
                            existente.agentes_disponiveis = payload.agentes_disponiveis;
                            existente.aceita_worker = payload.aceita_worker;
                            existente.max_slots = payload.max_slots;
                            existente.estado_worker = payload.estado_worker;
                        }
                        estado
                            .endossantes
                            .entry(alvo_pub)
                            .or_default()
                            .insert(evento.ator_pub);
                    }
                    EstadoDispositivo::Revogado => {
                        return Err(ErroRede::DispositivoRevogado(format!(
                            "dispositivo revogado não pode ser reendossado (seq={})",
                            evento.seq
                        )));
                    }
                    EstadoDispositivo::Aposentado => {
                        return Err(ErroRede::NaoAutorizado(format!(
                            "dispositivo aposentado não pode ser reativado (seq={})",
                            evento.seq
                        )));
                    }
                    EstadoDispositivo::Suspenso => {
                        return Err(ErroRede::ConflitoLog(format!(
                            "dispositivo suspenso exige ArbitrarRaiz (seq={})",
                            evento.seq
                        )));
                    }
                }
            } else {
                let reg = RegistroDispositivo {
                    device_id: payload.device_id,
                    device_pub: alvo_pub,
                    x25519_pub: payload.x25519_pub,
                    nome: payload.nome,
                    papel: payload.papel,
                    capacidades: payload.capacidades,
                    status: EstadoDispositivo::Ativo,
                    delegado_por: Some(hex_chave(&evento.ator_pub)),
                    enderecos: Vec::new(),
                    visto_em: None,
                    os: payload.os,
                    agentes_disponiveis: payload.agentes_disponiveis,
                    aceita_worker: payload.aceita_worker,
                    max_slots: payload.max_slots,
                    estado_worker: payload.estado_worker,
                    revogado_em: None,
                };
                estado.dispositivos.insert(alvo_pub, reg);
                estado
                    .endossantes
                    .entry(alvo_pub)
                    .or_default()
                    .insert(evento.ator_pub);
            }

            aplicar_versoes_e_envelopes(
                estado,
                &payload.chaves_versao,
                &payload.envelopes_hashes,
                &[],
                false,
                eh_genese,
                evento.seq,
            )?;

            let v_rede_delegar = estado.chave_versao_vigente.get("rede").copied().unwrap_or(1);
            estado
                .piso_k_rede_dispositivo
                .entry(alvo_pub)
                .and_modify(|v| *v = (*v).max(v_rede_delegar))
                .or_insert(v_rede_delegar);
        }

        TipoEventoLog::Aposentar => {
            if eh_raiz {
                return Err(ErroRede::NaoAutorizado(
                    "aposentadoria voluntária deve ser assinada pelo próprio dispositivo, não pela raiz"
                        .into(),
                ));
            }
            if let Some(alvo) = evento.alvo_pub
                && alvo != evento.ator_pub
            {
                return Err(ErroRede::NaoAutorizado(format!(
                    "Aposentar voluntário só pode ser assinado pelo próprio dispositivo (seq={})",
                    evento.seq
                )));
            }
            // Valida formato JSON do payload mesmo quando vazio `{}`.
            let payload: PayloadAposentar =
                serde_json::from_str(&evento.payload_json).map_err(|e| {
                    ErroRede::FormatoInvalido(format!(
                        "payload Aposentar inválido no seq={}: {e}",
                        evento.seq
                    ))
                })?;

            let reg = estado
                .dispositivos
                .get_mut(&evento.ator_pub)
                .ok_or_else(|| {
                    ErroRede::NaoAutorizado(format!(
                        "dispositivo desconhecido em Aposentar (seq={})",
                        evento.seq
                    ))
                })?;
            if reg.status != EstadoDispositivo::Ativo {
                return Err(ErroRede::NaoAutorizado(format!(
                    "somente dispositivo ativo pode se aposentar voluntariamente (seq={})",
                    evento.seq
                )));
            }
            reg.status = EstadoDispositivo::Aposentado;
            estado
                .chave_versao_corte
                .entry(evento.ator_pub)
                .or_insert_with(|| estado.chave_versao_vigente.clone());
            if !payload.ultimo_seq_por_escopo.is_empty() {
                estado
                    .ultimo_seq_aposentado
                    .insert(evento.ator_pub, payload.ultimo_seq_por_escopo);
            }
        }

        TipoEventoLog::Revogar => {
            if !eh_raiz && !estado.eh_admin_ativo(&evento.ator_pub) {
                return Err(ErroRede::NaoAutorizado(format!(
                    "somente a raiz ou um par admin ativo pode emitir Revogar (seq={})",
                    evento.seq
                )));
            }
            let alvo_pub = evento.alvo_pub.ok_or_else(|| {
                ErroRede::FormatoInvalido(format!(
                    "evento Revogar seq={} sem alvo_pub",
                    evento.seq
                ))
            })?;
            if alvo_pub == estado.raiz_pub {
                return Err(ErroRede::NaoAutorizado(
                    "não é possível revogar a chave raiz".into(),
                ));
            }
            let payload: PayloadRevogar =
                serde_json::from_str(&evento.payload_json).map_err(|e| {
                    ErroRede::FormatoInvalido(format!(
                        "payload Revogar inválido no seq={}: {e}",
                        evento.seq
                    ))
                })?;

            let (eh_alvo_admin, eh_alvo_par) = {
                let reg = estado.dispositivos.get(&alvo_pub).ok_or_else(|| {
                    ErroRede::Invalido(format!(
                        "alvo desconhecido em Revogar (seq={})",
                        evento.seq
                    ))
                })?;
                (
                    reg.papel == PapelDispositivo::Par
                        && reg.capacidades.iter().any(|c| c == "admin"),
                    reg.papel == PapelDispositivo::Par,
                )
            };

            // Revogar um `par` exige rotação registrada (envelopes ou avanço de versão de chave).
            if eh_alvo_par
                && payload.envelopes_hashes.is_empty()
                && payload.nova_chave_versao.is_empty()
            {
                return Err(ErroRede::Invalido(format!(
                    "revogação de dispositivo 'par' exige rotação obrigatória de chaves (seq={})",
                    evento.seq
                )));
            }

            // CRÍTICO 6: autor ciente de canais (o payload rotaciona ao menos um `canal:*`) que
            // revoga um `Par` precisa rotacionar TODOS os canais vigentes. Autores v0.5.3 (que não
            // conhecem canais) são aceitos por retrocompatibilidade; a lacuna é reparada depois
            // pelo admin líder via `Rotacionar` (ver `canais_sem_envelope_vigente`).
            if eh_alvo_par
                && payload
                    .nova_chave_versao
                    .keys()
                    .any(|e| e.starts_with(PREFIXO_ESCOPO_CANAL))
            {
                let pendentes =
                    escopos_canal_sem_rotacao(&estado.chave_versao_vigente, &payload.nova_chave_versao);
                if !pendentes.is_empty() {
                    return Err(ErroRede::Invalido(format!(
                        "revogação de 'par' sem rotação de todos os canais vigentes (seq={}): {}",
                        evento.seq,
                        pendentes.join(", ")
                    )));
                }
            }

            // Snapshot das versões vigentes ANTES da rotação do evento `Revogar`.
            let corte_versoes = estado.chave_versao_vigente.clone();

            let ts_rev = parsear_criado_em_unix(&evento.criado_em);
            if let Some(reg) = estado.dispositivos.get_mut(&alvo_pub) {
                reg.status = EstadoDispositivo::Revogado;
                if reg.revogado_em.is_none() {
                    reg.revogado_em = ts_rev;
                }
            }
            estado.revogados.insert(alvo_pub);
            estado
                .chave_versao_corte
                .entry(alvo_pub)
                .or_insert_with(|| corte_versoes.clone());

            if eh_raiz {
                // Revogação assinada pela raiz habilita modo solo (se restar apenas 1 admin).
                estado.admins_revogados_por_admin.remove(&alvo_pub);
            } else if eh_alvo_admin {
                // Revogação de um admin por outro admin NUNCA habilita modo solo.
                estado.admins_revogados_por_admin.insert(alvo_pub);
            }

            // Invalidação em cascata de todas as delegações assinadas pelo alvo sem reendosso vivo.
            let revogados_cascata = estado.aplicar_cascata_revogacao(!eh_raiz, ts_rev);
            for dev_cascata in revogados_cascata {
                estado
                    .chave_versao_corte
                    .entry(dev_cascata)
                    .or_insert_with(|| corte_versoes.clone());
            }

            aplicar_versoes_e_envelopes(
                estado,
                &payload.nova_chave_versao,
                &payload.envelopes_hashes,
                &payload.envelopes_removidos,
                payload.substituir_envelopes,
                true,
                evento.seq,
            )?;
        }

        TipoEventoLog::Rotacionar => {
            if !eh_raiz && !estado.eh_admin_ativo(&evento.ator_pub) {
                return Err(ErroRede::NaoAutorizado(format!(
                    "somente a raiz ou um par admin ativo pode emitir Rotacionar (seq={})",
                    evento.seq
                )));
            }
            let payload: PayloadRotacionar =
                serde_json::from_str(&evento.payload_json).map_err(|e| {
                    ErroRede::FormatoInvalido(format!(
                        "payload Rotacionar inválido no seq={}: {e}",
                        evento.seq
                    ))
                })?;
            aplicar_versoes_e_envelopes(
                estado,
                &payload.nova_chave_versao,
                &payload.envelopes_hashes,
                &payload.envelopes_removidos,
                payload.substituir_envelopes,
                true,
                evento.seq,
            )?;
        }

        TipoEventoLog::ArbitrarRaiz => {
            if !eh_raiz {
                return Err(ErroRede::NaoAutorizado(format!(
                    "somente a chave raiz Ed25519 pode emitir ArbitrarRaiz (seq={})",
                    evento.seq
                )));
            }
            let payload: PayloadArbitrarRaiz =
                serde_json::from_str(&evento.payload_json).map_err(|e| {
                    ErroRede::FormatoInvalido(format!(
                        "payload ArbitrarRaiz inválido no seq={}: {e}",
                        evento.seq
                    ))
                })?;

            // Snapshot das versões vigentes ANTES da rotação do evento `ArbitrarRaiz`.
            let corte_versoes = estado.chave_versao_vigente.clone();

            let ts_rev = parsear_criado_em_unix(&evento.criado_em);
            for alvo_pub in &payload.revogar_dispositivos {
                if *alvo_pub == estado.raiz_pub {
                    return Err(ErroRede::NaoAutorizado(
                        "ArbitrarRaiz não pode revogar a chave raiz".into(),
                    ));
                }
                if let Some(reg) = estado.dispositivos.get_mut(alvo_pub) {
                    reg.status = EstadoDispositivo::Revogado;
                    if reg.revogado_em.is_none() {
                        reg.revogado_em = ts_rev;
                    }
                }
                estado.revogados.insert(*alvo_pub);
                estado
                    .chave_versao_corte
                    .entry(*alvo_pub)
                    .or_insert_with(|| corte_versoes.clone());
                estado.admins_revogados_por_admin.remove(alvo_pub);
            }

            // A arbitragem pela raiz referenda a composição da rede e limpa bloqueios de modo solo
            // originados por revogações admin→admin anteriores.
            estado.admins_revogados_por_admin.clear();

            for lib_pub in &payload.liberar_dispositivos {
                if !estado.revogados.contains(lib_pub)
                    && let Some(reg) = estado.dispositivos.get_mut(lib_pub)
                    && reg.status == EstadoDispositivo::Suspenso
                {
                    reg.status = EstadoDispositivo::Ativo;
                }
            }

            let revogados_cascata = estado.aplicar_cascata_revogacao(false, ts_rev);
            for dev_cascata in revogados_cascata {
                estado
                    .chave_versao_corte
                    .entry(dev_cascata)
                    .or_insert_with(|| corte_versoes.clone());
            }

            estado.ultimo_arbitrar_seq = Some(evento.seq);
            estado.sinal_atencao = false;
            estado.motivo_atencao = None;

            aplicar_versoes_e_envelopes(
                estado,
                &payload.nova_chave_versao,
                &payload.envelopes_hashes,
                &payload.envelopes_removidos,
                payload.substituir_envelopes,
                true,
                evento.seq,
            )?;
        }
    }

    if !eh_raiz {
        let v_rede_apos_evento = estado.chave_versao_vigente.get("rede").copied().unwrap_or(1);
        estado
            .piso_k_rede_dispositivo
            .entry(evento.ator_pub)
            .and_modify(|v| *v = (*v).max(v_rede_apos_evento))
            .or_insert(v_rede_apos_evento);
    }

    Ok(())
}

fn aplicar_versoes_e_envelopes(
    estado: &mut EstadoConfianca,
    novas_versoes: &BTreeMap<String, u32>,
    novos_envelopes: &[[u8; 32]],
    envelopes_removidos: &[[u8; 32]],
    substituir_envelopes: bool,
    permitir_avanco_versao: bool,
    seq: i64,
) -> ResRede<()> {
    for (escopo, &nova_versao) in novas_versoes {
        if nova_versao == 0 {
            return Err(ErroRede::FormatoInvalido(format!(
                "chave_versao inválida (0) para escopo '{escopo}' (seq={seq})"
            )));
        }
        // Impede saltar até u32::MAX (o que travaria qualquer rotação futura via checked_add(1)).
        if nova_versao.checked_add(1).is_none() {
            return Err(ErroRede::FormatoInvalido(format!(
                "chave_versao em limite máximo (u32::MAX) para escopo '{escopo}' (seq={seq})"
            )));
        }
        if let Some(&atual) = estado.chave_versao_vigente.get(escopo) {
            if nova_versao < atual {
                return Err(ErroRede::ConflitoLog(format!(
                    "rollback de chave_versao para escopo '{escopo}': atual={atual}, recebido={nova_versao} (seq={seq})"
                )));
            }
            if !permitir_avanco_versao && nova_versao > atual {
                return Err(ErroRede::NaoAutorizado(format!(
                    "Delegar de não-gênese não pode avançar chave_versao de '{escopo}' ({atual} -> {nova_versao}, seq={seq})"
                )));
            }
        } else if !permitir_avanco_versao && nova_versao > 1 {
            return Err(ErroRede::NaoAutorizado(format!(
                "Delegar de não-gênese não pode avançar chave_versao de novo escopo '{escopo}' para {nova_versao} (seq={seq})"
            )));
        }
        estado
            .chave_versao_vigente
            .insert(escopo.clone(), nova_versao);
    }

    if substituir_envelopes {
        estado.hashes_envelopes_vigentes.clear();
    } else {
        for h in envelopes_removidos {
            estado.hashes_envelopes_vigentes.remove(h);
        }
    }
    for h in novos_envelopes {
        estado.hashes_envelopes_vigentes.insert(*h);
    }

    Ok(())
}

/// Aplica sobre um [`EstadoConfianca`] reconstruído do log a lista de suspensões por fork
/// persistidas no banco local, mantendo dispositivos suspensos como `EstadoDispositivo::Suspenso`
/// entre reinícios até que um `ArbitrarRaiz` limpe `suspensoes_dispositivos` no catálogo (B2).
pub fn aplicar_suspensoes_persistidas(estado: &mut EstadoConfianca, suspensos: &[[u8; 32]]) {
    if suspensos.is_empty() {
        return;
    }
    let mut marcou = false;
    for dev_pub in suspensos {
        if let Some(reg) = estado.dispositivos.get_mut(dev_pub)
            && reg.status == EstadoDispositivo::Ativo
        {
            reg.status = EstadoDispositivo::Suspenso;
            marcou = true;
        }
    }
    if marcou {
        estado.sinal_atencao = true;
        if estado.motivo_atencao.is_none() {
            estado.motivo_atencao = Some(
                "dispositivos suspensos por fork anterior no log; exige ArbitrarRaiz".into(),
            );
        }
    }
}

/// Rejeita qualquer evento subsequente assinado por um dispositivo presente na lista de suspensos
/// persistidos, exceto `ArbitrarRaiz` assinado pela `raiz_pub` (B2).
pub fn validar_autor_nao_suspenso(
    evento: &EventoLogDispositivos,
    raiz_pub: &[u8; 32],
    suspensos: &BTreeSet<[u8; 32]>,
) -> ResRede<()> {
    if evento.tipo == TipoEventoLog::ArbitrarRaiz && evento.ator_pub == *raiz_pub {
        return Ok(());
    }
    if suspensos.contains(&evento.ator_pub) {
        return Err(ErroRede::ConflitoLog(format!(
            "autor suspenso por conflito/fork no log não pode produzir eventos (seq={}); exige ArbitrarRaiz",
            evento.seq
        )));
    }
    Ok(())
}

/// Exige que o autor de um evento `Delegar` (quando não é a `raiz_pub`) não esteja suspenso
/// e possua um [`AtestadoVigencia`] válido e não expirado em `agora_unix` (§3.2 / A6 / B2).
///
/// Evita que um `admin` roubado e offline há mais de 180 dias ou suspenso por fork delegue um
/// dispositivo "fantoche".
pub fn validar_vigencia_autor_evento(
    evento: &EventoLogDispositivos,
    estado: &EstadoConfianca,
    atestados_ativos: &HashMap<[u8; 32], AtestadoVigencia>,
    agora_unix: i64,
) -> ResRede<()> {
    if evento.ator_pub == estado.raiz_pub {
        return Ok(());
    }
    if estado
        .dispositivos
        .get(&evento.ator_pub)
        .is_some_and(|r| r.status == EstadoDispositivo::Suspenso)
    {
        return Err(ErroRede::ConflitoLog(format!(
            "autor do evento (seq={}) está suspenso por fork no log; exige ArbitrarRaiz",
            evento.seq
        )));
    }
    if evento.tipo != TipoEventoLog::Delegar {
        return Ok(());
    }
    if !estado.eh_admin_ativo(&evento.ator_pub) {
        return Err(ErroRede::NaoAutorizado(format!(
            "autor de Delegar não é admin ativo no log (seq={})",
            evento.seq
        )));
    }
    let atestado_autor = atestados_ativos.get(&evento.ator_pub).ok_or_else(|| {
        ErroRede::VigenciaInvalida(format!(
            "autor de Delegar (seq={}) não possui atestado de vigência ativo",
            evento.seq
        ))
    })?;
    if atestado_autor.device_pub != evento.ator_pub {
        return Err(ErroRede::VigenciaInvalida(format!(
            "atestado fornecido não corresponde ao autor de Delegar (seq={})",
            evento.seq
        )));
    }
    if atestado_autor.dono_id.trim().is_empty() {
        return Err(ErroRede::VigenciaInvalida(
            "atestado do autor de Delegar sem dono_id".into(),
        ));
    }
    super::vigencia::verificar_atestado(
        atestado_autor,
        estado,
        &atestado_autor.dono_id,
        &estado.raiz_pub,
        agora_unix,
    )
}

/// Mescla duas cadeias de log (`local` e `remota`), detectando forks incompatíveis e revogações
/// mútuas em partição (§3.2).
///
/// - Se uma cadeia for prefixo válido da outra, converge para a mais longa.
/// - Se houver bifurcação mas exatamente um dos ramos contiver `ArbitrarRaiz` assinado pela
///   `raiz_pub` no ponto de divergência ou após ele, converge para o ramo arbitrado pela raiz.
/// - Em qualquer outro fork (incluindo dois `admin`s se revogando mutuamente em ramos paralelos),
///   suspende automaticamente todos os dispositivos envolvidos (`EstadoDispositivo::Suspenso`) e
///   exige `ArbitrarRaiz` assinado pela `raiz_pub`.
pub fn mesclar_cadeias(
    raiz_pub: &[u8; 32],
    local: &[EventoLogDispositivos],
    remota: &[EventoLogDispositivos],
) -> ResRede<ResultadoMescla> {
    let estado_local = reconstruir_estado(raiz_pub, local)?;
    let estado_remoto = reconstruir_estado(raiz_pub, remota)?;

    let prefixo_comum = local
        .iter()
        .zip(remota.iter())
        .take_while(|(a, b)| a.seq == b.seq && a.hash == b.hash)
        .count();

    if prefixo_comum == local.len() {
        return Ok(ResultadoMescla::Convergiu {
            eventos: remota.to_vec(),
            estado: estado_remoto,
        });
    }
    if prefixo_comum == remota.len() {
        return Ok(ResultadoMescla::Convergiu {
            eventos: local.to_vec(),
            estado: estado_local,
        });
    }

    // Divergência em `seq = prefixo_comum + 1`.
    let ramo_local = &local[prefixo_comum..];
    let ramo_remoto = &remota[prefixo_comum..];

    let local_arbitrado = ramo_local
        .iter()
        .any(|e| e.tipo == TipoEventoLog::ArbitrarRaiz && e.ator_pub == *raiz_pub);
    let remoto_arbitrado = ramo_remoto
        .iter()
        .any(|e| e.tipo == TipoEventoLog::ArbitrarRaiz && e.ator_pub == *raiz_pub);

    if local_arbitrado && !remoto_arbitrado {
        return Ok(ResultadoMescla::Convergiu {
            eventos: local.to_vec(),
            estado: estado_local,
        });
    }
    if remoto_arbitrado && !local_arbitrado {
        return Ok(ResultadoMescla::Convergiu {
            eventos: remota.to_vec(),
            estado: estado_remoto,
        });
    }

    let atores_local: BTreeSet<[u8; 32]> = ramo_local
        .iter()
        .map(|e| e.ator_pub)
        .filter(|p| p != raiz_pub)
        .collect();
    let atores_remoto: BTreeSet<[u8; 32]> = ramo_remoto
        .iter()
        .map(|e| e.ator_pub)
        .filter(|p| p != raiz_pub)
        .collect();

    // A1: Rebase automático de `Rotacionar` com escopos estritamente disjuntos (ex.: criação
    // concorrente de bancadas `nova_bancada:*` offline por dois admins). Jamais rebasa em caso
    // de equivocação do mesmo autor, conflito de escopo ou revogação do autor no outro ramo.
    // CRÍTICO 1.1: versões vigentes no ponto de divergência, para reconhecer a criação inicial
    // concorrente (`v = 1`) do mesmo `canal:*` nos dois ramos (ex.: upgrade v0.5.3 → v0.5.4).
    let versoes_prefixo = reconstruir_estado(raiz_pub, &local[..prefixo_comum])?.chave_versao_vigente;
    let local_pode_rebase = pode_rebasear_ramo(
        ramo_local,
        ramo_remoto,
        &estado_remoto,
        raiz_pub,
        &atores_remoto,
        &versoes_prefixo,
    );
    let remoto_pode_rebase = pode_rebasear_ramo(
        ramo_remoto,
        ramo_local,
        &estado_local,
        raiz_pub,
        &atores_local,
        &versoes_prefixo,
    );

    if local_pode_rebase || remoto_pode_rebase {
        let local_vence = if local_pode_rebase && !remoto_pode_rebase {
            false
        } else if remoto_pode_rebase && !local_pode_rebase {
            true
        } else {
            // Ambos os ramos são `Rotacionar` disjuntos: desempate 100% simétrico
            // (cadeia mais longa vence; empate pelo menor hash do primeiro evento divergente).
            match local.len().cmp(&remota.len()) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => ramo_local[0].hash < ramo_remoto[0].hash,
            }
        };

        return if local_vence {
            Ok(ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora: local.to_vec(),
                eventos_reaplicar_locais: Vec::new(),
            })
        } else {
            Ok(ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora: remota.to_vec(),
                eventos_reaplicar_locais: ramo_local.to_vec(),
            })
        };
    }

    let mut estado_suspenso = reconstruir_estado(raiz_pub, &local[..prefixo_comum])?;

    let local_revogou_remoto = ramo_local.iter().any(|e| {
        e.tipo == TipoEventoLog::Revogar
            && e.alvo_pub.is_some_and(|alvo| atores_remoto.contains(&alvo))
    });
    let remoto_revogou_local = ramo_remoto.iter().any(|e| {
        e.tipo == TipoEventoLog::Revogar
            && e.alvo_pub.is_some_and(|alvo| atores_local.contains(&alvo))
    });
    let revogacao_mutua = local_revogou_remoto && remoto_revogou_local;

    let equivocantes: BTreeSet<[u8; 32]> = atores_local
        .intersection(&atores_remoto)
        .copied()
        .collect();

    let mut suspeitos: BTreeSet<[u8; 32]> = BTreeSet::new();
    if !equivocantes.is_empty() && !revogacao_mutua {
        // Um ou mais autores assinaram eventos conflitantes nos dois ramos: suspende apenas os equivocantes,
        // preservando admins honestos que apenas estenderam um dos ramos ou estavam no prefixo comum.
        suspeitos.extend(equivocantes);
    } else {
        // Divergência aberta por autores distintos no ponto de fork ou revogação mútua:
        // suspende os autores do evento de divergência e os envolvidos em revogação mútua,
        // nunca suspendendo admins honestos que só aparecem no prefixo comum.
        if let Some(ev_l) = ramo_local.first()
            && ev_l.ator_pub != *raiz_pub
        {
            suspeitos.insert(ev_l.ator_pub);
        }
        if let Some(ev_r) = ramo_remoto.first()
            && ev_r.ator_pub != *raiz_pub
        {
            suspeitos.insert(ev_r.ator_pub);
        }
        for ev in ramo_local {
            if ev.tipo == TipoEventoLog::Revogar
                && ev.ator_pub != *raiz_pub
                && ev.alvo_pub.is_some_and(|alvo| atores_remoto.contains(&alvo))
            {
                suspeitos.insert(ev.ator_pub);
            }
        }
        for ev in ramo_remoto {
            if ev.tipo == TipoEventoLog::Revogar
                && ev.ator_pub != *raiz_pub
                && ev.alvo_pub.is_some_and(|alvo| atores_local.contains(&alvo))
            {
                suspeitos.insert(ev.ator_pub);
            }
        }
        suspeitos.extend(equivocantes);
    }

    let mut dispositivos_suspensos: BTreeSet<[u8; 32]> = BTreeSet::new();
    for pub_ator in &suspeitos {
        if let Some(reg) = estado_suspenso.dispositivos.get_mut(pub_ator)
            && reg.status == EstadoDispositivo::Ativo
        {
            reg.status = EstadoDispositivo::Suspenso;
            dispositivos_suspensos.insert(*pub_ator);
        }
    }

    let prefixo_i64 = i64::try_from(prefixo_comum).map_err(|_| {
        ErroRede::FormatoInvalido("estouro de índice no ponto de divergência do log".into())
    })?;
    let ponto_divergencia_seq = prefixo_i64.checked_add(1).ok_or_else(|| {
        ErroRede::FormatoInvalido("estouro de seq no ponto de divergência do log".into())
    })?;
    let motivo = if revogacao_mutua {
        format!(
            "revogação mútua detectada no log (seq={ponto_divergencia_seq}): ambos os dispositivos foram suspensos; use a Chave de Recuperação (ArbitrarRaiz)"
        )
    } else {
        format!(
            "bifurcação incompatível no log de dispositivos (seq={ponto_divergencia_seq}): dispositivos envolvidos suspensos; exige ArbitrarRaiz"
        )
    };

    estado_suspenso.sinal_atencao = true;
    estado_suspenso.motivo_atencao = Some(motivo.clone());

    Ok(ResultadoMescla::Conflito {
        ponto_divergencia_seq,
        estado_suspenso,
        dispositivos_suspensos,
        revogacao_mutua,
        motivo,
    })
}

pub fn parsear_criado_em_unix(criado_em: &str) -> Option<i64> {
    let limpo = criado_em.trim();
    if limpo.is_empty() {
        return None;
    }
    if let Ok(n) = limpo.parse::<i64>() {
        return Some(n);
    }
    chrono::DateTime::parse_from_rfc3339(limpo)
        .ok()
        .map(|dt| dt.timestamp())
}

fn extrair_versoes_evento(ev: &EventoLogDispositivos) -> BTreeMap<String, u32> {
    match ev.tipo {
        TipoEventoLog::Rotacionar => serde_json::from_str::<PayloadRotacionar>(&ev.payload_json)
            .map(|p| p.nova_chave_versao)
            .unwrap_or_default(),
        TipoEventoLog::Revogar => serde_json::from_str::<PayloadRevogar>(&ev.payload_json)
            .map(|p| p.nova_chave_versao)
            .unwrap_or_default(),
        TipoEventoLog::Delegar => serde_json::from_str::<PayloadDelegar>(&ev.payload_json)
            .map(|p| p.chaves_versao)
            .unwrap_or_default(),
        TipoEventoLog::ArbitrarRaiz => {
            serde_json::from_str::<PayloadArbitrarRaiz>(&ev.payload_json)
                .map(|p| p.nova_chave_versao)
                .unwrap_or_default()
        }
        TipoEventoLog::Aposentar => BTreeMap::new(),
    }
}

/// Informa se `escopo` é a criação inicial (`v = 1`) de um canal ainda inexistente no ponto de
/// divergência, criada nos dois ramos (CRÍTICO 1.1): fusão segura, o ramo perdedor adota a
/// `K_canal_v1` vencedora no rebase.
fn eh_criacao_inicial_canal_concorrente(
    escopo: &str,
    versao_candidato: u32,
    versao_outro: u32,
    versoes_prefixo: &BTreeMap<String, u32>,
) -> bool {
    escopo.starts_with(PREFIXO_ESCOPO_CANAL)
        && escopo.len() > PREFIXO_ESCOPO_CANAL.len()
        && versao_candidato == 1
        && versao_outro == 1
        && !versoes_prefixo.contains_key(escopo)
}

fn pode_rebasear_ramo(
    ramo_candidato: &[EventoLogDispositivos],
    ramo_outro: &[EventoLogDispositivos],
    estado_outro: &EstadoConfianca,
    raiz_pub: &[u8; 32],
    atores_outro: &BTreeSet<[u8; 32]>,
    versoes_prefixo: &BTreeMap<String, u32>,
) -> bool {
    if ramo_candidato.is_empty() {
        return false;
    }

    let mut versoes_candidato: BTreeMap<String, u32> = BTreeMap::new();
    for ev in ramo_candidato {
        if ev.tipo != TipoEventoLog::Rotacionar {
            return false;
        }
        // Equivocação: o mesmo autor assinou nos dois ramos divergentes.
        if ev.ator_pub != *raiz_pub && atores_outro.contains(&ev.ator_pub) {
            return false;
        }
        // O autor do evento a ser rebaseado precisa continuar autorizado (admin ativo ou raiz)
        // no estado final do ramo vencedor (bloqueia rebase se foi revogado ou aposentado).
        if ev.ator_pub != *raiz_pub && !estado_outro.eh_admin_ativo(&ev.ator_pub) {
            return false;
        }
        let Ok(payload) = serde_json::from_str::<PayloadRotacionar>(&ev.payload_json) else {
            return false;
        };
        if payload.substituir_envelopes
            || !payload.envelopes_removidos.is_empty()
            || payload.nova_chave_versao.is_empty()
        {
            return false;
        }
        for (escopo, versao) in payload.nova_chave_versao {
            let v = versoes_candidato.entry(escopo).or_insert(0);
            *v = (*v).max(versao);
        }
    }

    let mut versoes_outro: BTreeMap<String, u32> = BTreeMap::new();
    for ev in ramo_outro {
        for (escopo, versao) in extrair_versoes_evento(ev) {
            let v = versoes_outro.entry(escopo).or_insert(0);
            *v = (*v).max(versao);
        }
    }

    // Escopos estritamente disjuntos, exceto a criação inicial concorrente `v = 1` do mesmo
    // `canal:*` (CRÍTICO 1.1): nesse caso o rebase é seguro em vez de suspender os dois PCs.
    versoes_candidato.iter().all(|(escopo, &v_cand)| {
        match versoes_outro.get(escopo) {
            None => true,
            Some(&v_outro) => {
                eh_criacao_inicial_canal_concorrente(escopo, v_cand, v_outro, versoes_prefixo)
            }
        }
    })
}

/// Escopos `"canal:*"` vigentes em `versoes_vigentes` que `novas_versoes` NÃO rotaciona para uma
/// versão estritamente maior (CRÍTICO 6: revogar um `Par` exige rotacionar todos os canais).
pub fn escopos_canal_sem_rotacao(
    versoes_vigentes: &BTreeMap<String, u32>,
    novas_versoes: &BTreeMap<String, u32>,
) -> Vec<String> {
    versoes_vigentes
        .iter()
        .filter(|(escopo, _)| escopo.starts_with(PREFIXO_ESCOPO_CANAL))
        .filter(|(escopo, atual)| novas_versoes.get(*escopo).is_none_or(|nova| nova <= *atual))
        .map(|(escopo, _)| escopo.clone())
        .collect()
}

/// Exige que `novas_versoes` (payload de uma revogação de `Par`) rotacione todos os canais
/// vigentes em `estado_antes` para uma versão estritamente maior (CRÍTICO 6).
pub fn validar_cobertura_rotacao_canais(
    estado_antes: &EstadoConfianca,
    novas_versoes: &BTreeMap<String, u32>,
) -> ResRede<()> {
    let pendentes = escopos_canal_sem_rotacao(&estado_antes.chave_versao_vigente, novas_versoes);
    if pendentes.is_empty() {
        Ok(())
    } else {
        Err(ErroRede::Invalido(format!(
            "revogação de 'par' sem rotação de todos os canais vigentes: {}",
            pendentes.join(", ")
        )))
    }
}

pub fn hex_chave(chave: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in chave {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn parse_hex_chave(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, chunk) in hex.as_bytes().chunks_exact(2).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        out[i] = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

fn escrever_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u32).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

#[cfg(test)]
mod testes {
    use super::*;

    fn chave(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn payload_dispositivo(
        id: &str,
        nome: &str,
        papel: PapelDispositivo,
        caps: &[&str],
    ) -> PayloadDelegar {
        PayloadDelegar {
            device_id: id.into(),
            x25519_pub: [seed_de(id); 32],
            nome: nome.into(),
            papel,
            capacidades: caps.iter().map(|s| (*s).into()).collect(),
            os: "linux".into(),
            agentes_disponiveis: vec!["claude".into()],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: BTreeMap::new(),
        }
    }

    fn seed_de(s: &str) -> u8 {
        blake3::hash(s.as_bytes()).as_bytes()[0]
    }

    fn payload_revogar_com_rotacao(tag: &str, motivo: Option<&str>) -> PayloadRevogar {
        PayloadRevogar {
            motivo: motivo.map(ToString::to_string),
            envelopes_hashes: vec![*blake3::hash(tag.as_bytes()).as_bytes()],
            ..Default::default()
        }
    }

    #[test]
    fn revogacao_em_cascata_e_reendosso() {
        let raiz = chave(1);
        let par_a = chave(2);
        let par_b = chave(3);
        let comp_c = chave(4);
        let comp_d = chave(5);

        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let c_pub = comp_c.verifying_key().to_bytes();
        let d_pub = comp_d.verifying_key().to_bytes();

        // 1. Raiz delega par A (admin)
        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("dev-a", "PC A", PapelDispositivo::Par, &["sync", "admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();

        // 2. A delega par B (admin)
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("dev-b", "Notebook B", PapelDispositivo::Par, &["sync", "admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();

        // 3. B delega companion C (sem reendosso)
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            c_pub,
            &payload_dispositivo("dev-c", "Celular C", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();

        // 4. B delega companion D
        let e4 = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            d_pub,
            &payload_dispositivo("dev-d", "Tablet D", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:03:00Z",
            &par_b,
        )
        .unwrap();

        // 5. A reendossa D antes de revogar B
        let e5 = EventoLogDispositivos::criar_delegar(
            5,
            e4.hash,
            d_pub,
            &payload_dispositivo("dev-d", "Tablet D", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:04:00Z",
            &par_a,
        )
        .unwrap();

        // 6. A revoga B e rotaciona chaves
        let mut novas_versoes = BTreeMap::new();
        novas_versoes.insert("catalogo_dono".into(), 2);
        let env_hash = *blake3::hash(b"envelope-novo-v2").as_bytes();
        let e6 = EventoLogDispositivos::criar_revogar(
            6,
            e5.hash,
            b_pub,
            &PayloadRevogar {
                motivo: Some("notebook roubado".into()),
                nova_chave_versao: novas_versoes,
                envelopes_hashes: vec![env_hash],
                ..Default::default()
            },
            "2026-12-18T10:05:00Z",
            &par_a,
        )
        .unwrap();

        let estado = reconstruir_estado(&raiz_pub, &[e1, e2, e3, e4, e5, e6]).unwrap();

        assert_eq!(estado.dispositivos[&a_pub].status, EstadoDispositivo::Ativo);
        assert_eq!(estado.dispositivos[&b_pub].status, EstadoDispositivo::Revogado);
        // C foi delegado só por B -> revogado em cascata!
        assert_eq!(estado.dispositivos[&c_pub].status, EstadoDispositivo::Revogado);
        assert!(estado.revogados.contains(&c_pub));
        // D foi reendossado por A -> permanece ativo!
        assert_eq!(estado.dispositivos[&d_pub].status, EstadoDispositivo::Ativo);
        assert!(!estado.revogados.contains(&d_pub));
        // Versão e envelope atualizados
        assert_eq!(estado.chave_versao_vigente.get("catalogo_dono"), Some(&2));
        assert!(estado.hashes_envelopes_vigentes.contains(&env_hash));
        // Sinal de atenção para B e C revogados
        assert!(estado.sinal_atencao_dispositivo(&b_pub).is_some());
        assert!(estado.sinal_atencao_dispositivo(&c_pub).is_some());
        assert!(estado.sinal_atencao_dispositivo(&a_pub).is_none());
    }

    #[test]
    fn cascata_recursiva_multi_nivel_e_anti_rollback_chave_versao() {
        let raiz = chave(100);
        let par_a = chave(101);
        let par_b = chave(102);
        let par_d = chave(103);
        let comp_e = chave(104);

        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let d_pub = par_d.verifying_key().to_bytes();
        let e_pub = comp_e.verifying_key().to_bytes();

        // Raiz -> A (admin) -> B (admin) -> D (admin) -> E (companion)
        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("a", "A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("b", "B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            d_pub,
            &payload_dispositivo("d", "D", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();
        let e4 = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            e_pub,
            &payload_dispositivo("e", "E", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:03:00Z",
            &par_d,
        )
        .unwrap();

        // Rotacionar chave para versão 3
        let mut v3 = BTreeMap::new();
        v3.insert("bancada:1".into(), 3);
        let h_env = *blake3::hash(b"env-v3").as_bytes();
        let e5 = EventoLogDispositivos::criar_rotacionar(
            5,
            e4.hash,
            &PayloadRotacionar {
                motivo: Some("rotação periódica".into()),
                nova_chave_versao: v3,
                envelopes_hashes: vec![h_env],
                ..Default::default()
            },
            "2026-12-18T10:04:00Z",
            &par_a,
        )
        .unwrap();

        // Tentativa de rollback para versão 2 -> rejeitada!
        let mut v2 = BTreeMap::new();
        v2.insert("bancada:1".into(), 2);
        let e6_rollback = EventoLogDispositivos::criar_rotacionar(
            6,
            e5.hash,
            &PayloadRotacionar {
                nova_chave_versao: v2,
                ..Default::default()
            },
            "2026-12-18T10:05:00Z",
            &par_a,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(
                &raiz_pub,
                &[e1.clone(), e2.clone(), e3.clone(), e4.clone(), e5.clone(), e6_rollback]
            ),
            Err(ErroRede::ConflitoLog(_))
        ));

        // A revoga B -> D e E são ambos revogados recursivamente em cascata!
        let e6_rev = EventoLogDispositivos::criar_revogar(
            6,
            e5.hash,
            b_pub,
            &payload_revogar_com_rotacao("rot-e6", None),
            "2026-12-18T10:05:00Z",
            &par_a,
        )
        .unwrap();

        let st = reconstruir_estado(&raiz_pub, &[e1, e2, e3, e4, e5, e6_rev]).unwrap();
        assert_eq!(st.dispositivos[&a_pub].status, EstadoDispositivo::Ativo);
        assert_eq!(st.dispositivos[&b_pub].status, EstadoDispositivo::Revogado);
        assert_eq!(st.dispositivos[&d_pub].status, EstadoDispositivo::Revogado);
        assert_eq!(st.dispositivos[&e_pub].status, EstadoDispositivo::Revogado);
        assert_eq!(st.chave_versao_vigente.get("bancada:1"), Some(&3));
        assert!(st.hashes_envelopes_vigentes.contains(&h_env));
        // Como B e D eram admins revogados por admin A, modo solo permanece bloqueado
        assert!(!st.modo_solo_permitido(&a_pub));
    }

    #[test]
    fn modo_solo_regras_exatas() {
        let raiz = chave(10);
        let par_a = chave(11);
        let par_b = chave(12);
        let lib = chave(13);

        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let lib_pub = lib.verifying_key().to_bytes();

        // Caso 1: apenas 1 admin -> modo solo permitido
        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let st1 = reconstruir_estado(&raiz_pub, &[e1.clone()]).unwrap();
        assert!(st1.modo_solo_permitido(&a_pub));

        // Caso 2: adiciona librarian -> modo solo BLOQUEADO (deve usar librarian como testemunha)
        let e2_lib = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            lib_pub,
            &payload_dispositivo("lib", "NAS", PapelDispositivo::Librarian, &["sync"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let st_lib = reconstruir_estado(&raiz_pub, &[e1.clone(), e2_lib]).unwrap();
        assert!(!st_lib.modo_solo_permitido(&a_pub));

        // Caso 3: 2 admins -> A revoga B (admin->admin) -> modo solo BLOQUEADO!
        let e2_b = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("b", "PC B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3_rev_admin = EventoLogDispositivos::criar_revogar(
            3,
            e2_b.hash,
            b_pub,
            &payload_revogar_com_rotacao("rot-solo-admin", None),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let st_rev_admin =
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2_b.clone(), e3_rev_admin]).unwrap();
        assert!(!st_rev_admin.modo_solo_permitido(&a_pub));

        // Caso 4: 2 admins -> B faz Aposentar voluntário -> modo solo PERMITIDO para A!
        let e3_apos = EventoLogDispositivos::criar_aposentar(
            3,
            e2_b.hash,
            &PayloadAposentar {
                motivo: Some("troquei de notebook".into()),
                ..PayloadAposentar::default()
            },
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();
        let st_apos =
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2_b.clone(), e3_apos]).unwrap();
        assert_eq!(
            st_apos.dispositivos[&b_pub].status,
            EstadoDispositivo::Aposentado
        );
        assert!(st_apos.modo_solo_permitido(&a_pub));

        // Caso 5: 2 admins -> RAIZ revoga B -> modo solo PERMITIDO para A!
        let e3_rev_raiz = EventoLogDispositivos::criar_revogar(
            3,
            e2_b.hash,
            b_pub,
            &payload_revogar_com_rotacao("rot-solo-raiz", None),
            "2026-12-18T10:02:00Z",
            &raiz,
        )
        .unwrap();
        let st_rev_raiz =
            reconstruir_estado(&raiz_pub, &[e1, e2_b, e3_rev_raiz]).unwrap();
        assert!(st_rev_raiz.modo_solo_permitido(&a_pub));
    }

    #[test]
    fn rejeita_admin_em_librarian_ou_companion_e_delegacao_sem_autoridade() {
        let raiz = chave(20);
        let par_a = chave(21);
        let lib = chave(22);
        let comp = chave(23);
        let raiz_pub = raiz.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            par_a.verifying_key().to_bytes(),
            &payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();

        // Tentar dar admin para librarian -> erro
        let e2_bad_lib = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            lib.verifying_key().to_bytes(),
            &payload_dispositivo("lib", "NAS", PapelDispositivo::Librarian, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2_bad_lib]),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // Tentar dar admin para companion -> erro
        let e2_bad_comp = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            comp.verifying_key().to_bytes(),
            &payload_dispositivo("comp", "Android", PapelDispositivo::Companion, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2_bad_comp]),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // Librarian legítimo tentando delegar companion -> erro
        let e2_ok_lib = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            lib.verifying_key().to_bytes(),
            &payload_dispositivo("lib", "NAS", PapelDispositivo::Librarian, &["sync"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3_lib_delega = EventoLogDispositivos::criar_delegar(
            3,
            e2_ok_lib.hash,
            comp.verifying_key().to_bytes(),
            &payload_dispositivo("comp", "Android", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:02:00Z",
            &lib,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1, e2_ok_lib, e3_lib_delega]),
            Err(ErroRede::NaoAutorizado(_))
        ));
    }

    #[test]
    fn deteccao_fork_revogacao_mutua_e_arbitragem_pela_raiz() {
        let raiz = chave(30);
        let par_a = chave(31);
        let par_b = chave(32);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("b", "PC B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();

        // Em partição: A revoga B no seq=3; B revoga A no seq=3!
        let e3_a_rev_b = EventoLogDispositivos::criar_revogar(
            3,
            e2.hash,
            b_pub,
            &payload_revogar_com_rotacao("rot-a-rev-b", Some("suspeita B")),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let e3_b_rev_a = EventoLogDispositivos::criar_revogar(
            3,
            e2.hash,
            a_pub,
            &payload_revogar_com_rotacao("rot-b-rev-a", Some("suspeita A")),
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();

        let cadeia_a = vec![e1.clone(), e2.clone(), e3_a_rev_b.clone()];
        let cadeia_b = vec![e1.clone(), e2.clone(), e3_b_rev_a.clone()];

        let res = mesclar_cadeias(&raiz_pub, &cadeia_a, &cadeia_b).unwrap();
        match res {
            ResultadoMescla::Conflito {
                ponto_divergencia_seq,
                estado_suspenso,
                dispositivos_suspensos,
                revogacao_mutua,
                ..
            } => {
                assert_eq!(ponto_divergencia_seq, 3);
                assert!(revogacao_mutua);
                assert!(dispositivos_suspensos.contains(&a_pub));
                assert!(dispositivos_suspensos.contains(&b_pub));
                assert_eq!(
                    estado_suspenso.dispositivos[&a_pub].status,
                    EstadoDispositivo::Suspenso
                );
                assert_eq!(
                    estado_suspenso.dispositivos[&b_pub].status,
                    EstadoDispositivo::Suspenso
                );
                assert!(estado_suspenso.sinal_atencao);
            }
            ResultadoMescla::Convergiu { .. } | ResultadoMescla::RebaseDisjunto { .. } => {
                panic!("deveria detectar conflito de fork")
            }
        }

        // Admin tentando emitir ArbitrarRaiz -> rejeitado
        let tentativa_admin = EventoLogDispositivos::criar_arbitrar_raiz(
            4,
            e3_a_rev_b.hash,
            &PayloadArbitrarRaiz {
                motivo: "tentativa indevida".into(),
                ..Default::default()
            },
            "2026-12-18T10:03:00Z",
            &par_a,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(
                &raiz_pub,
                &[e1.clone(), e2.clone(), e3_a_rev_b.clone(), tentativa_admin]
            ),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // Raiz arbitra a favor da cadeia de A, revogando B
        let e4_arbitrar = EventoLogDispositivos::criar_arbitrar_raiz(
            4,
            e3_a_rev_b.hash,
            &PayloadArbitrarRaiz {
                motivo: "B foi comprometido".into(),
                revogar_dispositivos: vec![b_pub],
                liberar_dispositivos: vec![a_pub],
                ramo_descartado_hash: Some(e3_b_rev_a.hash),
                ..Default::default()
            },
            "2026-12-18T10:04:00Z",
            &raiz,
        )
        .unwrap();

        let cadeia_arbitrada = vec![e1, e2, e3_a_rev_b, e4_arbitrar];
        let res_final = mesclar_cadeias(&raiz_pub, &cadeia_b, &cadeia_arbitrada).unwrap();
        match res_final {
            ResultadoMescla::Convergiu { eventos, estado } => {
                assert_eq!(eventos.len(), 4);
                assert_eq!(estado.dispositivos[&a_pub].status, EstadoDispositivo::Ativo);
                assert_eq!(estado.dispositivos[&b_pub].status, EstadoDispositivo::Revogado);
                assert!(estado.modo_solo_permitido(&a_pub));
                assert!(!estado.sinal_atencao);
            }
            ResultadoMescla::Conflito { .. } | ResultadoMescla::RebaseDisjunto { .. } => {
                panic!("ArbitrarRaiz deveria resolver o fork")
            }
        }
    }

    #[test]
    fn c1_reendosso_nao_raiz_nao_pode_rebaixar_admin_nem_trocar_x25519_pub() {
        let raiz = chave(110);
        let par_a = chave(111);
        let par_b = chave(112);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["sync", "admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("b", "PC B", PapelDispositivo::Par, &["sync", "admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();

        // (a) Admin B tenta rebaixar Admin A removendo "admin" via Delegar -> REJEITADO!
        let e3_rebaixar = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            a_pub,
            &payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["sync"]),
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3_rebaixar]),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // E o estado válido anterior continua com ambos admins e modo solo bloqueado para B!
        let st_valido = reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone()]).unwrap();
        assert!(st_valido.eh_admin_ativo(&a_pub));
        assert!(!st_valido.modo_solo_permitido(&b_pub));

        // (b) Admin B tenta trocar x25519_pub de A via Delegar -> REJEITADO!
        let mut payload_troca_x =
            payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["sync", "admin"]);
        payload_troca_x.x25519_pub = [0xEE; 32];
        let e3_troca_x = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            a_pub,
            &payload_troca_x,
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3_troca_x]),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // Admin B tentando mudar papel de A (Par -> Companion) -> REJEITADO!
        let e3_papel = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            a_pub,
            &payload_dispositivo("a", "PC A", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3_papel]),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // Reendosso legítimo (mesmos papel, capacidades e x25519_pub) -> ACEITO e adiciona B em endossantes!
        let e3_reendosso = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            a_pub,
            &payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin", "sync"]),
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();
        let st_ok = reconstruir_estado(&raiz_pub, &[e1, e2, e3_reendosso]).unwrap();
        assert!(st_ok.endossantes[&a_pub].contains(&b_pub));
        assert!(st_ok.eh_admin_ativo(&a_pub));
    }

    #[test]
    fn c1_worker_remoto_proibido_chave_versao_e_revogar_par_sem_rotacao() {
        let raiz = chave(120);
        let par_a = chave(121);
        let par_b = chave(122);
        let comp = chave(123);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let comp_pub = comp.verifying_key().to_bytes();

        // (c) aceita_worker=true na gênese -> REJEITADO
        let mut p_worker = payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]);
        p_worker.aceita_worker = true;
        let e1_worker = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &p_worker,
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1_worker]),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // (c) max_slots > 0 -> REJEITADO
        let mut p_slots = payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]);
        p_slots.max_slots = 2;
        let e1_slots = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &p_slots,
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1_slots]),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // Gênese válida com rede=1
        let mut p_a = payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]);
        p_a.chaves_versao.insert("rede".into(), 1);
        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &p_a,
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();

        // (d) Delegar tentando saltar chave_versao até u32::MAX -> REJEITADO com FormatoInvalido!
        let mut p_b_max = payload_dispositivo("b", "PC B", PapelDispositivo::Par, &["admin"]);
        p_b_max.chaves_versao.insert("rede".into(), u32::MAX);
        let e2_max = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &p_b_max,
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2_max]),
            Err(ErroRede::FormatoInvalido(_))
        ));

        // (d) Delegar de não-gênese tentando avançar chave_versao (1 -> 2) -> REJEITADO!
        let mut p_b_avanco = payload_dispositivo("b", "PC B", PapelDispositivo::Par, &["admin"]);
        p_b_avanco.chaves_versao.insert("rede".into(), 2);
        let e2_avanco = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &p_b_avanco,
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2_avanco]),
            Err(ErroRede::NaoAutorizado(_))
        ));

        // Delegar B mantendo rede=1 -> OK
        let mut p_b_ok = payload_dispositivo("b", "PC B", PapelDispositivo::Par, &["admin"]);
        p_b_ok.chaves_versao.insert("rede".into(), 1);
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &p_b_ok,
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();

        // Revogar Par B SEM rotação (PayloadRevogar::default()) -> REJEITADO!
        let e3_rev_sem_rot = EventoLogDispositivos::criar_revogar(
            3,
            e2.hash,
            b_pub,
            &PayloadRevogar::default(),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        assert!(matches!(
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3_rev_sem_rot]),
            Err(ErroRede::Invalido(_))
        ));

        // Revogar Companion sem rotação ainda é aceito
        let e3_comp = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            comp_pub,
            &payload_dispositivo("c", "Cel", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let e4_rev_comp = EventoLogDispositivos::criar_revogar(
            4,
            e3_comp.hash,
            comp_pub,
            &PayloadRevogar::default(),
            "2026-12-18T10:03:00Z",
            &par_a,
        )
        .unwrap();
        let st_comp = reconstruir_estado(&raiz_pub, &[e1, e2, e3_comp, e4_rev_comp]).unwrap();
        assert_eq!(st_comp.dispositivos[&comp_pub].status, EstadoDispositivo::Revogado);
    }

    #[test]
    fn c1_librarian_nao_pode_testemunhar_outro_librarian() {
        let raiz = chave(130);
        let par_a = chave(131);
        let lib1 = chave(132);
        let lib2 = chave(133);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let lib1_pub = lib1.verifying_key().to_bytes();
        let lib2_pub = lib2.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            lib1_pub,
            &payload_dispositivo("lib1", "NAS 1", PapelDispositivo::Librarian, &["sync"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            lib2_pub,
            &payload_dispositivo("lib2", "NAS 2", PapelDispositivo::Librarian, &["sync"]),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let estado = reconstruir_estado(&raiz_pub, &[e1, e2, e3]).unwrap();

        // Librarian pode testemunhar Par e Companion, mas NUNCA outro Librarian
        assert!(estado.pode_ser_testemunha_para(&lib1_pub, PapelDispositivo::Par));
        assert!(estado.pode_ser_testemunha_para(&lib1_pub, PapelDispositivo::Companion));
        assert!(!estado.pode_ser_testemunha_para(&lib1_pub, PapelDispositivo::Librarian));
        // Admin de Par e Raiz podem testemunhar Librarian
        assert!(estado.pode_ser_testemunha_para(&a_pub, PapelDispositivo::Librarian));
        assert!(estado.pode_ser_testemunha_para(&raiz_pub, PapelDispositivo::Librarian));
    }

    #[test]
    fn a4_mesclar_cadeias_preserva_admin_honesto_e_aplica_suspensoes_persistidas() {
        let raiz = chave(140);
        let par_a = chave(141);
        let par_b = chave(142);
        let par_c = chave(143);
        let comp_x = chave(144);
        let comp_y = chave(145);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let c_pub = par_c.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("a", "A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("b", "B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            c_pub,
            &payload_dispositivo("c", "C", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();

        // A equivoca no seq=4 em dois ramos distintos; C honesto estende um dos ramos no seq=5!
        let e4_local = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            comp_x.verifying_key().to_bytes(),
            &payload_dispositivo("x", "X", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:03:00Z",
            &par_a,
        )
        .unwrap();
        let e5_c_honesto = EventoLogDispositivos::criar_delegar(
            5,
            e4_local.hash,
            comp_y.verifying_key().to_bytes(),
            &payload_dispositivo("y", "Y", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:04:00Z",
            &par_c,
        )
        .unwrap();
        let e4_remoto = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            comp_y.verifying_key().to_bytes(),
            &payload_dispositivo("y2", "Y2", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:03:30Z",
            &par_a,
        )
        .unwrap();

        let res = mesclar_cadeias(
            &raiz_pub,
            &[e1.clone(), e2.clone(), e3.clone(), e4_local, e5_c_honesto],
            &[e1.clone(), e2.clone(), e3.clone(), e4_remoto],
        )
        .unwrap();
        match res {
            ResultadoMescla::Conflito {
                estado_suspenso,
                dispositivos_suspensos,
                ..
            } => {
                assert!(dispositivos_suspensos.contains(&a_pub));
                assert!(!dispositivos_suspensos.contains(&b_pub));
                assert!(!dispositivos_suspensos.contains(&c_pub));
                assert_eq!(estado_suspenso.dispositivos[&a_pub].status, EstadoDispositivo::Suspenso);
                assert_eq!(estado_suspenso.dispositivos[&b_pub].status, EstadoDispositivo::Ativo);
                assert_eq!(estado_suspenso.dispositivos[&c_pub].status, EstadoDispositivo::Ativo);
            }
            ResultadoMescla::Convergiu { .. } | ResultadoMescla::RebaseDisjunto { .. } => {
                panic!("esperava conflito")
            }
        }

        // Aplicar suspensões persistidas marca A como Suspenso.
        let mut st_sem_arb = reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3.clone()]).unwrap();
        aplicar_suspensoes_persistidas(&mut st_sem_arb, &[a_pub]);
        assert_eq!(st_sem_arb.dispositivos[&a_pub].status, EstadoDispositivo::Suspenso);
        assert!(st_sem_arb.sinal_atencao);

        // Após ArbitrarRaiz, o catálogo limpa a tabela `suspensoes_dispositivos` (lista vazia):
        let e4_arb = EventoLogDispositivos::criar_arbitrar_raiz(
            4,
            e3.hash,
            &PayloadArbitrarRaiz {
                motivo: "raiz arbitrou".into(),
                liberar_dispositivos: vec![a_pub],
                ..Default::default()
            },
            "2026-12-18T10:05:00Z",
            &raiz,
        )
        .unwrap();
        let mut st_com_arb = reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3.clone(), e4_arb.clone()]).unwrap();
        aplicar_suspensoes_persistidas(&mut st_com_arb, &[]);
        assert_eq!(st_com_arb.dispositivos[&a_pub].status, EstadoDispositivo::Ativo);
        assert!(!st_com_arb.sinal_atencao);

        // B2: Um 2º fork APÓS um ArbitrarRaiz anterior DEVE continuar suspendendo o autor!
        aplicar_suspensoes_persistidas(&mut st_com_arb, &[a_pub]);
        assert_eq!(st_com_arb.dispositivos[&a_pub].status, EstadoDispositivo::Suspenso);
        assert!(st_com_arb.sinal_atencao);

        // B2: Autor suspenso não pode produzir eventos válidos (nem Delegar, nem Revogar, nem Rotacionar).
        let e5_por_suspenso = EventoLogDispositivos::criar_delegar(
            5,
            e4_arb.hash,
            comp_x.verifying_key().to_bytes(),
            &payload_dispositivo("x-susp", "X Susp", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:06:00Z",
            &par_a,
        )
        .unwrap();
        let susp_set: BTreeSet<[u8; 32]> = [a_pub].into_iter().collect();
        assert!(matches!(
            validar_autor_nao_suspenso(&e5_por_suspenso, &raiz_pub, &susp_set),
            Err(ErroRede::ConflitoLog(_))
        ));
        assert!(matches!(
            validar_vigencia_autor_evento(&e5_por_suspenso, &st_com_arb, &HashMap::new(), 1_760_000_000),
            Err(ErroRede::ConflitoLog(_))
        ));
    }

    #[test]
    fn a6_validar_vigencia_autor_evento_delegar() {
        use crate::rede::TTL_VIGENCIA_PAR_SEGS;
        use crate::rede::vigencia::criar_atestado_inicial;

        let raiz = chave(150);
        let par_a = chave(151);
        let par_b = chave(152);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let t0 = 1_760_000_000i64;

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let estado = reconstruir_estado(&raiz_pub, &[e1.clone()]).unwrap();

        let e2_delegar = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("b", "PC B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();

        // Raiz não precisa de atestado
        let vazio: HashMap<[u8; 32], AtestadoVigencia> = HashMap::new();
        validar_vigencia_autor_evento(&e1, &estado, &vazio, t0).unwrap();

        // Autor não-raiz sem atestado -> REJEITADO!
        assert!(matches!(
            validar_vigencia_autor_evento(&e2_delegar, &estado, &vazio, t0),
            Err(ErroRede::VigenciaInvalida(_))
        ));

        // Autor não-raiz com atestado expirado (>180d offline) -> REJEITADO!
        let at_a = criar_atestado_inicial(
            "dono-teste",
            PapelDispositivo::Par,
            vec!["admin".into()],
            estado.cabeca_log,
            t0,
            &par_a,
            &raiz,
        )
        .unwrap();
        let mut atestados = HashMap::new();
        atestados.insert(a_pub, at_a);

        assert!(matches!(
            validar_vigencia_autor_evento(
                &e2_delegar,
                &estado,
                &atestados,
                t0 + TTL_VIGENCIA_PAR_SEGS + 1
            ),
            Err(ErroRede::VigenciaInvalida(_))
        ));

        // Autor não-raiz com atestado válido -> ACEITO!
        validar_vigencia_autor_evento(&e2_delegar, &estado, &atestados, t0 + 100).unwrap();
    }

    #[test]
    fn a1_rebase_disjunto_rotacionar_concorrente_e_rejeicao_em_conflitos_reais() {
        let raiz = chave(160);
        let par_a = chave(161);
        let par_b = chave(162);
        let par_c = chave(163);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let c_pub = par_c.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_dispositivo("a", "Desktop A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("b", "Notebook B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();

        // 1) A cria LabA e B cria LabB no mesmo seq=3 (escopos estritamente disjuntos).
        let mut esc_a = BTreeMap::new();
        esc_a.insert("bancada:lab-a".into(), 1);
        esc_a.insert("cofre:lab-a".into(), 1);
        let rot_a = EventoLogDispositivos::criar_rotacionar(
            3,
            e2.hash,
            &PayloadRotacionar {
                motivo: Some("nova_bancada:lab-a".into()),
                nova_chave_versao: esc_a,
                envelopes_hashes: vec![[0xA1; 32]],
                ..PayloadRotacionar::default()
            },
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();

        let mut esc_b = BTreeMap::new();
        esc_b.insert("bancada:lab-b".into(), 1);
        esc_b.insert("cofre:lab-b".into(), 1);
        let rot_b = EventoLogDispositivos::criar_rotacionar(
            3,
            e2.hash,
            &PayloadRotacionar {
                motivo: Some("nova_bancada:lab-b".into()),
                nova_chave_versao: esc_b,
                envelopes_hashes: vec![[0xB1; 32]],
                ..PayloadRotacionar::default()
            },
            "2026-12-18T10:02:05Z",
            &par_b,
        )
        .unwrap();

        let cadeia_a = vec![e1.clone(), e2.clone(), rot_a.clone()];
        let cadeia_b = vec![e1.clone(), e2.clone(), rot_b.clone()];

        let res_em_a = mesclar_cadeias(&raiz_pub, &cadeia_a, &cadeia_b).unwrap();
        let res_em_b = mesclar_cadeias(&raiz_pub, &cadeia_b, &cadeia_a).unwrap();

        let (venc_a, reap_a) = match res_em_a {
            ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora,
                eventos_reaplicar_locais,
            } => (cadeia_vencedora, eventos_reaplicar_locais),
            outro => panic!("esperava RebaseDisjunto em A, veio {outro:?}"),
        };
        let (venc_b, reap_b) = match res_em_b {
            ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora,
                eventos_reaplicar_locais,
            } => (cadeia_vencedora, eventos_reaplicar_locais),
            outro => panic!("esperava RebaseDisjunto em B, veio {outro:?}"),
        };

        // Simetria: ambos escolhem exatamente a mesma cadeia_vencedora e exatamente 1 lado reaplica!
        assert_eq!(venc_a, venc_b);
        assert_ne!(reap_a.is_empty(), reap_b.is_empty());

        // Simula o lado perdedor reassinando seu evento no topo da cadeia vencedora -> Convergiu!
        let (ev_reap, sk_reap) = if !reap_a.is_empty() {
            (&reap_a[0], &par_a)
        } else {
            (&reap_b[0], &par_b)
        };
        let payload_reap: PayloadRotacionar = serde_json::from_str(&ev_reap.payload_json).unwrap();
        let cab = venc_a.last().unwrap();
        let ev_topo = EventoLogDispositivos::criar_rotacionar(
            cab.seq + 1,
            cab.hash,
            &payload_reap,
            &ev_reap.criado_em,
            sk_reap,
        )
        .unwrap();
        let mut cadeia_final = venc_a.clone();
        cadeia_final.push(ev_topo);

        let conv = mesclar_cadeias(&raiz_pub, &venc_a, &cadeia_final).unwrap();
        match conv {
            ResultadoMescla::Convergiu { estado, .. } => {
                assert_eq!(estado.chave_versao_vigente.get("bancada:lab-a"), Some(&1));
                assert_eq!(estado.chave_versao_vigente.get("bancada:lab-b"), Some(&1));
                assert!(!estado.sinal_atencao);
            }
            outro => panic!("esperava Convergiu após rebase, veio {outro:?}"),
        }

        // 2) Delegar (C) vs Rotacionar disjunto (LabB) -> Delegar vence, LabB é rebaseado!
        let del_c = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            c_pub,
            &payload_dispositivo("c", "PC C", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:02:10Z",
            &par_a,
        )
        .unwrap();
        let cadeia_del_c = vec![e1.clone(), e2.clone(), del_c];
        match mesclar_cadeias(&raiz_pub, &cadeia_b, &cadeia_del_c).unwrap() {
            ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora,
                eventos_reaplicar_locais,
            } => {
                assert_eq!(cadeia_vencedora, cadeia_del_c);
                assert_eq!(eventos_reaplicar_locais, vec![rot_b.clone()]);
            }
            outro => panic!("esperava RebaseDisjunto com Delegar vencendo, veio {outro:?}"),
        }

        // 3) Mesmo escopo ("bancada:lab-a") nos dois ramos -> Conflito (NUNCA rebaseia!).
        let mut esc_col = BTreeMap::new();
        esc_col.insert("bancada:lab-a".into(), 1);
        let rot_b_mesmo = EventoLogDispositivos::criar_rotacionar(
            3,
            e2.hash,
            &PayloadRotacionar {
                motivo: Some("nova_bancada:lab-a".into()),
                nova_chave_versao: esc_col,
                envelopes_hashes: vec![[0xB2; 32]],
                ..PayloadRotacionar::default()
            },
            "2026-12-18T10:02:20Z",
            &par_b,
        )
        .unwrap();
        let cadeia_col = vec![e1.clone(), e2.clone(), rot_b_mesmo];
        assert!(matches!(
            mesclar_cadeias(&raiz_pub, &cadeia_a, &cadeia_col).unwrap(),
            ResultadoMescla::Conflito { .. }
        ));

        // 4) A revoga B enquanto B cria LabB -> Conflito (NUNCA rebaseia autor revogado!).
        let mut nv = BTreeMap::new();
        nv.insert("rede".into(), 2);
        let rev_b = EventoLogDispositivos::criar_revogar(
            3,
            e2.hash,
            b_pub,
            &PayloadRevogar {
                nova_chave_versao: nv,
                ..PayloadRevogar::default()
            },
            "2026-12-18T10:02:30Z",
            &par_a,
        )
        .unwrap();
        let cadeia_rev_b = vec![e1, e2, rev_b];
        assert!(matches!(
            mesclar_cadeias(&raiz_pub, &cadeia_b, &cadeia_rev_b).unwrap(),
            ResultadoMescla::Conflito { .. }
        ));
    }

    #[test]
    fn piso_k_rede_dispositivo_atualiza_em_delegar_e_em_eventos_de_atores_nao_raiz() {
        let raiz = chave(120);
        let par_a = chave(121);
        let par_b = chave(122);
        let par_c = chave(123);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let c_pub = par_c.verifying_key().to_bytes();

        let mut p_a = payload_dispositivo("a", "PC A", PapelDispositivo::Par, &["admin"]);
        p_a.chaves_versao.insert("rede".into(), 1);
        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &p_a,
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();

        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_dispositivo("b", "PC B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();

        // Rotacionar `rede` para v4 assinado por A -> piso de A sobe para 4, piso de B continua 1.
        let mut nv = BTreeMap::new();
        nv.insert("rede".into(), 4);
        let e3 = EventoLogDispositivos::criar_rotacionar(
            3,
            e2.hash,
            &PayloadRotacionar {
                nova_chave_versao: nv,
                envelopes_hashes: vec![[0x44; 32]],
                ..PayloadRotacionar::default()
            },
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();

        // A delega C já com rede em v4 -> piso de C nasce >= 4!
        let e4 = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            c_pub,
            &payload_dispositivo("c", "PC C", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:03:00Z",
            &par_a,
        )
        .unwrap();

        let estado = reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3.clone(), e4.clone()]).unwrap();
        assert_eq!(estado.piso_k_rede_dispositivo.get(&a_pub).copied(), Some(4));
        assert_eq!(estado.piso_k_rede_dispositivo.get(&b_pub).copied(), Some(1));
        assert_eq!(estado.piso_k_rede_dispositivo.get(&c_pub).copied(), Some(4));
        assert!(!estado.piso_k_rede_dispositivo.contains_key(&raiz_pub));

        // B assina um Rotacionar de outro escopo depois de convergir -> piso de B sobe para 4.
        let mut nv_b = BTreeMap::new();
        nv_b.insert("bancada:ws1".into(), 1);
        let e5 = EventoLogDispositivos::criar_rotacionar(
            5,
            e4.hash,
            &PayloadRotacionar {
                nova_chave_versao: nv_b,
                envelopes_hashes: vec![[0x55; 32]],
                ..PayloadRotacionar::default()
            },
            "2026-12-18T10:04:00Z",
            &par_b,
        )
        .unwrap();
        let estado2 = reconstruir_estado(&raiz_pub, &[e1, e2, e3, e4, e5]).unwrap();
        assert_eq!(estado2.piso_k_rede_dispositivo.get(&b_pub).copied(), Some(4));
    }
}
