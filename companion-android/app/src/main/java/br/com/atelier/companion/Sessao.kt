package br.com.atelier.companion

import android.app.Application
import android.content.SharedPreferences
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import br.com.atelier.companion.data.*
import br.com.atelier.companion.model.PendenciaAtencao
import br.com.atelier.companion.model.Tema
import br.com.atelier.companion.model.TipoPendencia
import br.com.atelier.companion.platform.notifications.AlertaPendencia
import br.com.atelier.companion.platform.notifications.AtelierNotificacoes
import br.com.atelier.companion.platform.notifications.DestinoPendencia
import br.com.atelier.companion.platform.notifications.SincronizadorAlertas
import br.com.atelier.companion.platform.notifications.TipoAlerta
import br.com.atelier.companion.platform.service.AtelierConexaoService
import br.com.atelier.companion.platform.service.CursorAlertasStore
import br.com.atelier.companion.platform.service.PreferenciasPlataforma
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

class Sessao(private val app: Application) : AndroidViewModel(app) {
    private val preferencias = app.getSharedPreferences("aparencia", 0)
    private val plataforma = PreferenciasPlataforma(app)
    val repo: CompanionRepository =
        PreviewCompanionRepository(
                // Slug novo; o legado guardava o nome do enum (ESCURO/CLARO/SISTEMA).
                Tema.dePorSlug(plataforma.temaSlug)
                    ?: Tema.entries.find { it.name == preferencias.getString("tema", null) }
                    ?: Tema.ESCURO,
                Tema.nativoPorSlug(plataforma.temaDesktopSlug),
                app.assets.open("despesas.png").use { it.readBytes().toList() },
            )
            .also { previa -> viewModelScope.launch { previa.observarValidade() } }

    private val notificacoes = AtelierNotificacoes(app)
    private val cursor = CursorAlertasStore(app)

    /** Espelha o interruptor "Alertas em segundo plano", inclusive quando a notificação para o serviço. */
    private val _alertasAtivos = MutableStateFlow(plataforma.alertasEmSegundoPlano)
    val alertasAtivos: StateFlow<Boolean> = _alertasAtivos
    private val ouvinteAlertas =
        SharedPreferences.OnSharedPreferenceChangeListener { _, _ ->
            _alertasAtivos.value = plataforma.alertasEmSegundoPlano
        }

    /** Destino pedido por uma notificação; a tela principal o consome ao abrir o cartão. */
    private val _destino = MutableStateFlow<DestinoPendencia?>(null)
    val destino: StateFlow<DestinoPendencia?> = _destino

    /** Alertas só saem com o app fora de vista; aberto, os cartões já estão na tela. */
    @Volatile var emPrimeiroPlano = false

    private val sincronizador =
        SincronizadorAlertas(
            notificacoes::alertar,
            notificacoes::cancelar,
            cursor::jaNotificado,
            cursor::marcarNotificado,
        )

    init {
        app.getSharedPreferences(PreferenciasPlataforma.ARQUIVO, 0)
            .registerOnSharedPreferenceChangeListener(ouvinteAlertas)
        notificacoes.criarCanais()
        if (_alertasAtivos.value && notificacoes.temPermissao()) {
            runCatching { AtelierConexaoService.iniciar(app) }
        }
        viewModelScope.launch {
            repo.temaDesktop.collect { it?.let { t -> plataforma.temaDesktopSlug = t.slug } }
        }
        viewModelScope.launch {
            repo.pendencias.collect { lista ->
                sincronizador.sincronizar(
                    lista.map(::alertaDe),
                    avisar = _alertasAtivos.value && !emPrimeiroPlano,
                )
            }
        }
    }

    override fun onCleared() {
        app.getSharedPreferences(PreferenciasPlataforma.ARQUIVO, 0)
            .unregisterOnSharedPreferenceChangeListener(ouvinteAlertas)
    }

    // Transferências e respostas continuam ao trocar de aba ou girar o aparelho.
    fun executar(acao: suspend CompanionRepository.() -> Unit) {
        viewModelScope.launch { repo.acao() }
    }

    fun escolherTema(tema: Tema) {
        plataforma.temaSlug = tema.slug
        executar { mudarTema(tema) }
    }

    fun temPermissaoNotificacao() = notificacoes.temPermissao()

    fun ativarAlertas() = AtelierConexaoService.iniciar(app)

    fun desativarAlertas() = AtelierConexaoService.parar(app)

    /** Dispara uma notificação privada de teste; `false` se o Android não deixa notificar. */
    fun testarNotificacao(): Boolean =
        notificacoes.alertar(
            AlertaPendencia(
                eventoId = "teste-${System.currentTimeMillis()}",
                tipo = TipoAlerta.PERGUNTA,
                resumo = "Teste: este texto só aparece com o celular desbloqueado.",
            )
        )

    fun abrirDestino(destino: DestinoPendencia) {
        _destino.value = destino
    }

    fun consumirDestino() {
        _destino.value = null
    }

    private fun alertaDe(p: PendenciaAtencao): AlertaPendencia {
        val ajuda = p.tipo == TipoPendencia.AJUDA
        return AlertaPendencia(
            eventoId = "${p.tipo.name}:${p.destino}:${p.titulo}",
            tipo =
                when (p.tipo) {
                    TipoPendencia.PERMISSAO -> TipoAlerta.PERMISSAO
                    TipoPendencia.PERGUNTA -> TipoAlerta.PERGUNTA
                    TipoPendencia.AJUDA -> TipoAlerta.AJUDA_SWARM
                },
            resumo = p.titulo,
            conversaUuid = p.destino.takeUnless { ajuda },
            canalUuid = p.destino.takeIf { ajuda },
        )
    }
}
