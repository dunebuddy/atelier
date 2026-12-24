package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive

/** O host mantém as páginas enquanto um leitor ocupa o lugar do catálogo. */
class PaginacaoCatalogo<T> {
    var resultado by mutableStateOf<T?>(null)
        private set
    private var consulta: List<Any?>? = null
    private var inicio by mutableStateOf<Int?>(0)
    private var carregar by mutableStateOf(true)
    private var tentativa by mutableIntStateOf(0)
    private var erro by mutableStateOf(false)

    @Composable
    fun Consultar(
        busca: String,
        vararg filtros: Any?,
        buscar: suspend (Int) -> T?,
        proximo: (T) -> Int?,
        anexar: (T, T) -> T,
    ) {
        val chave = listOf(busca, *filtros)
        LaunchedEffect(chave, tentativa) {
            if (consulta != chave) {
                consulta = chave
                inicio = 0
                erro = false
                carregar = true
            }
            if (!carregar) return@LaunchedEffect
            val offset = inicio ?: return@LaunchedEffect
            if (offset == 0 && busca.isNotBlank()) delay(250)
            val pagina = buscar(offset)
            ensureActive()
            erro = pagina == null
            if (pagina != null) {
                resultado = if (offset == 0) pagina else anexar(requireNotNull(resultado), pagina)
                inicio = proximo(pagina)?.takeIf { it > offset }
            }
            carregar = false
        }
    }

    val carregandoInicio get() = carregar && inicio == 0
    val falhouInicio get() = erro && inicio == 0

    private fun solicitar() {
        carregar = true
        tentativa++
    }

    @Composable
    fun Rodape(indisponivel: String) {
        when {
            carregar -> LinearProgressIndicator(Modifier.fillMaxWidth())
            erro -> TextButton(::solicitar) { Text("$indisponivel. Tentar novamente") }
            inicio != null -> TextButton(::solicitar) { Text("Carregar mais") }
        }
    }
}
