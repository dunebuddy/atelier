//! Sync do chat por canal (`canal:<uuid>`, `K_canal_vN`, v0.5.4 §§3.4 e 5.x) e o RPC `chat.chamar`.
//!
//! O motor segue o molde de `sync_cofre.rs` / `sync_p1.rs`, particionado por canal (o diretório vale
//! `canal:diretorio` e o canal geral `canal:00000000-0000-4000-8000-000000000001`).
//!
//! ## Garantias de segurança
//! - **Chave:** `K_canal_vN` do [`AnelChavesRede`]; `objeto_tag = calcular_objeto_tag(K_canal_vN, tabela, entidade_uuid)`.
//! - **Identificador opaco:** o `op_id` nunca vai em claro: o AAD e o campo `op_id` do quadro levam
//!   `hex(HMAC-SHA256(K_canal_vN, op_id))`; o receptor confere o HMAC contra o `op_id` decifrado.
//! - **AEAD:** `XChaCha20-Poly1305`, nonce CSPRNG de 192 bits, `key_id` autenticado e `Deflate` por objeto
//!   quando o plaintext tem 512 bytes ou mais (teto de 4 MiB na emissão e na recepção).
//! - **Assinatura:** Ed25519 do dispositivo emissor, domínio `atelier-chat-op-v1\0`, cobrindo
//!   `(canal_uuid, op_id, seq, objeto_tag, envelope_cifrado)`; a recepção usa `verify_strict`.
//! - **Autoria fechada:** `autor.tipo` só vale `humano` (com `autor.id == dono_id`) ou `agente`
//!   (com `id` não vazio); qualquer outro tipo é recusado.
//! - **Passivo:** aplicar um lote remoto nunca acorda agente: só grava (`chat::sync::aplicar_lote_remoto`).
//! - **Banco do chat só em `spawn_blocking`:** tudo o que entra em `chat::banco::com` aqui é síncrono e o
//!   `RedeGerente` o chama fora das threads do Tokio, nunca segurando lock seu enquanto entra no banco.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::conversa::chat::banco as chat_banco;
use crate::conversa::chat::rotas::dominio::{self, LicencaRemota};
use crate::conversa::chat::sync::{
    self as chat_sync, ChatSyncOp, ResultadoAplicacaoChat, WatermarkChat,
};
use crate::db::{self, Erro, Res};
use crate::sync::identidade::{Autor, DeviceLocal, agora_ms, validar_hlc_remoto};

use super::{VERSAO_FORMATO, VERSAO_FORMATO_PADDED};
use super::chaveiro::AnelChavesRede;
use super::cripto::{
    calcular_objeto_tag, cifrar_objeto, decifrar_objeto, desserializar_cabecalho, key_id,
};
use super::log_dispositivos::EstadoConfianca;
use super::protocolo_p1::{
    LIMIAR_COMPRESSAO_OP, LIMITE_DESCOMPRESSAO_OP, MAX_BYTES_LOTE_CIFRADO,
    MAX_BYTES_OP_UNICA_CIFRADA, MAX_OPS_POR_LOTE, MensagemP1, OpCifradaP1,
};
use super::rpc::{
    ChatChamarResp, ContextoPoliticaRpc, MensagemRpc, OperacaoPoliticaRpc, validar_politica_rpc,
};
use super::tipos::{
    AadObjeto, CabecalhoObjeto, Compressao, ErroRede, EstadoDispositivo, EventoSinalAtencao,
    PapelDispositivo, RegistroDispositivo, ResRede, TipoSinalAtencao,
};
use super::transporte::hex_minusculo;

/// Domínio da assinatura Ed25519 de uma op de chat.
pub const DOMINIO_ASSINATURA_OP_CHAT: &[u8] = b"atelier-chat-op-v1\0";

/// `tipo_objeto` do AAD das ops de chat.
pub const TIPO_OBJETO_CHAT_OP: &str = "chat_op";

/// Teto de plaintext de uma op de chat, na emissão e na recepção (4 MiB).
pub const LIMITE_PLAINTEXT_OP_CHAT: usize = LIMITE_DESCOMPRESSAO_OP;

/// Prazo de resposta do RPC `chat.chamar`.
pub const TIMEOUT_CHAT_CHAMAR_SEGS: u64 = 15;

type HmacSha256 = Hmac<Sha256>;

// ---------- identificação de canal ----------

/// O identificador do canal sem o prefixo `canal:` (`"diretorio"` ou o uuid).
pub fn id_canal(canal: &str) -> &str {
    let c = canal.trim();
    c.strip_prefix("canal:").unwrap_or(c)
}

/// O escopo do canal no AAD e no log assinado: `canal:<uuid>`.
pub fn escopo_canal(canal: &str) -> String {
    format!("canal:{}", id_canal(canal))
}

fn validar_id_canal(canal: &str) -> ResRede<&str> {
    let id = id_canal(canal);
    if id.is_empty()
        || id.len() > 128
        || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(ErroRede::FormatoInvalido(format!(
            "identificador de canal de chat inválido: '{canal}'"
        )));
    }
    Ok(id)
}

// ---------- acesso ao banco do chat ----------

/// De onde o motor lê e grava o `chat.db`. Em produção é o banco global do processo
/// (`chat::banco::com_sem_sync`); um teste com dois nós no mesmo processo dá a um deles uma conexão própria.
#[derive(Clone)]
pub enum AcessoChat {
    Global,
    Isolado(Arc<Mutex<Connection>>),
}

impl AcessoChat {
    /// Roda `f` numa transação do banco do chat, sem emitir ops locais. **Bloqueia**: só em `spawn_blocking`.
    pub fn com<T>(&self, f: impl FnOnce(&Connection) -> Res<T>) -> Res<T> {
        match self {
            AcessoChat::Global => chat_banco::com_sem_sync(f),
            AcessoChat::Isolado(c) => {
                let g = c.lock().unwrap_or_else(|e| e.into_inner());
                let tx = Transaction::new_unchecked(&g, TransactionBehavior::Immediate)?;
                let r = f(&tx)?;
                tx.commit()?;
                Ok(r)
            }
        }
    }

    pub fn eh_isolado(&self) -> bool {
        matches!(self, AcessoChat::Isolado(_))
    }
}

// ---------- estado de runtime ----------

/// O que o `RedeGerente` guarda do sync de chat em RAM. Fica dentro de um `Mutex` do gerente que só é
/// segurado por instantes: nunca ao entrar no banco do chat nem atravessando um `.await`.
pub struct EstadoSyncChatRuntime {
    /// `(par, canal)` -> `seq_fim` do lote em voo (`-1`: lote em montagem).
    em_voo: HashMap<([u8; 32], String), i64>,
    /// `(par, canal)` com `ChatWatermarksPedido` esperando resposta.
    watermarks_em_aberto: HashSet<([u8; 32], String)>,
    /// `(par, canal)` -> quantas ops ainda faltam entregar a esse par.
    pendencias: HashMap<([u8; 32], String), u64>,
    /// ops recebidas que esperam uma dependência (`chat_sync_inbox`).
    inbox: u64,
    /// `(par, canal)` em que o par já provou ter a `K_canal` (pediu ou respondeu watermarks, ou mandou ops).
    /// Sem isso nada é empurrado a ele: um canal novo espera a chave chegar pelo catálogo.
    canais_do_par: HashSet<([u8; 32], String)>,
    /// chamadas `chat.chamar` à espera de resposta: `request_uuid` -> `(par, retorno)`.
    chamadas_pendentes: HashMap<String, ([u8; 32], oneshot::Sender<ChatChamarResp>)>,
    acesso: AcessoChat,
}

impl Default for EstadoSyncChatRuntime {
    fn default() -> Self {
        Self::novo()
    }
}

impl EstadoSyncChatRuntime {
    pub fn novo() -> Self {
        Self {
            em_voo: HashMap::new(),
            watermarks_em_aberto: HashSet::new(),
            pendencias: HashMap::new(),
            inbox: 0,
            canais_do_par: HashSet::new(),
            chamadas_pendentes: HashMap::new(),
            acesso: AcessoChat::Global,
        }
    }

    /// Esquece tudo o que se sabe de um par (desconexão ou `ErroControle`).
    pub fn limpar_par(&mut self, par_pub: &[u8; 32]) {
        self.em_voo.retain(|(p, _), _| p != par_pub);
        self.watermarks_em_aberto.retain(|(p, _)| p != par_pub);
        self.pendencias.retain(|(p, _), _| p != par_pub);
        self.canais_do_par.retain(|(p, _)| p != par_pub);
        self.chamadas_pendentes.retain(|_, (p, _)| p != par_pub);
    }

    /// Esquece tudo (a rede parou).
    pub fn limpar_tudo(&mut self) {
        self.em_voo.clear();
        self.watermarks_em_aberto.clear();
        self.pendencias.clear();
        self.canais_do_par.clear();
        self.chamadas_pendentes.clear();
        self.inbox = 0;
    }

    /// Ops de chat que ainda não chegaram aos pares online (mais as que esperam dependência):
    /// alimenta `pendencias_sync` e `p1_em_dia` de `estado_atual()` sem tocar o banco.
    pub fn pendencias_chat(&self) -> u64 {
        self.pendencias.values().sum::<u64>().saturating_add(self.inbox)
    }

    pub fn tem_pendencias_chat(&self) -> bool {
        self.pendencias_chat() > 0
    }

    pub fn acesso(&self) -> AcessoChat {
        self.acesso.clone()
    }

    /// Dá a este nó uma conexão de chat própria (testes com dois nós no mesmo processo).
    pub fn usar_conexao_isolada(&mut self, conexao: Connection) {
        self.acesso = AcessoChat::Isolado(Arc::new(Mutex::new(conexao)));
    }

    pub fn eh_isolado(&self) -> bool {
        self.acesso.eh_isolado()
    }

    /// A conexão própria deste nó, quando é isolado (testes escrevem e leem o chat dele por aqui).
    pub fn conexao_isolada(&self) -> Option<Arc<Mutex<Connection>>> {
        match &self.acesso {
            AcessoChat::Isolado(c) => Some(Arc::clone(c)),
            AcessoChat::Global => None,
        }
    }

    fn em_voo_de(&self, par: &[u8; 32], canal: &str) -> Option<i64> {
        self.em_voo.get(&(*par, canal.to_string())).copied()
    }

    /// Reserva o envio de um lote a partir de `desde_seq`: recusa se há lote em montagem ou em voo além dele.
    fn reservar(&mut self, par: [u8; 32], canal: &str, desde_seq: i64) -> bool {
        let chave = (par, canal.to_string());
        if let Some(&atual) = self.em_voo.get(&chave)
            && (atual < 0 || atual > desde_seq)
        {
            return false;
        }
        self.em_voo.insert(chave, -1);
        true
    }

    fn confirmar(&mut self, par: [u8; 32], canal: &str, seq_fim: i64) {
        self.em_voo.insert((par, canal.to_string()), seq_fim);
    }

    /// Desfaz uma reserva que não virou lote.
    fn desfazer_reserva(&mut self, par: [u8; 32], canal: &str) {
        let chave = (par, canal.to_string());
        if self.em_voo.get(&chave) == Some(&-1) {
            self.em_voo.remove(&chave);
        }
    }

    /// Libera o lote em voo (ack recebido, ou o envio falhou).
    pub fn liberar_em_voo(&mut self, par: &[u8; 32], canal: &str) {
        self.em_voo.remove(&(*par, canal_id_str(canal)));
    }

    pub fn desmarcar_pedido(&mut self, par: &[u8; 32], canal: &str) {
        self.watermarks_em_aberto.remove(&(*par, canal_id_str(canal)));
    }

    /// O par tem a `K_canal` deste canal (ou deixou de ter, `tem = false`).
    fn par_tem_canal(&mut self, par: [u8; 32], canal: &str, tem: bool) {
        let chave = (par, canal.to_string());
        if tem {
            self.canais_do_par.insert(chave);
        } else {
            self.canais_do_par.remove(&chave);
        }
    }

    fn marcar_pedido(&mut self, par: [u8; 32], canal: &str) -> bool {
        self.watermarks_em_aberto.insert((par, canal.to_string()))
    }

    fn registrar_pendencias(&mut self, par: [u8; 32], canal: &str, n: u64) {
        if n == 0 {
            self.pendencias.remove(&(par, canal.to_string()));
        } else {
            self.pendencias.insert((par, canal.to_string()), n);
        }
    }

    // ---- chat.chamar: chamadas à espera de resposta ----

    pub fn registrar_chamada(
        &mut self,
        request_uuid: String,
        par: [u8; 32],
        retorno: oneshot::Sender<ChatChamarResp>,
    ) {
        self.chamadas_pendentes.insert(request_uuid, (par, retorno));
    }

    pub fn esquecer_chamada(&mut self, request_uuid: &str) {
        self.chamadas_pendentes.remove(request_uuid);
    }

    /// Entrega a resposta a quem esperava, se veio do par certo. Devolve `true` se alguém esperava.
    pub fn resolver_chamada(&mut self, par: &[u8; 32], resp: ChatChamarResp) -> bool {
        let certo = self
            .chamadas_pendentes
            .get(&resp.request_uuid)
            .is_some_and(|(esperado, _)| esperado == par);
        if !certo {
            return false;
        }
        match self.chamadas_pendentes.remove(&resp.request_uuid) {
            Some((_, tx)) => {
                let _ = tx.send(resp);
                true
            }
            None => false,
        }
    }
}

fn canal_id_str(canal: &str) -> String {
    id_canal(canal).to_string()
}

// ---------- contexto de segurança por par ----------

/// Tudo o que o motor precisa saber do dono, das chaves e do par, lido pelo gerente antes de entrar no banco.
pub struct CtxChat {
    pub dono_id: String,
    pub anel: AnelChavesRede,
    pub estado: EstadoConfianca,
    pub local_device_id: String,
    pub signing: SigningKey,
    pub par_pub: [u8; 32],
    pub par_device_id: String,
    /// Canais pós-revogação por nó v0.5.3 sem nenhum envelope vigente ainda: envio recusado até rotacionar.
    pub canais_sem_envelope_vigente: HashSet<String>,
}

impl CtxChat {
    /// Só um `Par` ativo, vigente e não revogado ou suspenso do mesmo dono entra: `Companion` e `Librarian` nunca.
    pub fn novo(
        dono_id: String,
        anel: AnelChavesRede,
        estado: EstadoConfianca,
        local_device_id: String,
        par_pub: [u8; 32],
        canais_sem_envelope_vigente: HashSet<String>,
    ) -> ResRede<Self> {
        let par_device_id = exigir_par_ativo(&estado, &par_pub, "par do chat")?.device_id.clone();
        let signing = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let canais_sem_envelope_vigente = canais_sem_envelope_vigente
            .into_iter()
            .map(|c| id_canal(&c).to_string())
            .collect();
        Ok(Self {
            dono_id,
            anel,
            estado,
            local_device_id,
            signing,
            par_pub,
            par_device_id,
            canais_sem_envelope_vigente,
        })
    }

    pub fn canal_sem_envelope_vigente(&self, canal: &str) -> bool {
        self.canais_sem_envelope_vigente.contains(id_canal(canal))
    }
}

fn exigir_par_ativo<'a>(
    estado: &'a EstadoConfianca,
    device_pub: &[u8; 32],
    contexto: &str,
) -> ResRede<&'a RegistroDispositivo> {
    if estado.revogados.contains(device_pub) {
        return Err(ErroRede::DispositivoRevogado(format!("{contexto} está revogado")));
    }
    let reg = estado
        .dispositivos
        .get(device_pub)
        .ok_or_else(|| ErroRede::NaoAutorizado(format!("{contexto} não consta no log assinado")))?;
    if reg.papel != PapelDispositivo::Par {
        return Err(ErroRede::NaoAutorizado(format!(
            "{contexto} com papel '{}' não sincroniza o chat",
            reg.papel.as_str()
        )));
    }
    match reg.status {
        EstadoDispositivo::Ativo => Ok(reg),
        EstadoDispositivo::Revogado => {
            Err(ErroRede::DispositivoRevogado(format!("{contexto} está revogado")))
        }
        EstadoDispositivo::Aposentado => {
            Err(ErroRede::NaoAutorizado(format!("{contexto} está aposentado")))
        }
        EstadoDispositivo::Suspenso => {
            Err(ErroRede::NaoAutorizado(format!("{contexto} está suspenso por conflito no log")))
        }
    }
}

/// O autor da op pode ter saído da rede: vale se ativo, ou se revogado/aposentado e a op usa uma chave
/// até a versão de corte do log assinado (sem HLC). Devolve o teto de `seq` de um aposentado, se houver.
fn autorizar_autor<'a>(
    estado: &'a EstadoConfianca,
    reg: &'a RegistroDispositivo,
    escopo: &str,
    chave_versao: u32,
) -> ResRede<Option<i64>> {
    if reg.papel != PapelDispositivo::Par {
        return Err(ErroRede::NaoAutorizado(format!(
            "dispositivo com papel '{}' não emite ops de chat",
            reg.papel.as_str()
        )));
    }
    match reg.status {
        EstadoDispositivo::Ativo => {
            if chave_versao == 0 {
                return Err(ErroRede::FormatoInvalido("chave_versao 0 inválida em op de chat".into()));
            }
            Ok(None)
        }
        EstadoDispositivo::Revogado | EstadoDispositivo::Aposentado => {
            let corte = estado.versao_corte_para(&reg.device_pub, escopo);
            if chave_versao == 0 || corte == 0 || chave_versao > corte {
                return Err(ErroRede::DispositivoRevogado(format!(
                    "op de chat de dispositivo fora da rede em '{escopo}': chave_versao={chave_versao}, corte={corte}"
                )));
            }
            Ok(estado
                .ultimo_seq_aposentado
                .get(&reg.device_pub)
                .and_then(|m| m.get(escopo))
                .copied())
        }
        EstadoDispositivo::Suspenso => {
            Err(ErroRede::NaoAutorizado("autor da op de chat está suspenso por conflito no log".into()))
        }
    }
}

// ---------- cifra, assinatura e abertura ----------

/// `hex(HMAC-SHA256(K_canal_vN, op_id))`: o identificador opaco da op no AAD e no quadro.
pub fn hmac_op_id(k_canal: &[u8; 32], op_id: &str) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(k_canal).expect("HMAC-SHA256 aceita chave de 32 bytes");
    mac.update(op_id.as_bytes());
    hex_minusculo(&mac.finalize().into_bytes())
}

/// Bytes assinados: `dominio || canal \0 || op_id \0 || seq (8B BE) || objeto_tag (32B) || len(envelope) (8B BE) || envelope`.
pub fn bytes_para_assinar_op_chat(
    canal_id: &str,
    op_id: &str,
    seq: i64,
    objeto_tag: &[u8; 32],
    envelope_cifrado: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(
        DOMINIO_ASSINATURA_OP_CHAT.len() + canal_id.len() + op_id.len() + 2 + 8 + 32 + 8 + envelope_cifrado.len(),
    );
    buf.extend_from_slice(DOMINIO_ASSINATURA_OP_CHAT);
    buf.extend_from_slice(canal_id.as_bytes());
    buf.push(0);
    buf.extend_from_slice(op_id.as_bytes());
    buf.push(0);
    buf.extend_from_slice(&seq.to_be_bytes());
    buf.extend_from_slice(objeto_tag);
    buf.extend_from_slice(&(envelope_cifrado.len() as u64).to_be_bytes());
    buf.extend_from_slice(envelope_cifrado);
    buf
}

fn verificar_assinatura_estrita(emissor_pub: &[u8; 32], assinatura: &[u8], mensagem: &[u8]) -> ResRede<()> {
    let sig_bytes: [u8; 64] = assinatura.try_into().map_err(|_| {
        ErroRede::AssinaturaInvalida(format!(
            "assinatura Ed25519 de op de chat com tamanho inválido ({} bytes)",
            assinatura.len()
        ))
    })?;
    let vk = VerifyingKey::from_bytes(emissor_pub)
        .map_err(|e| ErroRede::AssinaturaInvalida(format!("chave pública Ed25519 inválida em op de chat: {e}")))?;
    vk.verify_strict(mensagem, &Signature::from_bytes(&sig_bytes))
        .map_err(|_| ErroRede::AssinaturaInvalida("assinatura Ed25519 inválida em op de chat".into()))
}

fn escolher_compressao(tamanho: usize) -> Compressao {
    if tamanho >= LIMIAR_COMPRESSAO_OP { Compressao::Deflate } else { Compressao::Nenhuma }
}

/// Um pedido de ajuda ainda sem resposta é o que acende o sinal de atenção no cabeçalho autenticado.
pub fn op_chat_requer_sinal_atencao(op: &ChatSyncOp) -> bool {
    if op.tabela != "mensagens" {
        return false;
    }
    let Ok(p) = serde_json::from_str::<Value>(&op.payload_json) else { return false };
    p.get("especie").and_then(Value::as_str) == Some("ajuda")
        && p.get("resposta_uuid").and_then(Value::as_str).is_none_or(|s| s.trim().is_empty())
}

/// O que identifica o humano local no diário é o `device_id`; na rede ele é o dono. Troca nos campos de
/// autoria da op e do payload (`autor_json`, `criado_por_json`, `encerrado_por_json`), só dos que são deste aparelho.
fn normalizar_autoria_para_dono(op: &mut ChatSyncOp, local_device_id: &str, dono_id: &str) {
    let trocar = |a: &mut Autor| -> bool {
        if a.tipo.trim().eq_ignore_ascii_case("humano")
            && (a.id == local_device_id || a.id.starts_with("companion:"))
        {
            a.id = dono_id.to_string();
            true
        } else {
            false
        }
    };
    trocar(&mut op.autor);
    let Ok(mut p) = serde_json::from_str::<Value>(&op.payload_json) else { return };
    let Some(obj) = p.as_object_mut() else { return };
    let mut mudou = false;
    for campo in ["autor_json", "criado_por_json", "encerrado_por_json"] {
        let Some(v) = obj.get_mut(campo) else { continue };
        match v {
            Value::String(s) => {
                if let Ok(mut a) = serde_json::from_str::<Autor>(s)
                    && trocar(&mut a)
                    && let Ok(novo) = serde_json::to_string(&a)
                {
                    *s = novo;
                    mudou = true;
                }
            }
            Value::Object(_) => {
                if let Ok(mut a) = serde_json::from_value::<Autor>(v.clone())
                    && trocar(&mut a)
                    && let Ok(novo) = serde_json::to_value(&a)
                {
                    *v = novo;
                    mudou = true;
                }
            }
            _ => {}
        }
    }
    if mudou && let Ok(novo) = serde_json::to_string(&p) {
        op.payload_json = novo;
    }
}

fn validar_campo(valor: &str, nome: &str) -> ResRede<()> {
    if valor.trim().is_empty() || valor.as_bytes().contains(&0) {
        return Err(ErroRede::FormatoInvalido(format!("campo '{nome}' da op de chat é vazio ou tem byte nulo")));
    }
    Ok(())
}

/// Cifra sob `K_canal_vigente` e assina uma op do diário. Devolve `(chave_versao, quadro)`.
pub fn selar_op_chat(
    op: &ChatSyncOp,
    dono_id: &str,
    local_device_id: &str,
    anel: &AnelChavesRede,
    signing: &SigningKey,
) -> ResRede<(u32, OpCifradaP1)> {
    let canal_id = validar_id_canal(&op.canal_uuid)?;
    validar_campo(&op.op_id, "op_id")?;
    validar_campo(&op.hlc, "hlc")?;
    validar_campo(&op.tabela, "tabela")?;
    validar_campo(&op.entidade_uuid, "entidade_uuid")?;
    validar_campo(&op.device_id, "device_id")?;
    if op.seq <= 0 {
        return Err(ErroRede::FormatoInvalido(format!("seq da op de chat deve ser positivo, recebido {}", op.seq)));
    }
    let (versao, k_canal) = anel
        .k_canal_vigente(canal_id)
        .ok_or_else(|| ErroRede::Cripto(format!("K_canal vigente indisponível para o canal '{canal_id}'")))?;

    let mut envio = op.clone();
    normalizar_autoria_para_dono(&mut envio, local_device_id, dono_id);
    let tag = calcular_objeto_tag(k_canal, &op.tabela, &op.entidade_uuid);
    envio.objeto_tag = hex_minusculo(&tag);
    envio.chave_versao = i64::from(versao);
    envio.assinatura = None;

    let plaintext = Zeroizing::new(
        serde_json::to_vec(&envio)
            .map_err(|_| ErroRede::FormatoInvalido("erro serializando op de chat".into()))?,
    );
    if plaintext.len() > LIMITE_PLAINTEXT_OP_CHAT {
        return Err(ErroRede::FormatoInvalido(format!(
            "op de chat ({} bytes) excede o limite de {LIMITE_PLAINTEXT_OP_CHAT} bytes",
            plaintext.len()
        )));
    }
    let hmac_id = hmac_op_id(k_canal, &op.op_id);
    let cabecalho = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO,
        chave_versao: versao,
        key_id: key_id(k_canal),
        compressao: escolher_compressao(plaintext.len()),
        sinal_atencao: op_chat_requer_sinal_atencao(&envio),
        objeto_tag: tag,
    };
    let aad = AadObjeto {
        escopo_id: escopo_canal(canal_id),
        chave_versao: versao,
        tipo_objeto: TIPO_OBJETO_CHAT_OP.to_string(),
        id_objeto: hmac_id.clone(),
    };
    let envelope = cifrar_objeto(k_canal, &cabecalho, &aad, &plaintext)?;
    let device_pub = signing.verifying_key().to_bytes();
    let assinatura = signing
        .sign(&bytes_para_assinar_op_chat(canal_id, &hmac_id, op.seq, &tag, &envelope))
        .to_bytes()
        .to_vec();
    Ok((
        versao,
        OpCifradaP1 { op_id: hmac_id, seq: op.seq, device_pub, assinatura_ed25519: assinatura, envelope_cifrado: envelope },
    ))
}

/// Variante de [`selar_op_chat`] com padding AEAD determinístico em faixas (`VERSAO_FORMATO_PADDED`, M1).
pub fn selar_op_chat_padded(
    op: &ChatSyncOp,
    dono_id: &str,
    local_device_id: &str,
    anel: &AnelChavesRede,
    signing: &SigningKey,
) -> ResRede<(u32, OpCifradaP1)> {
    let canal_id = validar_id_canal(&op.canal_uuid)?;
    validar_campo(&op.op_id, "op_id")?;
    validar_campo(&op.hlc, "hlc")?;
    validar_campo(&op.tabela, "tabela")?;
    validar_campo(&op.entidade_uuid, "entidade_uuid")?;
    validar_campo(&op.device_id, "device_id")?;
    if op.seq <= 0 {
        return Err(ErroRede::FormatoInvalido(format!("seq da op de chat deve ser positivo, recebido {}", op.seq)));
    }
    let (versao, k_canal) = anel
        .k_canal_vigente(canal_id)
        .ok_or_else(|| ErroRede::Cripto(format!("K_canal vigente indisponível para o canal '{canal_id}'")))?;

    let mut envio = op.clone();
    normalizar_autoria_para_dono(&mut envio, local_device_id, dono_id);
    let tag = calcular_objeto_tag(k_canal, &op.tabela, &op.entidade_uuid);
    envio.objeto_tag = hex_minusculo(&tag);
    envio.chave_versao = i64::from(versao);
    envio.assinatura = None;

    let plaintext = Zeroizing::new(
        serde_json::to_vec(&envio)
            .map_err(|_| ErroRede::FormatoInvalido("erro serializando op de chat".into()))?,
    );
    if plaintext.len() > LIMITE_PLAINTEXT_OP_CHAT {
        return Err(ErroRede::FormatoInvalido(format!(
            "op de chat ({} bytes) excede o limite de {LIMITE_PLAINTEXT_OP_CHAT} bytes",
            plaintext.len()
        )));
    }
    let hmac_id = hmac_op_id(k_canal, &op.op_id);
    let cabecalho = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO_PADDED,
        chave_versao: versao,
        key_id: key_id(k_canal),
        compressao: escolher_compressao(plaintext.len()),
        sinal_atencao: op_chat_requer_sinal_atencao(&envio),
        objeto_tag: tag,
    };
    let aad = AadObjeto {
        escopo_id: escopo_canal(canal_id),
        chave_versao: versao,
        tipo_objeto: TIPO_OBJETO_CHAT_OP.to_string(),
        id_objeto: hmac_id.clone(),
    };
    let envelope = cifrar_objeto(k_canal, &cabecalho, &aad, &plaintext)?;
    let device_pub = signing.verifying_key().to_bytes();
    let assinatura = signing
        .sign(&bytes_para_assinar_op_chat(canal_id, &hmac_id, op.seq, &tag, &envelope))
        .to_bytes()
        .to_vec();
    Ok((
        versao,
        OpCifradaP1 { op_id: hmac_id, seq: op.seq, device_pub, assinatura_ed25519: assinatura, envelope_cifrado: envelope },
    ))
}

/// Uma op de chat decifrada e conferida.
#[derive(Clone, Debug)]
pub struct OpChatAberta {
    pub op: ChatSyncOp,
    pub chave_versao: u32,
    /// o cabeçalho autenticado pediu atenção e o conteúdo confere (pedido de ajuda sem resposta)
    pub sinal_atencao: bool,
}

#[derive(Debug)]
pub enum DecisaoOpChat {
    Valida(Box<OpChatAberta>),
    /// op de autor terceiro (retransmitida) que não vale mais: some sem derrubar o lote
    Descartar(String),
    /// fraude ou erro de quem enviou: o lote inteiro cai
    Abortar(ErroRede),
}

fn autor_fechado_valido(autor: &Autor, dono_id: &str) -> Result<(), ErroRede> {
    match autor.tipo.trim() {
        "humano" => {
            if autor.id == dono_id {
                Ok(())
            } else {
                Err(ErroRede::NaoAutorizado("autor humano da op de chat diverge do dono_id da rede".into()))
            }
        }
        "agente" => {
            if autor.id.trim().is_empty() {
                Err(ErroRede::NaoAutorizado("autor agente da op de chat sem id".into()))
            } else {
                Ok(())
            }
        }
        outro => Err(ErroRede::NaoAutorizado(format!("tipo de autor desconhecido na op de chat: '{outro}'"))),
    }
}

/// Os autores embutidos no payload valem as mesmas regras do `op.autor`; o que não é um autor é ignorado
/// aqui (o aplicador recusa o que estiver malformado).
fn autores_do_payload_validos(payload_json: &str, dono_id: &str) -> Result<(), ErroRede> {
    let Ok(p) = serde_json::from_str::<Value>(payload_json) else { return Ok(()) };
    for campo in ["autor_json", "criado_por_json", "encerrado_por_json"] {
        let Some(v) = p.get(campo) else { continue };
        let autor = match v {
            Value::String(s) if !s.trim().is_empty() => serde_json::from_str::<Autor>(s).ok(),
            Value::Object(_) => serde_json::from_value::<Autor>(v.clone()).ok(),
            _ => None,
        };
        if let Some(a) = autor {
            autor_fechado_valido(&a, dono_id)?;
        }
    }
    Ok(())
}

/// Abre e confere uma op recebida. Ver a documentação do módulo para as garantias.
#[allow(clippy::too_many_arguments)]
pub fn abrir_e_validar_op_chat_classificado(
    canal_uuid: &str,
    remetente_pub: &[u8; 32],
    op_cifrada: &OpCifradaP1,
    anel: &AnelChavesRede,
    estado: &EstadoConfianca,
    dono_id_esperado: &str,
    local_device_id: &str,
    agora_ms: i64,
) -> DecisaoOpChat {
    macro_rules! fatal {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(e) => return DecisaoOpChat::Abortar(e),
            }
        };
    }
    let canal_id = fatal!(validar_id_canal(canal_uuid));
    fatal!(validar_campo(&op_cifrada.op_id, "op_id"));
    if op_cifrada.seq <= 0 {
        return DecisaoOpChat::Abortar(ErroRede::FormatoInvalido(format!(
            "seq da op de chat deve ser positivo, recebido {}",
            op_cifrada.seq
        )));
    }
    if dono_id_esperado.trim().is_empty() {
        return DecisaoOpChat::Abortar(ErroRede::Invalido("dono_id_esperado não pode ser vazio".into()));
    }
    let agora_u64 = fatal!(
        u64::try_from(agora_ms).map_err(|_| ErroRede::Invalido(format!("agora_ms inválido: {agora_ms}")))
    );

    // 1. quem enviou é um Par ativo, e foi ele quem assinou
    let reg_remetente = fatal!(exigir_par_ativo(estado, remetente_pub, "remetente do chat"));
    if op_cifrada.device_pub != *remetente_pub {
        return DecisaoOpChat::Abortar(ErroRede::NaoAutorizado(
            "a op de chat veio assinada por um dispositivo diferente do remetente da conexão".into(),
        ));
    }

    // 2. cabeçalho e assinatura, antes de gastar com a decifragem
    let cab = fatal!(desserializar_cabecalho(&op_cifrada.envelope_cifrado));
    if !matches!(cab.compressao, Compressao::Nenhuma | Compressao::Deflate) {
        return DecisaoOpChat::Abortar(ErroRede::Cripto("compressão não suportada em op de chat".into()));
    }
    if cab.chave_versao == 0 {
        return DecisaoOpChat::Abortar(ErroRede::FormatoInvalido("chave_versao 0 inválida em op de chat".into()));
    }
    fatal!(verificar_assinatura_estrita(
        remetente_pub,
        &op_cifrada.assinatura_ed25519,
        &bytes_para_assinar_op_chat(
            canal_id,
            &op_cifrada.op_id,
            op_cifrada.seq,
            &cab.objeto_tag,
            &op_cifrada.envelope_cifrado
        ),
    ));

    // 3. decifra sob a K_canal da versão do cabeçalho
    let k_canal = fatal!(anel.k_canal_versao(canal_id, cab.chave_versao).ok_or_else(|| {
        ErroRede::Cripto(format!("K_canal v{} do canal '{canal_id}' indisponível", cab.chave_versao))
    }));
    let aad = AadObjeto {
        escopo_id: escopo_canal(canal_id),
        chave_versao: cab.chave_versao,
        tipo_objeto: TIPO_OBJETO_CHAT_OP.to_string(),
        id_objeto: op_cifrada.op_id.clone(),
    };
    let (cab_dec, plaintext_bruto) = fatal!(decifrar_objeto(
        k_canal,
        &aad,
        &op_cifrada.envelope_cifrado,
        LIMITE_PLAINTEXT_OP_CHAT
    ));
    let plaintext = Zeroizing::new(plaintext_bruto);

    // 4. a op e a sua consistência com o quadro
    let mut op: ChatSyncOp = fatal!(
        serde_json::from_slice(&plaintext)
            .map_err(|_| ErroRede::FormatoInvalido("JSON inválido em op de chat".into()))
    );
    fatal!(validar_campo(&op.op_id, "op.op_id"));
    fatal!(validar_campo(&op.hlc, "op.hlc"));
    fatal!(validar_campo(&op.tabela, "op.tabela"));
    fatal!(validar_campo(&op.entidade_uuid, "op.entidade_uuid"));
    fatal!(validar_campo(&op.device_id, "op.device_id"));
    if hmac_op_id(k_canal, &op.op_id) != op_cifrada.op_id {
        return DecisaoOpChat::Abortar(ErroRede::FormatoInvalido(
            "o identificador opaco da op de chat não confere com o op_id decifrado".into(),
        ));
    }
    if op.seq != op_cifrada.seq || op.seq <= 0 {
        return DecisaoOpChat::Abortar(ErroRede::FormatoInvalido(format!(
            "seq interno ({}) diverge do quadro ({})",
            op.seq, op_cifrada.seq
        )));
    }
    if id_canal(&op.canal_uuid) != canal_id {
        return DecisaoOpChat::Abortar(ErroRede::FormatoInvalido(
            "a op de chat pertence a outro canal que o do lote".into(),
        ));
    }
    if op.operacao != "upsert" {
        return DecisaoOpChat::Abortar(ErroRede::FormatoInvalido(format!(
            "operação '{}' desconhecida em op de chat",
            op.operacao
        )));
    }
    let tag_esperada = calcular_objeto_tag(k_canal, &op.tabela, &op.entidade_uuid);
    if cab_dec.objeto_tag != tag_esperada {
        return DecisaoOpChat::Abortar(ErroRede::FormatoInvalido(
            "objeto_tag do cabeçalho de chat diverge da entidade".into(),
        ));
    }

    // 5. o autor: o próprio remetente, ou um terceiro que ele retransmite
    // Um par remoto jamais pode emitir (nem retransmitir) uma op fingindo ser este próprio dispositivo.
    let local_pub = anel.device_ed25519_pub();
    let spoof_local = (!local_device_id.trim().is_empty() && op.device_id == local_device_id)
        || estado
            .dispositivos
            .get(&local_pub)
            .is_some_and(|r| r.device_id == op.device_id);
    if spoof_local {
        return DecisaoOpChat::Abortar(ErroRede::NaoAutorizado(
            "op de chat remota com device_id igual ao dispositivo local foi rejeitada".into(),
        ));
    }
    let escopo = escopo_canal(canal_id);
    let direto = op.device_id == reg_remetente.device_id;
    let reg_autor = if direto {
        Some(reg_remetente)
    } else {
        estado.dispositivos.values().find(|r| r.device_id == op.device_id)
    };
    let Some(reg_autor) = reg_autor else {
        return DecisaoOpChat::Descartar("autor terceiro ainda não consta no log de confiança".into());
    };
    let teto_seq = match autorizar_autor(estado, reg_autor, &escopo, cab.chave_versao) {
        Ok(t) => t,
        Err(e) if direto => return DecisaoOpChat::Abortar(e),
        Err(e) => return DecisaoOpChat::Descartar(format!("autor terceiro bloqueado pelo log: {e}")),
    };

    // 6. autoria fechada
    fatal!(autor_fechado_valido(&op.autor, dono_id_esperado));
    fatal!(autores_do_payload_validos(&op.payload_json, dono_id_esperado));

    // 7. relógio e teto de aposentadoria
    if let Err(e) = validar_hlc_remoto(&op.hlc, agora_u64) {
        let erro = ErroRede::Invalido(format!("HLC remoto rejeitado em op de chat: {e}"));
        return if direto { DecisaoOpChat::Abortar(erro) } else { DecisaoOpChat::Descartar(erro.to_string()) };
    }
    if direto
        && let Some(teto) = teto_seq
        && op.seq > teto
    {
        return DecisaoOpChat::Abortar(ErroRede::NaoAutorizado(format!(
            "op de chat de dispositivo aposentado excede o teto de seq ({} > {teto})",
            op.seq
        )));
    }

    let sinal_atencao = cab_dec.sinal_atencao && op_chat_requer_sinal_atencao(&op);
    op.objeto_tag = hex_minusculo(&cab_dec.objeto_tag);
    op.chave_versao = i64::from(cab.chave_versao);
    op.assinatura = Some(op_cifrada.assinatura_ed25519.clone());
    DecisaoOpChat::Valida(Box::new(OpChatAberta { op, chave_versao: cab.chave_versao, sinal_atencao }))
}

/// Como [`abrir_e_validar_op_chat_classificado`], com o descarte virando erro.
#[allow(clippy::too_many_arguments)]
pub fn abrir_e_validar_op_chat(
    canal_uuid: &str,
    remetente_pub: &[u8; 32],
    op_cifrada: &OpCifradaP1,
    anel: &AnelChavesRede,
    estado: &EstadoConfianca,
    dono_id_esperado: &str,
    local_device_id: &str,
    agora_ms: i64,
) -> ResRede<OpChatAberta> {
    match abrir_e_validar_op_chat_classificado(
        canal_uuid,
        remetente_pub,
        op_cifrada,
        anel,
        estado,
        dono_id_esperado,
        local_device_id,
        agora_ms,
    ) {
        DecisaoOpChat::Valida(a) => Ok(*a),
        DecisaoOpChat::Descartar(m) => Err(ErroRede::NaoAutorizado(m)),
        DecisaoOpChat::Abortar(e) => Err(e),
    }
}

// ---------- lote ----------

/// Lote de ops de chat trafegado em [`MensagemP1::ChatOpsLote`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LoteChat {
    pub canal_uuid: String,
    pub chave_versao: u32,
    pub seq_inicio: i64,
    pub seq_fim: i64,
    pub mais_disponiveis: bool,
    pub ops: Vec<OpCifradaP1>,
}

impl From<LoteChat> for MensagemP1 {
    fn from(l: LoteChat) -> Self {
        MensagemP1::ChatOpsLote {
            canal_uuid: l.canal_uuid,
            chave_versao: l.chave_versao,
            seq_inicio: l.seq_inicio,
            seq_fim: l.seq_fim,
            mais_disponiveis: l.mais_disponiveis,
            ops: l.ops,
        }
    }
}

/// Limites anti-DoS, conferidos antes de decifrar qualquer coisa.
pub fn validar_limites_lote_chat(lote: &LoteChat) -> ResRede<()> {
    if lote.ops.len() > MAX_OPS_POR_LOTE {
        return Err(ErroRede::FormatoInvalido(format!(
            "lote de chat excede o limite de operações: {} > {MAX_OPS_POR_LOTE}",
            lote.ops.len()
        )));
    }
    if lote.ops.len() == 1 {
        let tam = lote.ops[0].envelope_cifrado.len();
        if tam > MAX_BYTES_OP_UNICA_CIFRADA {
            return Err(ErroRede::FormatoInvalido(format!(
                "lote de chat com 1 operação excede o limite de bytes cifrados: {tam} > {MAX_BYTES_OP_UNICA_CIFRADA}"
            )));
        }
    } else {
        let mut total = 0usize;
        for op in &lote.ops {
            total = total.saturating_add(op.envelope_cifrado.len());
            if total > MAX_BYTES_LOTE_CIFRADO {
                return Err(ErroRede::FormatoInvalido(format!(
                    "lote de chat excede o limite de bytes cifrados: {total} > {MAX_BYTES_LOTE_CIFRADO}"
                )));
            }
        }
    }
    if !lote.ops.is_empty() && (lote.seq_inicio <= 0 || lote.seq_fim < lote.seq_inicio) {
        return Err(ErroRede::FormatoInvalido(format!(
            "intervalo de seq inválido no lote de chat: {}..={}",
            lote.seq_inicio, lote.seq_fim
        )));
    }
    Ok(())
}

fn erro_banco(e: Erro) -> ErroRede {
    ErroRede::Banco(e.to_string())
}

/// Lê e sela o próximo lote de um canal para o par: ops com `seq > desde_seq` que o par não escreveu.
/// Devolve o lote (ou `None`) e até onde varreu (ops do próprio par também avançam o cursor).
pub fn ler_lote_chat_para_peer(
    c: &Connection,
    ctx: &CtxChat,
    canal_uuid: &str,
    desde_seq: i64,
) -> ResRede<(Option<LoteChat>, i64)> {
    let canal_id = validar_id_canal(canal_uuid)?;
    if ctx.canal_sem_envelope_vigente(canal_id) {
        return Err(ErroRede::Cripto(format!(
            "canal '{canal_id}' sem envelope vigente após revogação legada; envio recusado até rotação"
        )));
    }
    let (versao, _) = ctx
        .anel
        .k_canal_vigente(canal_id)
        .ok_or_else(|| ErroRede::Cripto(format!("K_canal vigente indisponível para o canal '{canal_id}'")))?;

    let mut cursor = desde_seq.max(0);
    let mut varrido = cursor;
    let mut cifradas: Vec<OpCifradaP1> = Vec::new();
    let mut bytes = 0usize;
    let mut mais = false;
    let mut erro_recuperavel: Option<ErroRede> = None;

    'externo: loop {
        let janela = chat_sync::listar_ops_canal_desde(c, canal_id, cursor, MAX_OPS_POR_LOTE as i64 + 1)
            .map_err(erro_banco)?;
        if janela.is_empty() {
            break;
        }
        let ha_mais = janela.len() > MAX_OPS_POR_LOTE;
        for op in janela.into_iter().take(MAX_OPS_POR_LOTE) {
            cursor = op.seq;
            // o que o par escreveu não volta para ele
            if op.device_id == ctx.par_device_id {
                varrido = op.seq;
                continue;
            }
            let selada = match selar_op_chat(&op, &ctx.dono_id, &ctx.local_device_id, &ctx.anel, &ctx.signing) {
                Ok((_, s)) => s,
                Err(ErroRede::FormatoInvalido(_)) => {
                    // não cabe ou é inválida: não volta a travar o canal
                    varrido = op.seq;
                    continue;
                }
                Err(e) => {
                    // esta op fica para a próxima rodada
                    erro_recuperavel = Some(e);
                    break 'externo;
                }
            };
            let tam = selada.envelope_cifrado.len();
            if tam > MAX_BYTES_OP_UNICA_CIFRADA {
                varrido = op.seq;
                continue;
            }
            if !cifradas.is_empty()
                && (cifradas.len() >= MAX_OPS_POR_LOTE || bytes.saturating_add(tam) > MAX_BYTES_LOTE_CIFRADO)
            {
                mais = true;
                break 'externo;
            }
            bytes = bytes.saturating_add(tam);
            varrido = op.seq;
            cifradas.push(selada);
            if cifradas.len() >= MAX_OPS_POR_LOTE || bytes > MAX_BYTES_LOTE_CIFRADO {
                mais = true;
                break 'externo;
            }
        }
        if !ha_mais {
            break;
        }
    }

    if cifradas.is_empty() {
        return match erro_recuperavel {
            Some(e) => Err(e),
            None => Ok((None, varrido)),
        };
    }
    let seq_inicio = cifradas[0].seq;
    Ok((
        Some(LoteChat { canal_uuid: canal_id.to_string(), chave_versao: versao, seq_inicio, seq_fim: varrido, mais_disponiveis: mais, ops: cifradas }),
        varrido,
    ))
}

// ---------- o que o banco do chat guarda do sync ----------

fn meta_chat(c: &Connection, chave: &str) -> String {
    c.query_row("SELECT valor FROM chat_meta WHERE chave = ?", [chave], |r| r.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// O maior `seq` do canal que cabe ao par (as ops dele não contam).
fn max_seq_para_peer(c: &Connection, canal_id: &str, peer_device_id: &str) -> Res<i64> {
    Ok(c.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM chat_sync_ops WHERE canal_uuid = ? AND device_id <> ?",
        [canal_id, peer_device_id],
        |r| r.get(0),
    )?)
}

fn contar_pendentes_para_peer(c: &Connection, canal_id: &str, peer_device_id: &str, apos_seq: i64) -> Res<u64> {
    let n: i64 = c.query_row(
        "SELECT COUNT(*) FROM chat_sync_ops WHERE canal_uuid = ?1 AND seq > ?2 AND device_id <> ?3",
        rusqlite::params![canal_id, apos_seq, peer_device_id],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as u64)
}

fn contar_inbox(c: &Connection) -> u64 {
    c.query_row("SELECT COUNT(*) FROM chat_sync_inbox", [], |r| r.get::<_, i64>(0)).unwrap_or(0).max(0) as u64
}

/// Confere a encarnação do par: se mudou (o banco dele foi refeito), o que sabíamos dele zera.
/// `true` quando zerou. Encarnação vazia (par antigo) não diz nada.
fn conferir_encarnacao(c: &Connection, peer_device_id: &str, canal_id: &str, encarnacao_rem: &str) -> Res<bool> {
    let enc = encarnacao_rem.trim();
    if enc.is_empty() {
        return Ok(false);
    }
    let mut wm = chat_sync::ler_watermark_chat(c, peer_device_id, canal_id)?;
    if wm.encarnacao_remota == enc {
        return Ok(false);
    }
    let primeira_vez = wm.encarnacao_remota.is_empty();
    wm.encarnacao_remota = enc.to_string();
    if !primeira_vez {
        wm.ultimo_seq_enviado = 0;
        wm.ultimo_seq_recebido = 0;
    }
    chat_sync::gravar_watermark_chat(c, peer_device_id, canal_id, &wm)?;
    Ok(!primeira_vez)
}

fn gravar_enviado(c: &Connection, peer_device_id: &str, canal_id: &str, ate_seq: i64) -> Res<WatermarkChat> {
    let mut wm = chat_sync::ler_watermark_chat(c, peer_device_id, canal_id)?;
    if ate_seq > wm.ultimo_seq_enviado {
        wm.ultimo_seq_enviado = ate_seq;
        chat_sync::gravar_watermark_chat(c, peer_device_id, canal_id, &wm)?;
    }
    Ok(wm)
}

fn travar(rt: &Mutex<EstadoSyncChatRuntime>) -> std::sync::MutexGuard<'_, EstadoSyncChatRuntime> {
    rt.lock().unwrap_or_else(|e| e.into_inner())
}

/// O canal existe aqui mas não sai da máquina (`privado_local`): a lista de sincronizáveis já o deixou de fora.
fn canal_e_privado_aqui(c: &Connection, canal_id: &str) -> Res<bool> {
    let existe: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM canais WHERE uuid = ?)", [canal_id], |r| r.get(0))?;
    Ok(existe)
}

/// Os canais que este nó sincroniza com o par: os que existem no diário local e têm `K_canal` vigente.
fn canais_sincronizaveis(c: &Connection, anel: &AnelChavesRede, filtro: Option<&str>) -> Res<Vec<String>> {
    let filtro = filtro.map(id_canal);
    Ok(chat_sync::listar_canais_sincronizaveis(c)?
        .into_iter()
        .map(|u| id_canal(&u).to_string())
        .filter(|id| filtro.is_none_or(|f| f == id))
        .filter(|id| anel.k_canal_vigente(id).is_some())
        .collect())
}

// ---------- o protocolo: pedido, resposta, lote, ack ----------

/// A resposta a um `ChatWatermarksPedido` e, se há o que mandar de volta, o pedido reverso.
pub struct RespostaChatWatermarks {
    pub resposta: MensagemP1,
    pub pedido_reverso: Option<MensagemP1>,
}

fn pedido_de(c: &Connection, canal_id: &str) -> Res<MensagemP1> {
    Ok(MensagemP1::ChatWatermarksPedido {
        canal_uuid: canal_id.to_string(),
        meu_max_seq_local: chat_sync::max_seq_canal(c, canal_id)?,
        meu_ultimo_hlc: meta_chat(c, "ultimo_hlc"),
        poda_epoca: meta_chat(c, "poda_epoca").parse().unwrap_or(1),
        poda_cutoff_hlc: meta_chat(c, "poda_cutoff_hlc"),
        encarnacao_id: meta_chat(c, "encarnacao_id"),
    })
}

/// Os `ChatWatermarksPedido` de todos os canais sincronizáveis (ou de um) para o par.
pub fn montar_pedidos_watermarks(
    rt: &Mutex<EstadoSyncChatRuntime>,
    ctx: &CtxChat,
    filtro_canal: Option<&str>,
) -> ResRede<Vec<MensagemP1>> {
    let acesso = travar(rt).acesso();
    let canais_e_pedidos = acesso
        .com(|c| {
            let mut v = Vec::new();
            let mut canais = canais_sincronizaveis(c, &ctx.anel, filtro_canal)?;
            // um canal cuja chave já chegou pelo catálogo mas que ainda não existe aqui (criado no outro computador)
            // também se pergunta: é assim que o primeiro lote dele chega
            let filtro = filtro_canal.map(id_canal);
            for id in ctx.anel.k_canal.keys() {
                if filtro.is_none_or(|f| f == id) && !canais.iter().any(|c| c == id) && !canal_e_privado_aqui(c, id)? {
                    canais.push(id.clone());
                }
            }
            for canal in canais {
                v.push((canal.clone(), pedido_de(c, &canal)?));
            }
            Ok(v)
        })
        .map_err(erro_banco)?;
    let mut g = travar(rt);
    Ok(canais_e_pedidos
        .into_iter()
        .map(|(canal, pedido)| {
            g.marcar_pedido(ctx.par_pub, &canal);
            pedido
        })
        .collect())
}

/// O par pergunta onde estamos num canal: respondemos com o que temos dele e, se temos o que mandar, pedimos o dele.
pub fn tratar_watermarks_pedido(
    rt: &Mutex<EstadoSyncChatRuntime>,
    ctx: &CtxChat,
    canal_uuid: &str,
    encarnacao_rem: &str,
) -> ResRede<RespostaChatWatermarks> {
    let canal_id = validar_id_canal(canal_uuid)?.to_string();
    let ausente = |enc: String| RespostaChatWatermarks {
        resposta: MensagemP1::ChatWatermarksResposta {
            canal_uuid: canal_id.clone(),
            seq_alvo_congelado: 0,
            ultimo_seq_que_tenho_de_ti: 0,
            poda_epoca: 0,
            poda_cutoff_hlc: String::new(),
            precisa_rebase: false,
            canal_ausente: true,
            encarnacao_id: enc,
        },
        pedido_reverso: None,
    };
    if ctx.anel.k_canal_vigente(&canal_id).is_none() {
        return Ok(ausente(String::new()));
    }
    // quem pergunta por um canal tem a chave dele
    travar(rt).par_tem_canal(ctx.par_pub, &canal_id, true);
    let acesso = travar(rt).acesso();
    let par_device_id = ctx.par_device_id.clone();
    let (resposta_dados, zerou) = acesso
        .com(|c| {
            let zerou = conferir_encarnacao(c, &par_device_id, &canal_id, encarnacao_rem)?;
            let wm = chat_sync::ler_watermark_chat(c, &par_device_id, &canal_id)?;
            let alvo = max_seq_para_peer(c, &canal_id, &par_device_id)?;
            let pendentes = contar_pendentes_para_peer(c, &canal_id, &par_device_id, wm.ultimo_seq_enviado)?;
            let pedido = pedido_de(c, &canal_id)?;
            Ok(((alvo, wm, pendentes, pedido), zerou))
        })
        .map_err(erro_banco)?;
    let (alvo, wm, pendentes, pedido) = resposta_dados;
    let (enc_local, poda_epoca, poda_cutoff) = match &pedido {
        MensagemP1::ChatWatermarksPedido { encarnacao_id, poda_epoca, poda_cutoff_hlc, .. } => {
            (encarnacao_id.clone(), *poda_epoca, poda_cutoff_hlc.clone())
        }
        _ => (String::new(), 1, String::new()),
    };
    let mut g = travar(rt);
    if zerou {
        g.liberar_em_voo(&ctx.par_pub, &canal_id);
    }
    g.registrar_pendencias(ctx.par_pub, &canal_id, pendentes);
    let ja_em_voo = g.em_voo_de(&ctx.par_pub, &canal_id).is_some();
    // pedimos o dele só se temos o que mandar, o canal não está aguardando rotação pós-revogação,
    // não há lote em voo e não há pedido nosso em aberto
    let reverso = (!ctx.canal_sem_envelope_vigente(&canal_id)
        && alvo > wm.ultimo_seq_enviado
        && !ja_em_voo
        && g.marcar_pedido(ctx.par_pub, &canal_id))
    .then_some(pedido);
    Ok(RespostaChatWatermarks {
        resposta: MensagemP1::ChatWatermarksResposta {
            canal_uuid: canal_id.clone(),
            seq_alvo_congelado: alvo,
            ultimo_seq_que_tenho_de_ti: wm.ultimo_seq_recebido,
            poda_epoca,
            poda_cutoff_hlc: poda_cutoff,
            precisa_rebase: false,
            canal_ausente: false,
            encarnacao_id: enc_local,
        },
        pedido_reverso: reverso,
    })
}

/// O par respondeu: mandamos o lote a partir do que ele diz ter de nós.
pub fn tratar_watermarks_resposta(
    rt: &Mutex<EstadoSyncChatRuntime>,
    ctx: &CtxChat,
    canal_uuid: &str,
    ultimo_seq_que_tenho_de_ti: i64,
    canal_ausente: bool,
    encarnacao_rem: &str,
) -> ResRede<Option<LoteChat>> {
    let canal_id = validar_id_canal(canal_uuid)?.to_string();
    {
        let mut g = travar(rt);
        g.desmarcar_pedido(&ctx.par_pub, &canal_id);
        g.par_tem_canal(ctx.par_pub, &canal_id, !canal_ausente);
        if canal_ausente {
            g.liberar_em_voo(&ctx.par_pub, &canal_id);
            g.registrar_pendencias(ctx.par_pub, &canal_id, 0);
            return Ok(None);
        }
    }
    if ctx.anel.k_canal_vigente(&canal_id).is_none() || ctx.canal_sem_envelope_vigente(&canal_id) {
        return Ok(None);
    }
    let acesso = travar(rt).acesso();
    let par_device_id = ctx.par_device_id.clone();
    let zerou = acesso
        .com(|c| {
            let zerou = conferir_encarnacao(c, &par_device_id, &canal_id, encarnacao_rem)?;
            if !zerou {
                gravar_enviado(c, &par_device_id, &canal_id, ultimo_seq_que_tenho_de_ti)?;
            }
            Ok(zerou)
        })
        .map_err(erro_banco)?;
    let desde = if zerou { 0 } else { ultimo_seq_que_tenho_de_ti.max(0) };
    if zerou {
        travar(rt).liberar_em_voo(&ctx.par_pub, &canal_id);
    }
    montar_e_reservar_lote(rt, ctx, &canal_id, desde)
}

/// Reserva o envio, monta o lote e anota o que ficou pendente. `None`: nada a mandar (ou já há lote em voo).
fn montar_e_reservar_lote(
    rt: &Mutex<EstadoSyncChatRuntime>,
    ctx: &CtxChat,
    canal_id: &str,
    desde: i64,
) -> ResRede<Option<LoteChat>> {
    if !travar(rt).reservar(ctx.par_pub, canal_id, desde) {
        return Ok(None);
    }
    let acesso = travar(rt).acesso();
    let lido = acesso.com(|c| {
        let (lote, varrido) = match ler_lote_chat_para_peer(c, ctx, canal_id, desde) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };
        // nada para mandar: o que se varreu (ops do próprio par) já conta como enviado
        if lote.is_none() && varrido > desde {
            gravar_enviado(c, &ctx.par_device_id, canal_id, varrido)?;
        }
        let ate = lote.as_ref().map_or(varrido.max(desde), |_| desde);
        let pendentes = contar_pendentes_para_peer(c, canal_id, &ctx.par_device_id, ate)?;
        Ok(Ok((lote, pendentes)))
    });
    let mut g = travar(rt);
    match lido {
        Ok(Ok((Some(lote), pendentes))) => {
            g.confirmar(ctx.par_pub, canal_id, lote.seq_fim);
            g.registrar_pendencias(ctx.par_pub, canal_id, pendentes);
            Ok(Some(lote))
        }
        Ok(Ok((None, pendentes))) => {
            g.desfazer_reserva(ctx.par_pub, canal_id);
            g.registrar_pendencias(ctx.par_pub, canal_id, pendentes);
            Ok(None)
        }
        Ok(Err(e)) => {
            g.desfazer_reserva(ctx.par_pub, canal_id);
            Err(e)
        }
        Err(e) => {
            g.desfazer_reserva(ctx.par_pub, canal_id);
            Err(erro_banco(e))
        }
    }
}

/// O que um lote recebido deixou: a resposta ao par e o que a tela e o resto da rede precisam saber.
pub struct EfeitoLoteChat {
    pub ack: MensagemP1,
    pub canais_afetados: Vec<String>,
    pub sinais: Vec<EventoSinalAtencao>,
    pub aplicadas: u32,
    pub descartadas: u32,
}

/// Recebe um lote do par: confere tudo, grava (de forma 100% passiva) e responde com o ack.
pub fn tratar_ops_lote(
    rt: &Mutex<EstadoSyncChatRuntime>,
    ctx: &CtxChat,
    lote: &LoteChat,
) -> ResRede<EfeitoLoteChat> {
    let canal_id = validar_id_canal(&lote.canal_uuid)?.to_string();
    validar_limites_lote_chat(lote)?;
    let agora = i64::try_from(agora_ms()).unwrap_or(i64::MAX);

    let mut abertas: Vec<OpChatAberta> = Vec::with_capacity(lote.ops.len());
    let mut descartadas = 0u32;
    for oc in &lote.ops {
        match abrir_e_validar_op_chat_classificado(
            &canal_id,
            &ctx.par_pub,
            oc,
            &ctx.anel,
            &ctx.estado,
            &ctx.dono_id,
            &ctx.local_device_id,
            agora,
        ) {
            DecisaoOpChat::Valida(a) => abertas.push(*a),
            DecisaoOpChat::Descartar(_) => descartadas += 1,
            DecisaoOpChat::Abortar(e) => return Err(e),
        }
    }

    let acesso = travar(rt).acesso();
    let par_device_id = ctx.par_device_id.clone();
    let local = ctx.local_device_id.clone();
    let seq_fim = lote.seq_fim;
    let (res, sinais, inbox, ultimo_hlc) = acesso
        .com(|c| {
            // sinal de atenção só para o que é novo: a op repetida não toca de novo
            let mut sinais = Vec::new();
            for a in abertas.iter().filter(|a| a.sinal_atencao) {
                let ja_tem: bool = c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM chat_sync_ops WHERE op_id = ?)",
                    [&a.op.op_id],
                    |r| r.get(0),
                )?;
                if !ja_tem {
                    sinais.push(EventoSinalAtencao {
                        tipo: TipoSinalAtencao::PedidoAjudaChat,
                        workspace_id: None,
                        entidade_uuid: Some(a.op.entidade_uuid.clone()),
                        resumo: "Um agente pediu ajuda no chat".into(),
                        criado_em: db::agora(),
                    });
                }
            }
            let ops: Vec<ChatSyncOp> = abertas.iter().map(|a| a.op.clone()).collect();
            let ultimo_hlc = ops.iter().map(|o| o.hlc.as_str()).max().unwrap_or_default().to_string();
            let res: ResultadoAplicacaoChat = chat_sync::aplicar_lote_remoto(c, &local, &par_device_id, &ops)?;
            // o que ele nos mandou até aqui (na numeração dele)
            let mut wm = chat_sync::ler_watermark_chat(c, &par_device_id, &canal_id)?;
            if seq_fim > wm.ultimo_seq_recebido {
                wm.ultimo_seq_recebido = seq_fim;
                chat_sync::gravar_watermark_chat(c, &par_device_id, &canal_id, &wm)?;
            }
            Ok((res, sinais, contar_inbox(c), ultimo_hlc))
        })
        .map_err(erro_banco)?;
    {
        let mut g = travar(rt);
        g.inbox = inbox;
        g.par_tem_canal(ctx.par_pub, &canal_id, true);
    }
    // a tela reage ao que chegou; o chat.db já foi solto aqui
    avisar_tela_de_mudanca_remota(&res.canais_afetados);

    let ack = MensagemP1::ChatAck {
        canal_uuid: canal_id,
        ate_seq: seq_fim,
        ultimo_hlc,
        aplicadas: res.aplicadas,
        enfileiradas_inbox: res.enfileiradas_inbox,
    };
    Ok(EfeitoLoteChat {
        ack,
        canais_afetados: res.canais_afetados,
        sinais,
        aplicadas: res.aplicadas,
        descartadas,
    })
}

/// A parte do tratamento do lote que mexe na tela. Roda fora do banco, ainda em `spawn_blocking`.
pub fn avisar_tela_de_mudanca_remota(canais_afetados: &[String]) {
    if !canais_afetados.is_empty() {
        dominio::notificar_mudanca_remota(canais_afetados);
    }
}

/// O par confirmou o lote: anotamos e mandamos o próximo, se há.
pub fn tratar_ack(
    rt: &Mutex<EstadoSyncChatRuntime>,
    ctx: &CtxChat,
    canal_uuid: &str,
    ate_seq: i64,
) -> ResRede<Option<LoteChat>> {
    let canal_id = validar_id_canal(canal_uuid)?.to_string();
    let acesso = travar(rt).acesso();
    let par_device_id = ctx.par_device_id.clone();
    acesso
        .com(|c| {
            gravar_enviado(c, &par_device_id, &canal_id, ate_seq)?;
            Ok(())
        })
        .map_err(erro_banco)?;
    travar(rt).liberar_em_voo(&ctx.par_pub, &canal_id);
    if ctx.canal_sem_envelope_vigente(&canal_id) {
        return Ok(None);
    }
    montar_e_reservar_lote(rt, ctx, &canal_id, ate_seq.max(0))
}

/// O que empurrar a um par: os lotes dos canais em que ele já provou ter a chave e, para os outros (um canal
/// novo cuja `K_canal` ainda viaja pelo catálogo), o pedido de watermarks que abre a conversa.
pub struct PushChat {
    pub lotes: Vec<LoteChat>,
    pub pedidos: Vec<MensagemP1>,
}

/// Empurra o que há de novo (de um canal, ou de todos) para o par, sem esperar pergunta. A partir do que o
/// par já confirmou; quem já tem lote em voo espera o ack. Um canal em que o par ainda não provou ter a chave
/// não recebe lote (ele não conseguiria abri-lo): recebe só o pedido de watermarks, e o par responde
/// `canal_ausente` até a chave chegar.
pub fn coletar_lotes_push(
    rt: &Mutex<EstadoSyncChatRuntime>,
    ctx: &CtxChat,
    filtro_canal: Option<&str>,
) -> ResRede<PushChat> {
    let acesso = travar(rt).acesso();
    let par_device_id = ctx.par_device_id.clone();
    let (canais_desde, canais_a_apresentar) = {
        let conhecidos: HashSet<String> = {
            let g = travar(rt);
            canais_do_par_de(&g, &ctx.par_pub)
        };
        let conhecidos = &conhecidos;
        acesso
            .com(|c| {
                let mut v = Vec::new();
                let mut novos = Vec::new();
                for canal in canais_sincronizaveis(c, &ctx.anel, filtro_canal)? {
                    if ctx.canal_sem_envelope_vigente(&canal) {
                        continue;
                    }
                    let wm = chat_sync::ler_watermark_chat(c, &par_device_id, &canal)?;
                    if conhecidos.contains(&canal) {
                        v.push((canal, wm.ultimo_seq_enviado));
                    } else if max_seq_para_peer(c, &canal, &par_device_id)? > wm.ultimo_seq_enviado {
                        novos.push((canal.clone(), pedido_de(c, &canal)?));
                    }
                }
                Ok((v, novos))
            })
            .map_err(erro_banco)?
    };
    let mut lotes = Vec::new();
    for (canal, desde) in canais_desde {
        match montar_e_reservar_lote(rt, ctx, &canal, desde) {
            Ok(Some(l)) => lotes.push(l),
            Ok(None) => {}
            // um canal sem chave utilizável não trava os demais
            Err(ErroRede::Cripto(_)) => {}
            Err(e) => return Err(e),
        }
    }
    let mut g = travar(rt);
    let pedidos = canais_a_apresentar
        .into_iter()
        .filter_map(|(canal, pedido)| g.marcar_pedido(ctx.par_pub, &canal).then_some(pedido))
        .collect();
    Ok(PushChat { lotes, pedidos })
}

fn canais_do_par_de(g: &EstadoSyncChatRuntime, par: &[u8; 32]) -> HashSet<String> {
    g.canais_do_par.iter().filter(|(p, _)| p == par).map(|(_, c)| c.clone()).collect()
}

/// Os canais sincronizáveis (customizados ou diretas) que este nó ainda não tem `K_canal` para: o admin os cria.
/// `geral` e `diretorio` ficam de fora: a semente deles é o bootstrap da rede (`semear_canais_padrao`).
pub fn canais_sem_chave(rt: &Mutex<EstadoSyncChatRuntime>, anel: &AnelChavesRede) -> ResRede<Vec<String>> {
    let acesso = travar(rt).acesso();
    acesso
        .com(|c| {
            Ok(chat_sync::listar_canais_sincronizaveis(c)?
                .into_iter()
                .map(|u| id_canal(&u).to_string())
                .filter(|id| id != chat_sync::CANAL_GERAL_UUID && id != chat_sync::ESCOPO_DIRETORIO)
                .filter(|id| anel.k_canal_vigente(id).is_none())
                .collect())
        })
        .map_err(erro_banco)
}

// ---------- RPC chat.chamar ----------

/// O que o gerente sabe do par e da bancada ao receber `chat.chamar`.
pub struct AmbienteRpcChat<'a> {
    pub papel: PapelDispositivo,
    pub par_pub: [u8; 32],
    pub par_device_id: &'a str,
    /// kill-switch local (`controle_remoto_bloqueado`)
    pub controle_remoto_bloqueado: bool,
    pub workspaces_autorizados: &'a [String],
    /// onde a bancada está neste computador (`None`: não está sincronizada aqui)
    pub workspace_caminho: Option<String>,
    /// a bancada está habilitada para sync neste computador
    pub workspace_habilitado: bool,
    /// a bancada é privada ou oculta aqui
    pub workspace_privado: bool,
    pub local: &'a DeviceLocal,
}

/// Os campos de `MensagemRpc::ChatChamar`.
pub struct PedidoChatChamar<'a> {
    pub request_uuid: &'a str,
    pub canal_uuid: &'a str,
    pub mensagem_uuid: &'a str,
    pub chamado_uuid: &'a str,
    pub agente_uuid: &'a str,
    pub workspace_id: &'a str,
    pub conversa_uuid: &'a str,
    pub geracao_esperada: u64,
    pub licenca: LicencaRemota,
}

/// O nome da ação na tabela de idempotência `conversa_rpc_requests`.
pub const ACAO_CHAT_CHAMAR: &str = "chat_chamar";

fn resp_chat(request_uuid: &str, ok: bool, codigo: Option<&str>, erro: Option<String>, duplicata: bool) -> ChatChamarResp {
    ChatChamarResp {
        request_uuid: request_uuid.to_string(),
        ok,
        codigo: codigo.map(String::from),
        erro,
        duplicata,
    }
}

/// Decide e executa um `chat.chamar` recebido. **Bloqueia** (abre bancada e chat): só em `spawn_blocking`.
///
/// Ordem das travas: kill-switch e papel (política anti-RCE), bancada sincronizada, autorizada e não
/// privada, conversa local com o Bastão desta máquina na geração esperada, o agente ser mesmo o da
/// conversa, reserva durável do `request_uuid` e só então a execução.
pub fn executar_chat_chamar(amb: &AmbienteRpcChat<'_>, ped: &PedidoChatChamar<'_>) -> ChatChamarResp {
    let req = ped.request_uuid;
    let nega = |codigo: &str, erro: String| resp_chat(req, false, Some(codigo), Some(erro), false);

    // 1 e 2. kill-switch e papel: só um Par (nunca Companion nem Librarian), pela política única do RPC
    let ctx_pol = ContextoPoliticaRpc {
        papel_autenticado: amb.papel,
        par_pub_tls: amb.par_pub,
        controle_remoto_bloqueado: amb.controle_remoto_bloqueado,
        workspaces_autorizados: amb.workspaces_autorizados,
        companion_permitido: false,
        agora_unix: i64::try_from(agora_ms() / 1000).unwrap_or(0),
        sha256_comando_real: None,
        tipo_opcao_permissao: None,
        spec_pergunta_pendente: None,
        chave_p256_pinada: None,
    };
    if let Err(neg) = validar_politica_rpc(&ctx_pol, OperacaoPoliticaRpc::ChatChamar { workspace_id: ped.workspace_id }) {
        return nega(neg.codigo, neg.motivo);
    }
    if amb.papel != PapelDispositivo::Par {
        return nega("papel_nao_autorizado", "só um Par do mesmo dono pode chamar agente".into());
    }
    if req.trim().is_empty() || ped.conversa_uuid.trim().is_empty() || ped.agente_uuid.trim().is_empty() {
        return nega("invalido", "request_uuid, conversa_uuid e agente_uuid são obrigatórios".into());
    }

    // 3. a bancada: sincronizada aqui, autorizada para o par e pública
    let Some(caminho) = amb.workspace_caminho.as_deref() else {
        return nega("bancada_nao_encontrada", format!("bancada '{}' não encontrada", ped.workspace_id));
    };
    if !amb.workspaces_autorizados.iter().any(|b| b == ped.workspace_id) {
        return nega("bancada_nao_autorizada", format!("o par não está autorizado para a bancada '{}'", ped.workspace_id));
    }
    if !amb.workspace_habilitado || amb.workspace_privado {
        return nega("bancada_privada", "a bancada é privada ou não está sincronizada neste computador".into());
    }
    let conn = match crate::db::abrir_conexao_sync(&crate::workspace::banco_da(caminho), amb.local) {
        Ok(c) => c,
        Err(e) => return nega("erro_interno", e.to_string()),
    };
    let somente_local = conn
        .query_row("SELECT valor FROM sync_meta WHERE chave = 'rede_somente_local'", [], |r| r.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .is_some_and(|v| v.trim() == "1");
    if somente_local {
        return nega("bancada_privada", "a bancada só existe neste computador".into());
    }

    // 4. a conversa: existe aqui, com o Bastão desta máquina, na geração esperada
    let conv_id = match crate::conversa::banco::conversa_id_por_uuid(&conn, ped.conversa_uuid) {
        Ok(Some(id)) => id,
        Ok(None) => return nega("conversa_nao_encontrada", format!("conversa '{}' não encontrada", ped.conversa_uuid)),
        Err(e) => return nega("erro_interno", e.to_string()),
    };
    let (linha, _) = match crate::conversa::resumo_para_rpc(caminho, conv_id) {
        Ok(v) => v,
        Err(e) => return nega("erro_interno", e),
    };
    let sem_bastao = || nega("nao_eh_mandatario", "este dispositivo não detém o bastão desta conversa".into());
    if !crate::conversa::banco::eh_mandatario_local(&linha, &amb.local.device_id) {
        return sem_bastao();
    }
    if let Ok(raiz_id) = crate::conversa::banco::raiz_da_arvore(&conn, conv_id)
        && raiz_id != conv_id
        && let Ok(raiz) = crate::conversa::banco::ler(&conn, raiz_id)
        && !crate::conversa::banco::eh_mandatario_local(&raiz, &amb.local.device_id)
    {
        return sem_bastao();
    }
    if i64::try_from(ped.geracao_esperada).ok() != Some(linha.mandatario_geracao) {
        return nega(
            "geracao_divergente",
            format!("geração esperada {} diverge da geração atual {}", ped.geracao_esperada, linha.mandatario_geracao),
        );
    }

    // 5. agente, canal e mensagem já existem no chat local (e o agente pertence a esta conversa/bancada)
    //    Conferimos ANTES de gravar a reserva durável para que `nao_encontrado` transitório
    //    (mensagem/canal ainda chegando pelo P1) permita retry com o mesmo `request_uuid`.
    enum PreCondicaoChat {
        Ok,
        AgenteDivergente,
        NaoEncontrado(String),
    }
    let pre = chat_banco::com_sem_sync(|c| {
        let agente_ok: Option<bool> = c
            .query_row(
                "SELECT bancada_id = ?2 AND conversa_uuid = ?3 FROM agentes WHERE uuid = ?1",
                [ped.agente_uuid, ped.workspace_id, ped.conversa_uuid],
                |r| r.get::<_, bool>(0),
            )
            .optional()?;
        match agente_ok {
            Some(true) => {}
            Some(false) => return Ok(PreCondicaoChat::AgenteDivergente),
            None => return Ok(PreCondicaoChat::NaoEncontrado(format!("agente {}", ped.agente_uuid))),
        }
        let canal_id: Option<i64> = c
            .query_row("SELECT id FROM canais WHERE uuid = ?1", [ped.canal_uuid], |r| r.get(0))
            .optional()?;
        let Some(canal_id) = canal_id else {
            return Ok(PreCondicaoChat::NaoEncontrado(format!("canal {}", ped.canal_uuid)));
        };
        let msg_existe: bool = c.query_row(
            "SELECT EXISTS (SELECT 1 FROM mensagens WHERE canal = ?1 AND uuid = ?2)",
            rusqlite::params![canal_id, ped.mensagem_uuid],
            |r| r.get(0),
        )?;
        if !msg_existe {
            return Ok(PreCondicaoChat::NaoEncontrado(format!("mensagem {}", ped.mensagem_uuid)));
        }
        Ok(PreCondicaoChat::Ok)
    });
    match pre {
        Ok(PreCondicaoChat::Ok) => {}
        Ok(PreCondicaoChat::AgenteDivergente) => {
            return nega("agente_divergente", "o agente não pertence a esta conversa".into());
        }
        Ok(PreCondicaoChat::NaoEncontrado(oque)) => return nega("nao_encontrado", oque),
        Err(e) => return nega("erro_interno", e.to_string()),
    }

    // 6. reserva durável + auditoria local ANTES de executar: a mesma entrega nunca roda duas vezes
    match db::reservar_rpc_request(&conn, req, ped.conversa_uuid, linha.mandatario_geracao, amb.par_device_id, ACAO_CHAT_CHAMAR) {
        Ok(db::ReservaRpcRequest::Reservado) => {}
        Ok(db::ReservaRpcRequest::Existente { status, resposta_json }) => {
            if status == "pendente" {
                return resp_chat(
                    req,
                    false,
                    Some("em_andamento"),
                    Some("este chamado já está em andamento".into()),
                    true,
                );
            }
            if let Some(MensagemRpc::ChatChamarResp { ok, codigo, erro, .. }) = resposta_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<MensagemRpc>(s).ok())
            {
                return ChatChamarResp {
                    request_uuid: req.to_string(),
                    ok,
                    codigo,
                    erro,
                    duplicata: true,
                };
            }
            let concluido = status == "concluido";
            return resp_chat(
                req,
                concluido,
                (!concluido).then_some("erro_execucao"),
                (!concluido).then(|| "a primeira tentativa falhou".to_string()),
                true,
            );
        }
        Ok(db::ReservaRpcRequest::Conflito) => {
            return nega("conflito_request_uuid", "request_uuid já foi usado em outra conversa ou ação".into());
        }
        Err(e) => return nega("erro_interno", e.to_string()),
    }
    eprintln!(
        "[atelier-rede] auditoria: chat.chamar aceito (request {req}, par {}, conversa {}, geração {}, licença {})",
        amb.par_device_id,
        ped.conversa_uuid,
        linha.mandatario_geracao,
        ped.licenca.as_str()
    );

    let resultado = dominio::executar_chamado_remoto_autorizado(
        ped.canal_uuid,
        ped.mensagem_uuid,
        ped.chamado_uuid,
        ped.agente_uuid,
        ped.licenca,
        &amb.local.device_id,
        ped.geracao_esperada,
    );
    let resp = match resultado {
        Ok(_) => resp_chat(req, true, None, None, false),
        Err(Erro::NaoEncontrado(m)) => {
            // Transitório: libera a reserva para o retry com o mesmo `request_uuid` conseguir rodar novamente.
            let _ = conn.execute("DELETE FROM conversa_rpc_requests WHERE request_uuid = ?1", [req]);
            return nega("nao_encontrado", m);
        }
        Err(e) => nega("erro_execucao", e.to_string()),
    };
    if let Ok(json) = serde_json::to_string(&MensagemRpc::ChatChamarResp {
        request_uuid: resp.request_uuid.clone(),
        ok: resp.ok,
        codigo: resp.codigo.clone(),
        erro: resp.erro.clone(),
        duplicata: resp.duplicata,
    }) {
        let _ = db::concluir_rpc_request(&conn, req, resp.ok, Some(&json));
    } else {
        let _ = db::concluir_rpc_request(&conn, req, resp.ok, None);
    }
    resp
}

/// O que o provedor de estado da rede entrega ao chat (o gerente preenche os campos que só ele conhece).
pub fn montar_snapshot_estado_rede(
    rede_ativa: bool,
    controle_remoto_bloqueado: bool,
    workspaces_privados: HashSet<String>,
    pares_online: HashMap<String, String>,
    nomes_workspaces: HashMap<String, String>,
) -> dominio::EstadoRedeChatSnapshot {
    dominio::EstadoRedeChatSnapshot {
        rede_ativa,
        controle_remoto_bloqueado,
        workspaces_privados,
        // o segundo campo é o bloqueio remoto daquele par (não o kill-switch local)
        pares_online: pares_online
            .into_iter()
            .map(|(device_id, nome)| (device_id, (nome, false)))
            .collect(),
        nomes_workspaces,
    }
}

/// `Assumir aqui` terminou neste computador: os chamados do chat na fila vão com o Bastão.
/// Acorda o agente daqui, então roda fora das threads do Tokio.
pub async fn assumiu_bastao_async(workspace: String, conversas_ids: Vec<i64>, novo_device_id: String, nova_geracao: i64, foi_offline: bool) {
    let _ = tokio::task::spawn_blocking(move || {
        dominio::assumiu_bastao_arvore(&workspace, &conversas_ids, &novo_device_id, nova_geracao.max(0) as u64, foi_offline);
    })
    .await;
}

#[cfg(test)]
mod testes {
    use super::*;

    fn chave(n: u8) -> [u8; 32] {
        [n; 32]
    }

    #[test]
    fn identificador_opaco_depende_da_chave_e_nao_expoe_o_op_id() {
        let a = hmac_op_id(&chave(1), "op-123");
        let b = hmac_op_id(&chave(2), "op-123");
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(!a.contains("op-123"));
        assert_eq!(a, hmac_op_id(&chave(1), "op-123"));
    }

    #[test]
    fn escopo_do_canal_aceita_o_prefixo() {
        assert_eq!(escopo_canal("diretorio"), "canal:diretorio");
        assert_eq!(escopo_canal("canal:abc"), "canal:abc");
        assert_eq!(id_canal(" canal:abc "), "abc");
        assert!(validar_id_canal("a:b").is_err());
        assert!(validar_id_canal("").is_err());
    }

    #[test]
    fn autor_fechado_recusa_tipo_desconhecido_e_humano_de_outro_dono() {
        let a = |tipo: &str, id: &str| Autor { tipo: tipo.into(), id: id.into(), handle: "@x".into(), tag: "t".into() };
        assert!(autor_fechado_valido(&a("humano", "dono"), "dono").is_ok());
        assert!(autor_fechado_valido(&a("humano", "outro"), "dono").is_err());
        assert!(autor_fechado_valido(&a("agente", "ag-1"), "dono").is_ok());
        assert!(autor_fechado_valido(&a("agente", " "), "dono").is_err());
        assert!(autor_fechado_valido(&a("robo", "x"), "dono").is_err());
        assert!(autor_fechado_valido(&a("Humano", "dono"), "dono").is_err(), "caixa diferente não passa");
    }

    #[test]
    fn assinatura_cobre_cada_campo() {
        let tag = [7u8; 32];
        let base = bytes_para_assinar_op_chat("c", "op", 1, &tag, b"env");
        assert!(base.starts_with(DOMINIO_ASSINATURA_OP_CHAT));
        assert_ne!(base, bytes_para_assinar_op_chat("d", "op", 1, &tag, b"env"));
        assert_ne!(base, bytes_para_assinar_op_chat("c", "po", 1, &tag, b"env"));
        assert_ne!(base, bytes_para_assinar_op_chat("c", "op", 2, &tag, b"env"));
        assert_ne!(base, bytes_para_assinar_op_chat("c", "op", 1, &[8u8; 32], b"env"));
        assert_ne!(base, bytes_para_assinar_op_chat("c", "op", 1, &tag, b"enx"));
    }

    #[test]
    fn so_pedido_de_ajuda_sem_resposta_acende_o_sinal() {
        let op = |tabela: &str, payload: &str| ChatSyncOp {
            seq: 1,
            op_id: "o".into(),
            canal_uuid: "c".into(),
            tabela: tabela.into(),
            entidade_uuid: "e".into(),
            operacao: "upsert".into(),
            payload_json: payload.into(),
            objeto_tag: String::new(),
            hlc: "h".into(),
            device_id: "d".into(),
            autor: Autor { tipo: "agente".into(), id: "a".into(), handle: "@a".into(), tag: "t".into() },
            causal_hlc: None,
            causal_device_id: None,
            chave_versao: 0,
            assinatura: None,
            criada_em: String::new(),
        };
        assert!(op_chat_requer_sinal_atencao(&op("mensagens", r#"{"especie":"ajuda"}"#)));
        assert!(op_chat_requer_sinal_atencao(&op("mensagens", r#"{"especie":"ajuda","resposta_uuid":""}"#)));
        assert!(!op_chat_requer_sinal_atencao(&op("mensagens", r#"{"especie":"ajuda","resposta_uuid":"r1"}"#)));
        assert!(!op_chat_requer_sinal_atencao(&op("mensagens", r#"{"especie":"fala"}"#)));
        assert!(!op_chat_requer_sinal_atencao(&op("canais", r#"{"especie":"ajuda"}"#)));
    }

    #[test]
    fn runtime_reserva_um_lote_por_vez_e_limpa_por_par() {
        let mut rt = EstadoSyncChatRuntime::novo();
        let (p1, p2) = ([1u8; 32], [2u8; 32]);
        assert!(rt.reservar(p1, "c", 0));
        assert!(!rt.reservar(p1, "c", 0), "em montagem");
        rt.confirmar(p1, "c", 10);
        assert!(!rt.reservar(p1, "c", 5), "lote em voo além de 5");
        assert!(rt.reservar(p1, "c", 10), "ack já cobriu 10");
        rt.confirmar(p1, "c", 20);
        assert!(rt.reservar(p2, "c", 0), "outro par não conta");
        rt.registrar_pendencias(p1, "c", 3);
        rt.inbox = 2;
        assert_eq!(rt.pendencias_chat(), 5);
        rt.limpar_par(&p1);
        assert_eq!(rt.pendencias_chat(), 2);
        assert!(rt.em_voo_de(&p1, "c").is_none());
        assert!(rt.em_voo_de(&p2, "c").is_some());
        rt.limpar_tudo();
        assert_eq!(rt.pendencias_chat(), 0);
    }

    #[test]
    fn resposta_de_chamada_so_vale_do_par_que_esperavamos() {
        let mut rt = EstadoSyncChatRuntime::novo();
        let (tx, mut rx) = oneshot::channel();
        rt.registrar_chamada("r1".into(), [1u8; 32], tx);
        let resp = ChatChamarResp { request_uuid: "r1".into(), ok: true, codigo: None, erro: None, duplicata: false };
        assert!(!rt.resolver_chamada(&[2u8; 32], resp.clone()), "outro par não responde por ele");
        assert!(rx.try_recv().is_err());
        assert!(rt.resolver_chamada(&[1u8; 32], resp));
        assert!(rx.try_recv().unwrap().ok);
    }

    #[test]
    fn montar_snapshot_estado_rede_nao_injeta_bloqueio_local_nos_pares() {
        let pares = HashMap::from([
            ("dev-b".to_string(), "Notebook B".to_string()),
            ("dev-c".to_string(), "Desktop C".to_string()),
        ]);
        let snap = montar_snapshot_estado_rede(
            true,
            true,
            HashSet::from(["banc-priv".to_string()]),
            pares,
            HashMap::from([("banc-pub".to_string(), "Pública".to_string())]),
        );
        assert!(snap.rede_ativa);
        assert!(snap.controle_remoto_bloqueado);
        assert_eq!(snap.pares_online.get("dev-b"), Some(&("Notebook B".to_string(), false)));
        assert_eq!(snap.pares_online.get("dev-c"), Some(&("Desktop C".to_string(), false)));
    }
}
