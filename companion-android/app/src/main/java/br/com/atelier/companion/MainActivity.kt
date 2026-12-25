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
        sessao.aoEntrarEmPrimeiroPlano()
    }

    override fun onStop() {
        sessao.aoSairDePrimeiroPlano()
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
        if (savedInstanceState == null) DestinoPendencia.de(intent)?.let(sessao::abrirDestino)
        setContent {
            // A prévia e o PC ao vivo são repositórios distintos: trocar recompõe tudo.
            val repo by sessao.repositorio.collectAsState()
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
                        key(repo) {
                            if (estado == null) {
                                val modo by sessao.modo.collectAsState()
                                val situacao by sessao.estadoPareamento.collectAsState()
                                PareamentoScreen(
                                    entrar = { sessao.executar { parearDemo() } },
                                    situacao = situacao,
                                    pareadoReal = modo == Sessao.Modo.REAL,
                                    aoParear = sessao::parearComQrReal,
                                    aoReconectar = sessao::reconectarReal,
                                    aoDesparear = sessao::desparear,
                                    aoConectarPorNome = sessao::conectarPorNomeOuIp,
                                    aoCancelarIngresso = sessao::cancelarIngressoDireto,
                                )
                            } else ConversaHostScreen(sessao, estado)
                        }
                    }
                }
            }
        }
    }
}
