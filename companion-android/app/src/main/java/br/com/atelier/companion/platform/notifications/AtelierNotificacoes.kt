package br.com.atelier.companion.platform.notifications

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import androidx.core.content.ContextCompat
import br.com.atelier.companion.MainActivity
import br.com.atelier.companion.R
import br.com.atelier.companion.platform.service.AtelierConexaoService

/**
 * Canais e notificações do Atelier. Com a tela bloqueada só aparece texto genérico
 * (`setPublicVersion`); título e resumo da pendência ficam para depois do desbloqueio.
 */
class AtelierNotificacoes(private val contexto: Context) {
    private val gerente = contexto.getSystemService(NotificationManager::class.java)

    fun criarCanais() {
        gerente.createNotificationChannel(
            NotificationChannel(CANAL_SERVICO, "Conexão em segundo plano", NotificationManager.IMPORTANCE_LOW)
                .apply {
                    description = "Aviso discreto de que o celular está ligado à Rede Pessoal."
                    lockscreenVisibility = Notification.VISIBILITY_PRIVATE
                    setShowBadge(false)
                }
        )
        gerente.createNotificationChannel(
            NotificationChannel(CANAL_ALERTAS, "Alertas dos agentes", NotificationManager.IMPORTANCE_HIGH)
                .apply {
                    description = "Perguntas, permissões, pedidos de ajuda do Swarm e segurança da rede."
                    lockscreenVisibility = Notification.VISIBILITY_PRIVATE
                }
        )
    }

    /** Android 13+ exige `POST_NOTIFICATIONS`; antes disso a permissão é implícita. */
    fun temPermissao(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
            ContextCompat.checkSelfPermission(contexto, Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED

    fun montarServico(reconectando: Boolean): Notification {
        criarCanais()
        val parar =
            PendingIntent.getService(
                contexto,
                0,
                Intent(contexto, AtelierConexaoService::class.java)
                    .setAction(AtelierConexaoService.ACAO_PARAR),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
        val publica =
            Notification.Builder(contexto, CANAL_SERVICO)
                .setSmallIcon(R.drawable.carimbo)
                .setContentTitle("Atelier")
                .build()
        return Notification.Builder(contexto, CANAL_SERVICO)
            .setSmallIcon(R.drawable.carimbo)
            .setContentTitle(if (reconectando) "Reconectando…" else "Conectado à Rede Pessoal")
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setPublicVersion(publica)
            .setContentIntent(abrirApp(null))
            .addAction(Notification.Action.Builder(null, "Parar", parar).build())
            .build()
    }

    /** Mostra (ou atualiza, sem repetir o som) o alerta de [alerta]. `false` sem permissão. */
    fun alertar(alerta: AlertaPendencia): Boolean {
        if (!temPermissao()) return false
        criarCanais()
        gerente.notify(alerta.eventoId, ID_ALERTA, montarAlerta(alerta))
        return true
    }

    /** Pendência resolvida (neste celular ou no PC): remove a notificação. */
    fun cancelar(eventoId: String) = gerente.cancel(eventoId, ID_ALERTA)

    fun montarAlerta(alerta: AlertaPendencia): Notification {
        val publica =
            Notification.Builder(contexto, CANAL_ALERTAS)
                .setSmallIcon(R.drawable.carimbo)
                .setContentTitle(alerta.tipo.textoPublico)
                .build()
        return Notification.Builder(contexto, CANAL_ALERTAS)
            .setSmallIcon(R.drawable.carimbo)
            .setContentTitle("Atelier · ${alerta.tipo.tituloPrivado}")
            .setContentText(alerta.resumo)
            .setStyle(Notification.BigTextStyle().bigText(alerta.resumo))
            .setCategory(Notification.CATEGORY_MESSAGE)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setPublicVersion(publica)
            .setOnlyAlertOnce(true)
            .setAutoCancel(true)
            .setContentIntent(abrirApp(alerta))
            .build()
    }

    private fun abrirApp(alerta: AlertaPendencia?): PendingIntent {
        val intent =
            Intent(contexto, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        if (alerta != null) {
            intent
                .setData(Uri.parse("atelier://pendencia/${Uri.encode(alerta.eventoId)}"))
                .putExtra(DestinoPendencia.EXTRA_PENDENCIA, alerta.pendenciaId)
                .putExtra(DestinoPendencia.EXTRA_TIPO, alerta.tipo.name)
                .putExtra(DestinoPendencia.EXTRA_CONVERSA, alerta.conversaUuid)
                .putExtra(DestinoPendencia.EXTRA_CANAL, alerta.canalUuid)
        }
        return PendingIntent.getActivity(
            contexto,
            alerta?.eventoId?.hashCode() ?: 0,
            intent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    companion object {
        const val CANAL_SERVICO = "atelier_servico"
        const val CANAL_ALERTAS = "atelier_alertas"
        const val ID_SERVICO = 1
        private const val ID_ALERTA = 2
    }
}
