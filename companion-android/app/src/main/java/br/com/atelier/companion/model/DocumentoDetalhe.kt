package br.com.atelier.companion.model

data class PropriedadeDoc(
    val nome: String,
    val valor: String,
)

data class NotaDoc(
    val autor: String,
    val criadoEm: String,
    val texto: String,
)

data class DocumentoDetalhe(
    val codigo: String,
    val titulo: String,
    val tipoDoc: String? = null,
    val propriedades: List<PropriedadeDoc> = emptyList(),
    val corpo: String = "",
    val atualizadoEm: String? = null,
    val notas: List<NotaDoc> = emptyList(),
)
