package br.com.atelier.companion.platform.voice

import android.content.Context
import br.com.atelier.companion.data.CompanionRepository
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/**
 * Orquestra o ditado híbrido: prefere [DitadoRemotoPc] quando o PC conectado anuncia
 * `"companion_ditado_nativo"` e cai automaticamente e sem atrito para [DitadoAndroid] quando
 * o PC não suporta, está desconectado ou recusa o início (`ditado_indisponivel`, `ditado_ocupado`).
 */
class DitadoHibrido(
    private val suportaPc: () -> Boolean,
    criarRemoto: ((aoTerminar: (String, Boolean) -> Unit, aoFallback: () -> Unit) -> ControladorDitado)?,
    criarLocal: (aoTerminar: (String, Boolean) -> Unit) -> ControladorDitado,
    private val aoTerminar: (texto: String, falha: Boolean) -> Unit,
    dispatcherEstado: CoroutineDispatcher = Dispatchers.Main.immediate,
) : ControladorDitado {

    constructor(
        contexto: Context,
        repo: CompanionRepository?,
        aoTerminar: (texto: String, falha: Boolean) -> Unit,
    ) : this(
        suportaPc = { repo?.helloConfirmado?.value == true && repo.suportaDitadoNativoPc.value },
        criarRemoto =
            repo?.let { r ->
                { fim, fallback -> DitadoRemotoPc(r, aoTerminar = fim, aoFallback = fallback) }
            },
        criarLocal = { fim -> DitadoAndroid(contexto, aoTerminar = fim) },
        aoTerminar = aoTerminar,
    )

    private val trava = Any()
    private val _estado = MutableStateFlow<EstadoDitado>(EstadoDitado.Ocioso)
    override val estado: StateFlow<EstadoDitado> = _estado

    private val escopoEstado = CoroutineScope(SupervisorJob() + dispatcherEstado)
    private var jobEspelho: Job? = null
    @Volatile private var ativo: ControladorDitado? = null

    private val local: ControladorDitado =
        criarLocal { texto, falha ->
            val eraAtivo =
                synchronized(trava) {
                    if (ativo === local) {
                        desligarEspelho()
                        ativo = null
                        _estado.value = EstadoDitado.Ocioso
                        true
                    } else false
                }
            if (eraAtivo) aoTerminar(texto, falha)
        }

    private val remoto: ControladorDitado? =
        criarRemoto?.invoke(
            { texto, falha ->
                val eraAtivo =
                    synchronized(trava) {
                        if (ativo === remoto) {
                            desligarEspelho()
                            ativo = null
                            _estado.value = EstadoDitado.Ocioso
                            true
                        } else false
                    }
                if (eraAtivo) aoTerminar(texto, falha)
            },
            { acionarFallbackParaLocal() },
        )

    override fun iniciar(): Boolean {
        cancelar()
        synchronized(trava) {
            if (remoto != null && suportaPc()) {
                ativo = remoto
                espelhar(remoto)
                if (remoto.iniciar()) return true
                desligarEspelho()
                ativo = null
            }
            return iniciarLocalLocked()
        }
    }

    override fun encerrar() {
        ativo?.encerrar()
    }

    override fun consumirEEncerrar(): String {
        val atual =
            synchronized(trava) {
                val a = ativo ?: return ""
                desligarEspelho()
                ativo = null
                _estado.value = EstadoDitado.Ocioso
                a
            }
        return atual.consumirEEncerrar()
    }

    override fun cancelar() {
        synchronized(trava) {
            desligarEspelho()
            ativo = null
            _estado.value = EstadoDitado.Ocioso
        }
        remoto?.cancelar()
        local.cancelar()
    }

    override fun liberar() {
        cancelar()
        remoto?.liberar()
        local.liberar()
        escopoEstado.cancel()
    }

    private fun iniciarLocalLocked(): Boolean {
        ativo = local
        espelhar(local, publicarEstadoInicial = false)
        if (local.iniciar()) {
            _estado.value = local.estado.value
            return true
        }
        desligarEspelho()
        ativo = null
        _estado.value = EstadoDitado.Ocioso
        return false
    }

    private fun acionarFallbackParaLocal() {
        val falhouFallback =
            synchronized(trava) {
                if (ativo !== remoto) return
                desligarEspelho()
                ativo = null
                !iniciarLocalLocked()
            }
        if (falhouFallback) {
            aoTerminar("", true)
        }
    }

    private fun espelhar(motor: ControladorDitado, publicarEstadoInicial: Boolean = true) {
        jobEspelho?.cancel()
        if (publicarEstadoInicial) {
            _estado.value = motor.estado.value
        }
        jobEspelho =
            escopoEstado.launch(start = CoroutineStart.UNDISPATCHED) {
                motor.estado.collect { novo ->
                    if (ativo === motor) {
                        _estado.value = novo
                    }
                }
            }
    }

    private fun desligarEspelho() {
        jobEspelho?.cancel()
        jobEspelho = null
    }
}
