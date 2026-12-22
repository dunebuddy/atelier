package br.com.atelier.companion.model

import java.time.Instant
import java.time.OffsetDateTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/**
 * Textos e tempos da aba Tarefas, iguais aos do desktop (`Trabalhos.tsx`). Funções puras:
 * entrada inválida nunca lança, devolve vazio/nulo.
 */
object FormatoTarefa {
    private val esforcos =
        mapOf(
            "default" to "padrão", "none" to "nenhum", "minimal" to "mínimo", "low" to "baixo",
            "medium" to "médio", "high" to "alto", "xhigh" to "muito alto",
            "extra_high" to "muito alto", "extra" to "extra", "max" to "máximo", "ultra" to "ultra",
        )

    /** `high` -> "alto"; desconhecido volta como veio; vazio/nulo -> "". */
    fun nomeDoEsforco(v: String?): String {
        val s = v?.trim().orEmpty()
        if (s.isEmpty()) return ""
        return esforcos[s.lowercase()] ?: s
    }

    /** Frase do esforço ao expandir: pedido x aplicado. */
    fun detalheDoEsforco(pedido: String?, aplicado: String?): String {
        val p = pedido?.trim().orEmpty()
        val a = aplicado?.trim().orEmpty()
        return when {
            p.isNotEmpty() && a.isNotEmpty() ->
                if (p.equals(a, ignoreCase = true)) "Esforço: ${nomeDoEsforco(a)}"
                else "Esforço: ${nomeDoEsforco(a)} (pedido ${nomeDoEsforco(p)})"
            p.isNotEmpty() -> "Esforço pedido: ${nomeDoEsforco(p)}"
            a.isNotEmpty() -> "Esforço: ${nomeDoEsforco(a)} (padrão)"
            else -> ""
        }
    }

    /** Nome do motivo da fila (`pasta` -> "mesma pasta"). */
    fun motivoDaFila(motivo: String?): String? =
        when (motivo?.trim()?.lowercase()) {
            "global" -> "limite global"
            "orquestrador" -> "limite do orquestrador"
            "pasta" -> "mesma pasta"
            else -> null
        }

    /** Rótulo do estado de uma tarefa ativa ou terminada. */
    fun rotuloDoEstado(estado: String?, motivoFila: String? = null): String =
        when (estado?.trim()?.lowercase()) {
            "fila" -> motivoDaFila(motivoFila)?.let { "Na fila · $it" } ?: "Na fila"
            "rodando" -> "Trabalhando"
            "esperando" -> "Esperando você"
            "pronta" -> "Terminou"
            "ok" -> "Deu certo"
            "falhou" -> "Não conseguiu"
            "parada" -> "Parada"
            "interrompida" -> "Interrompida"
            "cancelada" -> "Cancelada"
            "sem_noticia" -> "Sem notícia"
            else -> ""
        }

    /** Rótulo curto do estado de um item do histórico (espera de fora usa "Falhou"). */
    fun rotuloDoFim(estado: String?, ehEsperaDeFora: Boolean): String =
        when (estado?.trim()?.lowercase()) {
            "falhou" -> if (ehEsperaDeFora) "Falhou" else "Não conseguiu"
            "pronta" -> if (ehEsperaDeFora) "Deu certo" else "Terminou"
            else -> rotuloDoEstado(estado)
        }

    /** Resultado do estado: bom, ruim ou neutro (para colorir). */
    enum class Tom { BOM, RUIM, NEUTRO }

    fun tomDoFim(estado: String?): Tom =
        when (estado?.trim()?.lowercase()) {
            "pronta", "ok" -> Tom.BOM
            "falhou" -> Tom.RUIM
            else -> Tom.NEUTRO
        }

    /** ISO-8601 (com ou sem fuso) -> instante; qualquer outra coisa -> null. */
    fun instante(iso: String?): Instant? {
        val s = iso?.trim().orEmpty()
        if (s.isEmpty()) return null
        return try {
            OffsetDateTime.parse(s).toInstant()
        } catch (_: Exception) {
            try {
                Instant.parse(s)
            } catch (_: Exception) {
                null
            }
        }
    }

    /** Segundos entre início e fim (ou [agora]); null se o início for inválido. Nunca negativo. */
    fun segundos(inicio: String?, fim: String?, agora: Instant = Instant.now()): Long? {
        val i = instante(inicio) ?: return null
        val f = instante(fim) ?: agora
        return maxOf(0L, f.epochSecond - i.epochSecond)
    }

    /** "menos de 1 min", "5 min", "1 h 05 min". Vazio quando não há início válido. */
    fun duracao(inicio: String?, fim: String? = null, agora: Instant = Instant.now()): String {
        val s = segundos(inicio, fim, agora) ?: return ""
        return when {
            s < 60 -> "menos de 1 min"
            s < 3600 -> "${Math.round(s / 60.0)} min"
            else -> "${s / 3600} h ${Math.round((s % 3600) / 60.0).toString().padStart(2, '0')} min"
        }
    }

    /** "agora", "há 5 min", "há 2 h". Vazio quando o instante é inválido. */
    fun tempoRelativo(inicio: String?, agora: Instant = Instant.now()): String {
        val s = segundos(inicio, null, agora) ?: return ""
        return when {
            s < 60 -> "agora"
            s < 3600 -> "há ${s / 60} min"
            s < 86_400 -> "há ${s / 3600} h"
            else -> "há ${s / 86_400} d"
        }
    }

    /** "HH:mm" no fuso dado; vazio se o instante for inválido. */
    fun hora(iso: String?, zona: ZoneId = ZoneId.systemDefault()): String {
        val i = instante(iso) ?: return ""
        return DateTimeFormatter.ofPattern("HH:mm").withZone(zona).format(i)
    }

    /** Só `http(s)://` abre fora do app. */
    fun linkSeguro(link: String?): String? {
        val s = link?.trim().orEmpty()
        return s.takeIf { it.startsWith("https://", true) || it.startsWith("http://", true) }
    }

    /** Linha viva de uma espera de fora: "Vigiando CI · detalhe", "Acompanhando CI" ou "Aguardando de fora". */
    fun textoDoVigia(vigiado: Boolean, agora: String?): String {
        val det = agora?.trim().orEmpty()
        if (!vigiado) return det.ifEmpty { "Aguardando de fora" }
        if (det.isEmpty()) return "Vigiando CI"
        val m = det.lowercase()
        return if (m.startsWith("vigiando") || m.startsWith("acompanhando")) det else "Vigiando CI · $det"
    }
}
