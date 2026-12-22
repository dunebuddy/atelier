package br.com.atelier.companion.model

/**
 * Uma linha da aba Tarefas: tarefa de um agente da equipe ou espera externa (CI etc.).
 * Os quatro primeiros campos são o contrato antigo; o resto é opcional e vem do desktop
 * (`core/src/conversa/orquestra.rs`, `esperas.rs`).
 */
data class TarefaOrquestrador(
    val titulo: String,
    val responsavel: String,
    val esperaExterna: Boolean = false,
    val concluida: Boolean = false,
    /** Id do agente (`claude-code`, `codex`, `antigravity`, `gemini-cli`...) para o ícone. */
    val agente: String? = null,
    /** `rodando`, `fila`, `esperando`, `pronta`, `falhou`, `parada`, `interrompida`, `ok`, `sem_noticia`. */
    val estado: String = if (concluida) "pronta" else if (esperaExterna) "esperando" else "rodando",
    /** O que faz agora (`cargo test...`) ou o texto do vigia de CI. */
    val agora: String? = null,
    /** Esforço: `low`, `medium`, `high`, `xhigh`... */
    val esforco: String? = null,
    /** `comecou_em` da equipe ou `desde` da espera (ISO-8601). */
    val inicioEm: String? = null,
    /** `terminou_em` (ISO-8601). */
    val fimEm: String? = null,
    /** URL do GitHub Actions nas esperas. */
    val link: String? = null,
    /** `resultado`, `motivo` ou `espera.titulo`: o que aparece ao expandir. */
    val detalhe: String? = null,
    /** `true` nos itens de `estado.esperas`. */
    val ehEsperaDeFora: Boolean = false,
    /** `true` quando o vigia automático acompanha a espera. */
    val vigiado: Boolean = false,
    /** Por que está na fila: `global`, `orquestrador` ou `pasta`. */
    val motivoFila: String? = null,
)
