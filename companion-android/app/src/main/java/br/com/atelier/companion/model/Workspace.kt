package br.com.atelier.companion.model

data class EscopoDetalhe(val id: String, val nome: String)

/** PCs anteriores aos nomes de escopo só informam a ordem de autorização. */
fun rotuloWorkspace(id: String?, todos: List<String>, detalhes: List<EscopoDetalhe> = emptyList()): String {
    detalhes.firstOrNull { it.id == id }?.nome?.trim()?.takeIf { it.isNotEmpty() }?.let { return it }
    val indice = todos.indexOf(id)
    return if (indice >= 0) "Workspace ${indice + 1}" else "Workspace"
}
