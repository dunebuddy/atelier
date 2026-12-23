package br.com.atelier.companion.model

/**
 * Rótulo curto de um Workspace para a tela. O fio v1 só entrega o id (UUID), sem o nome do
 * Workspace; a posição na lista e o início do id distinguem um do outro.
 */
fun rotuloWorkspace(id: String, todos: List<String>): String {
    val posicao = todos.indexOf(id).takeIf { it >= 0 }?.plus(1)
    val curto = id.take(8)
    return if (posicao != null) "Workspace $posicao · $curto" else "Workspace · $curto"
}
