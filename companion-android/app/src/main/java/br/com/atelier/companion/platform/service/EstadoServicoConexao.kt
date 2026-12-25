package br.com.atelier.companion.platform.service

import br.com.atelier.companion.platform.network.RotaRede
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Estado compartilhado no processo entre a sessão ativa (`Sessao`) e o [AtelierConexaoService]:
 * a notificação persistente reflete a conexão real do app e o serviço repassa trocas de rede
 * detectadas em segundo plano para o gerenciador de transporte.
 */
object EstadoServicoConexao {
    private val _reconectando = MutableStateFlow(true)
    val reconectando: StateFlow<Boolean> = _reconectando

    @Volatile private var ouvinteRota: ((RotaRede) -> Unit)? = null

    fun atualizarReconectando(valor: Boolean) {
        _reconectando.value = valor
    }

    fun registrarOuvinteRota(ouvinte: ((RotaRede) -> Unit)?) {
        ouvinteRota = ouvinte
    }

    fun notificarTrocaDeRota(rota: RotaRede) {
        ouvinteRota?.invoke(rota)
    }
}
