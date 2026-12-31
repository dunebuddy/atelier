//! Protocolo RPC unificado anti-RCE trafegado sobre `canal_urgente` mTLS (v0.5.0, §6.3).
//!
//! - Allowlist explícita de ações remotas (nunca faz proxy para `127.0.0.1`; `yolo`, `cwd`,
//!   `segredo ler` e `allow_always` não existem na allowlist ou são explicitamente rejeitados).
//! - Motor de política puro e testável ([`validar_politica_rpc`]), decidindo sempre pelo papel
//!   autenticado da sessão mTLS (nunca pelo payload).
//! - Verificação estrita Ed25519 (`verify_strict`) sobre `(request_uuid, conversa_uuid, evento,
//!   opcao, sha256_comando, expira_em)` para aprovações de permissão oriundas de `Companion`.
//! - Validação estrita de leitura de anexos (`ConversaAnexoReq`): somente arquivo regular
//!   `<= 2 MiB` dentro de `<bancada>/conversas/<conversa_uuid>/`, sem `..`, symlinks nem `cofre.db`.

use std::path::{Component, Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use crate::db::{ReservaRpcRequest, concluir_rpc_request, reservar_rpc_request};
use crate::conversa::chat::rotas::dominio::LicencaRemota;
use crate::conversa::opcao_permissao_remota_permitida;

use super::companion_rpc::{
    self as companion_rpc, ArquivoAlteradoWire, AssinaturaPermissaoV2Payload, CanalSwarmWire,
    ConversaResumoWire, DiffUnificadoWire, EntradaPastaTrabalhoWire, MensagemSwarmWire, PlanoItemWire,
    MesaResumoWire, NotaDocWire, PropriedadeDocWire, TarefaOrquestradorWire, TerminalResumoWire,
    verificar_assinatura_permissao_v2,
};
use super::tipos::{PapelDispositivo, serde_bytes_b64};

/// Limite máximo de tamanho de arquivo entregue por `ConversaAnexoReq` (2 MiB).
pub const MAX_BYTES_ANEXO_RPC: u64 = 2 * 1024 * 1024;

/// Teto máximo de validade (em segundos) de uma aprovação de permissão emitida por `Companion` (5 minutos).
pub const MAX_TTL_PERMISSAO_COMPANION_SEGS: i64 = 300;

const DOMINIO_ASSINATURA_PERMISSAO: &[u8] = b"atelier-rpc-permissao-v1\0";

/// Desserializa `String` aceitando tanto omissão quanto `null` como string vazia `""`.
fn string_ou_vazio<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

// ---------- Mensagens do protocolo RPC ----------

/// Assinatura Ed25519 obrigatória em aprovações de permissão enviadas por `Companion`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AssinaturaPermissaoRemota {
    #[serde(with = "serde_bytes_b64")]
    pub assinatura_ed25519: Vec<u8>,
}

/// Ações remotas aceitas em [`MensagemRpc::ConversaCmd`].
///
/// Allowlist estrita anti-RCE: `yolo`, `cwd`, `segredo ler` e `allow_always` não existem aqui
/// ou são bloqueados explicitamente na política e no ator.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "acao", rename_all = "snake_case")]
pub enum AcaoConversaRemota {
    Responder {
        evento: i64,
        valor: Value,
    },
    Parar,
    Enviar {
        texto: String,
        #[serde(default)]
        anexos_uuids: Vec<String>,
        #[serde(default)]
        referencias: Vec<Value>,
    },
    TirarDaFila {
        id: u64,
    },
    Permissao {
        evento: i64,
        opcao: String,
        sha256_comando: String,
        expira_em: i64,
    },
    Trocar {
        agente: String,
    },
}

impl AcaoConversaRemota {
    pub fn nome_acao(&self) -> &'static str {
        match self {
            AcaoConversaRemota::Responder { .. } => "responder",
            AcaoConversaRemota::Parar => "parar",
            AcaoConversaRemota::Enviar { .. } => "enviar",
            AcaoConversaRemota::TirarDaFila { .. } => "tirar_da_fila",
            AcaoConversaRemota::Permissao { .. } => "permissao",
            AcaoConversaRemota::Trocar { .. } => "trocar",
        }
    }
}

/// Quadros JSON do protocolo RPC unificado trafegados sobre `canal_urgente`.
///
/// Todas as tags `tipo` são completamente disjuntas de `MensagemControleRede` e `MensagemP1`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum MensagemRpc {
    ConversaAssinar {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
    },
    ConversaDesassinar {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
    },
    ConversaStreaming {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        mandatario_geracao: i64,
        evento: Value,
    },
    ConversaCmd {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        geracao_esperada: i64,
        acao: AcaoConversaRemota,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assinatura_permissao: Option<AssinaturaPermissaoRemota>,
        /// Companion v0.6.0: assinatura ECDSA P-256 biométrica (Android Keystore), retrocompatível com a v1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assinatura_permissao_v2: Option<AssinaturaPermissaoV2Payload>,
    },
    ConversaCmdResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
        #[serde(default)]
        duplicata: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nova_geracao: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        novo_mandatario_device_id: Option<String>,
    },
    ConversaAnexoReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        caminho_relativo: String,
    },
    ConversaAnexoResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dados_b64: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    ConversaBastaoPedir {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        #[serde(default)]
        forcar_parar: bool,
    },
    ConversaBastaoCeder {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        ok: bool,
        nova_geracao: i64,
        ultimo_seq_p1: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        motivo: Option<String>,
    },
    /// `chat.chamar`: pede ao `Par` que detém o Bastão da conversa que acorde o agente do chamado.
    /// `licenca` é um enum fechado (`planeja` | `pede`): `yolo` nem desserializa.
    ChatChamar {
        request_uuid: String,
        canal_uuid: String,
        mensagem_uuid: String,
        chamado_uuid: String,
        agente_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        geracao_esperada: u64,
        licenca: LicencaRemota,
    },
    ChatChamarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default)]
        duplicata: bool,
    },
    // ---------- Companion Android v0.6.0 (`core/src/rede/companion_rpc.rs`) ----------
    /// Abertura de sessão do app: negocia `protocolo_versao` e devolve as capacidades do servidor.
    CompanionHello {
        #[serde(default = "companion_rpc::versao_padrao", alias = "versao")]
        protocolo_versao: u32,
        #[serde(default)]
        app_versao: String,
        #[serde(default)]
        device_id: String,
        #[serde(default)]
        #[serde(rename = "bancadas_solicitadas")]
        workspaces_solicitados: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ultimo_cursor_atencao: Option<i64>,
    },
    CompanionHelloResp {
        ok: bool,
        #[serde(default)]
        mandatario_device_id: String,
        #[serde(default)]
        mandatario_nome: String,
        #[serde(default)]
        rota: String,
        #[serde(default)]
        vigencia_ate: i64,
        #[serde(default)]
        #[serde(rename = "bancadas_autorizadas")]
        workspaces_autorizados: Vec<String>,
        #[serde(default)]
        servidor_unix: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        /// Versão do protocolo negociada (`1`); `0` quando recusado.
        #[serde(default)]
        versao: u32,
        #[serde(default)]
        capacidades: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tema_ativo: Option<String>,
        /// Computadores `Par` ativos da Rede Pessoal (Multi-PC). Ausente nos servidores antigos.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pares_rede: Vec<companion_rpc::ParRedeCompanionWire>,
        /// Nomes humanos dos Workspaces autorizados (aditivo: `workspaces_autorizados` segue só com ids).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        escopos_detalhe: Vec<companion_rpc::EscopoCompanionWire>,
    },
    /// Push do servidor ao `Companion` (sem pedido) sempre que mudam as bancadas autorizadas, o modo
    /// somente leitura, os computadores da rede (endereços/online) ou o tema ativo.
    CompanionEstadoRede {
        #[serde(default)]
        #[serde(rename = "bancadas_autorizadas")]
        workspaces_autorizados: Vec<String>,
        #[serde(default)]
        somente_leitura: bool,
        #[serde(default)]
        pares_rede: Vec<companion_rpc::ParRedeCompanionWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tema_ativo: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        escopos_detalhe: Vec<companion_rpc::EscopoCompanionWire>,
    },
    CompanionMesasListarReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        /// `Some(2)` pede `mesas_v2` (bancadas e abas fiéis à tela); ausente = comportamento do APK v0.9.0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        versao: Option<u8>,
    },
    CompanionMesasListarResp {
        request_uuid: String,
        ok: bool,
        mesas: Vec<MesaResumoWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    CompanionDocumentoLerReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        codigo: String,
    },
    CompanionDocumentoLerResp {
        request_uuid: String,
        ok: bool,
        codigo: String,
        titulo: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tipo_doc: Option<String>,
        propriedades: Vec<PropriedadeDocWire>,
        corpo: String,
        atualizado_em: String,
        notas: Vec<NotaDocWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    /// Catálogo de documentos e visões do Workspace (somente leitura).
    #[serde(rename = "companion_documentos_listar")]
    CompanionDocumentosListarReq(CompanionDocumentosListarReq),
    #[serde(rename = "companion_documentos_listar_resp")]
    CompanionDocumentosListarResp(CompanionDocumentosListarResp),
    CompanionTerminalListarReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mesa_chave: Option<String>,
    },
    CompanionTerminalListarResp {
        request_uuid: String,
        ok: bool,
        terminais: Vec<TerminalResumoWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    CompanionTerminalAbrirReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        mesa_chave: String,
        cols: u16,
        rows: u16,
    },
    CompanionTerminalAbrirResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<TerminalResumoWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    CompanionTerminalAssinar {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        terminal_id: String,
    },
    CompanionTerminalDesassinar {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        terminal_id: String,
    },
    CompanionTerminalSaida {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        terminal_id: String,
        dados_b64: String,
        encerrado: bool,
    },
    CompanionTerminalEscreverReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        terminal_id: String,
        dados_b64: String,
    },
    CompanionTerminalEscreverResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    CompanionTerminalRedimensionar {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        terminal_id: String,
        cols: u16,
        rows: u16,
    },
    CompanionTerminalFecharReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        terminal_id: String,
    },
    CompanionTerminalFecharResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    ConversaListarReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limite: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deslocamento: Option<u32>,
        /// Inclui as conversas raiz não arquivadas do banco, não só as ligadas neste PC.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        incluir_historico: bool,
        /// Filtra por título (só com `incluir_historico`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        busca: Option<String>,
    },
    ConversaListarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default)]
        conversas: Vec<ConversaResumoWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proximo_deslocamento: Option<u32>,
    },
    /// Página anterior do histórico (leve) de uma conversa, sob demanda: `antes_de` é o `seq` (índice real no fio
    /// da conversa) do primeiro evento que o app já tem; ausente = a página mais recente.
    ConversaHistoricoReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        antes_de: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limite: Option<u32>,
    },
    ConversaHistoricoResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default)]
        conversa_uuid: String,
        #[serde(default)]
        eventos: Vec<Value>,
        #[serde(default)]
        tem_mais: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        primeiro_seq: Option<i64>,
    },
    ConversaExplorarReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        #[serde(default)]
        caminho_relativo: String,
        /// Id opaco de uma pasta devolvido numa resposta anterior (preferido ao `caminho_relativo`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entrada_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        geracao_esperada: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limite: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deslocamento: Option<u32>,
    },
    ConversaExplorarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default)]
        entradas: Vec<EntradaPastaTrabalhoWire>,
        #[serde(default)]
        alterados: Vec<ArquivoAlteradoWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proximo_deslocamento: Option<u32>,
    },
    ConversaArquivoAbrirReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        #[serde(default, deserialize_with = "string_ou_vazio")]
        conversa_uuid: String,
        #[serde(default, deserialize_with = "string_ou_vazio")]
        caminho_relativo: String,
        #[serde(default = "companion_rpc::verdadeiro")]
        incluir_diff: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entrada_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        geracao_esperada: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origem: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caminho_citado: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        aba_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        documento_codigo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inline_ate_bytes: Option<u64>,
    },
    ConversaArquivoAbrirResp {
        request_uuid: String,
        ok: bool,
        #[serde(default)]
        caminho_relativo: String,
        #[serde(default)]
        tamanho: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conteudo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dados_b64: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff: Option<DiffUnificadoWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transferencia_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tamanho_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tamanho_chunk: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_chunks: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expira_em: Option<i64>,
    },
    ConversaArquivoChunkPedido {
        request_uuid: String,
        transferencia_id: String,
        indice: u64,
    },
    ConversaArquivoChunkResp {
        request_uuid: String,
        ok: bool,
        #[serde(default)]
        transferencia_id: String,
        #[serde(default)]
        indice: u64,
        #[serde(default)]
        total_chunks: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dados_b64: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256_chunk: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    /// Companion → PC: abre (ou retoma) o envio de uma foto/arquivo para a conversa (`conversa_upload_anexo`).
    /// O `upload_id` é sempre gerado pelo servidor; `mime` é só uma dica (o servidor detecta pelos bytes).
    ConversaUploadIniciar {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
        geracao_esperada: u64,
        nome: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        tamanho_bytes: u64,
        sha256: String,
        tamanho_chunk: u64,
    },
    ConversaUploadIniciarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tamanho_chunk: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_chunks: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proximo_indice: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expira_em: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    ConversaUploadChunk {
        request_uuid: String,
        upload_id: String,
        indice: u64,
        sha256_chunk: String,
        dados_b64: String,
    },
    ConversaUploadChunkResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        indice: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proximo_indice: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_chunks: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    ConversaUploadFinalizar {
        request_uuid: String,
        upload_id: String,
        geracao_esperada: u64,
    },
    ConversaUploadFinalizarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nome: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anexo_tipo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tamanho_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expira_em: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    ConversaUploadCancelar {
        request_uuid: String,
        upload_id: String,
    },
    ConversaUploadCancelarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    /// Companion → PC: abre o ditado silencioso no motor nativo do PC (`companion_ditado_nativo`). A sessão é única e
    /// o `sessao_id` é sempre gerado pelo servidor. `idioma` é opcional (padrão `pt`).
    DitadoIniciar {
        request_uuid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idioma: Option<String>,
    },
    DitadoIniciarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sessao_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        motor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    /// Um pedaço do áudio da fala: PCM16 little-endian, 16 kHz, mono, em base64 (até 256 KiB já decodificado).
    DitadoAudio {
        request_uuid: String,
        sessao_id: String,
        seq: u64,
        pcm16_b64: String,
    },
    DitadoAudioResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sessao_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        texto: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        motor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    DitadoFinalizar {
        request_uuid: String,
        sessao_id: String,
    },
    DitadoFinalizarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sessao_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        texto: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    DitadoCancelar {
        request_uuid: String,
        sessao_id: String,
    },
    DitadoCancelarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codigo: Option<String>,
    },
    ConversaPlanoReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        conversa_uuid: String,
    },
    ConversaPlanoResp {
        request_uuid: String,
        ok: bool,
        #[serde(default)]
        plano: Vec<PlanoItemWire>,
        #[serde(default)]
        tarefas: Vec<TarefaOrquestradorWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    SwarmCanaisListarReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
    },
    SwarmCanaisListarResp {
        request_uuid: String,
        ok: bool,
        #[serde(default)]
        canais: Vec<CanalSwarmWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    SwarmCanalLerReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        canal_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        apos_seq: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limite: Option<u32>,
    },
    SwarmCanalLerResp {
        request_uuid: String,
        ok: bool,
        #[serde(default)]
        canal_id: String,
        #[serde(default)]
        mensagens: Vec<MensagemSwarmWire>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    SwarmCanalResponderReq {
        request_uuid: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        canal_id: String,
        texto: String,
    },
    SwarmCanalResponderResp {
        request_uuid: String,
        ok: bool,
        #[serde(default)]
        duplicata: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        erro: Option<String>,
    },
    SinalAtencaoAssinar {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        #[serde(default)]
        apos_cursor: i64,
    },
    SinalAtencao {
        cursor: i64,
        evento_id: String,
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        pendencia_tipo: String,
        destino: String,
        titulo: String,
        #[serde(default)]
        resolvido: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        /// Contexto rico (aditivo): chave da bancada, aba, agente e nome humano do Workspace.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mesa_chave: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        aba_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agente: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        escopo_nome: Option<String>,
    },
    SinalAtencaoAck {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        cursor: i64,
    },
    HandoffTela {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_uuid: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversa_uuid: Option<String>,
        device_id: String,
        device_nome: String,
        atualizado_em: String,
    },
    /// Portal Remoto de Tela (#150, Fatia 2): sinaliza atenção de tela/espera de agente para peers `Par`.
    TelaAtencao {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "bancada_id",
            alias = "workspace_id"
        )]
        workspace_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversa_uuid: Option<String>,
        episodio_id: String,
        origem: String, // "turno_silencioso" | "janela_nativa"
        resumo: String,
        ativo: bool,
        #[serde(default)]
        ttl_segs: u32,
    },
}

// ---------- Catálogo de documentos do Companion (v0.9.2) ----------

fn visao_id_tolerante<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    use serde::de::Error;
    match Option::<Value>::deserialize(d)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(Some)
            .ok_or_else(|| D::Error::custom("visao_id deve ser um inteiro")),
        Some(Value::String(t)) => {
            let t = t.trim();
            if t.is_empty() {
                Ok(None)
            } else {
                t.parse().map(Some).map_err(|_| D::Error::custom("visao_id deve ser numérico"))
            }
        }
        Some(_) => Err(D::Error::custom("visao_id deve ser inteiro ou texto numérico")),
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CompanionDocumentosListarReq {
    pub request_uuid: String,
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    #[serde(default)]
    pub busca: Option<String>,
    /// Aceita inteiro (`12`), texto numérico (`"12"`) ou `null`: nenhum desvio de tipo derruba o fio.
    #[serde(default, deserialize_with = "visao_id_tolerante")]
    pub visao_id: Option<i64>,
    #[serde(default)]
    pub somente_favoritos: bool,
    /// Padrão 40, teto 100.
    #[serde(default)]
    pub limite: Option<u32>,
    #[serde(default)]
    pub deslocamento: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct CompanionDocumentosListarResp {
    pub request_uuid: String,
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    /// `false` quando o Workspace não está autorizado ou o banco não abriu (`erro` explica).
    #[serde(default = "companion_rpc::verdadeiro")]
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erro: Option<String>,
    #[serde(default)]
    pub visoes: Vec<companion_rpc::VisaoResumoWire>,
    #[serde(default)]
    pub documentos: Vec<companion_rpc::DocumentoResumoWire>,
    #[serde(default)]
    pub proximo_deslocamento: Option<u32>,
}

/// Último estado de Handoff de tela recebido da rede (sem geometria, apenas UUIDs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandoffTelaInfo {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversa_uuid: Option<String>,
    pub device_id: String,
    pub device_nome: String,
    pub atualizado_em: String,
}

/// Resposta de comando remoto (`MensagemRpc::ConversaCmdResp`) entregue ao solicitante.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConversaCmdResp {
    pub request_uuid: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erro: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codigo: Option<String>,
    #[serde(default)]
    pub duplicata: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nova_geracao: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub novo_mandatario_device_id: Option<String>,
}

/// Resposta de `chat.chamar` (`MensagemRpc::ChatChamarResp`) entregue ao solicitante.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChatChamarResp {
    pub request_uuid: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codigo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erro: Option<String>,
    #[serde(default)]
    pub duplicata: bool,
}

/// Resposta de cessão de Bastão (`MensagemRpc::ConversaBastaoCeder`) entregue ao solicitante.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConversaBastaoCeder {
    pub request_uuid: String,
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub conversa_uuid: String,
    pub ok: bool,
    pub nova_geracao: i64,
    pub ultimo_seq_p1: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motivo: Option<String>,
}

/// Resposta de leitura pontual de anexo (`MensagemRpc::ConversaAnexoResp`) entregue ao solicitante.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConversaAnexoResp {
    pub request_uuid: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dados_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erro: Option<String>,
}

// ---------- Assinatura Ed25519 estrita de permissão remota ----------

fn escrever_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u32).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

/// SHA-256 hex minúsculo do comando exibido no pedido de permissão.
pub fn sha256_comando_hex(comando: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(comando.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Representação binária canônica coberta pela assinatura Ed25519 de uma aprovação remota de permissão.
pub fn bytes_para_assinar_permissao(
    request_uuid: &str,
    conversa_uuid: &str,
    evento: i64,
    opcao: &str,
    sha256_comando: &str,
    expira_em: i64,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(
        DOMINIO_ASSINATURA_PERMISSAO.len()
            + 32
            + request_uuid.len()
            + conversa_uuid.len()
            + opcao.len()
            + sha256_comando.len(),
    );
    buf.extend_from_slice(DOMINIO_ASSINATURA_PERMISSAO);
    escrever_str(&mut buf, request_uuid);
    escrever_str(&mut buf, conversa_uuid);
    buf.extend_from_slice(&evento.to_be_bytes());
    escrever_str(&mut buf, opcao);
    escrever_str(&mut buf, &sha256_comando.to_ascii_lowercase());
    buf.extend_from_slice(&expira_em.to_be_bytes());
    buf
}

/// Assina uma aprovação remota de permissão com a chave Ed25519 do dispositivo solicitante.
pub fn assinar_permissao_remota(
    chave: &SigningKey,
    request_uuid: &str,
    conversa_uuid: &str,
    evento: i64,
    opcao: &str,
    sha256_comando: &str,
    expira_em: i64,
) -> AssinaturaPermissaoRemota {
    let msg = bytes_para_assinar_permissao(
        request_uuid,
        conversa_uuid,
        evento,
        opcao,
        sha256_comando,
        expira_em,
    );
    let sig = chave.sign(&msg);
    AssinaturaPermissaoRemota {
        assinatura_ed25519: sig.to_bytes().to_vec(),
    }
}

/// Verifica estritamente (`verify_strict`) a assinatura Ed25519 de uma aprovação remota de permissão.
pub fn verificar_assinatura_permissao_remota(
    par_pub_tls: &[u8; 32],
    request_uuid: &str,
    conversa_uuid: &str,
    evento: i64,
    opcao: &str,
    sha256_comando: &str,
    expira_em: i64,
    assinatura: &AssinaturaPermissaoRemota,
) -> Result<(), &'static str> {
    if assinatura.assinatura_ed25519.len() != 64 {
        return Err("assinatura Ed25519 com tamanho inválido");
    }
    let vk = VerifyingKey::from_bytes(par_pub_tls)
        .map_err(|_| "chave pública Ed25519 do par inválida")?;
    let sig = Signature::from_slice(&assinatura.assinatura_ed25519)
        .map_err(|_| "bytes de assinatura Ed25519 inválidos")?;
    let msg = bytes_para_assinar_permissao(
        request_uuid,
        conversa_uuid,
        evento,
        opcao,
        sha256_comando,
        expira_em,
    );
    vk.verify_strict(&msg, &sig)
        .map_err(|_| "assinatura Ed25519 da permissão remota inválida")
}

// ---------- Motor de política anti-RCE puro e testável ----------

/// Contexto autenticado (nunca confia no payload) para avaliação de política anti-RCE.
#[derive(Clone, Debug)]
pub struct ContextoPoliticaRpc<'a> {
    /// Papel autenticado pela sessão mTLS + `catalogo_dono.db`.
    pub papel_autenticado: PapelDispositivo,
    /// Chave pública Ed25519 autenticada do par na conexão mTLS.
    pub par_pub_tls: [u8; 32],
    /// Kill-switch local (`preferencias.rede.controle_remoto_bloqueado`).
    pub controle_remoto_bloqueado: bool,
    /// Bancadas autorizadas para este par (relevante sobretudo para `Companion`).
    pub workspaces_autorizados: &'a [String],
    /// Escrita e permissões liberadas para este celular: `!cfg.local.companions_somente_leitura.contains(device_id)`
    /// (estritamente local; a allowlist de bancadas e o kill-switch são checados à parte).
    pub companion_permitido: bool,
    /// Timestamp Unix atual (em segundos).
    pub agora_unix: i64,
    /// SHA-256 hex do comando real pendente no evento de permissão (quando aplicável).
    pub sha256_comando_real: Option<&'a str>,
    /// Tipo (`kind`) real da opção selecionada no evento de permissão (ex.: `"allow_once"`, `"allow_always"`).
    pub tipo_opcao_permissao: Option<&'a str>,
    /// `spec` da pergunta pendente (`tipo == "pergunta"` e `resposta == null`) no evento alvo (para `Responder`).
    pub spec_pergunta_pendente: Option<&'a Value>,
    /// Chave P-256 (ponto não comprimido de 65 bytes) já fixada para este dispositivo (`assinatura_permissao_v2`).
    pub chave_p256_pinada: Option<&'a [u8]>,
}

/// Operação RPC submetida à avaliação de política anti-RCE.
#[derive(Clone, Debug)]
pub enum OperacaoPoliticaRpc<'a> {
    Assinar {
        workspace_id: &'a str,
    },
    Desassinar {
        workspace_id: &'a str,
    },
    Cmd {
        request_uuid: &'a str,
        workspace_id: &'a str,
        conversa_uuid: &'a str,
        acao: &'a AcaoConversaRemota,
        assinatura_permissao: Option<&'a AssinaturaPermissaoRemota>,
        assinatura_permissao_v2: Option<&'a AssinaturaPermissaoV2Payload>,
    },
    /// RPCs do Companion v0.6.0 (`companion_rpc.rs`): `bancada_id` vazio = quadro sem bancada (hello).
    CompanionRpc {
        workspace_id: &'a str,
    },
    Anexo {
        workspace_id: &'a str,
    },
    BastaoPedir {
        workspace_id: &'a str,
    },
    HandoffTela {
        workspace_id: &'a str,
    },
    TelaAtencao,
    ChatChamar {
        workspace_id: &'a str,
    },
}

/// Motivo estruturado de recusa pela política anti-RCE.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NegacaoPoliticaRpc {
    pub codigo: &'static str,
    pub motivo: String,
}

impl NegacaoPoliticaRpc {
    fn nova(codigo: &'static str, motivo: impl Into<String>) -> Self {
        Self {
            codigo,
            motivo: motivo.into(),
        }
    }
}

fn extrair_opcoes_literais_pergunta(p: &Value) -> Vec<&str> {
    let Some(arr) = p.get("opcoes").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            item.as_str().or_else(|| {
                ["rotulo", "valor", "texto", "label"]
                    .into_iter()
                    .find_map(|k| item.get(k).and_then(Value::as_str))
            })
        })
        .collect()
}

fn validar_uma_pergunta_opcoes_literais(p: &Value, resp: &Value) -> Result<(), &'static str> {
    let opcional = p.get("opcional").and_then(Value::as_bool).unwrap_or(false);
    let vazia = resp.is_null() || resp.as_str().is_some_and(|s| s.trim().is_empty());
    let opcoes = extrair_opcoes_literais_pergunta(p);

    if opcoes.is_empty() {
        if opcional && vazia {
            return Ok(());
        }
        return Err("responder pergunta de texto livre pelo companion exige opt-in explícito");
    }

    if opcional && vazia {
        return Ok(());
    }

    match resp {
        Value::String(s) => {
            if opcoes.iter().any(|o| *o == s.as_str()) {
                Ok(())
            } else {
                Err("resposta fora das opções literais da pergunta exige opt-in explícito")
            }
        }
        Value::Array(arr) => {
            let multipla = p.get("multipla").and_then(Value::as_bool).unwrap_or(false);
            if !multipla {
                return Err("lista de respostas só é aceita em pergunta de múltipla escolha");
            }
            if arr.is_empty() {
                return if opcional {
                    Ok(())
                } else {
                    Err("selecione ao menos uma opção literal da pergunta")
                };
            }
            for elem in arr {
                let Some(s) = elem.as_str() else {
                    return Err("opção de resposta inválida para pergunta de múltipla escolha");
                };
                if !opcoes.iter().any(|o| *o == s) {
                    return Err("resposta fora das opções literais da pergunta exige opt-in explícito");
                }
            }
            Ok(())
        }
        _ => Err("formato de resposta fora das opções literais da pergunta"),
    }
}

/// Valida que a resposta a uma pergunta pendente contém **exclusivamente** escolhas literais
/// pré-definidas na `spec` (jamais `observacoes` livres ou texto arbitrário).
pub fn validar_resposta_somente_opcoes_spec(
    spec: &Value,
    valor: &Value,
) -> Result<(), &'static str> {
    let respostas = match valor {
        Value::Object(m) => {
            for chave in m.keys() {
                if chave != "respostas" && chave != "observacoes" {
                    return Err("campo desconhecido na resposta da pergunta");
                }
            }
            if let Some(obs) = m.get("observacoes")
                && !obs.is_null()
            {
                let obs_vazia = obs.as_str().is_some_and(|s| s.trim().is_empty());
                if !obs_vazia {
                    return Err("observações livres na resposta exigem opt-in explícito do companion");
                }
            }
            m.get("respostas").unwrap_or(&Value::Null)
        }
        outro => outro,
    };

    if let Some(perguntas) = spec.get("perguntas").and_then(Value::as_array)
        && !perguntas.is_empty()
    {
        let Some(arr) = respostas.as_array() else {
            return Err("respostas para múltiplas perguntas devem vir em lista");
        };
        if arr.len() != perguntas.len() {
            return Err("quantidade de respostas diverge da quantidade de perguntas");
        }
        for (p, r) in perguntas.iter().zip(arr.iter()) {
            validar_uma_pergunta_opcoes_literais(p, r)?;
        }
        return Ok(());
    }

    validar_uma_pergunta_opcoes_literais(spec, respostas)
}

fn validar_caminho_relativo_workspace_rpc(caminho: &str) -> Result<(), &'static str> {
    let Some(resto) = caminho
        .strip_prefix("@bancada/")
        .or_else(|| caminho.strip_prefix("@bancada\\"))
    else {
        return Err("caminho de referência fora de @bancada/");
    };
    if resto.is_empty()
        || resto.contains('\0')
        || resto.contains(':')
        || resto.starts_with('/')
        || resto.starts_with('\\')
    {
        return Err("caminho @bancada/ inválido em referência remota");
    }
    if resto.to_ascii_lowercase().contains("cofre.db") {
        return Err("referência a cofre.db é estritamente proibida");
    }
    for seg in resto.split(['/', '\\']) {
        if seg == ".." {
            return Err("path traversal ('..') proibido em referência @bancada/");
        }
    }
    Ok(())
}

/// Valida os caminhos presentes em `referencias` de [`AcaoConversaRemota::Enviar`] (M4 — anti-LFI):
/// - `Companion`: aceita apenas URLs `http(s)://` ou caminhos `@bancada/...` sem traversal/`cofre.db`/`:`;
///   qualquer caminho absoluto ou relativo fora de `@bancada/` é rejeitado.
/// - `Par`: bloqueia path traversal (`..`), byte nulo, `cofre.db` e `:` em caminhos `@bancada/...`.
pub fn validar_referencias_enviar_rpc(
    papel: PapelDispositivo,
    referencias: &[Value],
) -> Result<(), NegacaoPoliticaRpc> {
    for item in referencias {
        let Some(caminho_raw) = item.get("caminho").and_then(Value::as_str) else {
            continue;
        };
        let c = caminho_raw.trim();
        if c.is_empty() {
            continue;
        }
        if c.starts_with("http://") || c.starts_with("https://") {
            continue;
        }
        if c.contains('\0')
            || c.to_ascii_lowercase().starts_with("file:")
            || c.to_ascii_lowercase().contains("cofre.db")
            || crate::conversa::cross_os::contem_path_traversal(c)
        {
            return Err(NegacaoPoliticaRpc::nova(
                "referencia_caminho_proibido",
                "caminho de referência inválido ou com path traversal proibido",
            ));
        }

        let eh_workspace = c == "@bancada" || c.starts_with("@bancada/") || c.starts_with("@bancada\\");
        if eh_workspace {
            if c == "@bancada" {
                return Err(NegacaoPoliticaRpc::nova(
                    "referencia_caminho_proibido",
                    "referência deve apontar para um arquivo dentro de @bancada/",
                ));
            }
            validar_caminho_relativo_workspace_rpc(c)
                .map_err(|m| NegacaoPoliticaRpc::nova("referencia_caminho_proibido", m))?;
        } else if papel == PapelDispositivo::Companion {
            return Err(NegacaoPoliticaRpc::nova(
                "referencia_caminho_proibido",
                "companion só pode referenciar caminhos dentro de @bancada/",
            ));
        }
    }
    Ok(())
}

/// Avalia estritamente a política anti-RCE para uma operação RPC recebida no `canal_urgente`.
pub fn validar_politica_rpc(
    ctx: &ContextoPoliticaRpc<'_>,
    op: OperacaoPoliticaRpc<'_>,
) -> Result<(), NegacaoPoliticaRpc> {
    // 1. Librarian é estritamente Zero-Knowledge/armazenamento: jamais executa RPC de conversa.
    if ctx.papel_autenticado == PapelDispositivo::Librarian {
        return Err(NegacaoPoliticaRpc::nova(
            "papel_nao_autorizado",
            "dispositivo librarian não tem permissão para RPC de controle remoto",
        ));
    }

    // 2. Kill-switch local bloqueia todos os RPCs mutantes/controle remoto (permite apenas Desassinar e HandoffTela passivo).
    let bloqueavel_por_kill_switch = matches!(
        op,
        OperacaoPoliticaRpc::Cmd { .. }
            | OperacaoPoliticaRpc::BastaoPedir { .. }
            | OperacaoPoliticaRpc::Assinar { .. }
            | OperacaoPoliticaRpc::Anexo { .. }
            | OperacaoPoliticaRpc::ChatChamar { .. }
            | OperacaoPoliticaRpc::CompanionRpc { .. }
            | OperacaoPoliticaRpc::TelaAtencao
    );
    if ctx.controle_remoto_bloqueado && bloqueavel_por_kill_switch {
        return Err(NegacaoPoliticaRpc::nova(
            "controle_remoto_bloqueado",
            "controle remoto bloqueado localmente nas configurações de rede",
        ));
    }

    let workspace_id = match op {
        OperacaoPoliticaRpc::Assinar { workspace_id }
        | OperacaoPoliticaRpc::Desassinar { workspace_id }
        | OperacaoPoliticaRpc::Cmd { workspace_id, .. }
        | OperacaoPoliticaRpc::Anexo { workspace_id }
        | OperacaoPoliticaRpc::BastaoPedir { workspace_id }
        | OperacaoPoliticaRpc::HandoffTela { workspace_id }
        | OperacaoPoliticaRpc::CompanionRpc { workspace_id }
        | OperacaoPoliticaRpc::ChatChamar { workspace_id } => workspace_id,
        OperacaoPoliticaRpc::TelaAtencao => "",
    };

    // 2a. `TelaAtencao` é exclusivo entre computadores `Par` do mesmo dono (nunca `Companion`, nunca `Librarian`).
    if matches!(op, OperacaoPoliticaRpc::TelaAtencao)
        && ctx.papel_autenticado != PapelDispositivo::Par
    {
        return Err(NegacaoPoliticaRpc::nova(
            "papel_nao_autorizado",
            "sinal TelaAtencao é exclusivo do papel par",
        ));
    }

    // 2b. RPCs do Companion v0.6.0 existem só para o papel `Companion` (nunca `Par`, nunca `Librarian`).
    if matches!(op, OperacaoPoliticaRpc::CompanionRpc { .. })
        && ctx.papel_autenticado != PapelDispositivo::Companion
    {
        return Err(NegacaoPoliticaRpc::nova(
            "papel_nao_autorizado",
            "os RPCs do Companion são exclusivos do papel companion",
        ));
    }

    // 3. Regras específicas de Companion: escopo de bancadas autorizadas, sem Bastão, sem Trocar,
    //    opt-in explícito para Enviar/Permissao e assinatura Ed25519 + hash + validade em Permissao.
    if ctx.papel_autenticado == PapelDispositivo::Companion {
        let sem_workspace =
            matches!(op, OperacaoPoliticaRpc::CompanionRpc { .. }) && workspace_id.is_empty();
        if !sem_workspace && !ctx.workspaces_autorizados.iter().any(|b| b == workspace_id) {
            return Err(NegacaoPoliticaRpc::nova(
                "bancada_nao_autorizada",
                format!("companion não está autorizado para o workspace '{workspace_id}'"),
            ));
        }

        match op {
            OperacaoPoliticaRpc::BastaoPedir { .. } => {
                return Err(NegacaoPoliticaRpc::nova(
                    "papel_nao_autorizado",
                    "companion não pode assumir ou pedir o Bastão",
                ));
            }
            OperacaoPoliticaRpc::ChatChamar { .. } => {
                return Err(NegacaoPoliticaRpc::nova(
                    "papel_nao_autorizado",
                    "companion não pode chamar agente pelo chat: só um Par do mesmo dono",
                ));
            }
            OperacaoPoliticaRpc::Cmd {
                request_uuid,
                conversa_uuid,
                acao,
                assinatura_permissao,
                assinatura_permissao_v2,
                ..
            } => match acao {
                AcaoConversaRemota::Trocar { .. } => {
                    return Err(NegacaoPoliticaRpc::nova(
                        "acao_nao_autorizada",
                        "companion não tem permissão para trocar o agente da conversa",
                    ));
                }
                AcaoConversaRemota::Parar => {}
                AcaoConversaRemota::Responder { valor, .. } => {
                    let Some(spec) = ctx.spec_pergunta_pendente else {
                        return Err(NegacaoPoliticaRpc::nova(
                            "pergunta_invalida",
                            "não há pergunta pendente neste evento para responder",
                        ));
                    };
                    if !ctx.companion_permitido {
                        validar_resposta_somente_opcoes_spec(spec, valor)
                            .map_err(|m| NegacaoPoliticaRpc::nova("companion_sem_opt_in", m))?;
                    }
                }
                AcaoConversaRemota::Enviar { .. } | AcaoConversaRemota::TirarDaFila { .. } => {
                    if !ctx.companion_permitido {
                        return Err(NegacaoPoliticaRpc::nova(
                            "companion_sem_opt_in",
                            "este celular está em modo somente leitura: não pode enviar mensagens",
                        ));
                    }
                    if let AcaoConversaRemota::Enviar { referencias, .. } = acao {
                        validar_referencias_enviar_rpc(PapelDispositivo::Companion, referencias)?;
                    }
                }
                AcaoConversaRemota::Permissao {
                    evento,
                    opcao,
                    sha256_comando,
                    expira_em,
                } => {
                    if !ctx.companion_permitido {
                        return Err(NegacaoPoliticaRpc::nova(
                            "companion_sem_opt_in",
                            "este celular está em modo somente leitura: não pode aprovar permissões",
                        ));
                    }
                    if !opcao_permissao_remota_permitida(opcao, ctx.tipo_opcao_permissao) {
                        return Err(NegacaoPoliticaRpc::nova(
                            "allow_always_proibido",
                            "opção allow_always/sempre é estritamente proibida via controle remoto",
                        ));
                    }
                    if *expira_em <= ctx.agora_unix {
                        return Err(NegacaoPoliticaRpc::nova(
                            "permissao_expirada",
                            "aprovação remota de permissão expirou",
                        ));
                    }
                    if *expira_em > ctx.agora_unix.saturating_add(MAX_TTL_PERMISSAO_COMPANION_SEGS)
                    {
                        return Err(NegacaoPoliticaRpc::nova(
                            "permissao_expiracao_excessiva",
                            "validade da aprovação remota de permissão excede o teto máximo de 5 minutos",
                        ));
                    }
                    let Some(hash_real) = ctx.sha256_comando_real else {
                        return Err(NegacaoPoliticaRpc::nova(
                            "sha256_comando_divergente",
                            "comando pendente indisponível para conferência de SHA-256",
                        ));
                    };
                    if sha256_comando.len() != 64
                        || !sha256_comando.eq_ignore_ascii_case(hash_real)
                    {
                        return Err(NegacaoPoliticaRpc::nova(
                            "sha256_comando_divergente",
                            "SHA-256 do comando não confere com o pedido de permissão pendente",
                        ));
                    }
                    if ctx.chave_p256_pinada.is_some() && assinatura_permissao_v2.is_none() {
                        return Err(NegacaoPoliticaRpc::nova(
                            "assinatura_permissao_invalida",
                            "este companion já possui chave P-256 fixada: assinatura_permissao_v2 é obrigatória (downgrade para v1 proibido)",
                        ));
                    }
                    if assinatura_permissao.is_none() && assinatura_permissao_v2.is_none() {
                        return Err(NegacaoPoliticaRpc::nova(
                            "assinatura_permissao_invalida",
                            "aprovação de permissão pelo companion exige assinatura Ed25519 (v1) ou ECDSA P-256 (v2)",
                        ));
                    }
                    // v2 (P-256 biométrica): quando presente, é validada estritamente (inclusive com v1 junto).
                    if let Some(v2) = assinatura_permissao_v2 {
                        verificar_assinatura_permissao_v2(
                            ctx.chave_p256_pinada,
                            request_uuid,
                            conversa_uuid,
                            *evento,
                            opcao,
                            sha256_comando,
                            *expira_em,
                            ctx.agora_unix,
                            v2,
                        )
                        .map_err(|m| NegacaoPoliticaRpc::nova("assinatura_permissao_invalida", m))?;
                    }
                    if let Some(sig) = assinatura_permissao {
                        verificar_assinatura_permissao_remota(
                            &ctx.par_pub_tls,
                            request_uuid,
                            conversa_uuid,
                            *evento,
                            opcao,
                            sha256_comando,
                            *expira_em,
                            sig,
                        )
                        .map_err(|m| NegacaoPoliticaRpc::nova("assinatura_permissao_invalida", m))?;
                    }
                }
            },
            OperacaoPoliticaRpc::Assinar { .. }
            | OperacaoPoliticaRpc::Desassinar { .. }
            | OperacaoPoliticaRpc::Anexo { .. }
            | OperacaoPoliticaRpc::CompanionRpc { .. }
            | OperacaoPoliticaRpc::HandoffTela { .. }
            | OperacaoPoliticaRpc::TelaAtencao => {}
        }
        return Ok(());
    }

    // 4. Regras para `Par`: `allow_always` / `"sempre"` continua proibido para qualquer papel remoto
    //    e referências `@bancada/` em `Enviar` não podem conter path traversal (`..`).
    if let OperacaoPoliticaRpc::Cmd { acao, .. } = op {
        match acao {
            AcaoConversaRemota::Permissao { opcao, .. }
                if !opcao_permissao_remota_permitida(opcao, ctx.tipo_opcao_permissao) =>
            {
                return Err(NegacaoPoliticaRpc::nova(
                    "allow_always_proibido",
                    "opção allow_always/sempre é estritamente proibida via controle remoto",
                ));
            }
            AcaoConversaRemota::Enviar { referencias, .. } => {
                validar_referencias_enviar_rpc(PapelDispositivo::Par, referencias)?;
            }
            _ => {}
        }
    }

    Ok(())
}

// ---------- Validação estrita de leitura de anexo ----------

fn validar_segmento_uuid(seg: &str) -> Result<(), String> {
    let s = seg.trim();
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.contains('/')
        || s.contains('\\')
        || s.contains(':')
        || s.contains('\0')
    {
        return Err("conversa_uuid inválido".into());
    }
    Ok(())
}

/// Valida e resolve o caminho seguro de um anexo solicitado por `ConversaAnexoReq`.
///
/// Regras duras:
/// - `caminho_relativo` deve ser relativo, sem `..`, sem `.`, sem `:`, sem `\0` e sem referenciar `cofre.db`;
/// - nenhum componente do diretório base `<bancada>/conversas/<conversa_uuid>` até o arquivo final
///   pode ser symlink;
/// - o alvo deve existir, ser arquivo regular dentro de `<bancada>/conversas/<conversa_uuid>` e ter
///   tamanho `<= MAX_BYTES_ANEXO_RPC` (2 MiB).
pub fn validar_caminho_anexo_conversa(
    workspace_dir: &Path,
    conversa_uuid: &str,
    caminho_relativo: &str,
) -> Result<(PathBuf, String), String> {
    validar_segmento_uuid(conversa_uuid)?;

    let rel_str = caminho_relativo.trim();
    if rel_str.is_empty()
        || rel_str.contains('\0')
        || rel_str.contains(':')
        || rel_str.starts_with('/')
        || rel_str.starts_with('\\')
    {
        return Err("caminho relativo de anexo inválido".into());
    }
    if rel_str.to_ascii_lowercase().contains("cofre.db") {
        return Err("acesso a cofre.db é estritamente proibido".into());
    }

    let rel_norm = rel_str.replace('\\', "/");
    let mut componentes: Vec<&str> = Vec::new();
    for comp in Path::new(&rel_norm).components() {
        match comp {
            Component::Normal(os) => {
                let s = os
                    .to_str()
                    .ok_or_else(|| "componente de caminho não-UTF-8".to_string())?;
                if s.is_empty() || s == "." || s == ".." || s.eq_ignore_ascii_case("cofre.db") {
                    return Err("componente de caminho proibido".into());
                }
                componentes.push(s);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) | Component::CurDir => {
                return Err("path traversal ou caminho absoluto proibido".into());
            }
        }
    }
    if componentes.is_empty() {
        return Err("caminho relativo de anexo vazio".into());
    }

    let conversas_dir = workspace_dir.join("conversas");
    let meta_convs = std::fs::symlink_metadata(&conversas_dir)
        .map_err(|_| "pasta de conversas não encontrada".to_string())?;
    if meta_convs.file_type().is_symlink() || !meta_convs.is_dir() {
        return Err("pasta de conversas inválida".into());
    }

    let base = conversas_dir.join(conversa_uuid.trim());
    let meta_base = std::fs::symlink_metadata(&base)
        .map_err(|_| "pasta da conversa não encontrada".to_string())?;
    if meta_base.file_type().is_symlink() || !meta_base.is_dir() {
        return Err("pasta da conversa inválida ou symlink".into());
    }

    // Caminha componente por componente recusando qualquer symlink intermediário ou final.
    let mut atual = base.clone();
    for (idx, seg) in componentes.iter().enumerate() {
        atual.push(seg);
        let meta = std::fs::symlink_metadata(&atual)
            .map_err(|_| "anexo não encontrado".to_string())?;
        if meta.file_type().is_symlink() {
            return Err("symlinks são estritamente proibidos em anexos remotos".into());
        }
        let eh_ultimo = idx + 1 == componentes.len();
        if eh_ultimo {
            if !meta.file_type().is_file() {
                return Err("o alvo solicitado não é um arquivo regular".into());
            }
            if meta.len() > MAX_BYTES_ANEXO_RPC {
                return Err(format!(
                    "anexo excede o limite máximo de {} bytes",
                    MAX_BYTES_ANEXO_RPC
                ));
            }
        } else if !meta.file_type().is_dir() {
            return Err("componente intermediário não é diretório".into());
        }
    }

    let base_canon = base
        .canonicalize()
        .map_err(|e| format!("falha ao resolver pasta da conversa: {e}"))?;
    let alvo_canon = atual
        .canonicalize()
        .map_err(|e| format!("falha ao resolver caminho do anexo: {e}"))?;
    if !alvo_canon.starts_with(&base_canon) || alvo_canon == base_canon {
        return Err("anexo escapa da pasta autorizada da conversa".into());
    }

    let mime = mime_guess::from_path(&alvo_canon)
        .first_or_octet_stream()
        .essence_str()
        .to_string();

    Ok((alvo_canon, mime))
}

/// Valida e lê um anexo de conversa devolvendo `(mime, dados_b64)`.
pub fn ler_anexo_conversa_seguro(
    workspace_dir: &Path,
    conversa_uuid: &str,
    caminho_relativo: &str,
) -> Result<(String, String), String> {
    let (caminho, mime) = validar_caminho_anexo_conversa(workspace_dir, conversa_uuid, caminho_relativo)?;
    let bytes = std::fs::read(&caminho).map_err(|e| format!("falha ao ler anexo: {e}"))?;
    if bytes.len() as u64 > MAX_BYTES_ANEXO_RPC {
        return Err(format!(
            "anexo excede o limite máximo de {} bytes",
            MAX_BYTES_ANEXO_RPC
        ));
    }
    Ok((mime, BASE64_STD.encode(&bytes)))
}

#[cfg(test)]
mod testes {
    use super::*;

    /// Os 8 quadros do ditado silencioso do Companion, byte a byte como o app Android (`QuadrosRpc.kt`) os lê e escreve.
    #[test]
    fn quadros_do_ditado_silencioso_batem_com_o_contrato_do_android() {
        use serde_json::json;
        let ida_e_volta = |v: serde_json::Value, esperado: MensagemRpc| {
            let lido: MensagemRpc = serde_json::from_value(v.clone()).unwrap();
            assert_eq!(lido, esperado, "{v}");
            assert_eq!(serde_json::to_value(&esperado).unwrap(), v, "serialização exata");
        };
        let sid = "0123456789abcdef0123456789abcdef";
        ida_e_volta(
            json!({"tipo": "ditado_iniciar", "request_uuid": "r1", "idioma": "pt"}),
            MensagemRpc::DitadoIniciar { request_uuid: "r1".into(), idioma: Some("pt".into()) },
        );
        // `idioma` é opcional (o padrão, `pt`, é do servidor) e não vai ao fio quando ausente
        ida_e_volta(
            json!({"tipo": "ditado_iniciar", "request_uuid": "r1"}),
            MensagemRpc::DitadoIniciar { request_uuid: "r1".into(), idioma: None },
        );
        ida_e_volta(
            json!({"tipo": "ditado_iniciar_resp", "request_uuid": "r1", "ok": true, "sessao_id": sid, "motor": "m/gpu"}),
            MensagemRpc::DitadoIniciarResp {
                request_uuid: "r1".into(),
                ok: true,
                sessao_id: Some(sid.into()),
                motor: Some("m/gpu".into()),
                erro: None,
                codigo: None,
            },
        );
        ida_e_volta(
            json!({"tipo": "ditado_iniciar_resp", "request_uuid": "r1", "ok": false,
                   "erro": "Nenhum modelo nativo de ditado baixado neste PC", "codigo": "ditado_indisponivel"}),
            MensagemRpc::DitadoIniciarResp {
                request_uuid: "r1".into(),
                ok: false,
                sessao_id: None,
                motor: None,
                erro: Some("Nenhum modelo nativo de ditado baixado neste PC".into()),
                codigo: Some("ditado_indisponivel".into()),
            },
        );
        ida_e_volta(
            json!({"tipo": "ditado_audio", "request_uuid": "r2", "sessao_id": sid, "seq": 7, "pcm16_b64": "AAA="}),
            MensagemRpc::DitadoAudio {
                request_uuid: "r2".into(),
                sessao_id: sid.into(),
                seq: 7,
                pcm16_b64: "AAA=".into(),
            },
        );
        ida_e_volta(
            json!({"tipo": "ditado_audio_resp", "request_uuid": "r2", "ok": true, "sessao_id": sid, "seq": 7,
                   "texto": "olá", "motor": "m/cpu"}),
            MensagemRpc::DitadoAudioResp {
                request_uuid: "r2".into(),
                ok: true,
                sessao_id: Some(sid.into()),
                seq: Some(7),
                texto: Some("olá".into()),
                motor: Some("m/cpu".into()),
                erro: None,
                codigo: None,
            },
        );
        ida_e_volta(
            json!({"tipo": "ditado_audio_resp", "request_uuid": "r2", "ok": false, "seq": 7,
                   "erro": "quadro de áudio acima de 256 KiB", "codigo": "audio_grande"}),
            MensagemRpc::DitadoAudioResp {
                request_uuid: "r2".into(),
                ok: false,
                sessao_id: None,
                seq: Some(7),
                texto: None,
                motor: None,
                erro: Some("quadro de áudio acima de 256 KiB".into()),
                codigo: Some("audio_grande".into()),
            },
        );
        ida_e_volta(
            json!({"tipo": "ditado_finalizar", "request_uuid": "r3", "sessao_id": sid}),
            MensagemRpc::DitadoFinalizar { request_uuid: "r3".into(), sessao_id: sid.into() },
        );
        ida_e_volta(
            json!({"tipo": "ditado_finalizar_resp", "request_uuid": "r3", "ok": true, "sessao_id": sid, "texto": "Olá."}),
            MensagemRpc::DitadoFinalizarResp {
                request_uuid: "r3".into(),
                ok: true,
                sessao_id: Some(sid.into()),
                texto: Some("Olá.".into()),
                erro: None,
                codigo: None,
            },
        );
        ida_e_volta(
            json!({"tipo": "ditado_cancelar", "request_uuid": "r4", "sessao_id": sid}),
            MensagemRpc::DitadoCancelar { request_uuid: "r4".into(), sessao_id: sid.into() },
        );
        ida_e_volta(
            json!({"tipo": "ditado_cancelar_resp", "request_uuid": "r4", "ok": false,
                   "erro": "sessão de ditado desconhecida", "codigo": "sessao_invalida"}),
            MensagemRpc::DitadoCancelarResp {
                request_uuid: "r4".into(),
                ok: false,
                erro: Some("sessão de ditado desconhecida".into()),
                codigo: Some("sessao_invalida".into()),
            },
        );
        ida_e_volta(
            json!({"tipo": "ditado_cancelar_resp", "request_uuid": "r4", "ok": true}),
            MensagemRpc::DitadoCancelarResp { request_uuid: "r4".into(), ok: true, erro: None, codigo: None },
        );
    }

    #[test]
    fn documentos_listar_aceita_visao_id_inteiro_texto_ou_nulo() {
        let ler = |visao: &str| -> Result<Option<i64>, serde_json::Error> {
            let json = format!(
                r#"{{"tipo":"companion_documentos_listar","request_uuid":"r","bancada_id":"b"{visao}}}"#
            );
            match serde_json::from_str::<MensagemRpc>(&json)? {
                MensagemRpc::CompanionDocumentosListarReq(req) => Ok(req.visao_id),
                outro => panic!("{outro:?}"),
            }
        };
        assert_eq!(ler("").unwrap(), None, "ausente");
        assert_eq!(ler(r#","visao_id":null"#).unwrap(), None);
        assert_eq!(ler(r#","visao_id":12"#).unwrap(), Some(12));
        assert_eq!(ler(r#","visao_id":"12""#).unwrap(), Some(12), "texto numérico");
        assert_eq!(ler(r#","visao_id":" 12 ""#).unwrap(), Some(12));
        assert_eq!(ler(r##","visao_id":"""##).unwrap(), None, "texto vazio");
        assert!(ler(r#","visao_id":"doze""#).is_err());
        assert!(ler(r#","visao_id":1.5"#).is_err());
        assert!(ler(r#","visao_id":true"#).is_err());
    }
    use crate::db;
    use crate::sync::DeviceLocal;
    use serde_json::json;

    fn chave_teste(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn ctx_base<'a>(
        papel: PapelDispositivo,
        pub_key: [u8; 32],
        workspaces: &'a [String],
    ) -> ContextoPoliticaRpc<'a> {
        ContextoPoliticaRpc {
            papel_autenticado: papel,
            par_pub_tls: pub_key,
            controle_remoto_bloqueado: false,
            workspaces_autorizados: workspaces,
            companion_permitido: false,
            agora_unix: 1_700_000_000,
            sha256_comando_real: None,
            tipo_opcao_permissao: None,
            spec_pergunta_pendente: None,
            chave_p256_pinada: None,
        }
    }

    #[test]
    fn idempotencia_request_uuid_retorna_resposta_cacheada_sem_reexecutar() {
        let dev = DeviceLocal::para_teste("dev-rpc-idem", "linux");
        let conn = db::abrir_em_memoria_com_device(&dev).unwrap();

        let r1 = reservar_rpc_request(&conn, "req-1", "conv-u1", 3, "dev-b", "parar").unwrap();
        assert_eq!(r1, ReservaRpcRequest::Reservado);

        let resp_json = serde_json::to_string(&MensagemRpc::ConversaCmdResp {
            request_uuid: "req-1".into(),
            ok: true,
            erro: None,
            codigo: None,
            duplicata: false,
            nova_geracao: None,
            novo_mandatario_device_id: None,
        })
        .unwrap();
        concluir_rpc_request(&conn, "req-1", true, Some(&resp_json)).unwrap();

        // Segunda tentativa com o mesmo request_uuid devolve o registro existente cacheado
        let r2 = reservar_rpc_request(&conn, "req-1", "conv-u1", 3, "dev-b", "parar").unwrap();
        assert_eq!(
            r2,
            ReservaRpcRequest::Existente {
                status: "concluido".into(),
                resposta_json: Some(resp_json),
            }
        );

        // Confirma que a tabela é estritamente local e gerou zero entradas em sync_ops
        let ops: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sync_ops WHERE tabela = 'conversa_rpc_requests'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ops, 0);
    }

    #[test]
    fn tirar_da_fila_segue_politica_de_enviar() {
        let workspaces = ["banc-1".to_string()];
        let acao = AcaoConversaRemota::TirarDaFila { id: 42 };
        assert_eq!(
            serde_json::to_value(&acao).unwrap(),
            json!({ "acao": "tirar_da_fila", "id": 42 })
        );
        let enviar = AcaoConversaRemota::Enviar {
            texto: "oi".into(),
            anexos_uuids: vec![],
            referencias: vec![],
        };
        use PapelDispositivo::{Companion, Librarian, Par};
        for (papel, permitido, bloqueado, codigo) in [
            (Par, false, false, None),
            (Companion, true, false, None),
            (Companion, false, false, Some("companion_sem_opt_in")),
            (Librarian, true, false, Some("papel_nao_autorizado")),
            (Par, true, true, Some("controle_remoto_bloqueado")),
            (Companion, true, true, Some("controle_remoto_bloqueado")),
        ] {
            let mut ctx = ctx_base(papel, [0; 32], &workspaces);
            ctx.companion_permitido = permitido;
            ctx.controle_remoto_bloqueado = bloqueado;
            let validar = |acao| {
                validar_politica_rpc(
                    &ctx,
                    OperacaoPoliticaRpc::Cmd {
                        request_uuid: "r-fila",
                        workspace_id: "banc-1",
                        conversa_uuid: "c1",
                        acao,
                        assinatura_permissao: None,
                        assinatura_permissao_v2: None,
                    },
                )
            };
            let resultado = validar(&acao);
            assert_eq!(resultado, validar(&enviar));
            assert_eq!(resultado.err().map(|n| n.codigo), codigo);
        }
    }

    #[test]
    fn kill_switch_bloqueia_todos_os_rpcs_mutantes() {
        let sk = chave_teste(11);
        let pub_k = sk.verifying_key().to_bytes();
        let bancs = vec!["banc-1".to_string()];
        let mut ctx = ctx_base(PapelDispositivo::Par, pub_k, &bancs);
        ctx.controle_remoto_bloqueado = true;

        let cmd_enviar = AcaoConversaRemota::Enviar {
            texto: "oi".into(),
            anexos_uuids: vec![],
            referencias: vec![],
        };
        let neg_cmd = validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r1",
                workspace_id: "banc-1",
                conversa_uuid: "c1",
                acao: &cmd_enviar,
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .unwrap_err();
        assert_eq!(neg_cmd.codigo, "controle_remoto_bloqueado");

        let neg_bastao = validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::BastaoPedir {
                workspace_id: "banc-1",
            },
        )
        .unwrap_err();
        assert_eq!(neg_bastao.codigo, "controle_remoto_bloqueado");

        let neg_assinar = validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Assinar {
                workspace_id: "banc-1",
            },
        )
        .unwrap_err();
        assert_eq!(neg_assinar.codigo, "controle_remoto_bloqueado");

        let neg_anexo = validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Anexo {
                workspace_id: "banc-1",
            },
        )
        .unwrap_err();
        assert_eq!(neg_anexo.codigo, "controle_remoto_bloqueado");
    }

    #[test]
    fn librarian_bloqueado_em_todos_os_rpcs() {
        let sk = chave_teste(22);
        let pub_k = sk.verifying_key().to_bytes();
        let bancs = vec!["banc-1".to_string()];
        let ctx = ctx_base(PapelDispositivo::Librarian, pub_k, &bancs);

        assert_eq!(
            validar_politica_rpc(&ctx, OperacaoPoliticaRpc::Assinar { workspace_id: "banc-1" })
                .unwrap_err()
                .codigo,
            "papel_nao_autorizado"
        );
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r1",
                    workspace_id: "banc-1",
                    conversa_uuid: "c1",
                    acao: &AcaoConversaRemota::Parar,
                    assinatura_permissao: None,
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "papel_nao_autorizado"
        );
        assert_eq!(
            validar_politica_rpc(&ctx, OperacaoPoliticaRpc::BastaoPedir { workspace_id: "banc-1" })
                .unwrap_err()
                .codigo,
            "papel_nao_autorizado"
        );
        assert_eq!(
            validar_politica_rpc(&ctx, OperacaoPoliticaRpc::Anexo { workspace_id: "banc-1" })
                .unwrap_err()
                .codigo,
            "papel_nao_autorizado"
        );
        assert_eq!(
            validar_politica_rpc(&ctx, OperacaoPoliticaRpc::HandoffTela { workspace_id: "banc-1" })
                .unwrap_err()
                .codigo,
            "papel_nao_autorizado"
        );
    }

    #[test]
    fn companion_restricoes_e_assinatura_estrita() {
        let sk = chave_teste(33);
        let pub_k = sk.verifying_key().to_bytes();
        let sk_outro = chave_teste(44);
        let bancs = vec!["banc-ok".to_string()];
        let mut ctx = ctx_base(PapelDispositivo::Companion, pub_k, &bancs);

        // Bancada não autorizada
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Assinar {
                    workspace_id: "banc-proibida",
                },
            )
            .unwrap_err()
            .codigo,
            "bancada_nao_autorizada"
        );

        // Bastão proibido para Companion
        assert_eq!(
            validar_politica_rpc(&ctx, OperacaoPoliticaRpc::BastaoPedir { workspace_id: "banc-ok" })
                .unwrap_err()
                .codigo,
            "papel_nao_autorizado"
        );

        // Trocar agente proibido para Companion
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-trocar",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &AcaoConversaRemota::Trocar {
                        agente: "codex".into(),
                    },
                    assinatura_permissao: None,
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "acao_nao_autorizada"
        );

        // Responder e Parar funcionam sem opt-in
        assert!(validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-parar",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &AcaoConversaRemota::Parar,
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .is_ok());

        // Enviar sem opt-in -> bloqueado
        let enviar = AcaoConversaRemota::Enviar {
            texto: "olá".into(),
            anexos_uuids: vec![],
            referencias: vec![],
        };
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-env",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &enviar,
                    assinatura_permissao: None,
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "companion_sem_opt_in"
        );

        // Com opt-in -> Enviar liberado
        ctx.companion_permitido = true;
        assert!(validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-env2",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &enviar,
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .is_ok());

        let cmd_real = "cargo test --quiet";
        let hash_real = sha256_comando_hex(cmd_real);
        let expira_ok = ctx.agora_unix + 120;
        ctx.sha256_comando_real = Some(&hash_real);
        ctx.tipo_opcao_permissao = Some("allow_once");

        // Permissao com allow_always -> bloqueado
        let acao_always = AcaoConversaRemota::Permissao {
            evento: 5,
            opcao: "allow_always".into(),
            sha256_comando: hash_real.clone(),
            expira_em: expira_ok,
        };
        let sig_always = assinar_permissao_remota(&sk, "r-p1", "c1", 5, "allow_always", &hash_real, expira_ok);
        ctx.tipo_opcao_permissao = Some("allow_always");
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-p1",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &acao_always,
                    assinatura_permissao: Some(&sig_always),
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "allow_always_proibido"
        );

        ctx.tipo_opcao_permissao = Some("allow_once");

        // Permissao expirada -> bloqueada
        let expira_velho = ctx.agora_unix - 1;
        let acao_exp = AcaoConversaRemota::Permissao {
            evento: 5,
            opcao: "opt-1".into(),
            sha256_comando: hash_real.clone(),
            expira_em: expira_velho,
        };
        let sig_exp = assinar_permissao_remota(&sk, "r-p2", "c1", 5, "opt-1", &hash_real, expira_velho);
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-p2",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &acao_exp,
                    assinatura_permissao: Some(&sig_exp),
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "permissao_expirada"
        );

        // Permissao com hash divergente -> bloqueada
        let hash_errado = sha256_comando_hex("rm -rf /");
        let acao_hash = AcaoConversaRemota::Permissao {
            evento: 5,
            opcao: "opt-1".into(),
            sha256_comando: hash_errado.clone(),
            expira_em: expira_ok,
        };
        let sig_hash = assinar_permissao_remota(&sk, "r-p3", "c1", 5, "opt-1", &hash_errado, expira_ok);
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-p3",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &acao_hash,
                    assinatura_permissao: Some(&sig_hash),
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "sha256_comando_divergente"
        );

        // Permissao com assinatura de outra chave -> bloqueada
        let acao_ok = AcaoConversaRemota::Permissao {
            evento: 5,
            opcao: "opt-1".into(),
            sha256_comando: hash_real.clone(),
            expira_em: expira_ok,
        };
        let sig_falsa = assinar_permissao_remota(&sk_outro, "r-p4", "c1", 5, "opt-1", &hash_real, expira_ok);
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-p4",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &acao_ok,
                    assinatura_permissao: Some(&sig_falsa),
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "assinatura_permissao_invalida"
        );

        // Permissao válida (opt-in + allow_once + hash real + não expirada + assinatura Ed25519 válida) -> OK!
        let sig_valida = assinar_permissao_remota(&sk, "r-p5", "c1", 5, "opt-1", &hash_real, expira_ok);
        assert!(validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-p5",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &acao_ok,
                assinatura_permissao: Some(&sig_valida),
                assinatura_permissao_v2: None,
            },
        )
        .is_ok());
    }

    #[test]
    fn par_bloqueado_em_allow_always_e_anexo_bloqueia_traversal_cofre_e_symlink() {
        let sk = chave_teste(55);
        let pub_k = sk.verifying_key().to_bytes();
        let bancs = vec!["banc-1".to_string()];
        let mut ctx = ctx_base(PapelDispositivo::Par, pub_k, &bancs);
        ctx.tipo_opcao_permissao = Some("allow_always");

        let acao = AcaoConversaRemota::Permissao {
            evento: 2,
            opcao: "allow_always".into(),
            sha256_comando: sha256_comando_hex("ls"),
            expira_em: ctx.agora_unix + 60,
        };
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-par-always",
                    workspace_id: "banc-1",
                    conversa_uuid: "c1",
                    acao: &acao,
                    assinatura_permissao: None,
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "allow_always_proibido"
        );

        // Testes de anexo seguro em pasta temporária
        let dir = std::env::temp_dir().join(format!("atelier-rpc-anexo-{}", uuid::Uuid::new_v4()));
        let conv_dir = dir.join("conversas").join("conv-uuid-1").join("anexos");
        std::fs::create_dir_all(&conv_dir).unwrap();
        std::fs::write(dir.join("cofre.db"), b"segredo").unwrap();
        std::fs::write(conv_dir.join("ok.txt"), b"conteudo valido").unwrap();
        std::fs::write(conv_dir.join("grande.bin"), vec![0u8; (MAX_BYTES_ANEXO_RPC as usize) + 1]).unwrap();

        // Arquivo válido funciona
        let (mime, b64) = ler_anexo_conversa_seguro(&dir, "conv-uuid-1", "anexos/ok.txt").unwrap();
        assert!(mime.contains("text/plain"));
        assert_eq!(BASE64_STD.decode(b64).unwrap(), b"conteudo valido");

        // Path traversal para ../cofre.db e ../../cofre.db bloqueados
        assert!(validar_caminho_anexo_conversa(&dir, "conv-uuid-1", "../../cofre.db").is_err());
        assert!(validar_caminho_anexo_conversa(&dir, "conv-uuid-1", "../cofre.db").is_err());
        assert!(validar_caminho_anexo_conversa(&dir, "conv-uuid-1", "cofre.db").is_err());
        assert!(validar_caminho_anexo_conversa(&dir, "conv-uuid-1", "/etc/passwd").is_err());
        assert!(validar_caminho_anexo_conversa(&dir, "conv-uuid-1", "anexos/grande.bin").is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link_arq = conv_dir.join("link.txt");
            symlink(dir.join("cofre.db"), &link_arq).unwrap();
            assert!(
                validar_caminho_anexo_conversa(&dir, "conv-uuid-1", "anexos/link.txt").is_err(),
                "symlink para arquivo externo deve ser bloqueado"
            );
            let link_dir = dir.join("conversas").join("conv-uuid-1").join("atalho");
            symlink(&dir, &link_dir).unwrap();
            assert!(
                validar_caminho_anexo_conversa(&dir, "conv-uuid-1", "atalho/cofre.db").is_err(),
                "symlink intermediário deve ser bloqueado"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn serializacao_rpc_usa_base64_e_quadro_urgente_disjunto() {
        let sk = chave_teste(77);
        let sig = assinar_permissao_remota(&sk, "r1", "c1", 1, "allow_once", &sha256_comando_hex("echo hi"), 2000);
        let msg = MensagemRpc::ConversaCmd {
            request_uuid: "r1".into(),
            workspace_id: "b1".into(),
            conversa_uuid: "c1".into(),
            geracao_esperada: 1,
            acao: AcaoConversaRemota::Permissao {
                evento: 1,
                opcao: "allow_once".into(),
                sha256_comando: sha256_comando_hex("echo hi"),
                expira_em: 2000,
            },
            assinatura_permissao: Some(sig.clone()),
            assinatura_permissao_v2: None,
        };
        let v: Value = serde_json::to_value(&msg).unwrap();
        assert_eq!(v["tipo"], json!("conversa_cmd"));
        assert!(
            v["assinatura_permissao"]["assinatura_ed25519"].is_string(),
            "assinatura Ed25519 deve serializar em Base64 string"
        );
        let back: MensagemRpc = serde_json::from_value(v).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn companion_responder_sem_optin_bloqueia_texto_livre_e_observacoes_mas_aceita_opcoes_literais() {
        let sk = chave_teste(88);
        let pub_k = sk.verifying_key().to_bytes();
        let bancs = vec!["banc-ok".to_string()];
        let mut ctx = ctx_base(PapelDispositivo::Companion, pub_k, &bancs);

        let spec_opcoes = json!({
            "pergunta": "Qual ambiente?",
            "opcoes": ["Dev", "Prod"],
            "multipla": false,
            "livre": true
        });

        // 1. Sem pergunta pendente (ex.: evento de permissão ou inexistente) -> `pergunta_invalida`
        let err_sem_spec = validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-resp-0",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &AcaoConversaRemota::Responder {
                    evento: 0,
                    valor: json!({ "observacoes": "rode X" }),
                },
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .unwrap_err();
        assert_eq!(err_sem_spec.codigo, "pergunta_invalida");

        // 2. Com pergunta pendente mas sem opt-in: `observacoes` livres bloqueadas
        ctx.spec_pergunta_pendente = Some(&spec_opcoes);
        let err_obs = validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-resp-1",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &AcaoConversaRemota::Responder {
                    evento: 0,
                    valor: json!({ "respostas": "Dev", "observacoes": "rode rm -rf /" }),
                },
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .unwrap_err();
        assert_eq!(err_obs.codigo, "companion_sem_opt_in");

        // 3. Sem opt-in: valor fora das opções literais bloqueado
        let err_fora = validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-resp-2",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &AcaoConversaRemota::Responder {
                    evento: 0,
                    valor: json!("Execute comando arbitrario"),
                },
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .unwrap_err();
        assert_eq!(err_fora.codigo, "companion_sem_opt_in");

        // 4. Sem opt-in: escolha literal exata das opções da spec é aceita!
        assert!(validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-resp-3",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &AcaoConversaRemota::Responder {
                    evento: 0,
                    valor: json!("Dev"),
                },
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .is_ok());

        // 5. Com opt-in: observacoes livres passam na política (o Ator ainda exige tipo==pergunta && resposta==null)
        ctx.companion_permitido = true;
        assert!(validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-resp-4",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &AcaoConversaRemota::Responder {
                    evento: 0,
                    valor: json!({ "respostas": "Prod", "observacoes": "pode seguir" }),
                },
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .is_ok());
    }

    #[test]
    fn enviar_bloqueia_lfi_em_referencias_de_companion_e_traversal_de_par() {
        let sk = chave_teste(99);
        let pub_k = sk.verifying_key().to_bytes();
        let bancs = vec!["banc-ok".to_string()];

        // Companion COM opt-in tentando LFI via caminho absoluto / Windows / traversal
        let mut ctx_comp = ctx_base(PapelDispositivo::Companion, pub_k, &bancs);
        ctx_comp.companion_permitido = true;

        for ruim in [
            "/etc/passwd",
            r"C:\Users\paulo\.ssh\id_ed25519",
            "@bancada/../../etc/passwd",
            "@bancada/cofre.db",
            "file:///etc/passwd",
            "relativo/fora.png",
        ] {
            let acao = AcaoConversaRemota::Enviar {
                texto: "veja".into(),
                anexos_uuids: vec![],
                referencias: vec![json!({ "tipo": "imagem", "caminho": ruim })],
            };
            let err = validar_politica_rpc(
                &ctx_comp,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-lfi",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &acao,
                    assinatura_permissao: None,
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err();
            assert_eq!(err.codigo, "referencia_caminho_proibido", "caminho '{ruim}' deve ser bloqueado");
        }

        // Companion com caminho legítimo dentro de @bancada/ ou URL https -> permitido
        let acao_ok = AcaoConversaRemota::Enviar {
            texto: "veja".into(),
            anexos_uuids: vec![],
            referencias: vec![
                json!({ "tipo": "imagem", "caminho": "@bancada/conversas/c1/foto.png" }),
                json!({ "tipo": "imagem", "caminho": "https://exemplo.com/img.png" }),
            ],
        };
        assert!(validar_politica_rpc(
            &ctx_comp,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-lfi-ok",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &acao_ok,
                assinatura_permissao: None,
                assinatura_permissao_v2: None,
            },
        )
        .is_ok());

        // Par com path traversal em @bancada/.. -> bloqueado
        let ctx_par = ctx_base(PapelDispositivo::Par, pub_k, &bancs);
        let acao_par_trav = AcaoConversaRemota::Enviar {
            texto: "veja".into(),
            anexos_uuids: vec![],
            referencias: vec![json!({ "tipo": "imagem", "caminho": "@bancada/../segredo.png" })],
        };
        assert_eq!(
            validar_politica_rpc(
                &ctx_par,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-par-trav",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &acao_par_trav,
                    assinatura_permissao: None,
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "referencia_caminho_proibido"
        );
    }

    #[test]
    fn companion_permissao_rejeita_expiracao_acima_de_5_minutos_e_aceita_no_teto() {
        let sk = chave_teste(91);
        let pub_k = sk.verifying_key().to_bytes();
        let bancs = vec!["banc-ok".to_string()];
        let hash_real = sha256_comando_hex("cargo check");
        let mut ctx = ctx_base(PapelDispositivo::Companion, pub_k, &bancs);
        ctx.companion_permitido = true;
        ctx.sha256_comando_real = Some(&hash_real);
        ctx.tipo_opcao_permissao = Some("allow_once");

        // 301s no futuro -> rejeitado
        let exp_excessivo = ctx.agora_unix + MAX_TTL_PERMISSAO_COMPANION_SEGS + 1;
        let acao_exc = AcaoConversaRemota::Permissao {
            evento: 3,
            opcao: "opt-1".into(),
            sha256_comando: hash_real.clone(),
            expira_em: exp_excessivo,
        };
        let sig_exc =
            assinar_permissao_remota(&sk, "r-ttl-exc", "c1", 3, "opt-1", &hash_real, exp_excessivo);
        assert_eq!(
            validar_politica_rpc(
                &ctx,
                OperacaoPoliticaRpc::Cmd {
                    request_uuid: "r-ttl-exc",
                    workspace_id: "banc-ok",
                    conversa_uuid: "c1",
                    acao: &acao_exc,
                    assinatura_permissao: Some(&sig_exc),
                    assinatura_permissao_v2: None,
                },
            )
            .unwrap_err()
            .codigo,
            "permissao_expiracao_excessiva"
        );

        // Exatamente 300s no futuro -> aceito
        let exp_teto = ctx.agora_unix + MAX_TTL_PERMISSAO_COMPANION_SEGS;
        let acao_ok = AcaoConversaRemota::Permissao {
            evento: 3,
            opcao: "opt-1".into(),
            sha256_comando: hash_real.clone(),
            expira_em: exp_teto,
        };
        let sig_ok =
            assinar_permissao_remota(&sk, "r-ttl-ok", "c1", 3, "opt-1", &hash_real, exp_teto);
        assert!(validar_politica_rpc(
            &ctx,
            OperacaoPoliticaRpc::Cmd {
                request_uuid: "r-ttl-ok",
                workspace_id: "banc-ok",
                conversa_uuid: "c1",
                acao: &acao_ok,
                assinatura_permissao: Some(&sig_ok),
                assinatura_permissao_v2: None,
            },
        )
        .is_ok());
    }

    #[test]
    fn conversa_rpc_requests_detecta_conflito_reassume_pendente_antigo_e_limpa_24h() {
        let dev = DeviceLocal::para_teste("dev-rpc-hard", "linux");
        let conn = db::abrir_em_memoria_com_device(&dev).unwrap();

        // 1. Conflito de request_uuid para outra conversa ou outra ação
        assert_eq!(
            reservar_rpc_request(&conn, "req-conf", "conv-1", 1, "dev-b", "parar").unwrap(),
            ReservaRpcRequest::Reservado
        );
        concluir_rpc_request(&conn, "req-conf", true, Some(r#"{"ok":true}"#)).unwrap();

        assert_eq!(
            reservar_rpc_request(&conn, "req-conf", "conv-2", 1, "dev-b", "parar").unwrap(),
            ReservaRpcRequest::Conflito
        );
        assert_eq!(
            reservar_rpc_request(&conn, "req-conf", "conv-1", 1, "dev-b", "enviar").unwrap(),
            ReservaRpcRequest::Conflito
        );

        // 2. Registro preso em 'pendente' há > 60s permite reassumir e reexecutar
        assert_eq!(
            reservar_rpc_request(&conn, "req-stale", "conv-1", 1, "dev-b", "parar").unwrap(),
            ReservaRpcRequest::Reservado
        );
        // Enquanto recente (<= 60s), devolve Existente { status: "pendente" }
        assert!(matches!(
            reservar_rpc_request(&conn, "req-stale", "conv-1", 1, "dev-b", "parar").unwrap(),
            ReservaRpcRequest::Existente { ref status, .. } if status == "pendente"
        ));
        let velho_2min = (chrono::Utc::now() - chrono::Duration::seconds(120)).to_rfc3339();
        conn.execute(
            "UPDATE conversa_rpc_requests SET criado_em = ?1 WHERE request_uuid = 'req-stale'",
            [&velho_2min],
        )
        .unwrap();
        assert_eq!(
            reservar_rpc_request(&conn, "req-stale", "conv-1", 2, "dev-b", "parar").unwrap(),
            ReservaRpcRequest::Reservado
        );

        // 3. Limpeza oportunista de registros concluídos com mais de 24h
        let velho_25h = (chrono::Utc::now() - chrono::Duration::hours(25)).to_rfc3339();
        conn.execute(
            "UPDATE conversa_rpc_requests SET criado_em = ?1 WHERE request_uuid = 'req-conf'",
            [&velho_25h],
        )
        .unwrap();
        assert_eq!(
            reservar_rpc_request(&conn, "req-gatilho", "conv-1", 2, "dev-b", "parar").unwrap(),
            ReservaRpcRequest::Reservado
        );
        let existe_antigo: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM conversa_rpc_requests WHERE request_uuid = 'req-conf'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            existe_antigo, 0,
            "registro concluído há mais de 24h deve ser removido oportunisticamente"
        );
    }

    #[test]
    fn conversa_cmd_resp_retrocompativel_com_e_sem_campos_de_bastao() {
        // 1. Sem `nova_geracao`/`novo_mandatario_device_id`: campos ausentes no fio (compatível com v0.9.2-rc.2).
        let msg_sem = MensagemRpc::ConversaCmdResp {
            request_uuid: "req-compat-1".into(),
            ok: true,
            erro: None,
            codigo: None,
            duplicata: false,
            nova_geracao: None,
            novo_mandatario_device_id: None,
        };
        let val_sem = serde_json::to_value(&msg_sem).unwrap();
        assert_eq!(val_sem["tipo"], "conversa_cmd_resp");
        assert!(val_sem.get("nova_geracao").is_none(), "None não deve ser serializado: {val_sem}");
        assert!(
            val_sem.get("novo_mandatario_device_id").is_none(),
            "None não deve ser serializado: {val_sem}"
        );

        // 2. JSON legado (sem os campos novos) deserializa com `None` em ambos.
        let legado_rpc: MensagemRpc = serde_json::from_str(
            r#"{"tipo":"conversa_cmd_resp","request_uuid":"req-old","ok":false,"codigo":"geracao_divergente","erro":"antigo"}"#,
        )
        .unwrap();
        assert_eq!(
            legado_rpc,
            MensagemRpc::ConversaCmdResp {
                request_uuid: "req-old".into(),
                ok: false,
                erro: Some("antigo".into()),
                codigo: Some("geracao_divergente".into()),
                duplicata: false,
                nova_geracao: None,
                novo_mandatario_device_id: None,
            }
        );
        let legado_struct: ConversaCmdResp = serde_json::from_str(
            r#"{"request_uuid":"req-old","ok":true}"#,
        )
        .unwrap();
        assert_eq!(legado_struct.nova_geracao, None);
        assert_eq!(legado_struct.novo_mandatario_device_id, None);

        // 3. Com os campos novos preenchidos: ida e volta preserva `nova_geracao` e `novo_mandatario_device_id`.
        let msg_com = MensagemRpc::ConversaCmdResp {
            request_uuid: "req-compat-2".into(),
            ok: false,
            erro: Some("geração diverge".into()),
            codigo: Some("geracao_divergente".into()),
            duplicata: false,
            nova_geracao: Some(7),
            novo_mandatario_device_id: Some("dev-mandatario-42".into()),
        };
        let json_com = serde_json::to_string(&msg_com).unwrap();
        let val_com: Value = serde_json::from_str(&json_com).unwrap();
        assert_eq!(val_com["nova_geracao"], 7);
        assert_eq!(val_com["novo_mandatario_device_id"], "dev-mandatario-42");
        let de_volta: MensagemRpc = serde_json::from_str(&json_com).unwrap();
        assert_eq!(de_volta, msg_com);

        let struct_com = ConversaCmdResp {
            request_uuid: "req-compat-2".into(),
            ok: false,
            erro: Some("geração diverge".into()),
            codigo: Some("geracao_divergente".into()),
            duplicata: false,
            nova_geracao: Some(7),
            novo_mandatario_device_id: Some("dev-mandatario-42".into()),
        };
        let struct_json = serde_json::to_string(&struct_com).unwrap();
        let struct_de_volta: ConversaCmdResp = serde_json::from_str(&struct_json).unwrap();
        assert_eq!(struct_de_volta, struct_com);
    }

    #[test]
    fn tela_atencao_serde_ida_e_volta_e_politica() {
        let msg = MensagemRpc::TelaAtencao {
            workspace_id: Some("ws-123".into()),
            conversa_uuid: Some("conv-456".into()),
            episodio_id: "ep-789".into(),
            origem: "turno_silencioso".into(),
            resumo: "Agente aguardando processo externo: pinentry".into(),
            ativo: true,
            ttl_segs: 60,
        };
        let json_str = serde_json::to_string(&msg).unwrap();
        let val: Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(val["tipo"], "tela_atencao");
        assert_eq!(val["bancada_id"], "ws-123");
        assert_eq!(val["conversa_uuid"], "conv-456");
        assert_eq!(val["episodio_id"], "ep-789");
        assert_eq!(val["origem"], "turno_silencioso");
        assert_eq!(val["ativo"], true);
        assert_eq!(val["ttl_segs"], 60);

        let de_volta: MensagemRpc = serde_json::from_str(&json_str).unwrap();
        assert_eq!(de_volta, msg);

        // Sem opcionais e usando alias `workspace_id`
        let minimo: MensagemRpc = serde_json::from_str(
            r#"{"tipo":"tela_atencao","episodio_id":"ep-0","origem":"janela_nativa","resumo":"Janela urgente","ativo":false}"#,
        )
        .unwrap();
        assert_eq!(
            minimo,
            MensagemRpc::TelaAtencao {
                workspace_id: None,
                conversa_uuid: None,
                episodio_id: "ep-0".into(),
                origem: "janela_nativa".into(),
                resumo: "Janela urgente".into(),
                ativo: false,
                ttl_segs: 0,
            }
        );
        let com_alias: MensagemRpc = serde_json::from_str(
            r#"{"tipo":"tela_atencao","workspace_id":"ws-alias","episodio_id":"ep-1","origem":"janela_nativa","resumo":"Ok","ativo":true}"#,
        )
        .unwrap();
        match com_alias {
            MensagemRpc::TelaAtencao { workspace_id, .. } => {
                assert_eq!(workspace_id.as_deref(), Some("ws-alias"));
            }
            outro => panic!("esperado TelaAtencao, veio {outro:?}"),
        }

        // Política: só `Par` é autorizado (nunca `Librarian`, nunca `Companion`)
        let bancs = vec!["ws-123".to_string()];
        let ctx_par = ContextoPoliticaRpc {
            papel_autenticado: PapelDispositivo::Par,
            par_pub_tls: [1u8; 32],
            controle_remoto_bloqueado: false,
            workspaces_autorizados: &bancs,
            companion_permitido: false,
            agora_unix: 1000,
            sha256_comando_real: None,
            tipo_opcao_permissao: None,
            spec_pergunta_pendente: None,
            chave_p256_pinada: None,
        };
        assert!(validar_politica_rpc(&ctx_par, OperacaoPoliticaRpc::TelaAtencao).is_ok());

        let ctx_kill = ContextoPoliticaRpc {
            controle_remoto_bloqueado: true,
            ..ctx_par
        };
        assert_eq!(
            validar_politica_rpc(&ctx_kill, OperacaoPoliticaRpc::TelaAtencao)
                .unwrap_err()
                .codigo,
            "controle_remoto_bloqueado"
        );

        let ctx_comp = ContextoPoliticaRpc {
            papel_autenticado: PapelDispositivo::Companion,
            ..ctx_par
        };
        assert_eq!(
            validar_politica_rpc(&ctx_comp, OperacaoPoliticaRpc::TelaAtencao)
                .unwrap_err()
                .codigo,
            "papel_nao_autorizado"
        );

        let ctx_lib = ContextoPoliticaRpc {
            papel_autenticado: PapelDispositivo::Librarian,
            ..ctx_par
        };
        assert_eq!(
            validar_politica_rpc(&ctx_lib, OperacaoPoliticaRpc::TelaAtencao)
                .unwrap_err()
                .codigo,
            "papel_nao_autorizado"
        );
    }
}
