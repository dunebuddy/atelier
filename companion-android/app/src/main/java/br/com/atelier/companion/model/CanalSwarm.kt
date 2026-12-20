package br.com.atelier.companion.model

data class CanalSwarm(
    val id: String,
    val nome: String,
    val direta: Boolean,
    val novas: Int,
    val trabalhando: Int,
)
