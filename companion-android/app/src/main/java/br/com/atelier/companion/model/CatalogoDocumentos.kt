package br.com.atelier.companion.model

data class VisaoDocumentos(
    val id: String,
    val nome: String,
    val icone: String? = null,
    val grupo: String? = null,
    val contagem: Int = 0,
)

data class DocumentoResumo(
    val codigo: String,
    val titulo: String,
    val tipoDoc: String,
    val tipoIcone: String? = null,
    val favorito: Boolean = false,
    val atualizadoEm: String? = null,
    val mesaChave: String? = null,
    val temMesaAberta: Boolean = false,
)

data class CatalogoDocumentos(
    val visoes: List<VisaoDocumentos>,
    val documentos: List<DocumentoResumo>,
    val proximoDeslocamento: Int? = null,
) {
    fun anexar(pagina: CatalogoDocumentos): CatalogoDocumentos {
        val vistos = mutableSetOf<String>()
        val todos = (documentos + pagina.documentos).filter { it.codigo.isBlank() || vistos.add(it.codigo) }
        return copy(documentos = todos, proximoDeslocamento = pagina.proximoDeslocamento)
    }
}
