package br.com.atelier.companion.model

/**
 * Nome humano do agente de uma conversa, igual ao do desktop (`core/src/agentes.rs`).
 * Nunca devolve "Atelier": sem id conhecido cai em "Agente".
 */
object NomeAgente {
    const val PADRAO = "Agente"

    private val conhecidos =
        mapOf(
            "antigravity" to "Antigravity",
            "agy" to "Antigravity",
            "claude-code" to "Claude Code",
            "claude" to "Claude Code",
            "codex" to "Codex",
            "opencode" to "OpenCode",
            "pi" to "Pi",
            "gemini" to "Gemini",
            "gemini-cli" to "Gemini",
            "kiro" to "Kiro",
            "copilot-cli" to "Copilot",
            "copilot" to "Copilot",
            "cursor" to "Cursor",
        )

    fun formatar(id: String?): String {
        val chave = id?.trim()?.lowercase().orEmpty()
        if (chave.isEmpty()) return PADRAO
        conhecidos[chave]?.let { return it }
        val partes = chave.split('-', '_', ' ').filter { it.isNotEmpty() }
        if (partes.isEmpty()) return PADRAO
        return partes.joinToString(" ") { p -> p.replaceFirstChar { it.uppercase() } }
    }

    /** Inicial para o selo do agente (sempre uma letra maiúscula). */
    fun inicial(id: String?): String = formatar(id).first().uppercase()
}
