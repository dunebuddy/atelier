package br.com.atelier.companion.data.wire

import br.com.atelier.companion.model.CartaoPergunta
import br.com.atelier.companion.model.CartaoPermissao
import br.com.atelier.companion.platform.security.AssinaturaPermissaoV2
import br.com.atelier.companion.model.EventoConversa
import br.com.atelier.companion.model.AnexoMensagem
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
 * - Os eventos do agente ficam no mesmo cartão até a próxima mensagem do Paulo, pergunta destacada
 *   ou marca `novo_bloco`. Os textos ficam em ordem, as ferramentas em `acoes` e os arquivos editados
 *   em `arquivos`, com o `agente` real (`antigravity`, `claude-code`…) do bloco.
 * - o `evento` de cada item é o `seq` do primeiro evento dele (único por conversa). O celular só
 *   guarda uma janela do fio (última página + o que foi paginado para cima), então o `seq` é esparso.
 */
internal object ProjecaoConversa {
    private const val MAX_ACAO = 140

    /** Guarda só o que a projeção usa: ferramentas trazem `saida`/`diffs` enormes. */
    fun compactar(ev: JSONObject): JSONObject {
        if (ev.optString("tipo") != "ferramenta") return ev
        val enxuto = JSONObject()
        for (k in listOf("tipo", "id", "titulo", "kind", "nome", "status", "oculta", "pai", "agente", "novo_bloco")) {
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
        ocultarPermissaoEm: Int? = null,
    ): List<EventoConversa> {
        val saida = ArrayList<EventoConversa>(brutos.size / 2 + 1)
        // Agrupa os eventos do agente até a próxima fronteira de bloco.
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

        // O evento anterior (sem contar `pensamento` nem `ferramenta`, como a pílula "Perguntou a você") foi um cartão de pergunta ou formulário?
        // Espelha `tevePerguntaAntes` do Desktop: o texto-tampão logo depois dele não é uma resposta (#141).
        var logoAposPergunta = false

        brutos.forEach { (i, ev) ->
            val tipo = ev.optString("tipo")
            val tevePerguntaAntes = logoAposPergunta
            if (tipo != "pensamento" && tipo != "ferramenta") {
                logoAposPergunta = tipo == "pergunta" || tipo == "formulario"
            }
            if (ev.optBoolean("novo_bloco")) descarregar()
            when (tipo) {
                "usuario" -> {
                    val texto = ev.optString("texto", "").trim()
                    val anexos = anexosDoUsuario(ev)
                    if (texto.isNotEmpty() || anexos.isNotEmpty()) {
                        descarregar()
                        saida += EventoConversa(i.toLong(), conversa, texto, dePaulo = true, anexos = anexos)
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
                    if (i == ocultarPerguntaEm) {
                        descarregar()
                        return@forEach
                    }
                    val dispensada = ev.optBoolean("dispensada", false)
                    val ignorada = ev.optBoolean("ignorada", false)
                    val resposta = ev.opt("resposta").takeUnless { ev.isNull("resposta") }
                    if (resposta == null && dispensada) return@forEach
                    val pergunta = textoDaPergunta(ev).ifEmpty { "Pergunta do agente" }
                    val texto =
                        when {
                            resposta != null -> "$pergunta\n→ ${textoDaResposta(resposta)}"
                            ignorada -> "$pergunta\n(ignorada)"
                            ev.optBoolean("encerrada_na_foto") -> "$pergunta\n(encerrada)"
                            else -> "$pergunta\n(aguardando resposta)"
                        }
                    acrescentar(i, ev, texto)
                }
                "permissao" -> {
                    if (i == ocultarPermissaoEm) return@forEach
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
                "componente" -> acrescentar(i, ev, ResumoComponente.resumir(ev))
                else -> Unit // pensamento, imagem, formulario, mcp_login, retorno, chamado…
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

    fun ehPerguntaAberta(ev: JSONObject): Boolean =
        ev.optString("tipo") == "pergunta" && ev.isNull("resposta") &&
            !ev.optBoolean("dispensada") && !ev.optBoolean("ignorada") && !ev.optBoolean("encerrada_na_foto")

    fun perguntaAberta(conversa: String, brutos: SortedMap<Int, JSONObject>): Pair<Int, CartaoPergunta>? {
        // a última pergunta ainda ABERTA (uma mais recente já respondida não esconde a antiga)
        val i = brutos.entries.lastOrNull { ehPerguntaAberta(it.value) }?.key ?: return null
        val ev = brutos.getValue(i)
        val spec = ev.optJSONObject("spec")
        val subperguntas = spec?.optJSONArray("perguntas")
        val opcoesDaSpec = spec?.optJSONArray("opcoes")?.let(::opcoesDe).orEmpty()
        val unica = subperguntas?.takeIf { opcoesDaSpec.isEmpty() && it.length() == 1 }?.optJSONObject(0)
        val varias = subperguntas?.takeIf { opcoesDaSpec.isEmpty() && it.length() > 1 }
        val opcoes = if (unica != null) unica.optJSONArray("opcoes")?.let(::opcoesDe).orEmpty() else opcoesDaSpec
        val livre =
            when {
                varias != null -> true // várias perguntas: o passo a passo é do PC; aqui vai uma resposta em texto
                unica != null && unica.has("livre") && !unica.isNull("livre") -> unica.optBoolean("livre")
                spec != null && spec.has("livre") && !spec.isNull("livre") -> spec.optBoolean("livre")
                else -> opcoes.isEmpty()
            }
        val titulo =
            when {
                unica != null -> (unica.opt("pergunta") as? String)?.trim().orEmpty().ifEmpty { textoDaPergunta(ev) }
                varias != null -> "${varias.length()} perguntas do agente"
                else -> textoDaPergunta(ev)
            }.ifEmpty { "Pergunta do agente" }
        val detalheDaSpec = (spec?.opt("detalhe") as? String)?.takeIf { it.isNotBlank() }
        val detalhe =
            if (varias != null) listOfNotNull(detalheDaSpec, detalheDasPerguntas(varias)).joinToString("\n\n")
            else detalheDaSpec ?: (unica?.opt("detalhe") as? String)?.takeIf { it.isNotBlank() }
        return i to
            CartaoPergunta(
                evento = i.toLong(),
                conversa = conversa,
                titulo = titulo,
                opcoes = opcoes,
                textoLivre = livre,
                detalhe = detalhe,
            )
    }

    /** `1. Pergunta A (Op1 · Op2)` por sub-pergunta, para o Paulo ver todas as opções mesmo respondendo por texto no celular. */
    private fun detalheDasPerguntas(perguntas: JSONArray): String =
        (0 until perguntas.length()).joinToString("\n") { k ->
            val p = perguntas.opt(k)
            val (texto, opcoes) =
                when (p) {
                    is JSONObject -> (p.opt("pergunta") as? String).orEmpty().trim() to (p.optJSONArray("opcoes")?.let(::opcoesDe).orEmpty())
                    is String -> p.trim() to emptyList()
                    else -> "" to emptyList()
                }
            val corpo = texto.ifEmpty { "Pergunta ${k + 1}" }
            "${k + 1}. $corpo" + if (opcoes.isNotEmpty()) " (${opcoes.joinToString(" · ")})" else ""
        }

    fun permissaoAberta(
        conversa: String, brutos: SortedMap<Int, JSONObject>, agora: Long, gerarUuid: () -> String,
        atual: CartaoPermissao,
    ): CartaoPermissao? {
        val (i, ev) = brutos.entries.lastOrNull { (_, e) ->
            e.optString("tipo") == "permissao" && e.isNull("resposta") &&
                !e.optBoolean("dispensada") && !e.optBoolean("ignorada") &&
                !(e.opt("comando") as? String).isNullOrBlank()
        } ?: return null
        if (atual.conversa == conversa && atual.evento == i.toLong() && atual.comando == ev.opt("comando")) {
            return atual
        }
        return permissao(conversa, i.toLong(), ev, agora, gerarUuid)
    }

    fun permissao(
        conversa: String, evento: Long, dados: JSONObject, agora: Long, gerarUuid: () -> String,
    ): CartaoPermissao? {
        val comando = (dados.opt("comando") as? String)?.takeIf { it.isNotBlank() } ?: return null
        return CartaoPermissao(
            evento, conversa, comando,
            sha256Comando = (dados.opt("sha256_comando") as? String)?.takeIf { it.isNotBlank() }
                ?: AssinaturaPermissaoV2.sha256Hex(comando),
            expiraEm = dados.optLong("expira_em", agora + 300),
            requestUuid = (dados.opt("request_uuid") as? String)?.takeIf { it.isNotBlank() } ?: gerarUuid(),
        )
    }

    fun opcoesDe(arr: JSONArray): List<String> =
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

    internal fun anexosDoUsuario(ev: JSONObject): List<AnexoMensagem> {
        val anexos = ev.optJSONArray("anexos") ?: return emptyList()
        return buildList {
            for (i in 0 until anexos.length()) {
                val anexo = anexos.optJSONObject(i) ?: continue
                val caminho = anexo.optString("caminho", "").takeIf { it.isNotBlank() && !anexo.isNull("caminho") }
                val mime = anexo.optString("mime", "").takeIf { it.isNotBlank() && !anexo.isNull("mime") }
                val nome = anexo.optString("nome", "").ifBlank {
                    caminho?.substringAfterLast('/')?.ifBlank { "Anexo" } ?: "Anexo"
                }
                val tamanho = anexo.optLong("tamanho", anexo.optLong("tamanho_bytes", -1L))
                add(
                    AnexoMensagem(
                        nome = nome,
                        tipo = anexo.optString("tipo", "arquivo"),
                        tamanhoBytes = tamanho.takeIf { it >= 0L },
                        caminho = caminho,
                        mime = mime,
                    )
                )
            }
        }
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
