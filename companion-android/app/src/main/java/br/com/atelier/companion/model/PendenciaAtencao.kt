package br.com.atelier.companion.model

data class PendenciaAtencao(
    val tipo: TipoPendencia,
    val destino: String,
    val titulo: String,
    val mesaChave: String? = null,
    val abaId: String? = null,
    val agente: String? = null,
    val escopoNome: String? = null,
    val pergunta: CartaoPergunta? = null,
    val permissao: CartaoPermissao? = null,
)
