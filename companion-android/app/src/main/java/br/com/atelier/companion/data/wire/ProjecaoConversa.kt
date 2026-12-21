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
 * - `ferramenta` não vira balão: vira uma linha em `acoes` (“Leu x”, “Executou y”, “Editou z”) da
 *   próxima mensagem do agente, ou da anterior quando o turno acaba em ferramenta.
 * - o `evento` de cada mensagem é o `seq` do evento original (único por conversa). O celular só
 *   guarda uma janela do fio (última página + o que foi paginado para cima), então o `seq` é esparso.
 */
internal object ProjecaoConversa {
    private const val MAX_ACAO = 140

    /** Guarda só o que a projeção usa: ferramentas trazem `saida`/`diffs` enormes. */
    fun compactar(ev: JSONObject): JSONObject {
        if (ev.optString("tipo") != "ferramenta") return ev
        val enxuto = JSONObject()
        for (k in listOf("tipo", "id", "titulo", "kind", "nome", "status", "oculta", "pai")) {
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
        val acoes = ArrayList<String>()
        var primeiraAcao = -1
        var arquivo: String? = null

        fun descarregar() {
            if (acoes.isEmpty()) return
            val ultimo = saida.lastOrNull()
            if (ultimo != null && !ultimo.dePaulo) {
                saida[saida.lastIndex] =
                    ultimo.copy(
                        acoes = ultimo.acoes + acoes,
                        arquivo = ultimo.arquivo ?: arquivo,
                    )
            } else {
                saida += EventoConversa(
                    evento = primeiraAcao.toLong(),
                    conversa = conversa,
                    texto = "",
                    acoes = acoes.toList(),
                    arquivo = arquivo,
                )
            }
            acoes.clear()
            primeiraAcao = -1
            arquivo = null
        }

        fun agente(i: Int, texto: String) {
            saida += EventoConversa(
                evento = i.toLong(),
                conversa = conversa,
                texto = texto,
                acoes = acoes.toList(),
                arquivo = arquivo,
            )
            acoes.clear()
            primeiraAcao = -1
            arquivo = null
        }

        brutos.forEach { (i, ev) ->
            when (ev.optString("tipo")) {
                "usuario" -> {
                    val texto = textoDoUsuario(ev)
                    if (texto.isNotEmpty()) {
                        descarregar()
                        saida += EventoConversa(i.toLong(), conversa, texto, dePaulo = true)
                    }
                }
                "texto" -> {
                    val texto = ev.optString("texto", "").trim()
                    if (texto.isNotEmpty()) agente(i, texto)
                }
                "ferramenta" -> {
                    if (ev.optBoolean("oculta", false) || ev.has("pai") && !ev.isNull("pai")) return@forEach
                    val linha = linhaDaFerramenta(ev) ?: return@forEach
                    if (primeiraAcao < 0) primeiraAcao = i
                    acoes += linha
                    arquivoEditado(ev)?.let { arquivo = it }
                }
                "aviso" -> {
                    val texto = ev.optString("texto", "").trim()
                    if (texto.isNotEmpty()) {
                        agente(i, if (ev.optString("nivel") == "erro") "⚠ $texto" else texto)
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
                    agente(i, texto)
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
                    agente(i, if (comando != null) "$cabecalho\n${comando.take(400)}" else cabecalho)
                }
                "troca" -> {
                    val para = ev.optString("para", "")
                    if (para.isNotEmpty()) {
                        val de = ev.optString("de", "")
                        agente(i, if (de.isNotEmpty()) "Troca de agente: $de → $para" else "Troca de agente: $para")
                    }
                }
                else -> Unit // pensamento, imagem, componente, formulario, mcp_login, retorno, chamado…
            }
        }
        descarregar()
        return saida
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
