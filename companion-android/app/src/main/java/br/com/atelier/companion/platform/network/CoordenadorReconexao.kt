package br.com.atelier.companion.platform.network

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/** Reage a cada troca de [RotaRede]: reconecta com backoff exponencial + jitter até conseguir. */
class CoordenadorReconexao(
    private val escopo: CoroutineScope,
    private val ponte: PonteTransporte = PonteTransporteInativa,
    private val backoff: BackoffReconexao = BackoffReconexao(),
) {
    private var tarefa: Job? = null
    private val _reconectando = MutableStateFlow(false)
    val reconectando: StateFlow<Boolean> = _reconectando

    /** Nova rota (ou falha detectada): descarta a tentativa em curso e recomeça do 1s. */
    fun disparar(rota: RotaRede) {
        tarefa?.cancel()
        backoff.reiniciar()
        if (rota == RotaRede.NENHUMA) {
            _reconectando.value = true
            return
        }
        _reconectando.value = true
        tarefa =
            escopo.launch {
                while (isActive) {
                    if (ponte.reconectar(rota)) {
                        backoff.reiniciar()
                        _reconectando.value = false
                        return@launch
                    }
                    delay(backoff.proximo())
                }
            }
    }

    fun parar() {
        tarefa?.cancel()
        _reconectando.value = false
    }
}
