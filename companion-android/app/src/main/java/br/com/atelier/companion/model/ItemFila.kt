package br.com.atelier.companion.model

import br.com.atelier.companion.platform.network.UploadFinalizadoTransporte

/**
 * Mensagem enviada enquanto o agente já trabalhava ("Na fila"). [pendente] marca o item otimista
 * (id negativo local) que ainda aguarda o id real do servidor; [falhou] marca um envio que não
 * pôde ser entregue e permanece visível com [erro] para reenviar, editar ou descartar.
 */
data class ItemFila(
    val id: Long,
    val texto: String,
    val pendente: Boolean = false,
    val falhou: Boolean = false,
    val erro: String? = null,
    val anexos: List<AnexoRascunho> = emptyList(),
    val anexosResumo: List<AnexoMensagem> = emptyList(),
    internal val textoReal: String = texto,
    internal val requestUuid: String? = null,
    internal val uploads: List<UploadFinalizadoTransporte> = emptyList(),
    internal val pcUpload: String? = null,
    internal val geracaoUpload: Long? = null,
)
