package br.com.atelier.companion.platform.network

import kotlin.random.Random

/**
 * Atrasos de reconexão: 1s → 2s → 4s → 8s … até o teto de 60s, com jitter que só
 * encurta (nunca passa do teto) para vários aparelhos não baterem juntos no PC.
 */
class BackoffReconexao(
    private val baseMs: Long = 1_000,
    private val tetoMs: Long = 60_000,
    private val fracaoJitter: Double = 0.25,
    private val sorteio: () -> Double = { Random.nextDouble() },
) {
    var tentativa: Int = 0
        private set

    /** Atraso nominal (sem jitter) da tentativa de índice [indice], começando em 0. */
    fun atrasoBase(indice: Int): Long {
        if (indice >= 20) return tetoMs
        return (baseMs shl indice).coerceAtMost(tetoMs)
    }

    /** Próximo atraso em ms; avança a contagem de tentativas. */
    fun proximo(): Long {
        val base = atrasoBase(tentativa)
        tentativa++
        val reducao = (base * fracaoJitter * sorteio().coerceIn(0.0, 1.0)).toLong()
        return (base - reducao).coerceIn(1, tetoMs)
    }

    /** Conexão restabelecida: a próxima falha volta a esperar 1s. */
    fun reiniciar() {
        tentativa = 0
    }
}
