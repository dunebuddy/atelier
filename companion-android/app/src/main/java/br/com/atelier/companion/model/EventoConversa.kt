package br.com.atelier.companion.model

/**
 * Uma mensagem desenhada na conversa: a do Paulo, ou UM turno inteiro do agente (todos os textos,
 * ferramentas e arquivos editados entre duas mensagens do Paulo). O [evento] é o `seq` do primeiro
 * evento do item, estável para `key` da lista.
 */
data class EventoConversa(
    val evento: Long,
    val conversa: String,
    val texto: String,
    val dePaulo: Boolean = false,
    val acoes: List<String> = emptyList(),
    val arquivo: String? = null,
    /** Id do agente que respondeu (`antigravity`…); `null` para o Paulo ou fio sem `agente`. */
    val agente: String? = null,
    /** Todos os arquivos editados no turno (o primeiro é [arquivo]). */
    val arquivos: List<String> = emptyList(),
    val anexos: List<AnexoMensagem> = emptyList(),
)
