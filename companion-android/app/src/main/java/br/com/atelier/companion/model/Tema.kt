package br.com.atelier.companion.model

/**
 * Temas do Companion. Os 13 nativos têm o mesmo [slug] do desktop (os TOML em `core/temas`, mais
 * `escuro` e `claro`); [SISTEMA] e [DESKTOP] são modos automáticos que se resolvem em um nativo.
 */
enum class Tema(
    val slug: String,
    val titulo: String,
    val baseEscura: Boolean,
    val nativo: Boolean = true,
) {
    ESCURO("escuro", "Escuro", true),
    CLARO("claro", "Claro", false),
    NORD("nord", "Nord", true),
    CATPPUCCIN_LATTE("catppuccin-latte", "Catppuccin Latte", false),
    CATPPUCCIN_FRAPPE("catppuccin-frappe", "Catppuccin Frappé", true),
    CATPPUCCIN_MACCHIATO("catppuccin-macchiato", "Catppuccin Macchiato", true),
    CATPPUCCIN_MOCHA("catppuccin-mocha", "Catppuccin Mocha", true),
    TOKYO_NIGHT("tokyo-night", "Tokyo Night", true),
    DRACULA("dracula", "Dracula", true),
    GRUVBOX_ESCURO("gruvbox-escuro", "Gruvbox Escuro", true),
    ONE_DARK("one-dark", "One Dark", true),
    SOLARIZED_CLARO("solarized-claro", "Solarized Claro", false),
    ROSE_PINE("rose-pine", "Rosé Pine", true),
    SISTEMA("sistema", "Seguir sistema", true, nativo = false),
    DESKTOP("desktop", "Seguir desktop", true, nativo = false);

    /**
     * Tema nativo a desenhar. [desktop] é o `tema_ativo` do PC (nulo/desconhecido/automático
     * cai no sistema); [sistemaEscuro] é `isSystemInDarkTheme()`.
     */
    fun resolver(desktop: Tema?, sistemaEscuro: Boolean): Tema =
        when {
            nativo -> this
            this == DESKTOP && desktop != null && desktop.nativo -> desktop
            else -> if (sistemaEscuro) ESCURO else CLARO
        }

    companion object {
        val nativos: List<Tema> = entries.filter { it.nativo }
        val escuros: List<Tema> = nativos.filter { it.baseEscura }
        val claros: List<Tema> = nativos.filter { !it.baseEscura }

        /** Qualquer slug conhecido (nativo ou automático); nulo se vazio ou desconhecido. */
        fun dePorSlug(slug: String?): Tema? = entries.find { it.slug == slug?.trim() }

        /** Só temas nativos: o que o desktop pode reportar em `tema_ativo`. */
        fun nativoPorSlug(slug: String?): Tema? = dePorSlug(slug)?.takeIf { it.nativo }
    }
}
