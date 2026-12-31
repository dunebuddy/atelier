package br.com.atelier.companion.data.wire

import br.com.atelier.companion.model.AbaMesa
import br.com.atelier.companion.model.EscopoDetalhe
import br.com.atelier.companion.model.DocumentoResumo
import br.com.atelier.companion.model.VisaoDocumentos
import br.com.atelier.companion.model.ArquivoAlterado
import br.com.atelier.companion.model.CanalSwarm
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.model.ConversaResumo
import br.com.atelier.companion.model.DiffUnificado
import br.com.atelier.companion.model.DocumentoDetalhe
import br.com.atelier.companion.model.EntradaPastaTrabalho
import br.com.atelier.companion.model.MensagemSwarm
import br.com.atelier.companion.model.MesaResumo
import br.com.atelier.companion.model.NotaDoc
import br.com.atelier.companion.model.PlanoItem
import br.com.atelier.companion.model.PropriedadeDoc
import br.com.atelier.companion.model.TarefaOrquestrador
import br.com.atelier.companion.model.TerminalResumo
import br.com.atelier.companion.model.TipoPendencia
import br.com.atelier.companion.model.TrechoDiff
import java.util.Base64
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import org.json.JSONTokener

/*
 * CONTRATO v1 CONGELADO (v0.7.5): as chaves JSON do fio mantêm os nomes antigos mesmo com o domínio
 * Kotlin já em "workspace" (v0.8.0): `bancada_id`, `bancadas_solicitadas`, `bancadas_autorizadas`,
 * `tem_workspace`, `listar_workspace` e o erro `bancada_nao_autorizada`. `bancada_id` é o id do
 * Workspace; `tem_workspace` diz se a conversa tem pasta de trabalho (arquivos), não é o Workspace.
 * Renomear qualquer literal quebra o pareamento com PCs na v0.7.5.
 */
/**
 * Computador `Par` da Rede Pessoal no fio (`pares_rede` do `companion_hello_resp` e do
 * `companion_estado_rede`). [escopos] são Workspaces já liberados a este celular que o computador
 * tem; [local] marca o computador que respondeu a sessão.
 */
data class ParRedeWire(
    val deviceId: String,
    val nome: String,
    val enderecos: List<String> = emptyList(),
    val online: Boolean = false,
    val escopos: List<String> = emptyList(),
    val local: Boolean = false,
    val escoposDetalhe: List<EscopoDetalhe> = emptyList(),
)

/** Operação de entrega de `conversa_streaming` no delta v0.6.0. */
enum class OpStreaming(val wire: String) {
    TUDO("tudo"),
    DELTA("delta"),
    ATRASOU("atrasou");

    companion object {
        fun deWire(valor: String?): OpStreaming =
            when (valor) {
                null, "delta" -> DELTA
                "tudo" -> TUDO
                "atrasou" -> ATRASOU
                else -> throw IllegalArgumentException("op de streaming desconhecida: $valor")
            }

        /**
         * O servidor desktop não põe `op` na raiz do quadro: ele vai dentro de `evento`
         * (`tudo`, `ev`, `meta`, `fim`, `atrasou`…). `lag` é aceito como sinônimo de `atrasou`;
         * qualquer outro vira [DELTA].
         */
        fun doEvento(valor: String?): OpStreaming =
            when (valor) {
                "tudo" -> TUDO
                "atrasou", "lag" -> ATRASOU
                else -> DELTA
            }
    }
}

/** Assinatura Ed25519 v1 (`core/src/rede/rpc.rs::AssinaturaPermissaoRemota`). */
data class AssinaturaPermissaoV1Wire(val assinaturaEd25519: ByteArray) {
    override fun equals(other: Any?): Boolean =
        this === other ||
            (other is AssinaturaPermissaoV1Wire && assinaturaEd25519.contentEquals(other.assinaturaEd25519))

    override fun hashCode(): Int = assinaturaEd25519.contentHashCode()
}

/** Assinatura ECDSA P-256 v2 emitida pelo Android Keystore biométrico (delta v0.6.0). */
data class AssinaturaPermissaoV2Wire(
    val assinaturaEcdsaDer: ByteArray,
    val chavePubSpki: ByteArray? = null,
    val algoritmo: String = ALGORITMO_PADRAO,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is AssinaturaPermissaoV2Wire) return false
        return algoritmo == other.algoritmo &&
            assinaturaEcdsaDer.contentEquals(other.assinaturaEcdsaDer) &&
            (chavePubSpki == null && other.chavePubSpki == null ||
                (chavePubSpki != null &&
                    other.chavePubSpki != null &&
                    chavePubSpki.contentEquals(other.chavePubSpki)))
    }

    override fun hashCode(): Int {
        var r = assinaturaEcdsaDer.contentHashCode()
        r = 31 * r + (chavePubSpki?.contentHashCode() ?: 0)
        r = 31 * r + algoritmo.hashCode()
        return r
    }

    companion object {
        const val ALGORITMO_PADRAO = "ecdsa_p256_sha256"
    }
}

internal const val CAPACIDADE_UPLOAD_ANEXO = "conversa_upload_anexo"
internal const val CAPACIDADE_DITADO_NATIVO = "companion_ditado_nativo"
internal const val CAPACIDADE_ARQUIVO_MIDIA = "conversa_arquivo_midia"

/**
 * Ações remotas aceitas em `conversa_cmd` (`core/src/rede/rpc.rs::AcaoConversaRemota`).
 * Allowlist estrita: `yolo`, `cwd`, `segredo ler` e `allow_always` não existem no protocolo.
 */
sealed interface AcaoConversaWire {
    val nomeAcao: String

    /** [valorJson] é qualquer JSON válido (`serde_json::Value`), ex.: `"Mês anterior"` ou `{"respostas":"..."}`. */
    data class Responder(val evento: Long, val valorJson: String) : AcaoConversaWire {
        override val nomeAcao: String = "responder"
    }

    data object Parar : AcaoConversaWire {
        override val nomeAcao: String = "parar"
    }

    /** Contrato v1 congelado. Texto vazio é válido com anexos_uuids. */
    data class Enviar(
        val texto: String,
        val anexosUuids: List<String> = emptyList(),
        val referenciasJson: List<String> = emptyList(),
    ) : AcaoConversaWire {
        override val nomeAcao: String = "enviar"
    }

    data class Permissao(
        val evento: Long,
        val opcao: String,
        val sha256Comando: String,
        val expiraEm: Long,
    ) : AcaoConversaWire {
        override val nomeAcao: String = "permissao"
    }

    /** Tira da fila a mensagem [id] (Cancelar; Editar também a tira e devolve o texto ao campo). */
    data class TirarDaFila(val id: Long) : AcaoConversaWire {
        override val nomeAcao: String = "tirar_da_fila"
    }
}

data class ConversaResumoWire(
    val conversaUuid: String,
    val titulo: String,
    val mandatarioDeviceId: String,
    val mandatarioGeracao: Long,
    val capacidades: CapacidadesConversa,
    val emAndamento: Boolean = false,
    val temPastaTrabalho: Boolean = false,
    val temPlano: Boolean = false,
    val aberta: Boolean = true,
    val agente: String? = null,
    val mesaChave: String? = null,
    val documentoCodigo: String? = null,
    val documentoTitulo: String? = null,
    val atualizadaEm: String? = null,
    val mesaTitulo: String? = null,
    val emAba: Boolean? = null,
    val sessaoLigada: Boolean? = null,
) {
    fun paraModelo(): ConversaResumo =
        ConversaResumo(
            id = conversaUuid,
            titulo = titulo,
            mandatarioDeviceId = mandatarioDeviceId,
            capacidades = capacidades,
            emAndamento = emAndamento,
            temPastaTrabalho = temPastaTrabalho,
            temPlano = temPlano,
            aberta = aberta,
            agente = agente,
            mesaChave = mesaChave,
            documentoCodigo = documentoCodigo,
            documentoTitulo = documentoTitulo,
            atualizadaEm = atualizadaEm,
            mesaTitulo = mesaTitulo,
            emAba = emAba,
            sessaoLigada = sessaoLigada,
        )
}

data class AbaMesaWire(
    val tipo: String,
    val titulo: String,
    val refId: String = "",
    val ativa: Boolean = false,
    val abaId: String? = null,
    val docCodigo: String? = null,
    val conversaUuid: String? = null,
    val terminalId: String? = null,
    val agente: String? = null,
    val emAndamento: Boolean = false,
    val pendencias: Int = 0,
    val arquivoCaminho: String? = null,
    val arquivoLegivel: Boolean? = null,
) {
    fun paraModelo(): AbaMesa =
        AbaMesa(
            tipo = tipo,
            titulo = titulo,
            refId = refId.ifEmpty { null },
            ativa = ativa,
            abaId = abaId,
            docCodigo = docCodigo,
            conversaUuid = conversaUuid,
            terminalId = terminalId,
            agente = agente,
            emAndamento = emAndamento,
            pendencias = pendencias,
            arquivoCaminho = arquivoCaminho,
            arquivoLegivel = arquivoLegivel,
        )
}

data class MesaResumoWire(
    val chave: String,
    val titulo: String,
    val documentoCodigo: String? = null,
    val documentoTipo: String? = null,
    val aberta: Boolean = false,
    val ativa: Boolean = false,
    val conversasAtivas: Int = 0,
    val totalConversas: Int = 0,
    val pendencias: Int = 0,
    val terminaisAtivos: Int = 0,
    val abas: List<AbaMesaWire> = emptyList(),
    val abasFonte: String? = null,
    val abasEm: String? = null,
    val conversasLigadas: List<String> = emptyList(),
    val terminais: List<String> = emptyList(),
    val arquivada: Boolean = false,
) {
    fun paraModelo(): MesaResumo =
        MesaResumo(
            chave = chave,
            titulo = titulo,
            documentoCodigo = documentoCodigo,
            documentoTipo = documentoTipo,
            aberta = aberta,
            ativa = ativa,
            conversasAtivas = conversasAtivas,
            totalConversas = totalConversas,
            pendencias = pendencias,
            terminaisAtivos = terminaisAtivos,
            abas = abas.map { it.paraModelo() },
            abasFonte = abasFonte,
            abasEm = abasEm,
            conversasLigadas = conversasLigadas,
            terminais = terminais,
            arquivada = arquivada,
        )
}

data class PropriedadeDocWire(
    val id: Long = 0L,
    val nome: String,
    val especie: String = "",
    val valor: String,
) {
    fun paraModelo(): PropriedadeDoc = PropriedadeDoc(nome = nome, valor = valor)
}

data class NotaDocWire(
    val id: Long = 0L,
    val texto: String,
    val autor: String,
    val criadoEm: String,
    val editadoEm: String? = null,
) {
    fun paraModelo(): NotaDoc = NotaDoc(autor = autor, criadoEm = criadoEm, texto = texto)
}

data class TerminalResumoWire(
    val terminalId: String,
    val mesaChave: String,
    val titulo: String,
    val cwdRelativo: String = "",
    val criadoPorCompanion: Boolean = false,
) {
    fun paraModelo(): TerminalResumo =
        TerminalResumo(
            terminalId = terminalId,
            mesaChave = mesaChave,
            titulo = titulo,
            cwdRelativo = cwdRelativo,
            ativo = true,
        )
}

data class EntradaPastaTrabalhoWire(
    val caminho: String,
    val pasta: Boolean = false,
    val tamanho: String = "",
    val mime: String? = null,
) {
    fun paraModelo(): EntradaPastaTrabalho =
        EntradaPastaTrabalho(caminho = caminho, pasta = pasta, tamanho = tamanho, mime = mime)
}

data class ArquivoAlteradoWire(
    val caminho: String,
    val adicoes: Int,
    val remocoes: Int,
    val horario: String,
) {
    fun paraModelo(): ArquivoAlterado = ArquivoAlterado(caminho, adicoes, remocoes, horario)
}

data class TrechoDiffWire(
    val inicioAntigo: Int,
    val inicioNovo: Int,
    val linhas: List<String>,
) {
    fun paraModelo(): TrechoDiff = TrechoDiff(inicioAntigo, inicioNovo, linhas)
}

data class DiffUnificadoWire(val caminho: String, val trechos: List<TrechoDiffWire>) {
    fun paraModelo(): DiffUnificado = DiffUnificado(caminho, trechos.map { it.paraModelo() })
}

data class PlanoItemWire(
    val titulo: String,
    val concluido: Boolean = false,
    val atual: Boolean = false,
) {
    fun paraModelo(): PlanoItem = PlanoItem(titulo, concluido, atual)
}

data class TarefaOrquestradorWire(
    val titulo: String,
    val responsavel: String,
    val esperaExterna: Boolean = false,
    val concluida: Boolean = false,
) {
    fun paraModelo(): TarefaOrquestrador =
        TarefaOrquestrador(titulo, responsavel, esperaExterna, concluida)
}

data class CanalSwarmWire(
    val id: String,
    val nome: String,
    val direta: Boolean,
    val novas: Int,
    val trabalhando: Int,
) {
    fun paraModelo(): CanalSwarm = CanalSwarm(id, nome, direta, novas, trabalhando)
}

data class MensagemSwarmWire(
    val canal: String,
    val autor: String,
    val papel: String,
    val endereco: String,
    val texto: String,
    val ajuda: Boolean = false,
    val seq: Long? = null,
) {
    fun paraModelo(): MensagemSwarm = MensagemSwarm(canal, autor, papel, endereco, texto, ajuda)
}

/** Quadros JSON trafegados sobre `canal_urgente` mTLS (compatível com `core/src/rede/rpc.rs` + delta v0.6.0). */
sealed interface QuadroRpc {
    val tipo: String

    data class ConversaAssinar(
        val workspaceId: String,
        val conversaUuid: String,
        val ultimoEvento: Long? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_assinar"
        }
    }

    data class ConversaDesassinar(
        val workspaceId: String,
        val conversaUuid: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_desassinar"
        }
    }

    data class ConversaStreaming(
        val workspaceId: String,
        val conversaUuid: String,
        val mandatarioGeracao: Long,
        val op: OpStreaming = OpStreaming.DELTA,
        val eventoJson: String = "{}",
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_streaming"
        }
    }

    data class ConversaCmd(
        val requestUuid: String,
        val workspaceId: String,
        val conversaUuid: String,
        val geracaoEsperada: Long,
        val acao: AcaoConversaWire,
        val assinaturaPermissao: AssinaturaPermissaoV1Wire? = null,
        val assinaturaPermissaoV2: AssinaturaPermissaoV2Wire? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_cmd"
        }
    }

    data class ConversaCmdResp(
        val requestUuid: String,
        val ok: Boolean,
        val erro: String? = null,
        val codigo: String? = null,
        val duplicata: Boolean = false,
        val novoMandatarioDeviceId: String? = null,
        val novaGeracao: Long? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_cmd_resp"
        }
    }

    data class CompanionHello(
        val protocoloVersao: Int = 1,
        val appVersao: String,
        val deviceId: String,
        val workspacesSolicitados: List<String> = emptyList(),
        val ultimoCursorAtencao: Long? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_hello"
        }
    }

    data class CompanionHelloResp(
        val ok: Boolean,
        val mandatarioDeviceId: String,
        val mandatarioNome: String,
        val rota: String,
        val vigenciaAte: Long,
        val workspacesAutorizados: List<String> = emptyList(),
        val servidorUnix: Long = 0L,
        val erro: String? = null,
        /** Slug do tema ativo no desktop; ausente em servidores antigos. */
        val temaAtivo: String? = null,
        /** Computadores `Par` da Rede Pessoal (Multi-PC); ausente em servidores antigos. */
        val paresRede: List<ParRedeWire> = emptyList(),
        val escoposDetalhe: List<EscopoDetalhe> = emptyList(),
        val capacidades: List<String>? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_hello_resp"
        }
    }

    /**
     * Push do PC sem pedido (nada de reconectar): mudou o que o celular pode ver, o modo somente
     * leitura, os computadores da rede ou o tema. Contrato v1 congelado: a chave dos Workspaces
     * autorizados continua `"bancadas_autorizadas"`.
     */
    data class CompanionEstadoRede(
        val bancadasAutorizadas: List<String>,
        val somenteLeitura: Boolean,
        val paresRede: List<ParRedeWire>,
        val temaAtivo: String? = null,
        val escoposDetalhe: List<EscopoDetalhe> = emptyList(),
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_estado_rede"
        }
    }

    data class CompanionMesasListarReq(
        val requestUuid: String,
        val workspaceId: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_mesas_listar_req"
        }
    }

    data class CompanionMesasListarResp(
        val requestUuid: String,
        val ok: Boolean,
        val mesas: List<MesaResumoWire> = emptyList(),
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_mesas_listar_resp"
        }
    }

    data class CompanionDocumentosListarReq(
        val requestUuid: String,
        val workspaceId: String,
        val busca: String? = null,
        val visaoId: String? = null,
        val somenteFavoritos: Boolean = false,
        val limite: Int? = null,
        val deslocamento: Int? = null,
    ) : QuadroRpc {
        override val tipo = TIPO
        companion object { const val TIPO = "companion_documentos_listar" }
    }

    data class CompanionDocumentosListarResp(
        val requestUuid: String,
        val workspaceId: String,
        val visoes: List<VisaoDocumentos>,
        val documentos: List<DocumentoResumo>,
        val proximoDeslocamento: Int? = null,
        val ok: Boolean = true,
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo = TIPO
        companion object { const val TIPO = "companion_documentos_listar_resp" }
    }

    data class CompanionDocumentoLerReq(
        val requestUuid: String,
        val workspaceId: String,
        val codigo: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_documento_ler_req"
        }
    }

    data class CompanionDocumentoLerResp(
        val requestUuid: String,
        val ok: Boolean,
        val codigo: String = "",
        val titulo: String = "",
        val tipoDoc: String? = null,
        val propriedades: List<PropriedadeDocWire> = emptyList(),
        val corpo: String = "",
        val atualizadoEm: String = "",
        val notas: List<NotaDocWire> = emptyList(),
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        fun paraModelo(): DocumentoDetalhe =
            DocumentoDetalhe(
                codigo = codigo,
                titulo = titulo,
                tipoDoc = tipoDoc,
                propriedades = propriedades.map { it.paraModelo() },
                corpo = corpo,
                atualizadoEm = atualizadoEm.ifBlank { null },
                notas = notas.map { it.paraModelo() },
            )

        companion object {
            const val TIPO = "companion_documento_ler_resp"
        }
    }

    data class CompanionTerminalListarReq(
        val requestUuid: String,
        val workspaceId: String,
        val mesaChave: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_listar_req"
        }
    }

    data class CompanionTerminalListarResp(
        val requestUuid: String,
        val ok: Boolean,
        val terminais: List<TerminalResumoWire> = emptyList(),
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_listar_resp"
        }
    }

    data class CompanionTerminalAbrirReq(
        val requestUuid: String,
        val workspaceId: String,
        val mesaChave: String,
        val cols: Int,
        val rows: Int,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_abrir_req"
        }
    }

    data class CompanionTerminalAbrirResp(
        val requestUuid: String,
        val ok: Boolean,
        val terminal: TerminalResumoWire? = null,
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_abrir_resp"
        }
    }

    data class CompanionTerminalAssinar(
        val workspaceId: String,
        val terminalId: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_assinar"
        }
    }

    data class CompanionTerminalDesassinar(
        val workspaceId: String,
        val terminalId: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_desassinar"
        }
    }

    data class CompanionTerminalSaida(
        val workspaceId: String,
        val terminalId: String,
        val dadosB64: String,
        val encerrado: Boolean = false,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_saida"
        }
    }

    data class CompanionTerminalEscreverReq(
        val requestUuid: String,
        val workspaceId: String,
        val terminalId: String,
        val dadosB64: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_escrever_req"
        }
    }

    data class CompanionTerminalEscreverResp(
        val requestUuid: String,
        val ok: Boolean,
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_escrever_resp"
        }
    }

    data class CompanionTerminalRedimensionar(
        val workspaceId: String,
        val terminalId: String,
        val cols: Int,
        val rows: Int,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_redimensionar"
        }
    }

    data class CompanionTerminalFecharReq(
        val requestUuid: String,
        val workspaceId: String,
        val terminalId: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_fechar_req"
        }
    }

    data class CompanionTerminalFecharResp(
        val requestUuid: String,
        val ok: Boolean,
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "companion_terminal_fechar_resp"
        }
    }

    data class ConversaListarReq(
        val requestUuid: String,
        val workspaceId: String,
        val incluirHistorico: Boolean = false,
        val busca: String? = null,
        val deslocamento: Int? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_listar_req"
        }
    }

    data class ConversaListarResp(
        val requestUuid: String,
        val ok: Boolean,
        val conversas: List<ConversaResumoWire> = emptyList(),
        val erro: String? = null,
        val proximoDeslocamento: Int? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_listar_resp"
        }
    }

    data class ConversaExplorarReq(
        val requestUuid: String,
        val workspaceId: String,
        val conversaUuid: String,
        val caminhoRelativo: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_explorar_req"
        }
    }

    data class ConversaExplorarResp(
        val requestUuid: String,
        val ok: Boolean,
        val entradas: List<EntradaPastaTrabalhoWire> = emptyList(),
        val alterados: List<ArquivoAlteradoWire> = emptyList(),
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_explorar_resp"
        }
    }

    data class ConversaArquivoAbrirReq(
        val requestUuid: String,
        val workspaceId: String,
        val conversaUuid: String,
        val caminhoRelativo: String,
        val incluirDiff: Boolean = true,
        val entradaId: String? = null,
        val origem: String? = null,
        val caminhoCitado: String? = null,
        val abaId: String? = null,
        val documentoCodigo: String? = null,
        val inlineAteBytes: Long? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_arquivo_abrir_req"
        }
    }

    data class ConversaArquivoAbrirResp(
        val requestUuid: String,
        val ok: Boolean,
        val caminhoRelativo: String,
        val tamanho: String = "",
        val mime: String? = null,
        val conteudo: String? = null,
        val dadosB64: String? = null,
        val diff: DiffUnificadoWire? = null,
        val erro: String? = null,
        /** Descritor da transferência P0 (`canal_urgente`); ausente em servidores antigos. */
        val transferenciaId: String? = null,
        val tamanhoBytes: Long? = null,
        val sha256: String? = null,
        val tamanhoChunk: Long? = null,
        val totalChunks: Long? = null,
        val expiraEm: Long? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_arquivo_abrir_resp"
        }
    }

    data class ConversaPlanoReq(
        val requestUuid: String,
        val workspaceId: String,
        val conversaUuid: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_plano_req"
        }
    }

    data class ConversaPlanoResp(
        val requestUuid: String,
        val ok: Boolean,
        val plano: List<PlanoItemWire> = emptyList(),
        val tarefas: List<TarefaOrquestradorWire> = emptyList(),
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_plano_resp"
        }
    }

    /** Pede a página de eventos anteriores a [antesDe] (`seq` real do fio do desktop). */
    data class ConversaHistoricoReq(
        val requestUuid: String,
        val workspaceId: String,
        val conversaUuid: String,
        val antesDe: Long,
        val limite: Int,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_historico_req"
        }
    }

    /** [eventosJson] é um array JSON de eventos compactados, cada um com `seq`. */
    data class ConversaHistoricoResp(
        val requestUuid: String,
        val ok: Boolean,
        val erro: String? = null,
        val conversaUuid: String = "",
        val eventosJson: String = "[]",
        val temMais: Boolean = false,
        val primeiroSeq: Long? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "conversa_historico_resp"
        }
    }

    data class SwarmCanaisListarReq(
        val requestUuid: String,
        val workspaceId: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "swarm_canais_listar_req"
        }
    }

    data class SwarmCanaisListarResp(
        val requestUuid: String,
        val ok: Boolean,
        val canais: List<CanalSwarmWire> = emptyList(),
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "swarm_canais_listar_resp"
        }
    }

    data class SwarmCanalLerReq(
        val requestUuid: String,
        val workspaceId: String,
        val canalId: String,
        val aposSeq: Long? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "swarm_canal_ler_req"
        }
    }

    data class SwarmCanalLerResp(
        val requestUuid: String,
        val ok: Boolean,
        val canalId: String,
        val mensagens: List<MensagemSwarmWire> = emptyList(),
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "swarm_canal_ler_resp"
        }
    }

    data class SwarmCanalResponderReq(
        val requestUuid: String,
        val workspaceId: String,
        val canalId: String,
        val texto: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "swarm_canal_responder_req"
        }
    }

    data class SwarmCanalResponderResp(
        val requestUuid: String,
        val ok: Boolean,
        val duplicata: Boolean = false,
        val erro: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "swarm_canal_responder_resp"
        }
    }

    data class SinalAtencaoAssinar(
        val workspaceId: String,
        val aposCursor: Long,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "sinal_atencao_assinar"
        }
    }

    data class SinalAtencao(
        val cursor: Long,
        val eventoId: String,
        val workspaceId: String,
        val pendenciaTipo: TipoPendencia,
        val destino: String,
        val titulo: String,
        val resolvido: Boolean = false,
        val payloadJson: String? = null,
        val mesaChave: String? = null,
        val abaId: String? = null,
        val agente: String? = null,
        val escopoNome: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "sinal_atencao"
        }
    }

    data class SinalAtencaoAck(
        val workspaceId: String,
        val cursor: Long,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "sinal_atencao_ack"
        }
    }

    /** Erro de controle enviado pelo servidor fora de uma resposta RPC pareada. */
    data class ErroControle(
        val codigo: String,
        val mensagem: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "erro_controle"
        }
    }

    data class DitadoIniciarReq(
        val requestUuid: String,
        val idioma: String = "pt",
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "ditado_iniciar"
        }
    }

    data class DitadoIniciarResp(
        val requestUuid: String,
        val ok: Boolean,
        val sessaoId: String? = null,
        val motor: String? = null,
        val erro: String? = null,
        val codigo: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "ditado_iniciar_resp"
        }
    }

    data class DitadoAudioReq(
        val requestUuid: String,
        val sessaoId: String,
        val seq: Long,
        val pcm16B64: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "ditado_audio"
        }
    }

    data class DitadoAudioResp(
        val requestUuid: String,
        val ok: Boolean,
        val sessaoId: String? = null,
        val seq: Long? = null,
        val texto: String? = null,
        val motor: String? = null,
        val erro: String? = null,
        val codigo: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "ditado_audio_resp"
        }
    }

    data class DitadoFinalizarReq(
        val requestUuid: String,
        val sessaoId: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "ditado_finalizar"
        }
    }

    data class DitadoFinalizarResp(
        val requestUuid: String,
        val ok: Boolean,
        val sessaoId: String? = null,
        val texto: String? = null,
        val erro: String? = null,
        val codigo: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "ditado_finalizar_resp"
        }
    }

    data class DitadoCancelarReq(
        val requestUuid: String,
        val sessaoId: String,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "ditado_cancelar"
        }
    }

    data class DitadoCancelarResp(
        val requestUuid: String,
        val ok: Boolean,
        val erro: String? = null,
        val codigo: String? = null,
    ) : QuadroRpc {
        override val tipo: String = TIPO

        companion object {
            const val TIPO = "ditado_cancelar_resp"
        }
    }
}

/** Codec JSON zero-bloat (`org.json`) para todos os [QuadroRpc] do protocolo Companion. */
object CodecQuadrosRpc {
    private val b64Enc = Base64.getEncoder()
    private val b64Dec = Base64.getDecoder()

    fun serializar(quadro: QuadroRpc): String = paraJsonObject(quadro).toString()

    fun desserializar(json: String): QuadroRpc {
        val obj =
            try {
                JSONObject(json)
            } catch (e: JSONException) {
                throw IllegalArgumentException("quadro RPC não é um objeto JSON válido", e)
            }
        val tipo = obj.optStringOrNull("tipo")
            ?: throw IllegalArgumentException("campo obrigatório 'tipo' ausente no quadro RPC")
        return when (tipo) {
            QuadroRpc.ConversaAssinar.TIPO ->
                QuadroRpc.ConversaAssinar(
                    workspaceId = obj.exigirString("bancada_id"),
                    conversaUuid = obj.exigirString("conversa_uuid"),
                    ultimoEvento = obj.optLongOrNull("ultimo_evento"),
                )
            QuadroRpc.ConversaDesassinar.TIPO ->
                QuadroRpc.ConversaDesassinar(
                    workspaceId = obj.exigirString("bancada_id"),
                    conversaUuid = obj.exigirString("conversa_uuid"),
                )
            QuadroRpc.ConversaStreaming.TIPO -> {
                val eventoBruto =
                    if (!obj.has("evento") || obj.isNull("evento")) "{}"
                    else jsonParaTexto(obj.get("evento"))
                QuadroRpc.ConversaStreaming(
                    workspaceId = obj.exigirString("bancada_id"),
                    conversaUuid = obj.exigirString("conversa_uuid"),
                    mandatarioGeracao = obj.exigirLong("mandatario_geracao"),
                    op =
                        obj.optStringOrNull("op")?.let(OpStreaming::deWire)
                            ?: OpStreaming.doEvento(
                                obj.optJSONObject("evento")?.optStringOrNull("op")
                            ),
                    eventoJson = eventoBruto,
                )
            }
            QuadroRpc.ConversaCmd.TIPO ->
                QuadroRpc.ConversaCmd(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    conversaUuid = obj.exigirString("conversa_uuid"),
                    geracaoEsperada = obj.exigirLong("geracao_esperada"),
                    acao = lerAcao(obj.exigirObject("acao")),
                    assinaturaPermissao =
                        obj.optJSONObject("assinatura_permissao")?.let {
                            AssinaturaPermissaoV1Wire(
                                b64Dec.decode(it.exigirString("assinatura_ed25519"))
                            )
                        },
                    assinaturaPermissaoV2 =
                        obj.optJSONObject("assinatura_permissao_v2")?.let {
                            AssinaturaPermissaoV2Wire(
                                assinaturaEcdsaDer =
                                    b64Dec.decode(it.exigirString("assinatura_der_b64")),
                                chavePubSpki =
                                    it.optStringOrNull("chave_pub_spki_b64")?.let(b64Dec::decode),
                                algoritmo =
                                    it.optStringOrNull("algoritmo")
                                        ?: AssinaturaPermissaoV2Wire.ALGORITMO_PADRAO,
                            )
                        },
                )
            QuadroRpc.ConversaCmdResp.TIPO ->
                QuadroRpc.ConversaCmdResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    erro = obj.optStringOrNull("erro"),
                    codigo = obj.optStringOrNull("codigo"),
                    duplicata = obj.optBoolean("duplicata", false),
                    novoMandatarioDeviceId = obj.optStringOrNull("novo_mandatario_device_id"),
                    novaGeracao = obj.optLongOrNull("nova_geracao"),
                )
            QuadroRpc.CompanionHello.TIPO ->
                QuadroRpc.CompanionHello(
                    protocoloVersao = obj.optInt("protocolo_versao", 1),
                    appVersao = obj.exigirString("app_versao"),
                    deviceId = obj.exigirString("device_id"),
                    workspacesSolicitados = obj.optStringList("bancadas_solicitadas"),
                    ultimoCursorAtencao = obj.optLongOrNull("ultimo_cursor_atencao"),
                )
            QuadroRpc.CompanionHelloResp.TIPO ->
                QuadroRpc.CompanionHelloResp(
                    ok = obj.exigirBoolean("ok"),
                    capacidades = obj.optJSONArray("capacidades")?.let { obj.optStringList("capacidades") },
                    mandatarioDeviceId = obj.exigirString("mandatario_device_id"),
                    mandatarioNome = obj.exigirString("mandatario_nome"),
                    rota = obj.exigirString("rota"),
                    vigenciaAte = obj.exigirLong("vigencia_ate"),
                    workspacesAutorizados = obj.optStringList("bancadas_autorizadas"),
                    servidorUnix = obj.optLong("servidor_unix", 0L),
                    erro = obj.optStringOrNull("erro"),
                    temaAtivo = obj.optStringOrNull("tema_ativo")?.trim()?.takeIf { it.isNotEmpty() },
                    paresRede = lerParesRede(obj),
                    escoposDetalhe = lerEscopos(obj),
                )
            QuadroRpc.CompanionEstadoRede.TIPO ->
                QuadroRpc.CompanionEstadoRede(
                    // contrato v1 congelado: a chave continua "bancadas_autorizadas"
                    bancadasAutorizadas = obj.optStringList("bancadas_autorizadas"),
                    somenteLeitura = obj.optBoolean("somente_leitura", false),
                    paresRede = lerParesRede(obj),
                    escoposDetalhe = lerEscopos(obj),
                    temaAtivo = obj.optStringOrNull("tema_ativo")?.trim()?.takeIf { it.isNotEmpty() },
                )
            QuadroRpc.CompanionMesasListarReq.TIPO ->
                QuadroRpc.CompanionMesasListarReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    // contrato v1 congelado: "bancada_id" é o id do Workspace
                    workspaceId = obj.exigirString("bancada_id"),
                )
            QuadroRpc.CompanionMesasListarResp.TIPO ->
                QuadroRpc.CompanionMesasListarResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    mesas = obj.optObjectList("mesas", ::lerMesaResumo),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.CompanionDocumentosListarReq.TIPO ->
                QuadroRpc.CompanionDocumentosListarReq(
                    obj.exigirString("request_uuid"), obj.exigirString("bancada_id"),
                    obj.optStringOrNull("busca"), obj.optLongOrNull("visao_id")?.toString(),
                    obj.optBoolean("somente_favoritos", false),
                    obj.optLongOrNull("limite")?.toInt(), obj.optLongOrNull("deslocamento")?.toInt(),
                )
            QuadroRpc.CompanionDocumentosListarResp.TIPO ->
                QuadroRpc.CompanionDocumentosListarResp(
                    obj.exigirString("request_uuid"), obj.exigirString("bancada_id"),
                    ok = obj.optBoolean("ok", true),
                    erro = obj.optStringOrNull("erro"),
                    visoes = obj.optObjectList("visoes") {
                        VisaoDocumentos(
                            it.get("id").toString(), it.exigirString("nome"),
                            it.optStringOrNull("icone"), it.optStringOrNull("grupo"), it.optInt("contagem"),
                        )
                    },
                    documentos = obj.optObjectList("documentos") {
                        DocumentoResumo(
                            it.exigirString("codigo"), it.exigirString("titulo"), it.exigirString("tipo_doc"),
                            it.optStringOrNull("tipo_icone"), it.optBoolean("favorito"),
                            it.optStringOrNull("atualizado_em"), it.optStringOrNull("mesa_chave"),
                            it.optBoolean("tem_mesa_aberta"),
                        )
                    },
                    proximoDeslocamento = obj.optLongOrNull("proximo_deslocamento")?.toInt(),
                )
            QuadroRpc.CompanionDocumentoLerReq.TIPO ->
                QuadroRpc.CompanionDocumentoLerReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    codigo = obj.exigirString("codigo"),
                )
            QuadroRpc.CompanionDocumentoLerResp.TIPO ->
                QuadroRpc.CompanionDocumentoLerResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    codigo = obj.optString("codigo", ""),
                    titulo = obj.optString("titulo", ""),
                    tipoDoc = obj.optStringOrNull("tipo_doc")?.takeIf { it.isNotBlank() },
                    propriedades = obj.optObjectList("propriedades", ::lerPropriedadeDoc),
                    corpo = obj.optString("corpo", ""),
                    atualizadoEm = obj.optString("atualizado_em", ""),
                    notas = obj.optObjectList("notas", ::lerNotaDoc),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.CompanionTerminalListarReq.TIPO ->
                QuadroRpc.CompanionTerminalListarReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    mesaChave = obj.optStringOrNull("mesa_chave")?.takeIf { it.isNotBlank() },
                )
            QuadroRpc.CompanionTerminalListarResp.TIPO ->
                QuadroRpc.CompanionTerminalListarResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    terminais = obj.optObjectList("terminais", ::lerTerminalResumo),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.CompanionTerminalAbrirReq.TIPO ->
                QuadroRpc.CompanionTerminalAbrirReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    mesaChave = obj.exigirString("mesa_chave"),
                    cols = obj.optInt("cols", 80),
                    rows = obj.optInt("rows", 24),
                )
            QuadroRpc.CompanionTerminalAbrirResp.TIPO ->
                QuadroRpc.CompanionTerminalAbrirResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    terminal = obj.optJSONObject("terminal")?.let(::lerTerminalResumo),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.CompanionTerminalAssinar.TIPO ->
                QuadroRpc.CompanionTerminalAssinar(
                    workspaceId = obj.exigirString("bancada_id"),
                    terminalId = obj.exigirString("terminal_id"),
                )
            QuadroRpc.CompanionTerminalDesassinar.TIPO ->
                QuadroRpc.CompanionTerminalDesassinar(
                    workspaceId = obj.exigirString("bancada_id"),
                    terminalId = obj.exigirString("terminal_id"),
                )
            QuadroRpc.CompanionTerminalSaida.TIPO ->
                QuadroRpc.CompanionTerminalSaida(
                    workspaceId = obj.exigirString("bancada_id"),
                    terminalId = obj.exigirString("terminal_id"),
                    dadosB64 = obj.optString("dados_b64", ""),
                    encerrado = obj.optBoolean("encerrado", false),
                )
            QuadroRpc.CompanionTerminalEscreverReq.TIPO ->
                QuadroRpc.CompanionTerminalEscreverReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    terminalId = obj.exigirString("terminal_id"),
                    dadosB64 = obj.exigirString("dados_b64"),
                )
            QuadroRpc.CompanionTerminalEscreverResp.TIPO ->
                QuadroRpc.CompanionTerminalEscreverResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.CompanionTerminalRedimensionar.TIPO ->
                QuadroRpc.CompanionTerminalRedimensionar(
                    workspaceId = obj.exigirString("bancada_id"),
                    terminalId = obj.exigirString("terminal_id"),
                    cols = obj.optInt("cols", 80),
                    rows = obj.optInt("rows", 24),
                )
            QuadroRpc.CompanionTerminalFecharReq.TIPO ->
                QuadroRpc.CompanionTerminalFecharReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    terminalId = obj.exigirString("terminal_id"),
                )
            QuadroRpc.CompanionTerminalFecharResp.TIPO ->
                QuadroRpc.CompanionTerminalFecharResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.ConversaListarReq.TIPO ->
                QuadroRpc.ConversaListarReq(
                    deslocamento = obj.optLongOrNull("deslocamento")?.toInt(),
                    incluirHistorico = obj.optBoolean("incluir_historico", false),
                    busca = obj.optStringOrNull("busca"),
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                )
            QuadroRpc.ConversaListarResp.TIPO ->
                QuadroRpc.ConversaListarResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    conversas = obj.optObjectList("conversas", ::lerConversaResumo),
                    proximoDeslocamento = obj.optLongOrNull("proximo_deslocamento")?.toInt(),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.ConversaExplorarReq.TIPO ->
                QuadroRpc.ConversaExplorarReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    conversaUuid = obj.exigirString("conversa_uuid"),
                    caminhoRelativo = obj.optString("caminho_relativo", ""),
                )
            QuadroRpc.ConversaExplorarResp.TIPO ->
                QuadroRpc.ConversaExplorarResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    entradas = obj.optObjectList("entradas", ::lerEntradaPastaTrabalho),
                    alterados = obj.optObjectList("alterados", ::lerArquivoAlterado),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.ConversaArquivoAbrirReq.TIPO ->
                QuadroRpc.ConversaArquivoAbrirReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    conversaUuid = obj.optStringOrNull("conversa_uuid").orEmpty(),
                    caminhoRelativo = obj.optStringOrNull("caminho_relativo").orEmpty(),
                    incluirDiff = obj.optBoolean("incluir_diff", true),
                    entradaId = obj.optStringOrNull("entrada_id"),
                    origem = obj.optStringOrNull("origem"),
                    caminhoCitado = obj.optStringOrNull("caminho_citado"),
                    abaId = obj.optStringOrNull("aba_id"),
                    documentoCodigo = obj.optStringOrNull("documento_codigo"),
                    inlineAteBytes = obj.optLongOrNull("inline_ate_bytes"),
                )
            QuadroRpc.ConversaArquivoAbrirResp.TIPO ->
                QuadroRpc.ConversaArquivoAbrirResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    caminhoRelativo = obj.exigirString("caminho_relativo"),
                    tamanho = obj.optString("tamanho", ""),
                    mime = obj.optStringOrNull("mime"),
                    conteudo = obj.optStringOrNull("conteudo"),
                    dadosB64 = obj.optStringOrNull("dados_b64"),
                    diff = obj.optJSONObject("diff")?.let(::lerDiffUnificado),
                    erro = obj.optStringOrNull("erro"),
                    transferenciaId = obj.optStringOrNull("transferencia_id"),
                    tamanhoBytes = obj.optLongOrNull("tamanho_bytes"),
                    sha256 = obj.optStringOrNull("sha256"),
                    tamanhoChunk = obj.optLongOrNull("tamanho_chunk"),
                    totalChunks = obj.optLongOrNull("total_chunks"),
                    expiraEm = obj.optLongOrNull("expira_em"),
                )
            QuadroRpc.ConversaPlanoReq.TIPO ->
                QuadroRpc.ConversaPlanoReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    conversaUuid = obj.exigirString("conversa_uuid"),
                )
            QuadroRpc.ConversaPlanoResp.TIPO ->
                QuadroRpc.ConversaPlanoResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    plano = obj.optObjectList("plano", ::lerPlanoItem),
                    tarefas = obj.optObjectList("tarefas", ::lerTarefa),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.ConversaHistoricoReq.TIPO ->
                QuadroRpc.ConversaHistoricoReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    conversaUuid = obj.exigirString("conversa_uuid"),
                    antesDe = obj.exigirLong("antes_de"),
                    limite = obj.exigirLong("limite").toInt(),
                )
            QuadroRpc.ConversaHistoricoResp.TIPO ->
                QuadroRpc.ConversaHistoricoResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    erro = obj.optStringOrNull("erro"),
                    conversaUuid = obj.optStringOrNull("conversa_uuid").orEmpty(),
                    eventosJson =
                        obj.optJSONArray("eventos")?.toString() ?: "[]",
                    temMais = obj.has("tem_mais") && !obj.isNull("tem_mais") && obj.getBoolean("tem_mais"),
                    primeiroSeq = obj.optLongOrNull("primeiro_seq"),
                )
            QuadroRpc.SwarmCanaisListarReq.TIPO ->
                QuadroRpc.SwarmCanaisListarReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                )
            QuadroRpc.SwarmCanaisListarResp.TIPO ->
                QuadroRpc.SwarmCanaisListarResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    canais = obj.optObjectList("canais", ::lerCanalSwarm),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.SwarmCanalLerReq.TIPO ->
                QuadroRpc.SwarmCanalLerReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    canalId = obj.exigirString("canal_id"),
                    aposSeq = obj.optLongOrNull("apos_seq"),
                )
            QuadroRpc.SwarmCanalLerResp.TIPO ->
                QuadroRpc.SwarmCanalLerResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    canalId = obj.exigirString("canal_id"),
                    mensagens = obj.optObjectList("mensagens", ::lerMensagemSwarm),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.SwarmCanalResponderReq.TIPO ->
                QuadroRpc.SwarmCanalResponderReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    workspaceId = obj.exigirString("bancada_id"),
                    canalId = obj.exigirString("canal_id"),
                    texto = obj.exigirString("texto"),
                )
            QuadroRpc.SwarmCanalResponderResp.TIPO ->
                QuadroRpc.SwarmCanalResponderResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    duplicata = obj.optBoolean("duplicata", false),
                    erro = obj.optStringOrNull("erro"),
                )
            QuadroRpc.SinalAtencaoAssinar.TIPO ->
                QuadroRpc.SinalAtencaoAssinar(
                    workspaceId = obj.exigirString("bancada_id"),
                    aposCursor = obj.optLong("apos_cursor", 0L),
                )
            QuadroRpc.SinalAtencao.TIPO -> {
                val payload =
                    if (!obj.has("payload") || obj.isNull("payload")) null
                    else jsonParaTexto(obj.get("payload"))
                QuadroRpc.SinalAtencao(
                    cursor = obj.exigirLong("cursor"),
                    eventoId = obj.exigirString("evento_id"),
                    workspaceId = obj.exigirString("bancada_id"),
                    pendenciaTipo = lerTipoPendencia(obj.exigirString("pendencia_tipo")),
                    destino = obj.exigirString("destino"),
                    titulo = obj.exigirString("titulo"),
                    resolvido = obj.optBoolean("resolvido", false),
                    payloadJson = payload,
                    mesaChave = obj.optStringOrNull("mesa_chave"),
                    abaId = obj.optStringOrNull("aba_id"),
                    agente = obj.optStringOrNull("agente"),
                    escopoNome = obj.optStringOrNull("escopo_nome"),
                )
            }
            QuadroRpc.SinalAtencaoAck.TIPO ->
                QuadroRpc.SinalAtencaoAck(
                    workspaceId = obj.exigirString("bancada_id"),
                    cursor = obj.exigirLong("cursor"),
                )
            QuadroRpc.ErroControle.TIPO ->
                QuadroRpc.ErroControle(
                    codigo = obj.optStringOrNull("codigo") ?: "erro_controle",
                    mensagem =
                        obj.optStringOrNull("mensagem")
                            ?: obj.optStringOrNull("erro")
                            ?: "erro de controle do servidor",
                )
            QuadroRpc.DitadoIniciarReq.TIPO ->
                QuadroRpc.DitadoIniciarReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    idioma = obj.optStringOrNull("idioma") ?: "pt",
                )
            QuadroRpc.DitadoIniciarResp.TIPO ->
                QuadroRpc.DitadoIniciarResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    sessaoId = obj.optStringOrNull("sessao_id"),
                    motor = obj.optStringOrNull("motor"),
                    erro = obj.optStringOrNull("erro"),
                    codigo = obj.optStringOrNull("codigo"),
                )
            QuadroRpc.DitadoAudioReq.TIPO ->
                QuadroRpc.DitadoAudioReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    sessaoId = obj.exigirString("sessao_id"),
                    seq = obj.exigirLong("seq"),
                    pcm16B64 = obj.exigirString("pcm16_b64"),
                )
            QuadroRpc.DitadoAudioResp.TIPO ->
                QuadroRpc.DitadoAudioResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    sessaoId = obj.optStringOrNull("sessao_id"),
                    seq = obj.optLongOrNull("seq"),
                    texto = obj.optStringOrNull("texto"),
                    motor = obj.optStringOrNull("motor"),
                    erro = obj.optStringOrNull("erro"),
                    codigo = obj.optStringOrNull("codigo"),
                )
            QuadroRpc.DitadoFinalizarReq.TIPO ->
                QuadroRpc.DitadoFinalizarReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    sessaoId = obj.exigirString("sessao_id"),
                )
            QuadroRpc.DitadoFinalizarResp.TIPO ->
                QuadroRpc.DitadoFinalizarResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    sessaoId = obj.optStringOrNull("sessao_id"),
                    texto = obj.optStringOrNull("texto"),
                    erro = obj.optStringOrNull("erro"),
                    codigo = obj.optStringOrNull("codigo"),
                )
            QuadroRpc.DitadoCancelarReq.TIPO ->
                QuadroRpc.DitadoCancelarReq(
                    requestUuid = obj.exigirString("request_uuid"),
                    sessaoId = obj.exigirString("sessao_id"),
                )
            QuadroRpc.DitadoCancelarResp.TIPO ->
                QuadroRpc.DitadoCancelarResp(
                    requestUuid = obj.exigirString("request_uuid"),
                    ok = obj.exigirBoolean("ok"),
                    erro = obj.optStringOrNull("erro"),
                    codigo = obj.optStringOrNull("codigo"),
                )
            else -> throw IllegalArgumentException("tipo de quadro RPC desconhecido: $tipo")
        }
    }

    private fun paraJsonObject(q: QuadroRpc): JSONObject {
        val obj = JSONObject().put("tipo", q.tipo)
        when (q) {
            is QuadroRpc.ConversaAssinar -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("conversa_uuid", q.conversaUuid)
                q.ultimoEvento?.let { obj.put("ultimo_evento", it) }
            }
            is QuadroRpc.ConversaDesassinar -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("conversa_uuid", q.conversaUuid)
            }
            is QuadroRpc.ConversaStreaming -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("conversa_uuid", q.conversaUuid)
                obj.put("mandatario_geracao", q.mandatarioGeracao)
                obj.put("op", q.op.wire)
                obj.put("evento", textoParaJsonValor(q.eventoJson))
            }
            is QuadroRpc.ConversaCmd -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("conversa_uuid", q.conversaUuid)
                obj.put("geracao_esperada", q.geracaoEsperada)
                obj.put("acao", escreverAcao(q.acao))
                q.assinaturaPermissao?.let { sig ->
                    obj.put(
                        "assinatura_permissao",
                        JSONObject()
                            .put("assinatura_ed25519", b64Enc.encodeToString(sig.assinaturaEd25519)),
                    )
                }
                q.assinaturaPermissaoV2?.let { sig2 ->
                    val s =
                        JSONObject()
                            .put("algoritmo", sig2.algoritmo)
                            .put(
                                "assinatura_der_b64",
                                b64Enc.encodeToString(sig2.assinaturaEcdsaDer),
                            )
                    sig2.chavePubSpki?.let {
                        s.put("chave_pub_spki_b64", b64Enc.encodeToString(it))
                    }
                    obj.put("assinatura_permissao_v2", s)
                }
            }
            is QuadroRpc.ConversaCmdResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                q.erro?.let { obj.put("erro", it) }
                q.codigo?.let { obj.put("codigo", it) }
                obj.put("duplicata", q.duplicata)
                q.novoMandatarioDeviceId?.let { obj.put("novo_mandatario_device_id", it) }
                q.novaGeracao?.let { obj.put("nova_geracao", it) }
            }
            is QuadroRpc.CompanionHello -> {
                obj.put("protocolo_versao", q.protocoloVersao)
                obj.put("app_versao", q.appVersao)
                obj.put("device_id", q.deviceId)
                obj.put("bancadas_solicitadas", JSONArray(q.workspacesSolicitados))
                q.ultimoCursorAtencao?.let { obj.put("ultimo_cursor_atencao", it) }
            }
            is QuadroRpc.CompanionHelloResp -> {
                q.capacidades?.let { obj.put("capacidades", JSONArray(it)) }
                obj.put("ok", q.ok)
                obj.put("mandatario_device_id", q.mandatarioDeviceId)
                obj.put("mandatario_nome", q.mandatarioNome)
                obj.put("rota", q.rota)
                obj.put("vigencia_ate", q.vigenciaAte)
                escreverEscopos(obj, q.escoposDetalhe)
                obj.put("bancadas_autorizadas", JSONArray(q.workspacesAutorizados))
                obj.put("servidor_unix", q.servidorUnix)
                q.erro?.let { obj.put("erro", it) }
                q.temaAtivo?.let { obj.put("tema_ativo", it) }
                if (q.paresRede.isNotEmpty()) obj.put("pares_rede", escreverParesRede(q.paresRede))
            }
            is QuadroRpc.CompanionEstadoRede -> {
                // contrato v1 congelado: a chave continua "bancadas_autorizadas"
                escreverEscopos(obj, q.escoposDetalhe)
                obj.put("bancadas_autorizadas", JSONArray(q.bancadasAutorizadas))
                obj.put("somente_leitura", q.somenteLeitura)
                obj.put("pares_rede", escreverParesRede(q.paresRede))
                q.temaAtivo?.let { obj.put("tema_ativo", it) }
            }
            is QuadroRpc.CompanionMesasListarReq -> {
                obj.put("versao", 2)
                obj.put("request_uuid", q.requestUuid)
                // contrato v1 congelado: "bancada_id" é o id do Workspace
                obj.put("bancada_id", q.workspaceId)
            }
            is QuadroRpc.CompanionMesasListarResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("mesas", JSONArray(q.mesas.map(::escreverMesaResumo)))
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.CompanionDocumentosListarReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("busca", q.busca)
                q.visaoId?.toLongOrNull()?.let { obj.put("visao_id", it) }
                obj.put("somente_favoritos", q.somenteFavoritos)
                obj.put("limite", q.limite)
                obj.put("deslocamento", q.deslocamento)
            }
            is QuadroRpc.CompanionDocumentosListarResp -> {
                obj.put("ok", q.ok)
                q.erro?.let { obj.put("erro", it) }
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("visoes", JSONArray(q.visoes.map {
                    JSONObject().put("id", it.id).put("nome", it.nome).put("icone", it.icone)
                        .put("grupo", it.grupo).put("contagem", it.contagem)
                }))
                obj.put("documentos", JSONArray(q.documentos.map {
                    JSONObject().put("codigo", it.codigo).put("titulo", it.titulo)
                        .put("tipo_doc", it.tipoDoc).put("tipo_icone", it.tipoIcone)
                        .put("favorito", it.favorito).put("atualizado_em", it.atualizadoEm)
                        .put("mesa_chave", it.mesaChave).put("tem_mesa_aberta", it.temMesaAberta)
                }))
                obj.put("proximo_deslocamento", q.proximoDeslocamento)
            }
            is QuadroRpc.CompanionDocumentoLerReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("codigo", q.codigo)
            }
            is QuadroRpc.CompanionDocumentoLerResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("codigo", q.codigo)
                obj.put("titulo", q.titulo)
                q.tipoDoc?.let { obj.put("tipo_doc", it) }
                obj.put("propriedades", JSONArray(q.propriedades.map(::escreverPropriedadeDoc)))
                obj.put("corpo", q.corpo)
                obj.put("atualizado_em", q.atualizadoEm)
                obj.put("notas", JSONArray(q.notas.map(::escreverNotaDoc)))
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.CompanionTerminalListarReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                q.mesaChave?.let { obj.put("mesa_chave", it) }
            }
            is QuadroRpc.CompanionTerminalListarResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("terminais", JSONArray(q.terminais.map(::escreverTerminalResumo)))
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.CompanionTerminalAbrirReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("mesa_chave", q.mesaChave)
                obj.put("cols", q.cols)
                obj.put("rows", q.rows)
            }
            is QuadroRpc.CompanionTerminalAbrirResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                q.terminal?.let { obj.put("terminal", escreverTerminalResumo(it)) }
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.CompanionTerminalAssinar -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("terminal_id", q.terminalId)
            }
            is QuadroRpc.CompanionTerminalDesassinar -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("terminal_id", q.terminalId)
            }
            is QuadroRpc.CompanionTerminalSaida -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("terminal_id", q.terminalId)
                obj.put("dados_b64", q.dadosB64)
                obj.put("encerrado", q.encerrado)
            }
            is QuadroRpc.CompanionTerminalEscreverReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("terminal_id", q.terminalId)
                obj.put("dados_b64", q.dadosB64)
            }
            is QuadroRpc.CompanionTerminalEscreverResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.CompanionTerminalRedimensionar -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("terminal_id", q.terminalId)
                obj.put("cols", q.cols)
                obj.put("rows", q.rows)
            }
            is QuadroRpc.CompanionTerminalFecharReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("terminal_id", q.terminalId)
            }
            is QuadroRpc.CompanionTerminalFecharResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.ConversaListarReq -> {
                q.deslocamento?.let { obj.put("deslocamento", it) }
                if (q.incluirHistorico) obj.put("incluir_historico", true)
                q.busca?.let { obj.put("busca", it) }
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
            }
            is QuadroRpc.ConversaListarResp -> {
                q.proximoDeslocamento?.let { obj.put("proximo_deslocamento", it) }
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("conversas", JSONArray(q.conversas.map(::escreverConversaResumo)))
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.ConversaExplorarReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("conversa_uuid", q.conversaUuid)
                obj.put("caminho_relativo", q.caminhoRelativo)
            }
            is QuadroRpc.ConversaExplorarResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("entradas", JSONArray(q.entradas.map(::escreverEntradaPastaTrabalho)))
                obj.put("alterados", JSONArray(q.alterados.map(::escreverArquivoAlterado)))
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.ConversaArquivoAbrirReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("conversa_uuid", q.conversaUuid)
                obj.put("caminho_relativo", q.caminhoRelativo)
                obj.put("incluir_diff", q.incluirDiff)
                q.entradaId?.let { obj.put("entrada_id", it) }
                q.origem?.let { obj.put("origem", it) }
                q.caminhoCitado?.let { obj.put("caminho_citado", it) }
                q.abaId?.let { obj.put("aba_id", it) }
                q.documentoCodigo?.let { obj.put("documento_codigo", it) }
                q.inlineAteBytes?.let { obj.put("inline_ate_bytes", it) }
            }
            is QuadroRpc.ConversaArquivoAbrirResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("caminho_relativo", q.caminhoRelativo)
                obj.put("tamanho", q.tamanho)
                q.mime?.let { obj.put("mime", it) }
                q.conteudo?.let { obj.put("conteudo", it) }
                q.dadosB64?.let { obj.put("dados_b64", it) }
                q.diff?.let { obj.put("diff", escreverDiffUnificado(it)) }
                q.erro?.let { obj.put("erro", it) }
                q.transferenciaId?.let { obj.put("transferencia_id", it) }
                q.tamanhoBytes?.let { obj.put("tamanho_bytes", it) }
                q.sha256?.let { obj.put("sha256", it) }
                q.tamanhoChunk?.let { obj.put("tamanho_chunk", it) }
                q.totalChunks?.let { obj.put("total_chunks", it) }
                q.expiraEm?.let { obj.put("expira_em", it) }
            }
            is QuadroRpc.ConversaPlanoReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("conversa_uuid", q.conversaUuid)
            }
            is QuadroRpc.ConversaPlanoResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("plano", JSONArray(q.plano.map(::escreverPlanoItem)))
                obj.put("tarefas", JSONArray(q.tarefas.map(::escreverTarefa)))
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.ConversaHistoricoReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("conversa_uuid", q.conversaUuid)
                obj.put("antes_de", q.antesDe)
                obj.put("limite", q.limite)
            }
            is QuadroRpc.ConversaHistoricoResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("erro", q.erro ?: JSONObject.NULL)
                obj.put("conversa_uuid", q.conversaUuid)
                obj.put("eventos", JSONArray(q.eventosJson))
                obj.put("tem_mais", q.temMais)
                obj.put("primeiro_seq", q.primeiroSeq ?: JSONObject.NULL)
            }
            is QuadroRpc.SwarmCanaisListarReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
            }
            is QuadroRpc.SwarmCanaisListarResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("canais", JSONArray(q.canais.map(::escreverCanalSwarm)))
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.SwarmCanalLerReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("canal_id", q.canalId)
                q.aposSeq?.let { obj.put("apos_seq", it) }
            }
            is QuadroRpc.SwarmCanalLerResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("canal_id", q.canalId)
                obj.put("mensagens", JSONArray(q.mensagens.map(::escreverMensagemSwarm)))
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.SwarmCanalResponderReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("bancada_id", q.workspaceId)
                obj.put("canal_id", q.canalId)
                obj.put("texto", q.texto)
            }
            is QuadroRpc.SwarmCanalResponderResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                obj.put("duplicata", q.duplicata)
                q.erro?.let { obj.put("erro", it) }
            }
            is QuadroRpc.SinalAtencaoAssinar -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("apos_cursor", q.aposCursor)
            }
            is QuadroRpc.SinalAtencao -> {
                obj.put("cursor", q.cursor)
                obj.put("evento_id", q.eventoId)
                obj.put("bancada_id", q.workspaceId)
                obj.put("pendencia_tipo", escreverTipoPendencia(q.pendenciaTipo))
                obj.put("destino", q.destino)
                obj.put("titulo", q.titulo)
                obj.put("resolvido", q.resolvido)
                obj.put("mesa_chave", q.mesaChave)
                obj.put("aba_id", q.abaId)
                obj.put("agente", q.agente)
                obj.put("escopo_nome", q.escopoNome)
                q.payloadJson?.let { obj.put("payload", textoParaJsonValor(it)) }
            }
            is QuadroRpc.SinalAtencaoAck -> {
                obj.put("bancada_id", q.workspaceId)
                obj.put("cursor", q.cursor)
            }
            is QuadroRpc.ErroControle -> {
                obj.put("codigo", q.codigo)
                obj.put("mensagem", q.mensagem)
            }
            is QuadroRpc.DitadoIniciarReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("idioma", q.idioma)
            }
            is QuadroRpc.DitadoIniciarResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                q.sessaoId?.let { obj.put("sessao_id", it) }
                q.motor?.let { obj.put("motor", it) }
                q.erro?.let { obj.put("erro", it) }
                q.codigo?.let { obj.put("codigo", it) }
            }
            is QuadroRpc.DitadoAudioReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("sessao_id", q.sessaoId)
                obj.put("seq", q.seq)
                obj.put("pcm16_b64", q.pcm16B64)
            }
            is QuadroRpc.DitadoAudioResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                q.sessaoId?.let { obj.put("sessao_id", it) }
                q.seq?.let { obj.put("seq", it) }
                q.texto?.let { obj.put("texto", it) }
                q.motor?.let { obj.put("motor", it) }
                q.erro?.let { obj.put("erro", it) }
                q.codigo?.let { obj.put("codigo", it) }
            }
            is QuadroRpc.DitadoFinalizarReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("sessao_id", q.sessaoId)
            }
            is QuadroRpc.DitadoFinalizarResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                q.sessaoId?.let { obj.put("sessao_id", it) }
                q.texto?.let { obj.put("texto", it) }
                q.erro?.let { obj.put("erro", it) }
                q.codigo?.let { obj.put("codigo", it) }
            }
            is QuadroRpc.DitadoCancelarReq -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("sessao_id", q.sessaoId)
            }
            is QuadroRpc.DitadoCancelarResp -> {
                obj.put("request_uuid", q.requestUuid)
                obj.put("ok", q.ok)
                q.erro?.let { obj.put("erro", it) }
                q.codigo?.let { obj.put("codigo", it) }
            }
        }
        return obj
    }

    private fun escreverAcao(acao: AcaoConversaWire): JSONObject =
        when (acao) {
            is AcaoConversaWire.Responder ->
                JSONObject()
                    .put("acao", "responder")
                    .put("evento", acao.evento)
                    .put("valor", textoParaJsonValor(acao.valorJson))
            AcaoConversaWire.Parar -> JSONObject().put("acao", "parar")
            is AcaoConversaWire.TirarDaFila ->
                JSONObject().put("acao", "tirar_da_fila").put("id", acao.id)
            is AcaoConversaWire.Enviar ->
                JSONObject()
                    .put("acao", "enviar")
                    .put("texto", acao.texto)
                    .put("anexos_uuids", JSONArray(acao.anexosUuids))
                    .put("referencias", JSONArray(acao.referenciasJson.map(::textoParaJsonValor)))
            is AcaoConversaWire.Permissao ->
                JSONObject()
                    .put("acao", "permissao")
                    .put("evento", acao.evento)
                    .put("opcao", acao.opcao)
                    .put("sha256_comando", acao.sha256Comando)
                    .put("expira_em", acao.expiraEm)
        }

    private fun lerAcao(obj: JSONObject): AcaoConversaWire =
        when (val nome = obj.exigirString("acao")) {
            "responder" ->
                AcaoConversaWire.Responder(
                    evento = obj.exigirLong("evento"),
                    valorJson =
                        if (!obj.has("valor") || obj.isNull("valor")) "null"
                        else jsonParaTexto(obj.get("valor")),
                )
            "parar" -> AcaoConversaWire.Parar
            "tirar_da_fila" -> AcaoConversaWire.TirarDaFila(obj.exigirLong("id"))
            "enviar" -> {
                val refs = mutableListOf<String>()
                obj.optJSONArray("referencias")?.let { arr ->
                    for (i in 0 until arr.length()) refs.add(jsonParaTexto(arr.get(i)))
                }
                AcaoConversaWire.Enviar(
                    texto = obj.exigirString("texto"),
                    anexosUuids = obj.optStringList("anexos_uuids"),
                    referenciasJson = refs,
                )
            }
            "permissao" ->
                AcaoConversaWire.Permissao(
                    evento = obj.exigirLong("evento"),
                    opcao = obj.exigirString("opcao"),
                    sha256Comando = obj.exigirString("sha256_comando"),
                    expiraEm = obj.exigirLong("expira_em"),
                )
            else -> throw IllegalArgumentException("ação remota desconhecida ou proibida: $nome")
        }

    private fun lerEscopos(obj: JSONObject) =
        obj.optObjectList("escopos_detalhe") { EscopoDetalhe(it.exigirString("id"), it.exigirString("nome")) }

    private fun escreverEscopos(obj: JSONObject, escopos: List<EscopoDetalhe>) {
        if (escopos.isNotEmpty()) {
            obj.put("escopos_detalhe", JSONArray(escopos.map {
                JSONObject().put("id", it.id).put("nome", it.nome)
            }))
        }
    }

    private fun lerParesRede(obj: JSONObject): List<ParRedeWire> {
        val arr = obj.optJSONArray("pares_rede") ?: return emptyList()
        return (0 until arr.length()).mapNotNull { i ->
            val p = arr.optJSONObject(i) ?: return@mapNotNull null
            val id = p.optStringOrNull("device_id") ?: return@mapNotNull null
            ParRedeWire(
                deviceId = id,
                nome = p.optStringOrNull("nome") ?: id,
                enderecos = p.optStringList("enderecos"),
                online = p.optBoolean("online", false),
                escopos = p.optStringList("escopos"),
                local = p.optBoolean("local", false),
                escoposDetalhe = lerEscopos(p),
            )
        }
    }

    private fun escreverParesRede(pares: List<ParRedeWire>): JSONArray =
        JSONArray(
            pares.map { p ->
                JSONObject().apply {
                    put("device_id", p.deviceId)
                    put("nome", p.nome)
                    put("enderecos", JSONArray(p.enderecos))
                    put("online", p.online)
                    put("escopos", JSONArray(p.escopos))
                    put("local", p.local)
                    escreverEscopos(this, p.escoposDetalhe)
                }
            }
        )

    private fun escreverConversaResumo(c: ConversaResumoWire): JSONObject =
        JSONObject()
            .put("atualizada_em", c.atualizadaEm)
            .put("mesa_titulo", c.mesaTitulo)
            .put("em_aba", c.emAba)
            .put("sessao_ligada", c.sessaoLigada)
            .put("conversa_uuid", c.conversaUuid)
            .put("titulo", c.titulo)
            .put("mandatario_device_id", c.mandatarioDeviceId)
            .put("mandatario_geracao", c.mandatarioGeracao)
            .put(
                "capacidades",
                JSONObject()
                    .put("assinar", c.capacidades.assinar)
                    .put("responder", c.capacidades.responder)
                    .put("parar", c.capacidades.parar)
                    .put("enviar", c.capacidades.enviar)
                    .put("permissao", c.capacidades.permissao),
            )
            .put("em_andamento", c.emAndamento)
            .put("tem_workspace", c.temPastaTrabalho)
            .put("tem_plano", c.temPlano)
            .put("aberta", c.aberta)
            .apply {
                c.agente?.let { put("agente", it) }
                c.mesaChave?.let { put("mesa_chave", it) }
                c.documentoCodigo?.let { put("documento_codigo", it) }
                c.documentoTitulo?.let { put("documento_titulo", it) }
            }

    private fun lerConversaResumo(obj: JSONObject): ConversaResumoWire {
        val cap = obj.optJSONObject("capacidades")
        return ConversaResumoWire(
            conversaUuid = obj.exigirString("conversa_uuid"),
            titulo = obj.exigirString("titulo"),
            mandatarioDeviceId = obj.exigirString("mandatario_device_id"),
            mandatarioGeracao = obj.optLong("mandatario_geracao", 0L),
            capacidades =
                CapacidadesConversa(
                    assinar = cap?.optBoolean("assinar", true) ?: true,
                    responder = cap?.optBoolean("responder", true) ?: true,
                    parar = cap?.optBoolean("parar", true) ?: true,
                    enviar = cap?.optBoolean("enviar", false) ?: false,
                    permissao = cap?.optBoolean("permissao", false) ?: false,
                ),
            emAndamento = obj.optBoolean("em_andamento", false),
            temPastaTrabalho = obj.optBoolean("tem_workspace", false),
            temPlano = obj.optBoolean("tem_plano", false),
            aberta = obj.optBoolean("aberta", true),
            agente = obj.optString("agente", "").takeIf { it.isNotBlank() && !obj.isNull("agente") },
            mesaChave = obj.optStringOrNull("mesa_chave")?.takeIf { it.isNotBlank() },
            documentoCodigo = obj.optStringOrNull("documento_codigo")?.takeIf { it.isNotBlank() },
            documentoTitulo = obj.optStringOrNull("documento_titulo")?.takeIf { it.isNotBlank() },
            atualizadaEm = obj.optStringOrNull("atualizada_em"),
            mesaTitulo = obj.optStringOrNull("mesa_titulo"),
            emAba = obj.optBoolean("em_aba").takeUnless { obj.isNull("em_aba") },
            sessaoLigada = obj.optBoolean("sessao_ligada").takeUnless { obj.isNull("sessao_ligada") },
        )
    }

    private fun escreverAbaMesa(a: AbaMesaWire): JSONObject =
        JSONObject()
            .put("aba_id", a.abaId)
            .put("doc_codigo", a.docCodigo)
            .put("conversa_uuid", a.conversaUuid)
            .put("terminal_id", a.terminalId)
            .put("agente", a.agente)
            .put("em_andamento", a.emAndamento)
            .put("pendencias", a.pendencias)
            .put("tipo", a.tipo)
            .put("titulo", a.titulo)
            .put("ref_id", a.refId)
            .put("ativa", a.ativa)
            .apply {
                a.arquivoCaminho?.let { put("arquivo_caminho", it) }
                a.arquivoLegivel?.let { put("arquivo_legivel", it) }
            }

    private fun lerAbaMesa(obj: JSONObject): AbaMesaWire =
        AbaMesaWire(
            tipo = obj.exigirString("tipo"),
            titulo = obj.optString("titulo", ""),
            refId = obj.optStringOrNull("ref_id").orEmpty(),
            ativa = obj.optBoolean("ativa", false),
            abaId = obj.optStringOrNull("aba_id"),
            docCodigo = obj.optStringOrNull("doc_codigo"),
            conversaUuid = obj.optStringOrNull("conversa_uuid"),
            terminalId = obj.optStringOrNull("terminal_id"),
            agente = obj.optStringOrNull("agente"),
            emAndamento = obj.optBoolean("em_andamento", false),
            pendencias = obj.optInt("pendencias", 0),
            arquivoCaminho = obj.optStringOrNull("arquivo_caminho"),
            arquivoLegivel =
                if (obj.has("arquivo_legivel") && !obj.isNull("arquivo_legivel")) {
                    obj.optBoolean("arquivo_legivel")
                } else {
                    null
                },
        )

    private fun escreverMesaResumo(m: MesaResumoWire): JSONObject =
        JSONObject()
            .put("abas_fonte", m.abasFonte)
            .put("abas_em", m.abasEm)
            .put("conversas_ligadas", JSONArray(m.conversasLigadas))
            .put("terminais", JSONArray(m.terminais))
            .put("arquivada", m.arquivada)
            .put("chave", m.chave)
            .put("titulo", m.titulo)
            .put("documento_codigo", m.documentoCodigo ?: JSONObject.NULL)
            .put("documento_tipo", m.documentoTipo ?: JSONObject.NULL)
            .put("aberta", m.aberta)
            .put("ativa", m.ativa)
            .put("conversas_ativas", m.conversasAtivas)
            .put("total_conversas", m.totalConversas)
            .put("pendencias", m.pendencias)
            .put("terminais_ativos", m.terminaisAtivos)
            .put("abas", JSONArray(m.abas.map(::escreverAbaMesa)))

    private fun lerMesaResumo(obj: JSONObject): MesaResumoWire =
        MesaResumoWire(
            chave = obj.exigirString("chave"),
            titulo = obj.exigirString("titulo"),
            documentoCodigo = obj.optStringOrNull("documento_codigo")?.takeIf { it.isNotBlank() },
            documentoTipo = obj.optStringOrNull("documento_tipo")?.takeIf { it.isNotBlank() },
            aberta = obj.optBoolean("aberta", false),
            ativa = obj.optBoolean("ativa", false),
            conversasAtivas = obj.optInt("conversas_ativas", 0),
            totalConversas = obj.optInt("total_conversas", 0),
            pendencias = obj.optInt("pendencias", 0),
            terminaisAtivos = obj.optInt("terminais_ativos", 0),
            abas = obj.optObjectList("abas", ::lerAbaMesa),
            abasFonte = obj.optStringOrNull("abas_fonte"),
            abasEm = obj.optStringOrNull("abas_em"),
            conversasLigadas = obj.optStringList("conversas_ligadas"),
            terminais = obj.optStringList("terminais"),
            arquivada = obj.optBoolean("arquivada", false),
        )

    private fun formatarValorPropriedade(valor: Any?): String =
        when (valor) {
            null, JSONObject.NULL -> ""
            is String -> valor
            is JSONArray ->
                (0 until valor.length())
                    .map { formatarValorPropriedade(valor.opt(it)) }
                    .filter { it.isNotEmpty() }
                    .joinToString(", ")
            else -> valor.toString()
        }

    private fun escreverPropriedadeDoc(p: PropriedadeDocWire): JSONObject =
        JSONObject()
            .put("id", p.id)
            .put("nome", p.nome)
            .put("especie", p.especie)
            .put("valor", p.valor)

    private fun lerPropriedadeDoc(obj: JSONObject): PropriedadeDocWire =
        PropriedadeDocWire(
            id = obj.optLong("id", 0L),
            nome = obj.exigirString("nome"),
            especie = obj.optString("especie", ""),
            valor = formatarValorPropriedade(if (obj.has("valor")) obj.get("valor") else null),
        )

    private fun escreverNotaDoc(n: NotaDocWire): JSONObject =
        JSONObject()
            .put("id", n.id)
            .put("texto", n.texto)
            .put("autor", n.autor)
            .put("criado_em", n.criadoEm)
            .put("editado_em", n.editadoEm ?: JSONObject.NULL)

    private fun lerNotaDoc(obj: JSONObject): NotaDocWire =
        NotaDocWire(
            id = obj.optLong("id", 0L),
            texto = obj.optString("texto", ""),
            autor = obj.optString("autor", ""),
            criadoEm = obj.optString("criado_em", ""),
            editadoEm = obj.optStringOrNull("editado_em")?.takeIf { it.isNotBlank() },
        )

    private fun escreverTerminalResumo(t: TerminalResumoWire): JSONObject =
        JSONObject()
            .put("terminal_id", t.terminalId)
            .put("mesa_chave", t.mesaChave)
            .put("titulo", t.titulo)
            .put("cwd_relativo", t.cwdRelativo)
            .put("criado_por_companion", t.criadoPorCompanion)

    private fun lerTerminalResumo(obj: JSONObject): TerminalResumoWire =
        TerminalResumoWire(
            terminalId = obj.exigirString("terminal_id"),
            mesaChave = obj.exigirString("mesa_chave"),
            titulo = obj.optString("titulo", "Terminal"),
            cwdRelativo = obj.optString("cwd_relativo", ""),
            criadoPorCompanion = obj.optBoolean("criado_por_companion", false),
        )

    private fun escreverEntradaPastaTrabalho(e: EntradaPastaTrabalhoWire): JSONObject =
        JSONObject()
            .put("caminho", e.caminho)
            .put("pasta", e.pasta)
            .put("tamanho", e.tamanho)
            .apply { e.mime?.let { put("mime", it) } }

    private fun lerEntradaPastaTrabalho(obj: JSONObject): EntradaPastaTrabalhoWire =
        EntradaPastaTrabalhoWire(
            caminho = obj.exigirString("caminho"),
            pasta = obj.optBoolean("pasta", false),
            tamanho = obj.optString("tamanho", ""),
            mime = obj.optStringOrNull("mime"),
        )

    private fun escreverArquivoAlterado(a: ArquivoAlteradoWire): JSONObject =
        JSONObject()
            .put("caminho", a.caminho)
            .put("adicoes", a.adicoes)
            .put("remocoes", a.remocoes)
            .put("horario", a.horario)

    private fun lerArquivoAlterado(obj: JSONObject): ArquivoAlteradoWire =
        ArquivoAlteradoWire(
            caminho = obj.exigirString("caminho"),
            adicoes = obj.optInt("adicoes", 0),
            remocoes = obj.optInt("remocoes", 0),
            horario = obj.optString("horario", ""),
        )

    private fun escreverDiffUnificado(d: DiffUnificadoWire): JSONObject =
        JSONObject()
            .put("caminho", d.caminho)
            .put(
                "trechos",
                JSONArray(
                    d.trechos.map { t ->
                        JSONObject()
                            .put("inicio_antigo", t.inicioAntigo)
                            .put("inicio_novo", t.inicioNovo)
                            .put("linhas", JSONArray(t.linhas))
                    }
                ),
            )

    private fun lerDiffUnificado(obj: JSONObject): DiffUnificadoWire =
        DiffUnificadoWire(
            caminho = obj.exigirString("caminho"),
            trechos =
                obj.optObjectList("trechos") { t ->
                    TrechoDiffWire(
                        inicioAntigo = t.optInt("inicio_antigo", 1),
                        inicioNovo = t.optInt("inicio_novo", 1),
                        linhas = t.optStringList("linhas"),
                    )
                },
        )

    private fun escreverPlanoItem(p: PlanoItemWire): JSONObject =
        JSONObject().put("titulo", p.titulo).put("concluido", p.concluido).put("atual", p.atual)

    private fun lerPlanoItem(obj: JSONObject): PlanoItemWire =
        PlanoItemWire(
            titulo = obj.exigirString("titulo"),
            concluido = obj.optBoolean("concluido", false),
            atual = obj.optBoolean("atual", false),
        )

    private fun escreverTarefa(t: TarefaOrquestradorWire): JSONObject =
        JSONObject()
            .put("titulo", t.titulo)
            .put("responsavel", t.responsavel)
            .put("espera_externa", t.esperaExterna)
            .put("concluida", t.concluida)

    private fun lerTarefa(obj: JSONObject): TarefaOrquestradorWire =
        TarefaOrquestradorWire(
            titulo = obj.exigirString("titulo"),
            responsavel = obj.exigirString("responsavel"),
            esperaExterna = obj.optBoolean("espera_externa", false),
            concluida = obj.optBoolean("concluida", false),
        )

    private fun escreverCanalSwarm(c: CanalSwarmWire): JSONObject =
        JSONObject()
            .put("id", c.id)
            .put("nome", c.nome)
            .put("direta", c.direta)
            .put("novas", c.novas)
            .put("trabalhando", c.trabalhando)

    private fun lerCanalSwarm(obj: JSONObject): CanalSwarmWire =
        CanalSwarmWire(
            id = obj.exigirString("id"),
            nome = obj.exigirString("nome"),
            direta = obj.optBoolean("direta", false),
            novas = obj.optInt("novas", 0),
            trabalhando = obj.optInt("trabalhando", 0),
        )

    private fun escreverMensagemSwarm(m: MensagemSwarmWire): JSONObject =
        JSONObject()
            .put("canal", m.canal)
            .put("autor", m.autor)
            .put("papel", m.papel)
            .put("endereco", m.endereco)
            .put("texto", m.texto)
            .put("ajuda", m.ajuda)
            .apply { m.seq?.let { put("seq", it) } }

    private fun lerMensagemSwarm(obj: JSONObject): MensagemSwarmWire =
        MensagemSwarmWire(
            canal = obj.exigirString("canal"),
            autor = obj.exigirString("autor"),
            papel = obj.optString("papel", ""),
            endereco = obj.optString("endereco", ""),
            texto = obj.exigirString("texto"),
            ajuda = obj.optBoolean("ajuda", false),
            seq = obj.optLongOrNull("seq"),
        )

    private fun escreverTipoPendencia(tipo: TipoPendencia): String =
        when (tipo) {
            TipoPendencia.PERMISSAO -> "permissao"
            TipoPendencia.PERGUNTA -> "pergunta"
            TipoPendencia.AJUDA -> "ajuda"
        }

    private fun lerTipoPendencia(wire: String): TipoPendencia =
        when (wire) {
            "permissao" -> TipoPendencia.PERMISSAO
            "pergunta" -> TipoPendencia.PERGUNTA
            "ajuda" -> TipoPendencia.AJUDA
            else -> throw IllegalArgumentException("pendencia_tipo desconhecido: $wire")
        }

    private fun textoParaJsonValor(raw: String): Any {
        val aparado = raw.trim()
        if (aparado.isEmpty() || aparado == "null") return JSONObject.NULL
        val tokener = JSONTokener(aparado)
        return try {
            val valor = tokener.nextValue()
            // Se era uma string literal sem aspas, tratar como string comum.
            if (valor is String && !aparado.startsWith("\"")) raw else valor
        } catch (_: JSONException) {
            raw
        }
    }

    private fun jsonParaTexto(valor: Any?): String =
        when (valor) {
            null, JSONObject.NULL -> "null"
            is JSONObject -> {
                val chaves = valor.keys().asSequence().sorted().toList()
                chaves.joinToString(prefix = "{", postfix = "}", separator = ",") { k ->
                    "${JSONObject.quote(k)}:${jsonParaTexto(valor.get(k))}"
                }
            }
            is JSONArray -> {
                (0 until valor.length()).joinToString(prefix = "[", postfix = "]", separator = ",") {
                    jsonParaTexto(valor.get(it))
                }
            }
            is String -> JSONObject.quote(valor)
            else -> valor.toString()
        }

    private fun JSONObject.optStringOrNull(chave: String): String? =
        if (!has(chave) || isNull(chave)) null else getString(chave)

    private fun JSONObject.optLongOrNull(chave: String): Long? =
        if (!has(chave) || isNull(chave)) null else getLong(chave)

    private fun JSONObject.exigirString(chave: String): String =
        optStringOrNull(chave)
            ?: throw IllegalArgumentException("campo obrigatório '$chave' ausente no quadro RPC")

    private fun JSONObject.exigirLong(chave: String): Long =
        optLongOrNull(chave)
            ?: throw IllegalArgumentException("campo numérico obrigatório '$chave' ausente")

    private fun JSONObject.exigirBoolean(chave: String): Boolean {
        if (!has(chave) || isNull(chave)) {
            throw IllegalArgumentException("campo booleano obrigatório '$chave' ausente")
        }
        return getBoolean(chave)
    }

    private fun JSONObject.exigirObject(chave: String): JSONObject =
        optJSONObject(chave)
            ?: throw IllegalArgumentException("objeto obrigatório '$chave' ausente no quadro RPC")

    private fun JSONObject.optStringList(chave: String): List<String> {
        val arr = optJSONArray(chave) ?: return emptyList()
        return List(arr.length()) { arr.getString(it) }
    }

    private fun <T> JSONObject.optObjectList(chave: String, ler: (JSONObject) -> T): List<T> {
        val arr = optJSONArray(chave) ?: return emptyList()
        return List(arr.length()) { ler(arr.getJSONObject(it)) }
    }
}
