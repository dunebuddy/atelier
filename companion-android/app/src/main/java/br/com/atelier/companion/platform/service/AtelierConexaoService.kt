package br.com.atelier.companion.platform.service

import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import androidx.core.content.ContextCompat
import br.com.atelier.companion.platform.network.MonitorConectividade
import br.com.atelier.companion.platform.notifications.AtelierNotificacoes
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch

/**
 * Foreground Service `connectedDevice`: mantém a ligação com a Rede Pessoal viva em segundo plano,
 * espelha o estado real de conexão na notificação persistente e repassa trocas de rede à sessão.
 * `START_STICKY` recria o serviço com `Intent` nulo; o estado vem das preferências, e a parada
 * explícita (`ACAO_PARAR`) as desliga para ele não voltar sozinho.
 */
class AtelierConexaoService : Service() {
    private val escopo =
        CoroutineScope(
            SupervisorJob() +
                Dispatchers.Default +
                CoroutineExceptionHandler { _, _ -> }
        )
    private lateinit var notificacoes: AtelierNotificacoes
    private lateinit var preferencias: PreferenciasPlataforma
    private lateinit var monitor: MonitorConectividade
    private var emExecucao = false

    override fun onCreate() {
        super.onCreate()
        notificacoes = AtelierNotificacoes(this)
        preferencias = PreferenciasPlataforma(this)
        monitor = MonitorConectividade(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACAO_PARAR) {
            preferencias.alertasEmSegundoPlano = false
            encerrar()
            return START_NOT_STICKY
        }
        // Intent nulo = recriação pelo sistema: só continua se o usuário ainda quer os alertas.
        if (intent == null && !preferencias.alertasEmSegundoPlano) {
            encerrar()
            return START_NOT_STICKY
        }
        preferencias.alertasEmSegundoPlano = true
        try {
            iniciarEmPrimeiroPlano()
        } catch (_: RuntimeException) {
            // O sistema recusou o primeiro plano (ex.: reinício em segundo plano restrito).
            encerrar()
            return START_NOT_STICKY
        }
        return START_STICKY
    }

    private fun iniciarEmPrimeiroPlano() {
        startForeground(
            AtelierNotificacoes.ID_SERVICO,
            notificacoes.montarServico(reconectando = EstadoServicoConexao.reconectando.value),
            ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
        )
        if (emExecucao) return
        emExecucao = true
        monitor.iniciar()
        escopo.launch {
            // Cada troca de rota (Wi-Fi ↔ dados ↔ VPN) aciona a verificação/reconexão real da sessão.
            monitor.rota.drop(1).collect { rota -> EstadoServicoConexao.notificarTrocaDeRota(rota) }
        }
        escopo.launch {
            EstadoServicoConexao.reconectando.collect { reconectando ->
                runCatching {
                    getSystemService(NotificationManager::class.java)
                        .notify(
                            AtelierNotificacoes.ID_SERVICO,
                            notificacoes.montarServico(reconectando),
                        )
                }
            }
        }
    }

    private fun encerrar() {
        emExecucao = false
        monitor.parar()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        monitor.parar()
        escopo.cancel()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    companion object {
        const val ACAO_INICIAR = "br.com.atelier.companion.INICIAR_CONEXAO"
        const val ACAO_PARAR = "br.com.atelier.companion.PARAR_CONEXAO"

        fun iniciar(contexto: Context) {
            ContextCompat.startForegroundService(
                contexto,
                Intent(contexto, AtelierConexaoService::class.java).setAction(ACAO_INICIAR),
            )
        }

        fun parar(contexto: Context) {
            PreferenciasPlataforma(contexto).alertasEmSegundoPlano = false
            contexto.stopService(Intent(contexto, AtelierConexaoService::class.java))
        }
    }
}
