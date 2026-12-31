package br.com.atelier.companion.model

import java.io.File

data class TransferenciaP0(
    val caminho: String,
    val progresso: Float,
    val cancelada: Boolean = false,
    val tamanho: String? = null,
    val arquivoLocal: File? = null,
    val mime: String? = null,
)
