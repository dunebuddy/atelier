package br.com.atelier.companion.data.wire

import org.json.JSONObject

/**
 * Resumo legível, em texto, de um evento `componente` (ferramenta `mostrar` / `atualizar`, programa OpenUI Lang):
 * `{ cid, spec: { tipo: "openui", codigo, titulo }, usado, valores }`.
 *
 * O celular não desenha os componentes (tabela, comparação, simulador…); para o Paulo nunca ver uma lacuna, o evento
 * vira um bloco curto com o título, o que o programa lista (opções, botões, colunas…) e, se já foi respondido, a resposta.
 * Leitura por regex nos argumentos posicionais (`Nome("texto", ...)`): não é um parser completo e não precisa ser.
 */
internal object ResumoComponente {
    private const val MAX_ITENS = 8
    private const val MAX_ITEM = 60
    private const val MAX_TEXTO = 200
    private const val TEXTO = """"((?:[^"\\]|\\.)*)""""

    /** Componentes que pedem clique ou preenchimento, que o celular não faz: o Paulo precisa ir ao PC ou ao Ver tela. */
    private val interativo =
        Regex("""\b(Simulator|Form|Compare|CompareOption|OptionCards|RadioGroup|CheckBoxGroup|Select|Input|Drawing|Priority|Draft|Buttons|Button)\s*\(""")

    const val AVISO_INTERATIVO = "(Componente interativo — abra no PC ou em Ver tela para interagir)"

    fun resumir(ev: JSONObject): String {
        val spec = ev.optJSONObject("spec")
        val codigo = texto(spec, "codigo").ifEmpty { texto(spec, "openui") }
        val titulo =
            texto(spec, "titulo").ifEmpty { texto(ev, "titulo") }
                .ifEmpty { primeiros(codigo, "CardHeader").firstOrNull().orEmpty() }
                .ifEmpty { primeiros(codigo, "Simulator", argumento = 1).firstOrNull().orEmpty() }
        val linhas = ArrayList<String>()
        linhas += "🧩 Mostrou: " + titulo.ifEmpty { "um componente" }.take(MAX_TEXTO)

        fun lista(rotulo: String, itens: List<String>) {
            val limpos = itens.map { it.replace(Regex("\\s+"), " ").trim().take(MAX_ITEM) }.filter { it.isNotEmpty() }.distinct()
            if (limpos.isEmpty()) return
            val resto = limpos.size - MAX_ITENS
            linhas += "• $rotulo: " + limpos.take(MAX_ITENS).joinToString(" · ") + if (resto > 0) " · +$resto" else ""
        }
        val subtitulo = primeiros(codigo, "CardHeader", argumento = 1).firstOrNull()
        if (!subtitulo.isNullOrBlank()) linhas += subtitulo.replace(Regex("\\s+"), " ").trim().take(MAX_TEXTO)
        primeiros(codigo, "TextContent").firstOrNull()?.let { linhas += it.replace(Regex("\\s+"), " ").trim().take(MAX_TEXTO) }
        lista("Opções", primeiros(codigo, "CompareOption") + primeiros(codigo, "OptionCard", argumento = 1) + primeiros(codigo, "RadioItem"))
        lista("Tabela", primeiros(codigo, "Col"))
        lista("Botões", primeiros(codigo, "Button"))
        if (Regex("""\bSimulator\s*\(""").containsMatchIn(codigo) && titulo.isEmpty()) linhas += "• Simulador"

        val resposta = resposta(ev)
        if (resposta != null) linhas += "→ $resposta"
        else if (ev.optBoolean("usado", false)) linhas += "(respondido no PC)"
        else if (interativo.containsMatchIn(codigo)) linhas += AVISO_INTERATIVO
        return linhas.joinToString("\n")
    }

    private fun resposta(ev: JSONObject): String? {
        for (campo in listOf("resposta", "valores")) {
            if (!ev.has(campo) || ev.isNull(campo)) continue
            val v = ev.get(campo)
            val s =
                when (v) {
                    is JSONObject -> v.keys().asSequence().joinToString(", ") { "$it: ${v.opt(it)}" }
                    else -> v.toString()
                }.trim()
            if (s.isNotEmpty()) return s.take(MAX_TEXTO)
        }
        return null
    }

    /** `ev.optString` devolve `"null"` para JSON null no org.json; aqui null/ausente vira vazio. */
    private fun texto(o: JSONObject?, chave: String): String =
        if (o == null || !o.has(chave) || o.isNull(chave)) "" else (o.opt(chave) as? String).orEmpty().trim()

    /** O texto na posição [argumento] (0 = primeiro) de cada chamada `nome("…", …)` do programa, na ordem em que aparecem. */
    internal fun primeiros(codigo: String, nome: String, argumento: Int = 0): List<String> {
        if (codigo.isEmpty()) return emptyList()
        val antes = """"(?:[^"\\]|\\.)*"\s*,\s*""".repeat(argumento)
        val re = Regex("""\b$nome\s*\(\s*$antes$TEXTO""")
        return re.findAll(codigo).map { desfazerEscape(it.groupValues[1]) }.filter { it.isNotBlank() }.toList()
    }

    private fun desfazerEscape(s: String): String =
        s.replace("\\n", "\n").replace("\\\"", "\"").replace("\\\\", "\\")
}
