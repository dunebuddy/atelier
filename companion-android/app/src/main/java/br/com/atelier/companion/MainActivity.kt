package br.com.atelier.companion

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.core.view.WindowCompat
import androidx.lifecycle.ViewModelProvider
import br.com.atelier.companion.platform.notifications.DestinoPendencia
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.screens.*

class MainActivity : ComponentActivity() {
    private lateinit var sessao: Sessao

    override fun onStart() {
        super.onStart()
        sessao.emPrimeiroPlano = true
    }

    override fun onStop() {
        sessao.emPrimeiroPlano = false
        super.onStop()
    }

    // Toque numa notificação com o app já aberto (launchMode singleTop).
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        DestinoPendencia.de(intent)?.let(sessao::abrirDestino)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        sessao = ViewModelProvider(this)[Sessao::class.java]
        val repo = sessao.repo
        if (savedInstanceState == null) DestinoPendencia.de(intent)?.let(sessao::abrirDestino)
        setContent {
            val tema by repo.tema.collectAsState()
            val temaDesktop by repo.temaDesktop.collectAsState()
            val conexao by repo.conexao.collectAsState()
            AtelierTheme(tema, temaDesktop) {
                val escuro = cores.escuro
                SideEffect {
                    WindowCompat.getInsetsController(window, window.decorView).apply {
                        isAppearanceLightStatusBars = !escuro
                        isAppearanceLightNavigationBars = !escuro
                    }
                }
                Surface(
                    Modifier.fillMaxSize(),
                    color = if (conexao == null) cores.frame else cores.surface,
                ) {
                    Box(Modifier.safeDrawingPadding()) {
                        val estado = conexao
                        if (estado == null) PareamentoScreen { sessao.executar { parearDemo() } }
                        else ConversaHostScreen(sessao, estado)
                    }
                }
            }
        }
    }
}
