package br.com.atelier.companion

import android.app.Application
import android.net.Uri
import br.com.atelier.companion.model.AnexoRascunho
import br.com.atelier.companion.model.EnvioAnexosCancelado
import br.com.atelier.companion.model.MAX_ANEXOS_MENSAGEM
import br.com.atelier.companion.model.RascunhoAnexosConversa
import br.com.atelier.companion.model.validarQuantidadeAnexos
import br.com.atelier.companion.platform.anexos.PreparadorAnexos
import android.content.SharedPreferences
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import br.com.atelier.companion.data.*
import br.com.atelier.companion.model.PendenciaAtencao
import br.com.atelier.companion.model.Tema
import br.com.atelier.companion.model.TipoArquivoMidia
import br.com.atelier.companion.model.TipoPendencia
import br.com.atelier.companion.platform.notifications.AlertaPendencia
import br.com.atelier.companion.platform.notifications.AtelierNotificacoes
import br.com.atelier.companion.platform.notifications.DestinoPendencia
import br.com.atelier.companion.platform.notifications.SincronizadorAlertas
import br.com.atelier.companion.platform.notifications.TipoAlerta
import br.com.atelier.companion.platform.network.ClienteTelaNativo
import br.com.atelier.companion.platform.network.ClienteTelaUniFfi
import br.com.atelier.companion.platform.network.ControladorTelaRemota
import br.com.atelier.companion.platform.network.EstadoPareamento
import br.com.atelier.companion.platform.network.GerenciadorTransporte
import br.com.atelier.companion.platform.network.MonitorConectividade
import br.com.atelier.companion.platform.network.PonteTransporteUniFfi
import br.com.atelier.companion.platform.network.ResultadoIngresso
import br.com.atelier.companion.platform.network.ResultadoPareamento
import br.com.atelier.companion.platform.network.TransporteNativoUniFfi
import br.com.atelier.companion.ffi.SessaoTransporteFfi
import br.com.atelier.companion.platform.security.ArmazemArquivos
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import br.com.atelier.companion.platform.security.CofreTransporteKeystore
import br.com.atelier.companion.data.wire.FilaTextoPendente
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import java.io.File
import android.os.Build
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.isActive
import kotlinx.coroutines.withContext
import br.com.atelier.companion.platform.service.AtelierConexaoService
import br.com.atelier.companion.platform.service.CursorAlertasStore
import br.com.atelier.companion.platform.service.EstadoServicoConexao
import br.com.atelier.companion.platform.service.PreferenciasPlataforma
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

@OptIn(ExperimentalCoroutinesApi::class)
class Sessao(private val app: Application) : AndroidViewModel(app) {
    private val preferencias = app.getSharedPreferences("aparencia", 0)
    private val plataforma = PreferenciasPlataforma(app)

    /** Escopo blindado da sessão: falhas inesperadas não derrubam o processo nem matam coletores. */
    private val escopoSessao =
        CoroutineScope(
            viewModelScope.coroutineContext +
                SupervisorJob(viewModelScope.coroutineContext[Job]) +
                CoroutineExceptionHandler { _, _ -> }
        )

    private val monitorConectividade = MonitorConectividade(app)

    /** `PREVIA`: dados de demonstração, tudo offline. `REAL`: PC mandatário ao vivo (mTLS). */
    enum class Modo { PREVIA, REAL }

    private fun criarPrevia(): PreviewCompanionRepository =
        PreviewCompanionRepository(
                // Slug novo; o legado guardava o nome do enum (ESCURO/CLARO/SISTEMA).
                Tema.dePorSlug(plataforma.temaSlug)
                    ?: Tema.entries.find { it.name == preferencias.getString("tema", null) }
                    ?: Tema.ESCURO,
                Tema.nativoPorSlug(plataforma.temaDesktopSlug),
                app.assets.open("despesas.png").use { it.readBytes().toList() },
            )
            .also { previa -> viewModelScope.launch { previa.observarValidade() } }

    private val _repositorio = MutableStateFlow<CompanionRepository>(criarPrevia())

    /** Repositório em uso; troca da prévia para o PC ao vivo (e de volta ao desparear). */
    val repositorio: StateFlow<CompanionRepository> = _repositorio

    val repo: CompanionRepository
        get() = _repositorio.value

    private val preparadorAnexos = PreparadorAnexos(app)
    private val _rascunhosAnexos = MutableStateFlow<Map<Pair<String?, String>, RascunhoAnexosConversa>>(emptyMap())
    val rascunhosAnexos: StateFlow<Map<Pair<String?, String>, RascunhoAnexosConversa>> = _rascunhosAnexos

    private val _modo = MutableStateFlow(Modo.PREVIA)
    val modo: StateFlow<Modo> = _modo

    private val cofreTransporte =
        CofreEstadoTransporte(
            CofreTransporteKeystore(),
            ArmazemArquivos(File(app.filesDir, "transporte")),
        )

    private val filaTexto = FilaTextoPendente(File(app.filesDir, "envios-texto.json"))

    private val transporte =
        GerenciadorTransporte(
            cofre = cofreTransporte,
            nomeDispositivo = nomeDoAparelho(),
            criarNativo = { TransporteNativoUniFfi() },
            criarPonte = { nativo ->
                PonteTransporteUniFfi(
                    nativo,
                    cofreTransporte,
                    nomeDoAparelho(),
                    salvarArquivo = ::guardarDownloadP0,
                )
            },
            criarRepositorio = { ponte, deviceId ->
                RpcCompanionRepository(
                    ponte = ponte,
                    escopo = escopoSessao,
                    workspaceId = "",
                    deviceId = deviceId,
                    appVersao = BuildConfig.VERSION_NAME,
                    filaTexto = filaTexto,
                    temaInicial = repo.tema.value,
                    temaDesktopInicial = repo.temaDesktop.value,
                    diretorioCacheP0 = File(app.cacheDir, "p0"),
                )
            },
            escopo = escopoSessao,
        )

    /** Progresso do pareamento/reconexão real e o erro a mostrar na tela de pareamento. */
    val estadoPareamento: StateFlow<EstadoPareamento> = transporte.estado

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
    private val _emPrimeiroPlano = MutableStateFlow(false)
    @Volatile var emPrimeiroPlano = false

    private val sincronizador =
        SincronizadorAlertas(
            notificacoes::alertar,
            notificacoes::cancelar,
            cursor::jaNotificado,
            cursor::marcarNotificado,
        )

    init {
        escopoSessao.launch(Dispatchers.IO) { preparadorAnexos.limparSobras() }
        app.getSharedPreferences(PreferenciasPlataforma.ARQUIVO, 0)
            .registerOnSharedPreferenceChangeListener(ouvinteAlertas)
        notificacoes.criarCanais()
        if (_alertasAtivos.value && notificacoes.temPermissao()) {
            runCatching { AtelierConexaoService.iniciar(app) }
        }
        runCatching { monitorConectividade.iniciar() }
        EstadoServicoConexao.registrarOuvinteRota { rota ->
            escopoSessao.launch { transporte.aoMudarRota(rota) }
        }
        escopoSessao.launch {
            monitorConectividade.rota.drop(1).collect { rota -> transporte.aoMudarRota(rota) }
        }
        escopoSessao.launch {
            repositorio.flatMapLatest { it.temaDesktop }.collect {
                it?.let { t -> plataforma.temaDesktopSlug = t.slug }
            }
        }
        escopoSessao.launch {
            repositorio.flatMapLatest { it.conexao }.collect { estado ->
                EstadoServicoConexao.atualizarReconectando(estado == null || estado.reconectando)
            }
        }
        escopoSessao.launch {
            transporte.repositorio.collect { real ->
                if (real != null) {
                    _repositorio.value = real
                    _modo.value = Modo.REAL
                }
            }
        }
        // Já pareado: abre em modo real e reconecta sozinho.
        if (transporte.temPareamentoSalvo) escopoSessao.launch { transporte.restaurar() }
        escopoSessao.launch {
            repositorio.flatMapLatest { it.pendencias }.collect { lista ->
                try {
                    sincronizador.sincronizar(
                        lista.map(::alertaDe),
                        avisar = _alertasAtivos.value && !emPrimeiroPlano,
                    )
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // Falha pontual de notificação não derruba a coleta de pendências.
                }
            }
        }
        // Polling leve em primeiro plano para refletir bancadas e chats abertos no Desktop.
        escopoSessao.launch {
            _emPrimeiroPlano.collectLatest { visivel ->
                if (!visivel) return@collectLatest
                while (isActive) {
                    delay(INTERVALO_POLLING_PRIMEIRO_PLANO_MS)
                    val atual = _repositorio.value
                    if (
                        atual is RpcCompanionRepository &&
                            atual.conexao.value != null &&
                            !atual.conexao.value!!.reconectando
                    ) {
                        atual.atualizarListasEmSegundoPlano()
                    }
                }
            }
        }
    }

    /** Chamado em `MainActivity.onStart`: reconecta imediatamente se caiu ou sincroniza o estado. */
    fun aoEntrarEmPrimeiroPlano() {
        emPrimeiroPlano = true
        _emPrimeiroPlano.value = true
        escopoSessao.launch { transporte.aoEntrarEmPrimeiroPlano() }
    }

    /** Chamado em `MainActivity.onStop`: pausa o polling leve e reativa alertas em segundo plano. */
    fun aoSairDePrimeiroPlano() {
        emPrimeiroPlano = false
        _emPrimeiroPlano.value = false
    }

    /** Pareia de verdade com o PC do QR (câmera ou colado) e passa para o modo ao vivo. */
    fun parearComQrReal(qrTexto: String) {
        viewModelScope.launch { transporte.parear(qrTexto) }
    }

    private var ingressoEmCurso: Job? = null

    /**
     * Conexão rápida por Nome ou IP do PC: bate na porta, mostra o código de 6 dígitos em
     * [estadoPareamento] e, quando o PC aceita, guarda o pareamento e passa para o modo ao vivo.
     */
    fun conectarPorNomeOuIp(hostOuIp: String) {
        if (ingressoEmCurso?.isActive == true) return
        ingressoEmCurso =
            viewModelScope.launch {
                when (val r = transporte.iniciarIngressoDireto(hostOuIp)) {
                    is ResultadoIngresso.Desafio ->
                        transporte.aguardarAprovacaoIngresso(r.desafio.sessaoId)
                    is ResultadoIngresso.Falha -> {}
                }
            }
    }

    /** Lê o estado pareado e o `device_id` deste celular para abrir `CANAL_TELA = 0x03`. */
    suspend fun credenciaisTelaRemota(): Pair<String, String>? =
        withContext(Dispatchers.IO) {
            val estado = cofreTransporte.lerEstado() ?: return@withContext null
            val deviceId = cofreTransporte.lerDeviceId() ?: return@withContext null
            estado to deviceId
        }

    /** Cria um [ControladorTelaRemota] sobre o canal independente de tela da sessão nativa. */
    fun criarControladorTela(): ControladorTelaRemota {
        val cliente: ClienteTelaNativo =
            (transporte.obterNativoAtual() as? TransporteNativoUniFfi)?.clienteTela()
                ?: ClienteTelaUniFfi(SessaoTransporteFfi.nova())
        return ControladorTelaRemota(cliente)
    }

    /** Desiste do pedido direto que espera o Aceitar no PC. */
    fun cancelarIngressoDireto() {
        val espera = estadoPareamento.value as? EstadoPareamento.AguardandoAprovacao ?: return
        viewModelScope.launch { transporte.cancelarIngressoDireto(espera.desafio.sessaoId) }
    }

    /** Tenta de novo a conexão com o PC já pareado. */
    fun reconectarReal() {
        escopoSessao.launch {
            val atual = _repositorio.value
            if (atual is RpcCompanionRepository && atual.conexao.value != null) {
                atual.forcarReconexaoImediata()
            } else {
                transporte.reconectar()
            }
        }
    }

    /** Esquece o PC: apaga identidade e estado do Keystore e volta à tela de pareamento. */
    fun desparear() {
        escopoSessao.launch {
            transporte.desparear()
            withContext(Dispatchers.IO) { filaTexto.limparTudo() }
            _repositorio.value = criarPrevia()
            _modo.value = Modo.PREVIA
        }
    }

    // Downloads P0 ficam no cache privado do app, com o nome achatado (sem sair da pasta).
    private suspend fun guardarDownloadP0(caminho: String, dados: ByteArray) {
        withContext(Dispatchers.IO) {
            val pasta = File(app.cacheDir, "p0").apply { mkdirs() }
            TipoArquivoMidia.podarCacheP0Antigos(pasta)
            TipoArquivoMidia.arquivoCacheP0(pasta, caminho).writeBytes(dados)
        }
    }

    private fun nomeDoAparelho(): String =
        "${Build.MANUFACTURER} ${Build.MODEL}".trim().take(64).ifEmpty { "Celular Android" }

    override fun onCleared() {
        EstadoServicoConexao.registrarOuvinteRota(null)
        runCatching { monitorConectividade.parar() }
        app.getSharedPreferences(PreferenciasPlataforma.ARQUIVO, 0)
            .unregisterOnSharedPreferenceChangeListener(ouvinteAlertas)
    }

    // Transferências e respostas continuam ao trocar de aba ou girar o aparelho.
    fun executar(acao: suspend CompanionRepository.() -> Unit) {
        escopoSessao.launch { repo.acao() }
    }

    internal fun criarCapturaAnexo(): File = preparadorAnexos.criarCaptura()

    internal fun registrarErroAnexo(chave: Pair<String?, String>, mensagem: String) {
        atualizarRascunhoAnexos(chave) { it.copy(erro = mensagem) }
    }

    internal fun consumirLegendaCancelada(chave: Pair<String?, String>) {
        atualizarRascunhoAnexos(chave) { it.copy(legendaCancelada = null) }
    }

    internal fun prepararAnexos(chave: Pair<String?, String>, uris: List<Uri>, galeria: Boolean) {
        if (uris.isEmpty()) return
        prepararAnexos(chave, uris.map { uri -> suspend { preparadorAnexos.prepararUri(uri, galeria) } })
    }

    internal fun concluirCaptura(chave: Pair<String?, String>, captura: File, fotografou: Boolean) {
        if (!fotografou || !prepararAnexos(chave, listOf(suspend { preparadorAnexos.prepararCaptura(captura) }))) {
            escopoSessao.launch(Dispatchers.IO) { captura.delete() }
        }
    }

    private fun prepararAnexos(
        chave: Pair<String?, String>,
        preparos: List<suspend () -> AnexoRascunho>,
    ): Boolean {
        val atual = _rascunhosAnexos.value[chave] ?: RascunhoAnexosConversa()
        if (atual.preparando || atual.enviando) return false
        val vagas = MAX_ANEXOS_MENSAGEM - atual.anexos.size
        val avisoLimite = runCatching { validarQuantidadeAnexos(atual.anexos.size + preparos.size) }
            .exceptionOrNull()?.message
        if (vagas <= 0) {
            avisoLimite?.let { registrarErroAnexo(chave, it) }
            return false
        }
        atualizarRascunhoAnexos(chave) { it.copy(preparando = true, erro = avisoLimite) }
        escopoSessao.launch {
            try {
                for (preparar in preparos.take(vagas)) {
                    try {
                        val anexo = withContext(Dispatchers.IO) { preparar() }
                        atualizarRascunhoAnexos(chave) { it.copy(anexos = it.anexos + anexo) }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        val mensagem = e.message ?: "Não foi possível preparar o anexo."
                        registrarErroAnexo(chave, listOfNotNull(avisoLimite, mensagem).distinct().joinToString(" "))
                    }
                }
            } finally {
                atualizarRascunhoAnexos(chave) { it.copy(preparando = false) }
            }
        }
        return true
    }

    internal fun removerAnexo(chave: Pair<String?, String>, id: String) {
        val atual = _rascunhosAnexos.value[chave] ?: return
        if (atual.enviando) return
        val anexo = atual.anexos.firstOrNull { it.idLocal == id } ?: return
        atualizarRascunhoAnexos(chave) { it.copy(anexos = it.anexos - anexo, erro = null) }
        escopoSessao.launch(Dispatchers.IO) { anexo.limparArquivos() }
    }

    internal fun enviarMensagemCompositor(chave: Pair<String?, String>, texto: String): Boolean {
        val destino = repo
        val conversa = chave.second
        val atual = _rascunhosAnexos.value[chave] ?: RascunhoAnexosConversa()
        if (atual.enviando || atual.preparando) return false
        if (atual.anexos.isEmpty()) {
            if (destino is RpcCompanionRepository) return destino.enfileirarTexto(chave.first, conversa, texto)
            escopoSessao.launch { destino.enviarMensagem(conversa, texto) }
            return true
        }
        atualizarRascunhoAnexos(chave) { it.copy(enviando = true, erro = null) }
        escopoSessao.launch {
            try {
                destino.enviarMensagem(conversa, texto, atual.anexos)
                atualizarRascunhoAnexos(chave) { it.copy(anexos = emptyList()) }
            } catch (_: EnvioAnexosCancelado) {
                atualizarRascunhoAnexos(chave) { it.copy(legendaCancelada = texto.takeIf(String::isNotBlank)) }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                atualizarRascunhoAnexos(chave) {
                    it.copy(
                        legendaCancelada = texto.takeIf(String::isNotBlank),
                        erro = e.message ?: "Não foi possível enviar os anexos.",
                    )
                }
            } finally {
                atualizarRascunhoAnexos(chave) { it.copy(enviando = false) }
            }
        }
        return true
    }

    private fun atualizarRascunhoAnexos(
        chave: Pair<String?, String>,
        mudar: (RascunhoAnexosConversa) -> RascunhoAnexosConversa,
    ) {
        val rascunhos = _rascunhosAnexos.value
        val novo = mudar(rascunhos[chave] ?: RascunhoAnexosConversa())
        _rascunhosAnexos.value = if (novo == RascunhoAnexosConversa()) rascunhos - chave
            else rascunhos + (chave to novo)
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

    companion object {
        private const val INTERVALO_POLLING_PRIMEIRO_PLANO_MS = 12_000L
    }
}
