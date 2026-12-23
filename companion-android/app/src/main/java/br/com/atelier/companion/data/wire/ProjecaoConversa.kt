package br.com.atelier.companion.data.wire

import br.com.atelier.companion.model.CartaoPergunta
import br.com.atelier.companion.model.EventoConversa
import org.json.JSONArray
import org.json.JSONObject
import java.util.SortedMap

/**
 * Projeta o fio de eventos nativo do atelier (`core/src/conversa/mod.rs`, `q.eventos`) nas
 * mensagens que o celular desenha.
 *
 * O fio do desktop é uma lista indexada pela posição: o evento `i` é `eventos[i]`, e cada item tem
 * `tipo` = `usuario | texto | pensamento | ferramenta | pergunta | permissao | aviso | troca | ...`.
 * Os deltas (`op: "ev"`, `i`, `ev`) substituem ou acrescentam o evento inteiro naquele índice.
 *
 * Regras de leitura no celular:
 * - `usuario` e `texto` viram balões; `pensamento` fica de fora (milhares de tokens de raciocínio).
 * - `usuario` é o balão do Paulo; TODO o resto que o agente emite até a próxima mensagem do Paulo
 *   (`texto`, `ferramenta`, `aviso`, `pergunta`, `permissao`, `troca`) vira UM único item (um card):
 *   os textos em ordem, as ferramentas em `acoes` (“Leu x”, “Executou y”, “Editou z”) e os arquivos
 *   editados em `arquivos`, com o `agente` real (`antigravity`, `claude-code`…) do turno.
 * - o `evento` de cada item é o `seq` do primeiro evento dele (único por conversa). O celular só
 *   guarda uma janela do fio (última página + o que foi paginado para cima), então o `seq` é esparso.
 */
internal object ProjecaoConversa {
    private const val MAX_ACAO = 140

    /** Guarda só o que a projeção usa: ferramentas trazem `saida`/`diffs` enormes. */
    fun compactar(ev: JSONObject): JSONObject {
        if (ev.optString("tipo") != "ferramenta") return ev
        val enxuto = JSONObject()
        for (k in listOf("tipo", "id", "titulo", "kind", "nome", "status", "oculta", "pai", "agente")) {
            if (ev.has(k) && !ev.isNull(k)) enxuto.put(k, ev.get(k))
        }
        ev.optJSONArray("locais")?.let { enxuto.put("locais", it) }
        ev.optJSONArray("diffs")?.let { diffs ->
            val caminhos = JSONArray()
            for (i in 0 until diffs.length()) {
                val c = diffs.optJSONObject(i)?.optString("caminho", "").orEmpty()
                if (c.isNotEmpty()) caminhos.put(JSONObject().put("caminho", c))
            }
            enxuto.put("diffs", caminhos)
        }
        return enxuto
    }

    /** Conveniência (fio completo): o `seq` de cada item é a sua posição na lista. */
    fun projetar(
        conversa: String,
        brutos: List<JSONObject>,
        ocultarPerguntaEm: Int? = null,
    ): List<EventoConversa> = projetar(conversa, brutos.indices.associateWith { brutos[it] }.toSortedMap(), ocultarPerguntaEm)

    /**
     * [brutos] é uma janela esparsa do fio, chaveada pelo `seq` real (índice original no desktop);
     * o `evento` de cada mensagem é sempre esse `seq`.
     */
    fun projetar(
        conversa: String,
        brutos: SortedMap<Int, JSONObject>,
        ocultarPerguntaEm: Int? = null,
    ): List<EventoConversa> {
        val saida = ArrayList<EventoConversa>(brutos.size / 2 + 1)
        // O turno do agente: tudo o que ele emite entre duas mensagens do Paulo vira UM item.
        val textos = ArrayList<String>()
        val acoes = ArrayList<String>()
        val arquivos = ArrayList<String>()
        var inicio = -1
        var agente: String? = null

        fun abrirTurno(i: Int, ev: JSONObject) {
            if (inicio < 0) inicio = i
            ev.optString("agente", "").takeIf { it.isNotBlank() && !ev.isNull("agente") }?.let { agente = it }
        }

        fun descarregar() {
            if (inicio >= 0 && (textos.isNotEmpty() || acoes.isNotEmpty())) {
                saida += EventoConversa(
                    evento = inicio.toLong(),
                    conversa = conversa,
                    texto = textos.joinToString("\n\n"),
                    acoes = acoes.toList(),
                    arquivo = arquivos.firstOrNull(),
                    agente = agente,
                    arquivos = arquivos.toList(),
                )
            }
            textos.clear()
            acoes.clear()
            arquivos.clear()
            inicio = -1
            agente = null
        }

        fun acrescentar(i: Int, ev: JSONObject, texto: String) {
            abrirTurno(i, ev)
            textos += texto
        }

        // O evento anterior (sem contar `pensamento` nem ferramentas ocultas) foi um cartão de pergunta ou formulário?
        // Espelha `tevePerguntaAntes` do Desktop: o texto-tampão logo depois dele não é uma resposta (#141).
        var logoAposPergunta = false

        brutos.forEach { (i, ev) ->
            val tipo = ev.optString("tipo")
            val tevePerguntaAntes = logoAposPergunta
            if (tipo != "pensamento" && !(tipo == "ferramenta" && ferramentaOculta(ev))) {
                logoAposPergunta = tipo == "pergunta" || tipo == "formulario"
            }
            when (tipo) {
                "usuario" -> {
                    val texto = textoDoUsuario(ev)
                    if (texto.isNotEmpty()) {
                        descarregar()
                        saida += EventoConversa(i.toLong(), conversa, texto, dePaulo = true)
                    }
                }
                "texto" -> {
                    val texto = ev.optString("texto", "").trim()
                    if (texto.isNotEmpty() && !(tevePerguntaAntes && tampaoAposPergunta(texto))) acrescentar(i, ev, texto)
                }
                "ferramenta" -> {
                    if (ferramentaOculta(ev)) return@forEach
                    val linha = linhaDaFerramenta(ev) ?: return@forEach
                    abrirTurno(i, ev)
                    acoes += linha
                    arquivoEditado(ev)?.let { if (it !in arquivos) arquivos += it }
                }
                "aviso" -> {
                    val texto = ev.optString("texto", "").trim()
                    if (texto.isNotEmpty()) {
                        acrescentar(i, ev, if (ev.optString("nivel") == "erro") "⚠ $texto" else texto)
                    }
                }
                "pergunta" -> {
                    if (i == ocultarPerguntaEm) return@forEach
                    val dispensada = ev.optBoolean("dispensada", false)
                    val ignorada = ev.optBoolean("ignorada", false)
                    val resposta = ev.opt("resposta").takeUnless { ev.isNull("resposta") }
                    if (resposta == null && dispensada) return@forEach
                    val pergunta = textoDaPergunta(ev).ifEmpty { "Pergunta do agente" }
                    val texto =
                        when {
                            resposta != null -> "$pergunta\n→ ${textoDaResposta(resposta)}"
                            ignorada -> "$pergunta\n(ignorada)"
                            else -> "$pergunta\n(aguardando resposta)"
                        }
                    acrescentar(i, ev, texto)
                }
                "permissao" -> {
                    val titulo = ev.optString("titulo", "").ifEmpty { "uma ação" }
                    val comando = ev.optString("comando", "").takeIf { it.isNotBlank() && !ev.isNull("comando") }
                    val respondida = !ev.isNull("resposta")
                    val cabecalho =
                        when {
                            respondida -> "Permissão respondida: $titulo"
                            ev.optBoolean("ignorada", false) -> "Permissão ignorada: $titulo"
                            else -> "Pede permissão: $titulo"
                        }
                    acrescentar(i, ev, if (comando != null) "$cabecalho\n${comando.take(400)}" else cabecalho)
                }
                "troca" -> {
                    val para = ev.optString("para", "")
                    if (para.isNotEmpty()) {
                        val de = ev.optString("de", "")
                        acrescentar(i, ev, if (de.isNotEmpty()) "Troca de agente: $de → $para" else "Troca de agente: $para")
                    }
                }
                else -> Unit // pensamento, imagem, componente, formulario, mcp_login, retorno, chamado…
            }
        }
        descarregar()
        return saida
    }

    private fun ferramentaOculta(ev: JSONObject): Boolean =
        ev.optBoolean("oculta", false) || ev.has("pai") && !ev.isNull("pai")

    /**
     * Texto-tampão que alguns modelos (ex.: Antigravity/Gemini) devolvem logo após `perguntar`, quando a API recusa um
     * turno sem texto: `[nada a dizer]`, `blank`, `.`, `…`, `-`, `—`. Espelha `tampaoAposPergunta` do Desktop.
     */
    internal fun tampaoAposPergunta(texto: String?): Boolean {
        val t = texto.orEmpty().trim().lowercase()
        return t.isEmpty() || t == "blank" || t == "." || t == "…" || t == "..." || t == "-" || t == "—" || t == "[nada a dizer]"
    }

    /** A última pergunta do fio, se ainda espera resposta: vira o cartão de pergunta. */
    fun perguntaAberta(conversa: String, brutos: List<JSONObject>): Pair<Int, CartaoPergunta>? =
        perguntaAberta(conversa, brutos.indices.associateWith { brutos[it] }.toSortedMap())

    fun perguntaAberta(conversa: String, brutos: SortedMap<Int, JSONObject>): Pair<Int, CartaoPergunta>? {
        // a última pergunta ainda ABERTA (uma mais recente já respondida não esconde a antiga)
        val i =
            brutos.entries
                .lastOrNull {
                    val e = it.value
                    e.optString("tipo") == "pergunta" &&
                        e.isNull("resposta") &&
                        !e.optBoolean("dispensada", false) &&
                        !e.optBoolean("ignorada", false)
                }?.key ?: return null
        val ev = brutos.getValue(i)
        val spec = ev.optJSONObject("spec")
        val opcoes = spec?.optJSONArray("opcoes")?.let(::opcoesDe).orEmpty()
        val livre =
            if (spec != null && spec.has("livre") && !spec.isNull("livre")) spec.optBoolean("livre")
            else opcoes.isEmpty()
        val titulo = textoDaPergunta(ev).ifEmpty { "Pergunta do agente" }
        return i to
            CartaoPergunta(
                evento = i.toLong(),
                conversa = conversa,
                titulo = titulo,
                opcoes = opcoes,
                textoLivre = livre || spec?.has("perguntas") == true,
            )
    }

    private fun opcoesDe(arr: JSONArray): List<String> =
        buildList {
            for (k in 0 until arr.length()) {
                val o = arr.opt(k)
                val s =
                    when (o) {
                        is String -> o
                        is JSONObject ->
                            listOf("nome", "rotulo", "label", "texto", "id")
                                .firstNotNullOfOrNull { c -> o.optString(c, "").takeIf { it.isNotEmpty() } }
                                .orEmpty()
                        else -> ""
                    }
                if (s.isNotEmpty()) add(s)
            }
        }

    private fun textoDaPergunta(ev: JSONObject): String =
        ev.optJSONObject("spec")?.optString("pergunta", "")?.trim().orEmpty()

    private fun textoDaResposta(r: Any): String =
        when (r) {
            is String -> r
            is JSONArray -> (0 until r.length()).joinToString(", ") { r.opt(it)?.let(::textoDaResposta).orEmpty() }
            is JSONObject -> {
                val partes = ArrayList<String>()
                r.opt("respostas")?.takeUnless { r.isNull("respostas") }?.let { partes += textoDaResposta(it) }
                r.optString("observacoes", "").takeIf { it.isNotBlank() }?.let { partes += it }
                if (partes.isEmpty()) r.toString() else partes.joinToString(" · ")
            }
            else -> r.toString()
        }

    private fun textoDoUsuario(ev: JSONObject): String {
        val texto = ev.optString("texto", "").trim()
        val anexos = ev.optJSONArray("anexos")
        val nomes =
            buildList {
                if (anexos != null) {
                    for (k in 0 until anexos.length()) {
                        val a = anexos.optJSONObject(k) ?: continue
                        val nome = a.optString("nome", "").ifEmpty { a.optString("caminho", "").substringAfterLast('/') }
                        add(nome.ifEmpty { "anexo" })
                    }
                }
            }
        if (nomes.isEmpty()) return texto
        val anexo = "📎 " + nomes.joinToString(", ")
        return if (texto.isEmpty()) anexo else "$texto\n$anexo"
    }

    private fun linhaDaFerramenta(ev: JSONObject): String? {
        val titulo = ev.optString("titulo", "").lineSequence().firstOrNull().orEmpty().trim()
        val nome = ev.optString("nome", "")
        val kind = ev.optString("kind", "")
        val primeiroLocal =
            ev.optJSONArray("locais")?.optString(0, "")?.substringAfterLast('/')?.takeIf { it.isNotEmpty() }
        val linha =
            when (kind) {
                "read" -> "Leu " + (primeiroLocal ?: titulo.removePrefix("Read ").ifEmpty { "arquivo" })
                "execute" -> "Executou " + titulo.ifEmpty { nome.ifEmpty { "comando" } }
                "edit" ->
                    "Editou " +
                        (arquivoEditado(ev)?.substringAfterLast('/')
                            ?: primeiroLocal
                            ?: titulo.ifEmpty { "arquivo" })
                else -> titulo.ifEmpty { nome }.ifEmpty { kind }
            }
        return linha.takeIf { it.isNotBlank() }?.take(MAX_ACAO)
    }

    private fun arquivoEditado(ev: JSONObject): String? =
        ev.optJSONArray("diffs")?.optJSONObject(0)?.optString("caminho", "")?.takeIf { it.isNotEmpty() }
}
