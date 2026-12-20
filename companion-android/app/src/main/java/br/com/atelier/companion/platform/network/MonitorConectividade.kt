package br.com.atelier.companion.platform.network

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Observa Wi-Fi ↔ dados móveis ↔ VPN (Tailscale) com `ConnectivityManager.NetworkCallback` e
 * publica a melhor [RotaRede]. Cada troca é o gatilho para reconectar o transporte.
 */
class MonitorConectividade(contexto: Context) {
    private val gerente = contexto.getSystemService(ConnectivityManager::class.java)
    private val redes = ConcurrentHashMap<Network, NetworkCapabilities>()
    private val _rota = MutableStateFlow(RotaRede.NENHUMA)
    val rota: StateFlow<RotaRede> = _rota

    private val callback =
        object : ConnectivityManager.NetworkCallback() {
            override fun onCapabilitiesChanged(rede: Network, capacidades: NetworkCapabilities) {
                redes[rede] = capacidades
                recalcular()
            }

            override fun onLost(rede: Network) {
                redes.remove(rede)
                recalcular()
            }
        }
    private var ativo = false

    fun iniciar() {
        if (ativo) return
        ativo = true
        val pedido =
            NetworkRequest.Builder()
                .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                .build()
        // Sem NOT_VPN o pedido enxerga redes físicas e VPNs ao mesmo tempo.
        gerente.registerNetworkCallback(pedido, callback)
    }

    fun parar() {
        if (!ativo) return
        ativo = false
        runCatching { gerente.unregisterNetworkCallback(callback) }
        redes.clear()
        _rota.value = RotaRede.NENHUMA
    }

    private fun recalcular() {
        val validas =
            redes.values.filter { it.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) }
        val fisica =
            validas.any {
                !it.hasTransport(NetworkCapabilities.TRANSPORT_VPN) &&
                    (it.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
                        it.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET))
            }
        val vpn = validas.any { it.hasTransport(NetworkCapabilities.TRANSPORT_VPN) }
        _rota.value = RotaRede.classificar(fisica, vpn)
    }
}
