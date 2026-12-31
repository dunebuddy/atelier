package br.com.atelier.companion.model

/** Sessão de ditado nativo aberta no PC via canal urgente. */
data class SessaoDitadoPc(
    val sessaoId: String,
    val motor: String? = null,
)

/** Falha retornada pelo protocolo de ditado nativo no PC. */
class ErroDitadoPc(
    val codigo: String?,
    mensagem: String,
) : Exception(mensagem)
