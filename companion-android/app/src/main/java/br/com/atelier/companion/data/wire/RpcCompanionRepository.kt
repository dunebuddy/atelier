package br.com.atelier.companion.data.wire

import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.data.suportaMesas
import br.com.atelier.companion.model.AbaMesa
import br.com.atelier.companion.model.AnexoMensagem
import br.com.atelier.companion.model.AnexoRascunho
import br.com.atelier.companion.model.AnsiTerminal
import br.com.atelier.companion.model.ArquivoAlterado
import br.com.atelier.companion.model.CanalSwarm
import br.com.atelier.companion.model.CartaoPergunta
import br.com.atelier.companion.model.CartaoPermissao
import br.com.atelier.companion.model.CatalogoDocumentos
import br.com.atelier.companion.model.ConversaResumo
import br.com.atelier.companion.model.DiffUnificado
import br.com.atelier.companion.model.DocumentoDetalhe
import br.com.atelier.companion.model.DocumentoResumo
import br.com.atelier.companion.model.EntradaPastaTrabalho
import br.com.atelier.companion.model.EnvioAnexosCancelado
import br.com.atelier.companion.model.ErroDitadoPc
import br.com.atelier.companion.model.EscopoDetalhe
import br.com.atelier.companion.model.EstadoConexao
import br.com.atelier.companion.model.EventoConversa
import br.com.atelier.companion.model.ItemFila
import br.com.atelier.companion.model.LIMITE_INLINE_MIDIA_BYTES
import br.com.atelier.companion.model.MandatarioInfo
import br.com.atelier.companion.model.MensagemSwarm
import br.com.atelier.companion.model.MesaResumo
import br.com.atelier.companion.model.NomeAgente
import br.com.atelier.companion.model.ORIGEM_ABA_BANCADA
import br.com.atelier.companion.model.ORIGEM_ANEXOS_CONVERSA
import br.com.atelier.companion.model.ORIGEM_CITADO_NA_CONVERSA
import br.com.atelier.companion.model.ORIGEM_CITADO_NO_DOCUMENTO
import br.com.atelier.companion.model.ORIGEM_PASTA_TRABALHO
import br.com.atelier.companion.model.PaginaConversas
import br.com.atelier.companion.model.ParRede
import br.com.atelier.companion.model.PendenciaAtencao
import br.com.atelier.companion.model.PlanoItem
import br.com.atelier.companion.model.ProgressoUploadAnexo
import br.com.atelier.companion.model.SessaoDitadoPc
import br.com.atelier.companion.model.TarefaOrquestrador
import br.com.atelier.companion.model.Tema
import br.com.atelier.companion.model.TerminalResumo
import br.com.atelier.companion.model.TipoArquivoMidia
import br.com.atelier.companion.model.TipoPendencia
import br.com.atelier.companion.model.TransferenciaP0
import br.com.atelier.companion.model.abrirAba
import br.com.atelier.companion.model.aoVivo
import br.com.atelier.companion.model.formatarTamanhoAnexo
import br.com.atelier.companion.model.referencia
import br.com.atelier.companion.model.validarQuantidadeAnexos
import br.com.atelier.companion.model.validarTamanhoAnexo
import br.com.atelier.companion.platform.network.BackoffReconexao
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.ParEstado
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import br.com.atelier.companion.platform.network.UploadFinalizadoTransporte
import br.com.atelier.companion.model.AVISO_ANEXOS_INCOMPATIVEIS
import br.com.atelier.companion.model.AVISO_RECONEXAO
import java.io.File
import java.util.Base64
import java.util.TreeMap
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONArray
import org.json.JSONObject

data class ErroRpc(
    val codigo: String,
    val mensagem: String,
    val redirecionado: Boolean = false,
)

/**
 * Implementação real de [CompanionRepository] sobre [PonteTransporte] + [CodecQuadrosRpc].
 *
 * Garantias de protocolo:
 * - Cada chamada RPC gera um `request_uuid` único para idempotência ponta a ponta.
 * - Comandos mutantes (`conversa_cmd`, `swarm_canal_responder_req`) **nunca** são reenviados
 *   automaticamente após reconexão ou erro; apenas assinaturas/leituras idempotentes são refeitas.
 * - `nao_eh_mandatario` e `geracao_divergente` atualizam geração/mandatário e re-assinam a conversa.
 * - `sinal_atencao` reconcilia pendências por cursor monotônico e envia `sinal_atencao_ack`.
 */
class RpcCompanionRepository(
    private val ponte: PonteTransporte,
    private val escopo: CoroutineScope,
    workspaceId: String,
    private val deviceId: String,
    private val appVersao: String = "0.1.0",
    temaInicial: Tema = Tema.ESCURO,
    temaDesktopInicial: Tema? = null,
    cursorInicial: Long = 0L,
    private val timeoutMs: Long = 15_000L,
    private val gerarUuid: () -> String = { UUID.randomUUID().toString() },
    private val agora: () -> Long = { System.currentTimeMillis() / 1000 },
    private val backoffReconexao: BackoffReconexao = BackoffReconexao(baseMs = 1_000L, tetoMs = 15_000L),
    private val backoffAutenticacaoRecusada: BackoffReconexao = BackoffReconexao(baseMs = 15_000L, tetoMs = 120_000L),
    private val relogioMs: () -> Long = { System.currentTimeMillis() },
    private val filaTexto: FilaTextoPendente = FilaTextoPendente(),
    private val prazoPrimeiraFotoMs: Long = 8_000L,
    private val prazoGracaOtimistaMs: Long = PRAZO_GRACA_OTIMISTA_MS,
    private val diretorioCacheP0: File? = null,
) : CompanionRepository {

    override val tema = MutableStateFlow(temaInicial)
    override val temaDesktop = MutableStateFlow(temaDesktopInicial)
    override val conexao = MutableStateFlow<EstadoConexao?>(null)
    override val conversas = MutableStateFlow<List<ConversaResumo>>(emptyList())
    override val eventos = MutableStateFlow<List<EventoConversa>>(emptyList())
    override val emResposta = MutableStateFlow<String?>(null)
    override val fila = MutableStateFlow<List<ItemFila>>(emptyList())
    override val somenteLeitura = MutableStateFlow(false)

    private val _paresRede = MutableStateFlow<List<ParRede>>(emptyList())
    override val paresRede: StateFlow<List<ParRede>> = _paresRede

    override val escoposDetalhe = MutableStateFlow<List<EscopoDetalhe>>(emptyList())

    private val _workspacesAutorizados = MutableStateFlow<List<String>>(emptyList())
    override val workspacesAutorizados: StateFlow<List<String>> = _workspacesAutorizados

    private val _workspaceAtivo = MutableStateFlow<String?>(workspaceId.ifEmpty { null })
    override val workspaceAtivo: StateFlow<String?> = _workspaceAtivo

    private val _mesas = MutableStateFlow<List<MesaResumo>>(emptyList())
    override val mesas: StateFlow<List<MesaResumo>> = _mesas

    private val _mesaAtiva = MutableStateFlow<String?>(null)
    override val mesaAtiva: StateFlow<String?> = _mesaAtiva

    private val _suportaUploadAnexo = MutableStateFlow(false)
    override val suportaUploadAnexo: StateFlow<Boolean> = _suportaUploadAnexo
    private val _progressoUploadAnexo = MutableStateFlow<ProgressoUploadAnexo?>(null)
    override val progressoUploadAnexo: StateFlow<ProgressoUploadAnexo?> = _progressoUploadAnexo
    private val _suportaDitadoNativoPc = MutableStateFlow(false)
    override val suportaDitadoNativoPc: StateFlow<Boolean> = _suportaDitadoNativoPc
    private val _suportaArquivoMidia = MutableStateFlow(false)
    override val suportaArquivoMidia: StateFlow<Boolean> = _suportaArquivoMidia
    private val travaUpload = Mutex()
    private val travaDownloadP0 = Mutex()
    private val epocaConexao = AtomicLong()
    private val _helloConfirmado = MutableStateFlow(false)
    override val helloConfirmado: StateFlow<Boolean> = _helloConfirmado
    private val quadrosRecebidos = AtomicLong()
    private val travaListas = Mutex()
    private var epocaValidacao = -1L
    private var ciclosSemRespostaRpc = 0
    private var quadrosNaUltimaValidacao = 0L
    @Volatile private var uploadAtivo: Pair<String, UploadLoteAnexos>? = null

    override val capacidades = MutableStateFlow<List<String>?>(null)
    override val documentos = MutableStateFlow<Map<String, DocumentoDetalhe>>(emptyMap())
    override val pedidosDocumento = MutableStateFlow<Map<String, String>>(emptyMap())

    private val _terminais = MutableStateFlow<List<TerminalResumo>>(emptyList())
    override val terminais: StateFlow<List<TerminalResumo>> = _terminais

    private val _terminalAtivo = MutableStateFlow<String?>(null)
    override val terminalAtivo: StateFlow<String?> = _terminalAtivo

    private val _saidaTerminal = MutableStateFlow("")
    override val saidaTerminal: StateFlow<String> = _saidaTerminal

    private val _terminalEncerrado = MutableStateFlow(false)
    override val terminalEncerrado: StateFlow<Boolean> = _terminalEncerrado

    /** Terminal com `companion_terminal_assinar` válido nesta conexão; zera ao trocar/reconectar. */
    @Volatile private var terminalAssinadoId: String? = null

    /** Serializa a troca de Workspace (hello na conexão, push de rede e escolha na gaveta). */
    private val travaWorkspace = Any()

    /** Geração do último envio: só o envio mais recente pode reverter o `emResposta` otimista. */
    private val geracaoEnvio = AtomicLong()
    @Volatile private var envioEmVoo = false

    /**
     * Janela do fio bruto (compactado) por conversa, chaveada pelo `seq` real do desktop. Só a
     * conversa aberta mora aqui (efêmero): a última página do snapshot + o que foi paginado para
     * cima + os deltas ao vivo. Nada disso vai para o disco.
     */
    private val brutosPorConversa = HashMap<String, TreeMap<Int, JSONObject>>()

    override val temMaisAnteriores = MutableStateFlow(false)
    override val carregandoAnteriores = MutableStateFlow(false)
    override val erroAnteriores = MutableStateFlow(false)

    /** Menor `seq` já carregado da conversa aberta (cursor `antes_de` da próxima página). */
    @Volatile private var primeiroSeq: Long? = null

    /** Conversa a quem pertencem [temMaisAnteriores] e [primeiroSeq]. */
    @Volatile private var donoPaginacao: String? = null
    override val pergunta =
        MutableStateFlow(CartaoPergunta(0L, "", "", emptyList(), textoLivre = false))
    override val permissao = MutableStateFlow(CartaoPermissao(0L, "", "", "", 0L))
    override val pendencias = MutableStateFlow<List<PendenciaAtencao>>(emptyList())
    override val alterados = MutableStateFlow<List<ArquivoAlterado>>(emptyList())
    override val transferencia = MutableStateFlow<TransferenciaP0?>(null)
    override val plano = MutableStateFlow<List<PlanoItem>>(emptyList())
    override val tarefas = MutableStateFlow<List<TarefaOrquestrador>>(emptyList())
    private var tarefasEquipe: List<TarefaOrquestrador> = emptyList()
    private var esperasEstado: List<TarefaOrquestrador> = emptyList()
    /** `true` quando a equipe veio do streaming (rica); o `ConversaPlanoResp` (4 campos) não a sobrescreve. */
    @Volatile private var equipeDoStreaming = false
    override val canais = MutableStateFlow<List<CanalSwarm>>(emptyList())
    override val mensagens = MutableStateFlow<List<MensagemSwarm>>(emptyList())

    private val _cursorAtencao = MutableStateFlow(cursorInicial)
    val cursorAtencao: StateFlow<Long> = _cursorAtencao

    private val _ultimoErroRpc = MutableStateFlow<ErroRpc?>(null)
    val ultimoErroRpc: StateFlow<ErroRpc?> = _ultimoErroRpc

    private val _erroRecente = MutableStateFlow<String?>(null)
    override val erroRecente: StateFlow<String?> = _erroRecente

    private val _gatilhoRefreshDocumento = MutableStateFlow(0L)
    override val gatilhoRefreshDocumento: StateFlow<Long> = _gatilhoRefreshDocumento

    private val _conversaAtiva = MutableStateFlow<String?>(null)
    val conversaAtiva: StateFlow<String?> = _conversaAtiva

    private class Assinatura(val workspace: String, val conversa: String, val epoca: Long) {
        var primeiraFoto = CompletableDeferred<Boolean>()
        var confirmada = false
        var aguardandoFoto = false
        var monitor: Job? = null
    }

    // Acessada sob travaWorkspace, inclusive ao aplicar a primeira foto.
    private var assinatura: Assinatura? = null
    private val travaAssinatura = Mutex()
    @Volatile private var ultimoPcMandatarioId: String? = null

    private val _carregandoConversas = MutableStateFlow(false)
    override val carregandoConversas: StateFlow<Boolean> = _carregandoConversas

    /**
     * Vazio até o `companion_hello_resp`: o QR de pareamento não traz o workspace, então ele é
     * descoberto pelas `bancadas_autorizadas` (nome de fio v1) do mandatário (a primeira visível).
     */
    @Volatile private var workspaceId: String = workspaceId

    private val geracoesPorConversa = ConcurrentHashMap<String, Long>()
    private val esperasGeracao = ConcurrentHashMap<String, CompletableDeferred<Long>>()
    private val pendenciasPorEventoId = LinkedHashMap<String, PendenciaAtencao>()
    private val eventosAtencaoProcessados = HashSet<String>()
    private val diffsCache = ConcurrentHashMap<String, DiffUnificado>()

    /** Rastreamento separado da fila para merge seguro: servidor + otimistas em voo + falhos. */
    private val travaFila = Any()
    private val filaServidorPorConversa = HashMap<String, List<ItemFila>>()
    private val filaOtimistaPorConversa = HashMap<String, MutableList<ItemFila>>()
    private val filaFalhaPorConversa = HashMap<Pair<String, String>, MutableList<ItemFila>>()
    private val enviosEmVooIds = ConcurrentHashMap.newKeySet<Long>()
    private val otimistaAguardandoMetaAteMs = ConcurrentHashMap<Long, Long>()
    private val canceladosLocais = ConcurrentHashMap.newKeySet<Long>()

    private val pendentes = ConcurrentHashMap<String, CompletableDeferred<QuadroRpc?>>()
    private val pendentesMutantes = ConcurrentHashMap.newKeySet<String>()
    @Volatile private var helloPendente: CompletableDeferred<QuadroRpc.CompanionHelloResp?>? = null

    private val manipuladorExcecao = CoroutineExceptionHandler { _, e ->
        if (e !is CancellationException) {
            registrarErro("erro_interno_rpc", e.message ?: "falha inesperada na sessão")
        }
    }
    private val jobRaiz = SupervisorJob(escopo.coroutineContext[Job])
    private val escopoRepo =
        CoroutineScope(escopo.coroutineContext.minusKey(Job) + jobRaiz + manipuladorExcecao)

    private val travaReconexao = Mutex()
    private val travaCanal = Mutex()
    @Volatile private var desconectadoManualmente = false
    @Volatile private var supervisaoAtiva = false
    @Volatile private var emTrocaDePc = false

    private var jobEscuta: Job? = null
    private var jobSupervisao: Job? = null
    private var jobReconexao: Job? = null
    private var jobCargaP0: Job? = null

    init {
        iniciarEscuta()
        iniciarSupervisaoConexao()
    }

    private fun registrarErro(codigo: String, mensagem: String, redirecionado: Boolean = false) {
        _ultimoErroRpc.value = ErroRpc(codigo, mensagem, redirecionado)
        _erroRecente.value = mensagem
    }

    private fun limparErroSe(predicado: (ErroRpc) -> Boolean) {
        val atual = _ultimoErroRpc.value ?: return
        if (predicado(atual)) {
            _ultimoErroRpc.value = null
            _erroRecente.value = null
        }
    }

    override fun dispensarErroRecente() {
        _erroRecente.value = null
    }

    private fun iniciarEscuta() {
        jobEscuta?.cancel()
        jobEscuta =
            escopoRepo.launch(start = CoroutineStart.UNDISPATCHED) {
                ponte.quadrosRecebidos().collect { bruto ->
                    try {
                        val quadro = CodecQuadrosRpc.desserializar(bruto)
                        quadrosRecebidos.incrementAndGet()
                        processarQuadroRecebido(quadro)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        val msg = e.message.orEmpty()
                        // Mantém compatibilidade forward com tipos novos de quadro sem poluir a UI.
                        if (!msg.startsWith("tipo de quadro RPC desconhecido")) {
                            registrarErro(
                                "quadro_invalido",
                                msg.ifBlank { "erro ao processar quadro recebido" },
                            )
                        }
                    }
                }
            }
    }

    private fun iniciarSupervisaoConexao() {
        jobSupervisao?.cancel()
        jobSupervisao =
            escopoRepo.launch {
                ponte.conectado.collect { vivo ->
                    if (!vivo && !ponte.conectado.value) {
                        val estavaPronta = helloConfirmado.value
                        if (estavaPronta || helloPendente != null) invalidarSessao("transporte_caiu")
                        if (ponte.precisaReparear) {
                            conexao.value = null
                        } else if (estavaPronta && supervisaoAtiva && !desconectadoManualmente && !emTrocaDePc) {
                            agendarReconexaoAutomatica(rotaPreferida(), imediata = false)
                        }
                    }
                }
            }
    }

    private fun rotaPreferida(): RotaRede =
        if (conexao.value?.mandatario?.rota.equals("Tailscale", ignoreCase = true)) {
            RotaRede.TAILSCALE
        } else {
            RotaRede.LAN
        }

    fun marcarReconectando(ativo: Boolean) {
        if (ativo && helloConfirmado.value) invalidarSessao("rota_indisponivel")
        else conexao.update { it?.copy(reconectando = ativo) }
    }

    /** Cancela espera do backoff e dispara uma nova tentativa de reconexão imediatamente. */
    fun forcarReconexaoImediata(rota: RotaRede = rotaPreferida()) {
        if (desconectadoManualmente) return
        supervisaoAtiva = true
        agendarReconexaoAutomatica(rota, imediata = true)
    }

    private fun agendarReconexaoAutomatica(rota: RotaRede, imediata: Boolean) {
        if (desconectadoManualmente) return
        if (ponte.precisaReparear) {
            conexao.value = null
            return
        }
        if (imediata) {
            jobReconexao?.cancel()
        } else if (jobReconexao?.isActive == true) {
            return
        }
        jobReconexao =
            escopoRepo.launch {
                backoffReconexao.reiniciar()
                backoffAutenticacaoRecusada.reiniciar()
                conexao.update { it?.copy(reconectando = true) }
                if (!imediata) {
                    delay(backoffReconexao.proximo())
                }
                while (isActive && !desconectadoManualmente && !ponte.precisaReparear) {
                    val ok =
                        seguroBool("reconexao_automatica") {
                            conectar(rota, manterReconectandoSeFalhar = true)
                        }
                    if (ok) {
                        backoffReconexao.reiniciar()
                        backoffAutenticacaoRecusada.reiniciar()
                        return@launch
                    }
                    if (ponte.precisaReparear) break
                    conexao.update { it?.copy(reconectando = true) }
                    val esperaMs =
                        if (ponte.ultimoCodigoErro == CodigoErroTransporte.AUTENTICACAO_RECUSADA) {
                            backoffAutenticacaoRecusada.proximo()
                        } else {
                            backoffReconexao.proximo()
                        }
                    delay(esperaMs)
                }
                if (ponte.precisaReparear) conexao.value = null
            }
    }

    fun encerrar() {
        desconectadoManualmente = true
        invalidarSessao("repositorio_encerrado")
        supervisaoAtiva = false
        synchronized(travaWorkspace) { ultimoPcMandatarioId = null }
        emResposta.value = null
        synchronized(travaFila) {
            filaServidorPorConversa.clear()
            filaOtimistaPorConversa.clear()
            val anexosDescartados = filaFalhaPorConversa.values.flatten().flatMap { it.anexos }
            filaFalhaPorConversa.clear()
            escopo.launch(Dispatchers.IO) { anexosDescartados.forEach { it.limparArquivos() } }
            enviosEmVooIds.clear()
            otimistaAguardandoMetaAteMs.clear()
            canceladosLocais.clear()
            fila.value = emptyList()
        }
        limparTarefas()
        limparMesasETerminal()
        cancelarComandosMutantesPendentes("repositorio_encerrado")
        pendentes.values.forEach { it.complete(null) }
        pendentes.clear()
        esperasGeracao.values.forEach { it.cancel() }
        esperasGeracao.clear()
        helloPendente?.cancel()
        helloPendente = null
        jobCargaP0?.cancel()
        jobReconexao?.cancel()
        jobSupervisao?.cancel()
        jobEscuta?.cancel()
        jobRaiz.cancel()
    }

    /** Conecta pela [rota], faz `companion_hello`, reconcilia `sinal_atencao` e atualiza conversas. */
    suspend fun conectar(
        rota: RotaRede = RotaRede.LAN,
        manterReconectandoSeFalhar: Boolean = false,
    ): Boolean =
        travaReconexao.withLock {
            if (desconectadoManualmente) return@withLock false
            val jaTentou = epocaConexao.get() != 0L
            invalidarSessao("inicio_conexao")
            registrarLogCompanion("conectar", "estado=inicio epoca=${epocaConexao.get()}")
            try {
                if (jaTentou) fecharCanal("rediscagem")
                if (travaCanal.withLock { ponte.reconectar(rota) } && apresentarAoPc()) {
                    supervisaoAtiva = true
                    registrarLogCompanion("conectar", "estado=sucesso epoca=${epocaConexao.get()}")
                    return@withLock true
                }
            } catch (e: CancellationException) {
                withContext(NonCancellable) { fecharCanal("conexao_cancelada") }
                throw e
            } catch (e: Exception) {
                registrarErro("reconexao_falhou", "Não foi possível conectar à Rede Pessoal.")
            }
            fecharCanal("conexao_falhou")
            registrarLogCompanion("conectar", "estado=falha epoca=${epocaConexao.get()}", falha = true)
            if (ponte.precisaReparear) {
                conexao.value = null
            } else if (!manterReconectandoSeFalhar) {
                conexao.update { it?.copy(reconectando = false) }
            }
            false
        }

    private suspend fun fecharCanal(motivo: String) {
        invalidarSessao(motivo)
        val escuta = jobEscuta
        escuta?.cancel()
        try {
            travaCanal.withLock { ponte.desconectar() }
        } finally {
            escuta?.join()
            if (!desconectadoManualmente) iniciarEscuta()
        }
    }

    /**
     * Com o transporte de pé: `companion_hello`, estado de rede (Workspaces, somente leitura, PCs,
     * tema) e, havendo Workspace ativo, `sinal_atencao` e conversas. Sem nenhum Workspace liberado
     * (ingresso direto recém-aceito) continua conectado, esperando o push `companion_estado_rede`.
     */
    private suspend fun apresentarAoPc(): Boolean {
        val epoca = epocaConexao.get()
        val esperaHello = CompletableDeferred<QuadroRpc.CompanionHelloResp?>()
        helloPendente = esperaHello
        registrarLogCompanion("hello", "estado=inicio epoca=$epoca")
        val respHello = try {
            withTimeoutOrNull(timeoutMs) {
                val enviou = enviar(
                    QuadroRpc.CompanionHello(
                        appVersao = appVersao,
                        deviceId = deviceId,
                        workspacesSolicitados = listOfNotNull(workspaceId.ifEmpty { null }),
                        ultimoCursorAtencao = _cursorAtencao.value,
                    )
                )
                if (enviou) esperaHello.await() else null
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        } finally {
            helloPendente = null
        }
        if (respHello?.ok != true || epocaConexao.get() != epoca || !ponte.estaConectado()) {
            registrarLogCompanion("hello", "estado=falha epoca=$epoca", falha = true)
            registrarErro("hello_falhou", "Não foi possível validar a conexão com a Rede Pessoal.")
            return false
        }

        val mudouPc = synchronized(travaWorkspace) {
            val anterior = ultimoPcMandatarioId
            val mudou = anterior != null && anterior != respHello.mandatarioDeviceId
            if (mudou) descartarEstadoDoWorkspace()
            ultimoPcMandatarioId = respHello.mandatarioDeviceId
            mudou
        }
        Tema.nativoPorSlug(respHello.temaAtivo)?.let { temaDesktop.value = it }
        publicarPares(respHello.paresRede, respHello.mandatarioDeviceId)
        reconciliarWorkspaces(respHello.workspacesAutorizados, respHello.escoposDetalhe)
        val anunciadas = respHello.capacidades
        capacidades.value = anunciadas
        _suportaUploadAnexo.value = CAPACIDADE_UPLOAD_ANEXO in anunciadas.orEmpty()
        _suportaDitadoNativoPc.value = CAPACIDADE_DITADO_NATIVO in anunciadas.orEmpty()
        _suportaArquivoMidia.value = CAPACIDADE_ARQUIVO_MIDIA in anunciadas.orEmpty()
        val semWorkspace = workspaceId.isEmpty()

        // A tela principal abre assim que `conexao` existe: avisa antes que a lista ainda vem.
        _carregandoConversas.value = !semWorkspace
        conexao.value =
            EstadoConexao(
                mandatario =
                    MandatarioInfo(
                        deviceId = respHello.mandatarioDeviceId,
                        nome = respHello.mandatarioNome.takeUnless { it.isBlank() || it == respHello.mandatarioDeviceId } ?: "PC",
                        rota = respHello.rota,
                        ultimoContato = respHello.servidorUnix.takeIf { it > 0 } ?: agora(),
                        vigenciaAte = respHello.vigenciaAte,
                    ),
                reconectando = false,
            )
        synchronized(travaWorkspace) {
            if (epocaConexao.get() != epoca || !ponte.estaConectado()) return false
            supervisaoAtiva = true
            _helloConfirmado.value = true
        }
        registrarLogCompanion(
            "hello", "estado=sucesso epoca=$epoca capacidades=${respHello.capacidades.orEmpty().size} upload=${suportaUploadAnexo.value}",
        )
        limparErroSe {
            it.codigo in setOf("sem_conexao", "timeout_rpc", "hello_falhou", "reconexao_falhou", "reconexao_automatica")
        }
        if (semWorkspace) return true

        // Somente operações idempotentes após conectar/reconectar:
        if (mudouPc) {
            carregarWorkspaceAtivo()
        } else {
            enviar(QuadroRpc.SinalAtencaoAssinar(workspaceId, _cursorAtencao.value))
            atualizarConversas()
        }
        _conversaAtiva.value?.let { garantirAssinatura(it) }
        // A carga inicial de Bancadas e do plano é serializada com o retorno do app.
        escopoRepo.launch {
            travaListas.withLock {
                if (epoca != epocaConexao.get()) return@withLock
                if (!mudouPc) seguro("mesas_listar_erro") { atualizarMesas() }
                _conversaAtiva.value?.let { ativa ->
                    seguro("conversa_plano_erro") { atualizarPlano(ativa) }
                }
            }
        }
        return helloConfirmado.value
    }

    /** Publica os computadores da rede e guarda no estado pareado os endereços mais frescos deles. */
    private fun publicarPares(pares: List<ParRedeWire>, mandatarioDeviceId: String?) {
        _paresRede.value =
            pares.map { p ->
                ParRede(
                    deviceId = p.deviceId,
                    nome = p.nome.takeUnless { it.isBlank() || it == p.deviceId } ?: "PC",
                    enderecos = p.enderecos,
                    online = p.online || p.local,
                    escopos = p.escopos,
                    escoposDetalhe = p.escoposDetalhe,
                    atual = p.local || p.deviceId == mandatarioDeviceId,
                )
            }
        val guardar =
            pares
                .filter { it.enderecos.isNotEmpty() }
                .map { ParEstado(it.deviceId, it.nome, it.enderecos) }
        if (guardar.isNotEmpty()) escopoRepo.launch { ponte.registrarParesRede(guardar) }
    }

    /**
     * Aplica a lista de Workspaces liberados: mantém o ativo se ainda vale, senão pega o primeiro
     * disponível (ou nenhum). `true` se o Workspace ativo mudou.
     */
    private suspend fun reconciliarWorkspaces(ids: List<String>, detalhes: List<EscopoDetalhe>): Boolean {
        val autorizados = ids.ifEmpty { detalhes.map { it.id } }
        escoposDetalhe.value = (detalhes + paresRede.value.flatMap { it.escoposDetalhe })
            .filter { it.id in autorizados }.distinctBy { it.id }
        _workspacesAutorizados.value = autorizados
        val ativo = _workspaceAtivo.value
        return trocarWorkspace(if (ativo != null && ativo in autorizados) ativo else autorizados.firstOrNull())
    }

    /**
     * Troca o Workspace ativo. Saindo de um Workspace, descarta tudo o que era dele (fio, fila, plano,
     * conversas, pendências, Swarm). Do estado "nenhum" para o primeiro não há o que descartar.
     */
    private suspend fun trocarWorkspace(novo: String?): Boolean {
        val antigoWs: String
        val assinadaAntes: String?
        val terminalAntes: String?
        synchronized(travaWorkspace) {
            if (_workspaceAtivo.value == novo) return false
            antigoWs = workspaceId
            assinadaAntes = assinatura?.conversa
            terminalAntes = terminalAssinadoId
            val tinha = antigoWs.isNotEmpty()
            workspaceId = novo.orEmpty()
            if (tinha) descartarEstadoDoWorkspace()
            _workspaceAtivo.value = novo
        }
        if (antigoWs.isNotEmpty() && assinadaAntes != null) {
            // O servidor para de empurrar a conversa do Workspace que saiu.
            enviar(QuadroRpc.ConversaDesassinar(antigoWs, assinadaAntes))
        }
        if (antigoWs.isNotEmpty() && terminalAntes != null) {
            enviar(QuadroRpc.CompanionTerminalDesassinar(antigoWs, terminalAntes))
        }
        return true
    }

    private fun limparMesasETerminal() {
        terminalAssinadoId = null
        synchronized(travaWorkspace) {
            abasLocais.clear()
            _mesas.value = emptyList()
            _mesaAtiva.value = null
            pedidosDocumento.value = emptyMap()
            documentos.value = emptyMap()
        }
        _terminais.value = emptyList()
        _terminalAtivo.value = null
        _saidaTerminal.value = ""
        _terminalEncerrado.value = false
    }

    private fun descartarEstadoDoWorkspace() {
        invalidarAssinatura()
        _conversaAtiva.value = null
        conversas.value = emptyList()
        eventos.value = emptyList()
        synchronized(brutosPorConversa) { brutosPorConversa.clear() }
        zerarPaginacao()
        emResposta.value = null
        synchronized(travaFila) {
            filaServidorPorConversa.clear()
            filaOtimistaPorConversa.clear()
            enviosEmVooIds.clear()
            otimistaAguardandoMetaAteMs.clear()
            canceladosLocais.clear()
            fila.value = emptyList()
        }
        plano.value = emptyList()
        limparTarefas()
        limparMesasETerminal()
        alterados.value = emptyList()
        canais.value = emptyList()
        mensagens.value = emptyList()
        pergunta.value = CartaoPergunta(0L, "", "", emptyList(), textoLivre = false)
        permissao.value = CartaoPermissao(0L, "", "", "", 0L)
        geracoesPorConversa.clear()
        esperasGeracao.values.forEach { it.cancel() }
        esperasGeracao.clear()
        diffsCache.clear()
        synchronized(pendenciasPorEventoId) {
            pendenciasPorEventoId.clear()
            pendencias.value = emptyList()
        }
        eventosAtencaoProcessados.clear()
        _cursorAtencao.value = 0L
        _carregandoConversas.value = false
    }

    /** Carrega o Workspace recém-ativo: pendências, conversas, bancadas e canais do Swarm. */
    private suspend fun carregarWorkspaceAtivo() {
        if (workspaceId.isEmpty()) return
        enviar(QuadroRpc.SinalAtencaoAssinar(workspaceId, _cursorAtencao.value))
        atualizarConversas()
        escopoRepo.launch { seguro("mesas_listar_erro") { atualizarMesas() } }
        atualizarCanaisSwarm()
    }

    override suspend fun selecionarWorkspace(workspaceId: String) {
        if (workspaceId !in _workspacesAutorizados.value) return
        seguro("workspace_trocar_erro") {
            if (trocarWorkspace(workspaceId)) carregarWorkspaceAtivo()
        }
    }

    override suspend fun conectarNoPc(deviceId: String) {
        // Regra de ouro: NUNCA reenviar comandos mutantes pendentes ao reconectar.
        jobReconexao?.cancelAndJoin()
        travaReconexao.withLock {
            emTrocaDePc = true
            invalidarSessao("troca_de_par")
            try {
                if (deviceId != ultimoPcMandatarioId) limparCapabilities()
                emResposta.value = null
                limparFilaParaReconexao()
                limparTarefas()
                registrarLogCompanion("conectar", "estado=inicio origem=troca_de_par epoca=${epocaConexao.get()}")
                jobEscuta?.cancelAndJoin()
                iniciarEscuta()
                val conectou = seguroBool("trocar_pc_erro") {
                    travaCanal.withLock { ponte.conectarNoPar(deviceId) } && apresentarAoPc()
                }
                registrarLogCompanion(
                    "conectar", "estado=${if (conectou) "sucesso" else "falha"} origem=troca_de_par epoca=${epocaConexao.get()}",
                    falha = !conectou,
                )
                if (!conectou) {
                    fecharCanal("troca_de_par_falhou")
                    agendarReconexaoAutomatica(rotaPreferida(), imediata = false)
                    return
                }
                supervisaoAtiva = true
                if (ultimoPcMandatarioId != deviceId) {
                    registrarErro(
                        "trocar_pc_erro",
                        "Esse computador não respondeu. A conexão com a Rede Pessoal foi restabelecida.",
                    )
                }
            } catch (e: CancellationException) {
                withContext(NonCancellable) { fecharCanal("troca_de_par_cancelada") }
                throw e
            } finally {
                emTrocaDePc = false
            }
        }
    }

    /** Push `companion_estado_rede`: atualiza Workspaces, somente leitura, PCs e tema sem reconectar. */
    private suspend fun processarEstadoRede(q: QuadroRpc.CompanionEstadoRede) {
        val leituraAntes = somenteLeitura.value
        val autorizadosAntes = _workspacesAutorizados.value
        Tema.nativoPorSlug(q.temaAtivo)?.let { temaDesktop.value = it }
        somenteLeitura.value = q.somenteLeitura
        publicarPares(q.paresRede, conexao.value?.mandatario?.deviceId)
        val trocou = reconciliarWorkspaces(q.bancadasAutorizadas, q.escoposDetalhe)
        if (workspaceId.isEmpty()) return
        // O recarregamento pede resposta ao PC: não pode rodar dentro do laço que as recebe.
        if (trocou) {
            escopoRepo.launch { seguro("workspace_trocar_erro") { carregarWorkspaceAtivo() } }
        } else if (q.somenteLeitura != leituraAntes || q.bancadasAutorizadas != autorizadosAntes) {
            escopoRepo.launch {
                seguro("conversa_listar_erro") { atualizarConversas() }
                seguro("mesas_listar_erro") { atualizarMesas() }
            }
        }
    }

    /** Seleciona e assina o streaming de uma conversa específica. */
    suspend fun assinarConversa(conversaUuid: String) {
        _conversaAtiva.value = conversaUuid
        descartarOutrasConversas(conversaUuid)
        synchronized(travaFila) { publicarFila(conversaUuid) }
        enviarAssinatura(workspaceId, conversaUuid)
    }

    private suspend fun garantirAssinatura(conversa: String) {
        enviarAssinatura(workspaceId, conversa, forcarFoto = false)
    }

    /** Pede um snapshot completo para recuperar o fio aberto. */
    suspend fun forcarReassinarConversaAtiva(): Boolean {
        val ativa = _conversaAtiva.value ?: return true
        return enviarAssinatura(workspaceId, ativa)
    }

    private fun invalidarAssinatura() {
        assinatura?.monitor?.cancel()
        assinatura = null
    }

    private fun assinaturaAtual(pedido: Assinatura): Boolean =
        assinatura === pedido && pedido.epoca == epocaConexao.get() && pedido.workspace == workspaceId &&
            pedido.conversa == _conversaAtiva.value && helloConfirmado.value

    private suspend fun enviarAssinatura(workspace: String, conversa: String, forcarFoto: Boolean = true): Boolean =
        travaAssinatura.withLock {
            val pedido = synchronized(travaWorkspace) {
                if (workspace.isEmpty() || workspace != workspaceId || _conversaAtiva.value != conversa ||
                    !helloConfirmado.value
                ) return@withLock false
                val anterior = assinatura
                if (!forcarFoto && anterior?.conversa == conversa &&
                    (anterior.confirmada || anterior.aguardandoFoto && anterior.monitor?.isActive == true)
                ) return@withLock true
                invalidarAssinatura()
                Assinatura(workspace, conversa, epocaConexao.get()).also { assinatura = it } to anterior
            }
            val (atual, anterior) = pedido
            if (anterior != null && anterior.conversa != conversa) {
                enviar(QuadroRpc.ConversaDesassinar(workspace, anterior.conversa))
            }
            val enviada = pedirFoto(atual)
            synchronized(travaWorkspace) {
                if (assinaturaAtual(atual)) {
                    atual.monitor = escopoRepo.launch { acompanharPrimeiraFoto(atual, enviada) }
                }
            }
            enviada
        }

    private suspend fun pedirFoto(pedido: Assinatura): Boolean {
        if (!synchronized(travaWorkspace) { assinaturaAtual(pedido) }) return false
        registrarLogCompanion("assinatura", "estado=pedindo_foto epoca=${pedido.epoca}")
        val enviou = seguroBool("conversa_assinar_erro") {
            withTimeoutOrNull(prazoPrimeiraFotoMs) {
                enviar(QuadroRpc.ConversaAssinar(pedido.workspace, pedido.conversa, ultimoEvento = null))
            } == true
        }
        synchronized(travaWorkspace) { pedido.aguardandoFoto = enviou }
        return enviou
    }

    private suspend fun acompanharPrimeiraFoto(pedido: Assinatura, primeiraEnviada: Boolean) {
        var enviada = primeiraEnviada
        try {
            for (tentativa in 1..3) {
                val foto = synchronized(travaWorkspace) {
                    if (!assinaturaAtual(pedido) || pedido.confirmada) return
                    pedido.primeiraFoto
                }
                if (enviada && withTimeoutOrNull(prazoPrimeiraFotoMs) { foto.await() } == true) return
                registrarLogCompanion("assinatura", "estado=foto_ausente epoca=${pedido.epoca} tentativa=$tentativa", falha = true)
                if (tentativa == 3) break
                delay(250L * tentativa)
                enviada = travaAssinatura.withLock {
                    synchronized(travaWorkspace) {
                        if (!assinaturaAtual(pedido) || pedido.confirmada) return
                        pedido.primeiraFoto = CompletableDeferred()
                    }
                    pedirFoto(pedido)
                }
            }
            synchronized(travaWorkspace) {
                if (assinaturaAtual(pedido) && !pedido.confirmada) {
                    registrarErro("conversa_assinar_erro", "Não foi possível atualizar a conversa pela Rede Pessoal.")
                }
            }
        } finally {
            synchronized(travaWorkspace) {
                if (assinatura === pedido) pedido.monitor = null
            }
        }
    }

    override suspend fun sincronizarAoVoltarAoPrimeiroPlano() {
        sincronizarListas(primeiroPlano = true)
    }

    override suspend fun atualizarListasEmSegundoPlano() {
        sincronizarListas(primeiroPlano = false)
    }

    private suspend fun sincronizarListas(primeiroPlano: Boolean) = travaListas.withLock {
        if (desconectadoManualmente) return@withLock
        if (!ponte.estaConectado()) {
            recuperarCanal("transporte_inativo", primeiroPlano)
            return@withLock
        }
        if (!helloConfirmado.value) {
            recuperarCanal("sessao_invalida", primeiroPlano)
            return@withLock
        }
        if (workspaceId.isEmpty()) return@withLock
        val epoca = epocaConexao.get()
        val workspace = workspaceId
        val conversasOk = seguroBool("conversa_listar_erro") { carregarConversasComStatus() }
        if (epoca != epocaConexao.get() || workspace != workspaceId) return@withLock
        val mesasOk = seguroBool("mesas_listar_erro") { atualizarMesasComStatus() }
        if (epoca != epocaConexao.get() || workspace != workspaceId) return@withLock

        val quadros = quadrosRecebidos.get()
        val recebeuQuadros = quadros != quadrosNaUltimaValidacao
        if (epocaValidacao != epoca) {
            epocaValidacao = epoca
            ciclosSemRespostaRpc = 0
        }
        quadrosNaUltimaValidacao = quadros
        ciclosSemRespostaRpc = if (conversasOk || mesasOk || recebeuQuadros) 0 else ciclosSemRespostaRpc + 1
        if (!ponte.estaConectado() || ciclosSemRespostaRpc >= 2) {
            recuperarCanal("validacao_rpc", primeiroPlano)
            return@withLock
        }
        _conversaAtiva.value?.let { conversa ->
            enviarAssinatura(workspace, conversa, forcarFoto = primeiroPlano)
            if (primeiroPlano) seguro("conversa_plano_erro") { atualizarPlano(conversa) }
        }
        if (primeiroPlano) _gatilhoRefreshDocumento.update { it + 1L }
    }

    private fun recuperarCanal(motivo: String, imediata: Boolean) {
        if (emTrocaDePc || desconectadoManualmente || travaReconexao.isLocked) return
        invalidarSessao(motivo)
        agendarReconexaoAutomatica(rotaPreferida(), imediata)
    }

    suspend fun atualizarConversas(): List<ConversaResumo> {
        _carregandoConversas.value = true
        try {
            carregarConversasComStatus()
            return conversas.value
        } finally {
            _carregandoConversas.value = false
        }
    }

    private suspend fun carregarConversasComStatus(): Boolean {
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaListarResp>(
                reqId,
                QuadroRpc.ConversaListarReq(reqId, workspaceId),
                mutante = false,
            ) ?: return false
        if (!resp.ok) {
            registrarErro("conversa_listar_erro", resp.erro ?: "falha ao listar")
            return true
        }
        resp.conversas.forEach { geracoesPorConversa[it.conversaUuid] = it.mandatarioGeracao }
        // o agente aprendido no `foto`/`meta` sobrevive a uma lista que ainda não o traz
        val anteriores = conversas.value.associate { it.id to it.agente }
        val lista =
            resp.conversas.map { w ->
                val m = w.paraModelo()
                if (m.agente == null) m.copy(agente = anteriores[m.id]) else m
            }
        conversas.value = lista
        // Sincroniza o turno com o servidor após reconexão (sem envio em voo, o `ok` pode atrasar).
        val emR = emResposta.value
        if (emR != null && lista.any { it.id == emR && !it.emAndamento } && !envioEmVoo) {
            emResposta.value = null
        }
        // Nunca sobrescreve a conversa aberta ou assinada (ex.: aba ou histórico fora da lista de ativas).
        if (_conversaAtiva.value == null) {
            _conversaAtiva.value = lista.firstOrNull()?.id
            _conversaAtiva.value?.let { conversa -> synchronized(travaFila) { publicarFila(conversa) } }
        }
        return true
    }

    suspend fun atualizarPlano(conversaUuid: String) {
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaPlanoResp>(
                reqId,
                QuadroRpc.ConversaPlanoReq(reqId, workspaceId, conversaUuid),
                mutante = false,
            ) ?: return
        if (_conversaAtiva.value != null && _conversaAtiva.value != conversaUuid) return
        if (resp.ok) {
            if (resp.plano.isNotEmpty() || plano.value.isEmpty()) {
                plano.value = resp.plano.map { it.paraModelo() }
            }
            if (!equipeDoStreaming) {
                tarefasEquipe = resp.tarefas.map { it.paraModelo() }
                publicarTarefasCombinadas()
            }
        }
    }

    private fun limparTarefas() {
        equipeDoStreaming = false
        tarefasEquipe = emptyList()
        esperasEstado = emptyList()
        tarefas.value = emptyList()
    }

    /**
     * Esperas do estado + equipe, na ordem do desktop: ativas primeiro (esperando, rodando, fila) e as
     * concluídas depois, a mais recente no topo (o desktop manda a equipe da mais antiga para a mais nova).
     */
    private fun publicarTarefasCombinadas() {
        val todas = esperasEstado + tarefasEquipe
        val ativas =
            todas.filterNot { it.concluida }.sortedBy {
                when (it.estado) {
                    "esperando" -> 0
                    "rodando" -> 1
                    "fila" -> 2
                    else -> 3
                }
            }
        tarefas.value = ativas + todas.filter { it.concluida }.asReversed()
    }

    /**
     * `estado` do quadro. O desktop (`Quadro::resumo()` e o delta `meta`) manda na RAIZ; o formato antigo
     * aninhava em `conversa.estado`. Os dois são aceitos.
     */
    private fun estadoDoQuadro(obj: JSONObject): JSONObject? =
        obj.optJSONObject("estado") ?: obj.optJSONObject("conversa")?.optJSONObject("estado")

    /** `estado.plano.itens` (snapshot `tudo` e delta `meta`). */
    private fun atualizarPlanoDoEstado(obj: JSONObject) {
        val planoObj = estadoDoQuadro(obj)?.optJSONObject("plano") ?: return
        val itens = planoObj.optJSONArray("itens") ?: JSONArray()
        plano.value =
            (0 until itens.length()).mapNotNull { i ->
                val item = itens.optJSONObject(i) ?: return@mapNotNull null
                val titulo = item.optString("texto", item.optString("titulo", "")).trim()
                if (titulo.isEmpty()) return@mapNotNull null
                val st = item.optString("estado", item.optString("status", "")).lowercase()
                PlanoItem(
                    titulo,
                    concluido = st == "feito" || st == "concluido" || st == "done",
                    atual = st == "fazendo" || st == "em_andamento" || st == "in_progress",
                )
            }
    }

    /** `estado.esperas` (CI no GitHub Actions etc.). */
    private fun atualizarEsperasDoEstado(obj: JSONObject) {
        val arr = estadoDoQuadro(obj)?.optJSONArray("esperas") ?: return
        esperasEstado =
            (0 until arr.length()).mapNotNull { i ->
                val e = arr.optJSONObject(i) ?: return@mapNotNull null
                val titulo = e.optString("o_que", "").trim()
                if (titulo.isEmpty()) return@mapNotNull null
                val fim = textoOuNulo(e, "fim")
                val detalhe = textoOuNulo(e, "detalhe")
                val vigiado = e.optBoolean("vigiado", false)
                TarefaOrquestrador(
                    titulo,
                    if (vigiado) "Vigia automático" else "Espera externa",
                    esperaExterna = true,
                    concluida = fim != null,
                    estado = fim ?: "esperando",
                    agora = detalhe ?: if (vigiado) "Acompanhando CI" else null,
                    inicioEm = textoOuNulo(e, "desde"),
                    fimEm = textoOuNulo(e, "terminou_em"),
                    link = textoOuNulo(e, "link"),
                    detalhe = detalhe,
                    ehEsperaDeFora = true,
                    vigiado = vigiado,
                )
            }
        publicarTarefasCombinadas()
    }

    private fun textoOuNulo(o: JSONObject, chave: String): String? =
        if (o.isNull(chave)) null else o.optString(chave, "").trim().ifEmpty { null }

    /** Array `equipe` (snapshot `tudo` e delta `equipe`). */
    private fun atualizarEquipe(obj: JSONObject) {
        val arr = obj.optJSONArray("equipe") ?: return
        tarefasEquipe =
            (0 until arr.length()).mapNotNull { i ->
                val t = arr.optJSONObject(i) ?: return@mapNotNull null
                val titulo = t.optString("tarefa", t.optString("titulo", "")).trim()
                if (titulo.isEmpty()) return@mapNotNull null
                val agente = textoOuNulo(t, "agente")
                val modelo = textoOuNulo(t, "modelo")
                val estado = t.optString("estado", "").lowercase()
                val pede = t.optJSONObject("espera")?.let { textoOuNulo(it, "titulo") }
                TarefaOrquestrador(
                    titulo,
                    modelo ?: NomeAgente.formatar(agente),
                    esperaExterna = estado == "esperando",
                    concluida = estado in ESTADOS_FINAIS,
                    agente = agente,
                    estado = estado.ifEmpty { "rodando" },
                    agora =
                        if (estado == "esperando" && pede != null) "Pede permissão: $pede"
                        else textoOuNulo(t, "agora"),
                    esforco = textoOuNulo(t, "esforco_aplicado") ?: textoOuNulo(t, "esforco"),
                    inicioEm = textoOuNulo(t, "comecou_em"),
                    fimEm = textoOuNulo(t, "terminou_em"),
                    detalhe = textoOuNulo(t, "resultado") ?: textoOuNulo(t, "motivo"),
                    motivoFila = textoOuNulo(t, "motivo_fila"),
                )
            }
        equipeDoStreaming = true
        publicarTarefasCombinadas()
    }

    suspend fun atualizarCanaisSwarm() {
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.SwarmCanaisListarResp>(
                reqId,
                QuadroRpc.SwarmCanaisListarReq(reqId, workspaceId),
                mutante = false,
            ) ?: return
        if (resp.ok) {
            canais.value = resp.canais.map { it.paraModelo() }
        }
    }

    suspend fun carregarMensagensSwarm(canalId: String, aposSeq: Long? = null) {
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.SwarmCanalLerResp>(
                reqId,
                QuadroRpc.SwarmCanalLerReq(reqId, workspaceId, canalId, aposSeq),
                mutante = false,
            ) ?: return
        if (resp.ok) {
            val novas = resp.mensagens.map { it.paraModelo() }
            mensagens.update { atual -> atual.filterNot { it.canal == canalId } + novas }
        }
    }

    override suspend fun abrirConversa(conversa: String) {
        // Antes de qualquer suspensão: listar pasta/abrir arquivo leem a conversa ativa.
        val trocou = _conversaAtiva.value != conversa
        _conversaAtiva.value = conversa
        descartarOutrasConversas(conversa)
        if (trocou) {
            plano.value = emptyList()
            limparTarefas()
            alterados.value = emptyList()
        }
        synchronized(travaFila) { publicarFila(conversa) }
        seguro("conversa_abrir_erro") {
            garantirAssinatura(conversa)
            atualizarPlano(conversa)
        }
    }

    /**
     * Efêmero: só a conversa aberta fica na RAM. Ao trocar, o fio, as mensagens projetadas e o
     * estado de paginação da anterior somem na hora.
     */
    private fun descartarOutrasConversas(manter: String) {
        synchronized(brutosPorConversa) { brutosPorConversa.keys.retainAll { it == manter } }
        eventos.update { atual -> if (atual.all { it.conversa == manter }) atual else atual.filter { it.conversa == manter } }
        if (donoPaginacao != manter) zerarPaginacao()
    }

    private fun zerarPaginacao() {
        donoPaginacao = null
        primeiroSeq = null
        temMaisAnteriores.value = false
        carregandoAnteriores.value = false
        erroAnteriores.value = false
    }

    private fun ehAtual(conversa: String): Boolean = _conversaAtiva.value == conversa

    override suspend fun carregarAnteriores(conversa: String) {
        if (conversa != _conversaAtiva.value || donoPaginacao != conversa) return
        val antesDe = primeiroSeq ?: return
        if (!temMaisAnteriores.value) return
        if (!carregandoAnteriores.compareAndSet(false, true)) return
        erroAnteriores.value = false
        try {
            val reqId = gerarUuid()
            val resp =
                requisitar<QuadroRpc.ConversaHistoricoResp>(
                    reqId,
                    QuadroRpc.ConversaHistoricoReq(reqId, workspaceId, conversa, antesDe, LIMITE_PAGINA),
                    mutante = false,
                )
            if (resp == null) {
                registrarErro("conversa_historico_erro", "sem resposta ao carregar anteriores")
                erroAnteriores.value = true
                return
            }
            if (!resp.ok) {
                registrarErro("conversa_historico_erro", resp.erro ?: "falha ao carregar anteriores")
                erroAnteriores.value = true
                return
            }
            // trocou de conversa durante a espera: a página não pertence mais à RAM
            if (conversa != _conversaAtiva.value || donoPaginacao != conversa) return
            val arr = runCatching { JSONArray(resp.eventosJson) }.getOrNull() ?: JSONArray()
            val menor =
                synchronized(brutosPorConversa) {
                    val mapa = brutosPorConversa.getOrPut(conversa) { TreeMap() }
                    for (k in 0 until arr.length()) {
                        val ev = arr.optJSONObject(k) ?: continue
                        val seq = ev.optInt("seq", -1)
                        if (seq < 0) continue
                        // não pisa num evento mais novo já recebido ao vivo
                        if (!mapa.containsKey(seq)) {
                            val historico = if (ProjecaoConversa.ehPerguntaAberta(ev)) {
                                ev.put("encerrada_na_foto", true)
                            } else ev
                            mapa[seq] = ProjecaoConversa.compactar(historico)
                        }
                    }
                    mapa.firstEntry()?.key
                }
            temMaisAnteriores.value = resp.temMais
            // confia no cursor do servidor: o menor seq do mapa pode ser uma pergunta aberta antiga (seq 0)
            primeiroSeq = resp.primeiroSeq ?: primeiroSeq ?: menor?.toLong()
            reprojetar(conversa)
        } finally {
            carregandoAnteriores.value = false
        }
    }

    override suspend fun recarregarConversas() {
        seguro("conversa_listar_erro") { atualizarConversas() }
        if (!capacidades.value.suportaMesas()) atualizarMesas()
    }

    override suspend fun atualizarSwarm() {
        seguro("swarm_canais_erro") { atualizarCanaisSwarm() }
    }

    override suspend fun abrirCanalSwarm(canal: String) {
        seguro("swarm_canal_erro") { carregarMensagensSwarm(canal) }
    }

    /** Chamadas disparadas pela UI não derrubam o app se o transporte cair no meio. */
    private suspend fun seguro(codigo: String, bloco: suspend () -> Unit) {
        try {
            bloco()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            registrarErro(codigo, e.message ?: "falha de transporte")
        }
    }

    private suspend fun seguroBool(codigo: String, bloco: suspend () -> Boolean): Boolean =
        try {
            bloco()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            registrarErro(codigo, e.message ?: "falha de transporte")
            false
        }

    override suspend fun parearDemo() {
        conectar(RotaRede.LAN)
    }

    override suspend fun reconectar() {
        // Regra de ouro: NUNCA reenviar comandos mutantes pendentes ao reconectar.
        cancelarComandosMutantesPendentes("reconexao_em_curso")
        emResposta.value = null
        limparFilaParaReconexao()
        limparTarefas()
        limparMesasETerminal()
        val atual = conexao.value
        if (atual != null) {
            conexao.value = atual.copy(reconectando = true)
        }
        val rota =
            if (atual?.mandatario?.rota.equals("Tailscale", ignoreCase = true)) RotaRede.TAILSCALE
            else RotaRede.LAN
        conectar(rota)
    }

    override suspend fun mudarTema(tema: Tema) {
        this.tema.value = tema
    }

    override suspend fun responderPergunta(evento: Long, valor: String) {
        val atual = pergunta.value
        if (atual.evento == evento) responderPergunta(atual, valor)
    }

    override suspend fun responderPergunta(cartao: CartaoPergunta, valor: String) {
        val workspace = workspaceId
        val evento = cartao.evento
        val conversaId = cartao.conversa.ifEmpty { _conversaAtiva.value ?: return }
        if (valor.isBlank()) return
        val reqId = gerarUuid()
        val resp =
            enviarComandoMutante(
                requestUuid = reqId,
                conversaUuid = conversaId,
                acao = AcaoConversaWire.Responder(evento, JSONObject.quote(valor.trim())),
            ) ?: return
        if (resp.ok) {
            pergunta.update { p ->
                if (p.evento == evento && p.conversa == conversaId) p.copy(resposta = valor.trim()) else p
            }
            removerPendenciasPorTipoEDestino(TipoPendencia.PERGUNTA, conversaId, evento)
            enviarAssinatura(workspace, conversaId)
        }
    }

    override suspend fun aprovarPermissao(cartao: CartaoPermissao, assinatura: ByteArray?) {
        if (cartao.opcao != null) return
        if (cartao.expiraEm <= agora()) {
            permissao.compareAndSet(cartao, cartao.copy(opcao = "expirada"))
            removerPendenciasPorTipoEDestino(TipoPendencia.PERMISSAO, cartao.conversa, cartao.evento)
            return
        }
        val reqId = cartao.requestUuid.ifEmpty { gerarUuid() }
        val sigV2 = assinatura?.let { AssinaturaPermissaoV2Wire(assinaturaEcdsaDer = it) }
        val resp =
            enviarComandoMutante(
                requestUuid = reqId,
                conversaUuid = cartao.conversa,
                acao =
                    AcaoConversaWire.Permissao(
                        evento = cartao.evento,
                        opcao = "allow_once",
                        sha256Comando = cartao.sha256Comando.lowercase(),
                        expiraEm = cartao.expiraEm,
                    ),
                assinaturaPermissaoV2 = sigV2,
            ) ?: return
        if (resp.ok) {
            permissao.compareAndSet(cartao, cartao.copy(opcao = "allow_once"))
            removerPendenciasPorTipoEDestino(TipoPendencia.PERMISSAO, cartao.conversa, cartao.evento)
        }
    }

    override suspend fun recusarPermissao(cartao: CartaoPermissao) {
        if (cartao.opcao != null) return
        val reqId = cartao.requestUuid.ifEmpty { gerarUuid() }
        val resp =
            enviarComandoMutante(
                requestUuid = reqId,
                conversaUuid = cartao.conversa,
                acao =
                    AcaoConversaWire.Permissao(
                        evento = cartao.evento,
                        opcao = "reject_once",
                        sha256Comando = cartao.sha256Comando.lowercase(),
                        expiraEm = cartao.expiraEm,
                    ),
            ) ?: return
        if (resp.ok) {
            permissao.compareAndSet(cartao, cartao.copy(opcao = "reject_once"))
            removerPendenciasPorTipoEDestino(TipoPendencia.PERMISSAO, cartao.conversa, cartao.evento)
        }
    }

    private fun invalidarSessao(motivo: String) {
        val epoca = synchronized(travaWorkspace) {
            _helloConfirmado.value = false
            invalidarAssinatura()
            helloPendente?.complete(null)
            epocaConexao.incrementAndGet()
        }
        conexao.update { it?.copy(reconectando = true) }
        cancelarComandosMutantesPendentes(motivo)
        pendentes.values.forEach { it.complete(null) }
        registrarLogCompanion("sessao_invalidada", "motivo=$motivo epoca=$epoca")
    }

    private fun limparCapabilities() {
        capacidades.value = null
        _suportaUploadAnexo.value = false
        _suportaDitadoNativoPc.value = false
        _suportaArquivoMidia.value = false
    }

    override fun cancelarUploadAnexos(conversa: String) {
        uploadAtivo?.takeIf { it.first == conversa }?.second?.cancelar()
    }

    override suspend fun enviarMensagem(conversa: String, texto: String, anexos: List<AnexoRascunho>) {
        val textoLimpo = texto.trim()
        if (anexos.isEmpty()) {
            if (textoLimpo.isNotEmpty()) registrarTexto(workspaceId, conversa, textoLimpo)?.let { enviarTexto(it) }
            return
        }
        val lote = ItemFila(0L, textoLimpo, anexos = anexos.toList(), anexosResumo = anexos.map { it.resumo })
        enviarLote(conversa, lote, workspaceId)
    }

    /** O compositor só libera o campo quando a gravação local já terminou. */
    internal fun enfileirarTexto(workspace: String?, conversa: String, texto: String): Boolean {
        val limpo = texto.trim()
        if (workspace == null || limpo.isEmpty() || desconectadoManualmente) return false
        val item = registrarTexto(workspace, conversa, limpo) ?: return false
        escopoRepo.launch(start = CoroutineStart.UNDISPATCHED) { enviarTexto(item) }
        return true
    }

    private fun registrarTexto(workspace: String, conversa: String, texto: String): TextoPendente? =
        try {
            filaTexto.incluir(workspace, conversa, gerarUuid(), texto, agora(), ultimoPcMandatarioId)
        } catch (_: Exception) {
            registrarErro("fila_texto_gravacao", "Não foi possível guardar a mensagem neste celular.")
            null
        }

    private fun alterarTexto(item: TextoPendente, mudar: (TextoPendente) -> TextoPendente?): TextoPendente? {
        val novo = try {
            filaTexto.alterar(item.id, mudar)
        } catch (e: Exception) {
            registrarLogCompanion("fila_texto", "estado=erro_gravacao erro=${e::class.java.simpleName}", falha = true)
            mudar(item)
        }
        synchronized(travaFila) {
            if (item.workspaceId == workspaceId) publicarFila(item.conversaUuid)
        }
        return novo
    }

    private class EnvioTextoBloqueado(motivo: String) : Exception(motivo)

    private suspend fun enviarTexto(item: TextoPendente) {
        val conversa = item.conversaUuid
        val idLocal = item.id
        val geracao = geracaoEnvio.incrementAndGet()
        val jaRespondia = emResposta.value == conversa
        var aceito = false
        var tentativa = item
        var motivo: String? = null
        var mostrouPensando = false
        try {
            if (!helloConfirmado.value || !ponte.estaConectado() || item.workspaceId != workspaceId) {
                throw EnvioTextoBloqueado(AVISO_RECONEXAO)
            }
            if (somenteLeitura.value) throw EnvioTextoBloqueado("Este celular está em somente leitura.")
            if (item.despachada && item.pcAlvoId != ultimoPcMandatarioId) {
                throw EnvioTextoBloqueado("Entrega incerta no par anterior. Volte a esse par para reenviar.")
            }
            val epoca = epocaConexao.get()
            emResposta.value = conversa
            mostrouPensando = true
            envioEmVoo = true
            if (jaRespondia) {
                synchronized(travaFila) {
                    enviosEmVooIds.add(idLocal)
                    filaOtimistaPorConversa.getOrPut(conversa) { mutableListOf() }.add(
                        ItemFila(idLocal, item.texto, pendente = true, requestUuid = item.requestUuid)
                    )
                }
            }
            synchronized(travaFila) { publicarFila(conversa) }
            val resp = enviarComandoMutante(
                item.requestUuid, conversa, AcaoConversaWire.Enviar(texto = item.texto),
                novaChaveAoCorrigirGeracao = !item.despachada,
                prepararEnvio = { uuid ->
                    synchronized(travaWorkspace) {
                        if (!helloConfirmado.value || epocaConexao.get() != epoca || item.workspaceId != workspaceId) {
                            throw EnvioTextoBloqueado(AVISO_RECONEXAO)
                        }
                        if (somenteLeitura.value) throw EnvioTextoBloqueado("Este celular está em somente leitura.")
                        tentativa = filaTexto.alterar(idLocal) {
                            it.copy(requestUuid = uuid, pcAlvoId = ultimoPcMandatarioId, despachada = true, recusada = false)
                        } ?: error("Mensagem descartada.")
                    }
                    registrarLogCompanion("envio_texto", "pedido=${uuid.take(8)} estado=despachando")
                },
            )
            aceito = resp?.ok == true
            if (resp != null && !aceito) {
                // Em um reenvio, uma recusa pré-reserva preserva a chave original, mas erro pós-reserva
                // (`erro_ator`) ou duplicata de falha definitiva queima a chave.
                val recusaDefinitiva =
                    (!item.despachada && !resp.duplicata && resp.codigo != "timeout") ||
                        (resp.duplicata && resp.codigo != null && resp.codigo != "timeout") ||
                        (!resp.duplicata && resp.codigo == "erro_ator")
                if (recusaDefinitiva) {
                    tentativa = filaTexto.alterar(idLocal) { it.copy(despachada = false, recusada = true) } ?: tentativa
                }
                motivo = motivoFalhaEnvio(resp.codigo, resp.erro)
            } else if (resp == null && !tentativa.despachada) {
                motivo = if (somenteLeitura.value) "Este celular está em somente leitura." else AVISO_RECONEXAO
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: EnvioTextoBloqueado) {
            motivo = e.message
            registrarErro("envio_texto_falhou", e.message.orEmpty())
        } catch (_: Exception) {
            if (!tentativa.despachada) motivo = "Não foi possível enviar para a Rede Pessoal."
        } finally {
            if (geracao == geracaoEnvio.get()) {
                envioEmVoo = false
                if (!aceito && !jaRespondia && mostrouPensando && emResposta.value == conversa) emResposta.value = null
            }
            val falha = tentativa.comFalha(motivo)
            synchronized(travaFila) {
                enviosEmVooIds.remove(idLocal)
                if (aceito && filaOtimistaPorConversa[conversa]?.any { it.id == idLocal } == true) {
                    otimistaAguardandoMetaAteMs[idLocal] = relogioMs() + prazoGracaOtimistaMs
                    escopoRepo.launch {
                        delay(prazoGracaOtimistaMs)
                        expirarOtimistaAposPrazo(conversa, idLocal)
                    }
                } else {
                    filaOtimistaPorConversa[conversa]?.removeAll { it.id == idLocal }
                }
            }
            alterarTexto(tentativa) { if (aceito) null else it.comFalha(motivo) }
            synchronized(travaFila) {
                if (item.workspaceId == workspaceId) {
                    reconciliarOtimistasComServidor(conversa)
                    publicarFila(conversa)
                }
            }
            registrarLogCompanion(
                "envio_texto", "pedido=${tentativa.requestUuid.take(8)} estado=${if (aceito) "confirmado" else falha.estado}",
                falha = !aceito,
            )
        }
    }

    private suspend fun enviarLote(conversa: String, item: ItemFila, workspace: String) {
        travaUpload.withLock { enviarMensagemComAnexos(conversa, item, workspace) }
    }

    private suspend fun enviarMensagemComAnexos(conversa: String, item: ItemFila, workspace: String) {
        val reqId = item.requestUuid ?: gerarUuid()
        val geracao = geracaoEnvio.incrementAndGet()
        val idLocal = -geracao
        var jaEstavaRespondendo = emResposta.value == conversa
        var mostrouPensando = false
        var geracaoRemota = geracoesPorConversa[conversa] ?: 0L
        var pc = ultimoPcMandatarioId
        var uploads: List<UploadFinalizadoTransporte> = emptyList()
        var comandoIniciado = false
        var falha: String? = null
        var lote: UploadLoteAnexos? = null
        val resp = try {
            val parAntes = ultimoPcMandatarioId
            check(withTimeoutOrNull(minOf(timeoutMs, 3_000L)) { helloConfirmado.first { it } } == true) {
                AVISO_RECONEXAO
            }
            val epoca = epocaConexao.get()
            pc = ultimoPcMandatarioId
            geracaoRemota = geracoesPorConversa[conversa] ?: 0L
            fun validarConexao() {
                check(workspaceId == workspace && epocaConexao.get() == epoca &&
                    helloConfirmado.value && ponte.estaConectado() && (parAntes == null || parAntes == pc)
                ) { "A conexão com a Rede Pessoal mudou. Toque em Reenviar." }
            }
            fun validarEnvio() {
                validarConexao()
                check(!somenteLeitura.value) { "Este celular está em somente leitura." }
                check(suportaUploadAnexo.value) { AVISO_ANEXOS_INCOMPATIVEIS }
            }
            validarEnvio()
            check(item.requestUuid == null || item.pcUpload == null || item.pcUpload == pc) {
                "Entrega incerta no par anterior. Volte a esse par para reenviar os anexos."
            }
            validarQuantidadeAnexos(item.anexos.size)
            item.anexos.forEach { validarTamanhoAnexo(it.tamanhoBytes, it.nome) }
            val emCurso = UploadLoteAnexos(ponte, workspace, conversa, geracaoRemota, item.anexos, ::validarEnvio, ::validarConexao) {
                _progressoUploadAnexo.value = it
            }
            lote = emCurso
            uploadAtivo = conversa to emCurso
            uploads = if (item.pcUpload == pc && item.geracaoUpload == geracaoRemota &&
                item.uploads.size == item.anexos.size && item.uploads.all { it.expiraEm > agora() }
            ) {
                item.uploads
            } else {
                emCurso.subir()
            }
            validarEnvio()
            emCurso.confirmar()
            jaEstavaRespondendo = emResposta.value == conversa
            if (jaEstavaRespondendo) {
                val otimista = item.copy(
                    id = idLocal, pendente = true, falhou = false, erro = null,
                    anexosResumo = uploads.map { AnexoMensagem(it.nome, it.anexoTipo, it.tamanhoBytes) },
                )
                synchronized(travaFila) {
                    enviosEmVooIds.add(idLocal)
                    filaOtimistaPorConversa.getOrPut(conversa) { mutableListOf() }.add(otimista)
                    publicarFila(conversa)
                }
            }
            emResposta.value = conversa
            mostrouPensando = true
            envioEmVoo = true
            comandoIniciado = true
            registrarLogCompanion("envio_anexos", "pedido=${reqId.take(8)} estado=despachando")
            enviarComandoComAnexos(reqId, workspace, conversa, geracaoRemota, item.texto, uploads)
        } catch (e: CancellationException) {
            if (!comandoIniciado) lote?.limparRemoto()
            enviosEmVooIds.remove(idLocal)
            synchronized(travaFila) {
                filaOtimistaPorConversa[conversa]?.removeAll { it.id == idLocal }
                publicarFila(conversa)
            }
            if (!jaEstavaRespondendo && mostrouPensando && geracao == geracaoEnvio.get() && emResposta.value == conversa) {
                emResposta.value = null
            }
            throw e
        } catch (e: Exception) {
            if (lote?.foiCancelado() == true) {
                lote.limparRemoto()
                throw EnvioAnexosCancelado()
            }
            val codigo = (e as? ErroTransporte)?.codigoServidor
            if (workspace == workspaceId && (codigo == CODIGO_GERACAO_DIVERGENTE || codigo == CODIGO_NAO_EH_MANDATARIO)) {
                seguro("conversa_listar_erro") {
                    resolverGeracaoDivergente(
                        conversa, geracaoRemota, QuadroRpc.ConversaCmdResp(reqId, ok = false, erro = e.message, codigo = codigo),
                    )
                }
            }
            falha = e.message ?: "Não foi possível enviar os anexos."
            null
        } finally {
            if (geracao == geracaoEnvio.get()) envioEmVoo = false
            uploadAtivo = null
            _progressoUploadAnexo.value = null
        }
        registrarLogCompanion(
            "envio_anexos",
            "pedido=${reqId.take(8)} estado=${when {
                resp?.ok == true -> "confirmado"
                comandoIniciado && resp == null -> "entrega_incerta"
                else -> "nao_enviado"
            }}",
            falha = resp?.ok != true,
        )
        // Sem resposta ao comando, o lote pode ter sido aceito. Repete a mesma requisição no reenvio.
        val entregaIncerta = comandoIniciado && resp == null
        if ((!entregaIncerta && resp?.ok != true) || resp?.duplicata == true) lote?.limparRemoto()
        if (resp == null || !resp.ok) {
            enviosEmVooIds.remove(idLocal)
            otimistaAguardandoMetaAteMs.remove(idLocal)
            val foiCancelado = canceladosLocais.remove(idLocal)
            val motivo =
                if (resp != null) motivoFalhaEnvio(resp.codigo, resp.erro)
                else falha ?: _ultimoErroRpc.value?.mensagem ?: "Não foi possível enviar para a Rede Pessoal."
            synchronized(travaFila) {
                filaOtimistaPorConversa[conversa]?.removeAll { it.id == idLocal }
                if (!foiCancelado && !desconectadoManualmente) {
                    val falhos = filaFalhaPorConversa.getOrPut(workspace to conversa) { mutableListOf() }
                    falhos += item.copy(
                        id = idLocal,
                        pendente = false,
                        falhou = true,
                        erro = motivo,
                        requestUuid = reqId.takeIf { resp == null },
                        uploads = when {
                            entregaIncerta -> uploads
                            !comandoIniciado && lote == null -> item.uploads
                            else -> emptyList()
                        },
                        pcUpload = if (comandoIniciado) pc else item.pcUpload,
                        geracaoUpload = if (comandoIniciado) geracaoRemota else item.geracaoUpload,
                    )
                }
                publicarFila(conversa)
            }
            // se o agente já respondia, falhar o enfileiramento não parou o turno em curso
            if (!jaEstavaRespondendo && mostrouPensando &&
                geracao == geracaoEnvio.get() && emResposta.value == conversa
            ) {
                emResposta.value = null
            }
            if (foiCancelado || desconectadoManualmente) limparArquivos(item.anexos)
        } else {
            limparArquivos(item.anexos)
            canceladosLocais.remove(idLocal)
            var agendarExpiracao = false
            synchronized(travaFila) {
                if (jaEstavaRespondendo) {
                    // Transição atômica de "em voo" para "prazo de graça aguardando meta novo":
                    // impede que `ok=true` antes do `meta()` novo (ou um `meta` stale com fila=[])
                    // apague o item otimista antes da confirmação real da fila pelo servidor.
                    if (filaOtimistaPorConversa[conversa]?.any { it.id == idLocal } == true) {
                        otimistaAguardandoMetaAteMs[idLocal] = relogioMs() + prazoGracaOtimistaMs
                    }
                    enviosEmVooIds.remove(idLocal)
                    reconciliarOtimistasComServidor(conversa)
                    agendarExpiracao = otimistaAguardandoMetaAteMs.containsKey(idLocal)
                    publicarFila(conversa)
                } else {
                    enviosEmVooIds.remove(idLocal)
                }
            }
            if (agendarExpiracao) {
                escopoRepo.launch {
                    delay(prazoGracaOtimistaMs)
                    expirarOtimistaAposPrazo(conversa, idLocal)
                }
            }
        }
    }

    private suspend fun limparArquivos(anexos: List<AnexoRascunho>) {
        if (anexos.isNotEmpty()) withContext(NonCancellable + Dispatchers.IO) {
            anexos.forEach { it.limparArquivos() }
        }
    }

    private suspend fun enviarComandoComAnexos(
        requestUuid: String,
        workspace: String,
        conversa: String,
        geracao: Long,
        texto: String,
        uploads: List<UploadFinalizadoTransporte>,
    ): QuadroRpc.ConversaCmdResp? {
        val acao = AcaoConversaWire.Enviar(texto, uploads.map { it.uploadId })
        val quadro = QuadroRpc.ConversaCmd(requestUuid, workspace, conversa, geracao, acao)
        val resp = requisitar<QuadroRpc.ConversaCmdResp>(requestUuid, quadro, mutante = true)
        if (resp != null && !resp.ok &&
            (resp.codigo == CODIGO_NAO_EH_MANDATARIO || resp.codigo == CODIGO_GERACAO_DIVERGENTE)
        ) {
            tratarRedirecionamentoMandatario(conversa, resp)
        }
        return resp
    }

    private fun expirarOtimistaAposPrazo(conversa: String, idLocal: Long) {
        synchronized(travaFila) {
            val prazo = otimistaAguardandoMetaAteMs[idLocal] ?: return
            if (relogioMs() < prazo) return
            otimistaAguardandoMetaAteMs.remove(idLocal)
            val otimistas = filaOtimistaPorConversa[conversa] ?: return
            if (otimistas.removeAll { it.id == idLocal }) {
                if (otimistas.isEmpty()) filaOtimistaPorConversa.remove(conversa)
                publicarFila(conversa)
            }
        }
    }

    /** Se a mensagem virou turno imediato no servidor (evento `usuario`), limpa o otimista sem esperar o prazo. */
    private fun chaveMensagem(texto: String, anexos: List<AnexoMensagem>) =
        texto.trim() to anexos.map { it.nome }

    private fun chaveMensagem(item: ItemFila) =
        chaveMensagem(if (item.anexosResumo.isNotEmpty()) item.textoReal else item.texto, item.anexosResumo)

    private fun reconciliarOtimistaPorEventoUsuario(conversa: String, evento: JSONObject) {
        val chave = chaveMensagem(evento.optString("texto", ""), ProjecaoConversa.anexosDoUsuario(evento))
        if (chave.first.isEmpty() && chave.second.isEmpty()) return
        synchronized(travaFila) {
            val otimistas = filaOtimistaPorConversa[conversa] ?: return
            val idx = otimistas.indexOfFirst {
                (it.id !in enviosEmVooIds || it.anexosResumo.isNotEmpty()) && chaveMensagem(it) == chave
            }
            if (idx >= 0) {
                val removido = otimistas.removeAt(idx)
                otimistaAguardandoMetaAteMs.remove(removido.id)
                if (otimistas.isEmpty()) filaOtimistaPorConversa.remove(conversa)
                publicarFila(conversa)
            }
        }
    }

    override suspend fun reenviarItemFalho(conversa: String, id: Long) {
        val workspace = workspaceId
        val texto = filaTexto.listar(workspace, conversa).firstOrNull { it.id == id }
        if (texto != null) {
            var iniciou = false
            val tentativa = alterarTexto(texto) {
                if (it.estado == EstadoTextoPendente.ENVIANDO) it
                else {
                    iniciou = true
                    // Uma recusa definitiva pode ter sido gravada no servidor com a chave antiga.
                    it.copy(
                        estado = EstadoTextoPendente.ENVIANDO,
                        motivo = null,
                        requestUuid = if (it.recusada) gerarUuid() else it.requestUuid,
                        recusada = false,
                    )
                }
            }
            if (iniciou && tentativa != null) {
                registrarLogCompanion("reenvio_texto", "pedido=${tentativa.requestUuid.take(8)} estado=inicio")
                enviarTexto(tentativa)
            }
            return
        }
        val chave = workspace to conversa
        val item = synchronized(travaFila) {
            val falhos = filaFalhaPorConversa[chave] ?: return
            val encontrado = falhos.firstOrNull { it.id == id && it.falhou } ?: return
            falhos.remove(encontrado)
            publicarFila(conversa)
            encontrado
        }
        val tentativa = item.copy(requestUuid = item.requestUuid ?: gerarUuid())
        registrarLogCompanion("reenvio_anexos", "pedido=${tentativa.requestUuid?.take(8)} estado=inicio")
        try {
            enviarLote(conversa, tentativa, workspace)
        } catch (e: CancellationException) {
            synchronized(travaFila) {
                if (!desconectadoManualmente) {
                    filaFalhaPorConversa.getOrPut(chave) { mutableListOf() }.add(tentativa.copy(uploads = emptyList()))
                }
                publicarFila(conversa)
            }
            throw e
        }
    }

    override suspend fun tirarDaFila(conversa: String, id: Long) {
        if (id <= 0L) {
            val texto = filaTexto.listar(workspaceId, conversa).firstOrNull { it.id == id }
            if (texto != null) {
                alterarTexto(texto) { if (it.estado == EstadoTextoPendente.ENVIANDO) it else null }
                return
            }
            // Item local (otimista em voo ou que falhou): remove imediatamente.
            if (enviosEmVooIds.remove(id)) canceladosLocais.add(id)
            otimistaAguardandoMetaAteMs.remove(id)
            val descartado = synchronized(travaFila) {
                filaOtimistaPorConversa[conversa]?.removeAll { it.id == id }
                val falhos = filaFalhaPorConversa[workspaceId to conversa]
                val item = falhos?.firstOrNull { it.id == id }
                if (item != null) falhos.remove(item)
                publicarFila(conversa)
                item
            }
            limparArquivos(descartado?.anexos.orEmpty())
            if (descartado != null && descartado.uploads.isNotEmpty() &&
                helloConfirmado.value && suportaUploadAnexo.value && descartado.pcUpload == ultimoPcMandatarioId
            ) {
                val epoca = epocaConexao.get()
                withContext(Dispatchers.IO) {
                    for (upload in descartado.uploads) {
                        if (!suportaUploadAnexo.value || epocaConexao.get() != epoca) break
                        runCatching { ponte.cancelarUploadAnexo(upload.uploadId) }
                    }
                }
            }
            return
        }
        val item =
            synchronized(travaFila) {
                val atual = filaServidorPorConversa[conversa].orEmpty()
                val encontrado = atual.firstOrNull { it.id == id }
                filaServidorPorConversa[conversa] = atual.filterNot { it.id == id }
                publicarFila(conversa)
                encontrado
            }
        val resp =
            enviarComandoMutante(
                requestUuid = gerarUuid(),
                conversaUuid = conversa,
                acao = AcaoConversaWire.TirarDaFila(id),
            )
        if ((resp == null || !resp.ok) && item != null && ehAtual(conversa)) {
            synchronized(travaFila) {
                val atual = filaServidorPorConversa[conversa].orEmpty()
                if (atual.none { it.id == id }) {
                    filaServidorPorConversa[conversa] = (atual + item).sortedBy { it.id }
                    publicarFila(conversa)
                }
            }
        }
    }

    private fun limparFilaParaReconexao() {
        synchronized(travaFila) {
            filaServidorPorConversa.clear()
            filaOtimistaPorConversa.clear()
            enviosEmVooIds.clear()
            otimistaAguardandoMetaAteMs.clear()
            val ativa = _conversaAtiva.value
            if (ativa != null) publicarFila(ativa) else fila.value = emptyList()
        }
    }

    /** Deve ser chamado com [travaFila] adquirido. */
    private fun reconciliarOtimistasComServidor(conversa: String) {
        val otimistas = filaOtimistaPorConversa[conversa] ?: return
        if (otimistas.isEmpty()) return
        val servidor = filaServidorPorConversa[conversa].orEmpty()
        val disponiveis = HashMap<Pair<String, List<String>>, Int>()
        servidor.forEach { item ->
            val chave = chaveMensagem(item)
            disponiveis[chave] = (disponiveis[chave] ?: 0) + 1
        }
        val agoraMs = relogioMs()
        val iter = otimistas.iterator()
        while (iter.hasNext()) {
            val ot = iter.next()
            val chave = chaveMensagem(ot)
            val qtd = disponiveis[chave] ?: 0
            if (qtd > 0) {
                disponiveis[chave] = qtd - 1
                otimistaAguardandoMetaAteMs.remove(ot.id)
                iter.remove()
            } else {
                val emVoo = ot.id in enviosEmVooIds
                val prazo = otimistaAguardandoMetaAteMs[ot.id]
                val dentroDaGraca = prazo != null && agoraMs < prazo
                if (!emVoo && !dentroDaGraca) {
                    // Prazo de graça encerrado sem item na fila do servidor (ex.: virou turno imediato).
                    otimistaAguardandoMetaAteMs.remove(ot.id)
                    iter.remove()
                }
            }
        }
        if (otimistas.isEmpty()) filaOtimistaPorConversa.remove(conversa)
    }

    /** Deve ser chamado com [travaFila] adquirido. */
    private fun publicarFila(conversa: String) {
        if (!ehAtual(conversa)) return
        val servidor = filaServidorPorConversa[conversa].orEmpty()
        val otimistas = filaOtimistaPorConversa[conversa].orEmpty()
        val falhos = filaFalhaPorConversa[workspaceId to conversa].orEmpty()
        val disponiveis = HashMap<Pair<String, List<String>>, Int>()
        servidor.forEach { item ->
            val chave = chaveMensagem(item)
            disponiveis[chave] = (disponiveis[chave] ?: 0) + 1
        }
        val otimistasVisiveis =
            otimistas.filter { ot ->
                val chave = chaveMensagem(ot)
                val qtd = disponiveis[chave] ?: 0
                if (qtd > 0) {
                    disponiveis[chave] = qtd - 1
                    false
                } else {
                    true
                }
            }
        val pendentesTexto = filaTexto.listar(workspaceId, conversa).mapNotNull {
            val enviando = it.estado == EstadoTextoPendente.ENVIANDO
            if (enviando && otimistas.any { ot -> ot.id == it.id }) null
            else ItemFila(
                it.id, it.texto, pendente = enviando, falhou = !enviando, erro = it.motivo,
                requestUuid = it.requestUuid,
            )
        }
        fila.value = servidor + otimistasVisiveis + pendentesTexto + falhos
    }

    private fun motivoFalhaEnvio(codigo: String?, erro: String?): String =
        when (codigo) {
            CODIGO_NAO_EH_MANDATARIO -> erro?.takeIf { it.isNotBlank() } ?: "Outro par da Rede Pessoal assumiu a conversa."
            CODIGO_GERACAO_DIVERGENTE -> "A conversa mudou na Rede Pessoal. Toque em Reenviar."
            "somente_leitura" -> "Este celular está em somente leitura."
            else -> erro?.takeIf { it.isNotBlank() } ?: "A Rede Pessoal recusou o envio."
        }

    private fun rotuloAnexoFila(obj: JSONObject): String {
        val anexos = obj.optJSONArray("anexos")
        if (anexos != null && anexos.length() > 0) {
            val nomes =
                (0 until anexos.length()).mapNotNull { i ->
                    anexos.optJSONObject(i)?.optString("nome", "")?.trim()?.takeIf { it.isNotEmpty() }
                }
            if (nomes.isNotEmpty()) return "📎 ${nomes.joinToString(", ")}"
        }
        val refs = obj.optJSONArray("referencias")
        if (refs != null && refs.length() > 0) return "(referência)"
        return "(anexo)"
    }

    /**
     * `fila` na raiz (`tudo`) ou em `meta`; ausente = não mexe. Faz MERGE preservando itens
     * otimistas ainda em voo (`pendente`) e itens que falharam (`falhou`), além de aceitar itens
     * que contenham apenas anexos ou referências.
     */
    private fun atualizarFila(conversa: String, obj: JSONObject) {
        if (!ehAtual(conversa)) return
        val arr =
            when {
                obj.has("fila") -> obj.optJSONArray("fila")
                else -> obj.optJSONObject("meta")?.takeIf { it.has("fila") }?.optJSONArray("fila")
            } ?: return
        val itens = mutableListOf<ItemFila>()
        for (i in 0 until arr.length()) {
            val f = arr.optJSONObject(i) ?: continue
            val id = f.optLong("id", 0L)
            val textoBruto = f.optString("texto", "")
            val retorno = if (f.isNull("retorno")) "" else f.optString("retorno", "")
            if (f.optBoolean("oculto", false) || retorno.isNotEmpty() || id <= 0L) continue
            val temAnexoOuRef =
                (f.optJSONArray("anexos")?.length() ?: 0) > 0 ||
                    (f.optJSONArray("anexos_uuids")?.length() ?: 0) > 0 ||
                    (f.optJSONArray("referencias")?.length() ?: 0) > 0
            val texto =
                when {
                    textoBruto.isNotBlank() -> textoBruto
                    temAnexoOuRef -> rotuloAnexoFila(f)
                    else -> continue
                }
            itens.add(ItemFila(id, texto, anexosResumo = ProjecaoConversa.anexosDoUsuario(f), textoReal = textoBruto))
        }
        synchronized(travaFila) {
            filaServidorPorConversa[conversa] = itens
            reconciliarOtimistasComServidor(conversa)
            publicarFila(conversa)
        }
    }

    override suspend fun pararTurno(conversa: String) {
        val reqId = gerarUuid()
        val resp =
            enviarComandoMutante(
                requestUuid = reqId,
                conversaUuid = conversa,
                acao = AcaoConversaWire.Parar,
            ) ?: return
        if (resp.ok && emResposta.value == conversa) {
            emResposta.value = null
        }
    }

    override suspend fun listarPasta(caminho: String): List<EntradaPastaTrabalho> {
        if (caminho.isNotEmpty() && !caminhoRelativoSeguro(caminho)) return emptyList()
        val conversaId = conversaAtualParaPastaTrabalho() ?: return emptyList()
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaExplorarResp>(
                reqId,
                QuadroRpc.ConversaExplorarReq(reqId, workspaceId, conversaId, caminho),
                mutante = false,
            ) ?: return emptyList()
        if (!resp.ok) return emptyList()
        if (caminho.isEmpty() && conversaId == _conversaAtiva.value) {
            alterados.value = resp.alterados.map { it.paraModelo() }
        }
        return resp.entradas.map { it.paraModelo() }
    }

    override suspend fun abrirArquivo(caminho: String): EntradaPastaTrabalho? =
        abrirArquivo(caminho = caminho, origem = ORIGEM_PASTA_TRABALHO)

    override suspend fun abrirArquivo(
        caminho: String,
        origem: String,
        caminhoCitado: String?,
        abaId: String?,
        documentoCodigo: String?,
        permitirFallbackP0: Boolean,
        aoProgredir: ((Float) -> Unit)?,
    ): EntradaPastaTrabalho? {
        val suportaMidia = _suportaArquivoMidia.value
        val reqId = gerarUuid()
        val requisicao =
            montarRequisicaoAbrirArquivo(
                reqId = reqId,
                caminho = caminho,
                origem = origem,
                caminhoCitado = caminhoCitado,
                abaId = abaId,
                documentoCodigo = documentoCodigo,
                suportaMidia = suportaMidia,
            ) ?: return null
        val resp =
            requisitar<QuadroRpc.ConversaArquivoAbrirResp>(
                reqId,
                requisicao,
                mutante = false,
            ) ?: return null
        if (!resp.ok) return null
        resp.diff?.let {
            val modelo = it.paraModelo()
            diffsCache[resp.caminhoRelativo] = modelo
            if (caminho.isNotBlank()) diffsCache[caminho] = modelo
        }
        val caminhoFinal = resp.caminhoRelativo.ifBlank { caminho }
        val mimeResolvido = resp.mime ?: TipoArquivoMidia.mimeResolvido(null, caminhoFinal)
        val tamanhoTexto =
            resp.tamanho.ifBlank {
                resp.tamanhoBytes?.let { formatarTamanhoAnexo(it) }.orEmpty()
            }

        // 1) Conteúdo texto inline pronto
        if (resp.conteudo != null) {
            return EntradaPastaTrabalho(
                caminho = caminhoFinal,
                pasta = false,
                tamanho = tamanhoTexto,
                conteudo = resp.conteudo,
                mime = mimeResolvido,
                tamanhoBytes = resp.tamanhoBytes ?: resp.conteudo.toByteArray(Charsets.UTF_8).size.toLong(),
            )
        }

        // 2) Conteúdo binário/imagem inline em Base64 (até 2 MiB)
        if (resp.dadosB64 != null) {
            val raw = runCatching { Base64.getDecoder().decode(resp.dadosB64) }.getOrNull() ?: return null
            val ehTexto = TipoArquivoMidia.ehTextoOuSvg(mimeResolvido, caminhoFinal)
            val texto = if (ehTexto) String(raw, Charsets.UTF_8) else ""
            val imagemLista =
                if (!ehTexto && TipoArquivoMidia.ehImagemRaster(mimeResolvido, caminhoFinal) && raw.size <= LIMITE_LISTA_BYTE_LEGADO) {
                    raw.toList()
                } else {
                    null
                }
            return EntradaPastaTrabalho(
                caminho = caminhoFinal,
                pasta = false,
                tamanho = tamanhoTexto.ifBlank { formatarTamanhoAnexo(raw.size.toLong()) },
                conteudo = texto,
                imagem = imagemLista,
                mime = mimeResolvido,
                tamanhoBytes = resp.tamanhoBytes ?: raw.size.toLong(),
                dadosBytes = raw,
            )
        }

        // 3) Fallback automático P0 (arquivos > 64 KiB em servidores antigos ou > 2 MiB até 64 MiB).
        // Quando desativado (ex.: miniaturas automáticas do chat), arquivos grandes não disparam P0.
        if (!permitirFallbackP0 && (resp.tamanhoBytes ?: 0L) > 0L) {
            return null
        }
        val descritor = montarDescritorP0(resp)
        if (descritor != null && (resp.tamanhoBytes ?: 0L) > 0L) {
            val chaveCache = chaveCacheArquivoP0(resp.transferenciaId, caminhoFinal)
            val progredir: (Float) -> Unit = { p -> aoProgredir?.invoke(p.coerceIn(0f, 1f)) }
            val bytes = baixarViaP0ComFallback(chaveCache, descritor, progredir) ?: return null
            val arquivoLocal =
                diretorioCacheP0?.let { pasta ->
                    withContext(Dispatchers.IO) {
                        pasta.mkdirs()
                        TipoArquivoMidia.podarCacheP0Antigos(pasta)
                        val destino = TipoArquivoMidia.arquivoCacheP0(pasta, chaveCache)
                        if (!destino.exists() || destino.length() != bytes.size.toLong()) {
                            destino.writeBytes(bytes)
                        }
                        destino
                    }
                }
            val ehTexto = TipoArquivoMidia.ehTextoOuSvg(mimeResolvido, caminhoFinal)
            val texto =
                if (ehTexto && bytes.size <= LIMITE_TEXTO_MEMORIA_BYTES) {
                    String(bytes, Charsets.UTF_8)
                } else {
                    ""
                }
            return EntradaPastaTrabalho(
                caminho = caminhoFinal,
                pasta = false,
                tamanho = tamanhoTexto.ifBlank { formatarTamanhoAnexo(bytes.size.toLong()) },
                conteudo = texto,
                mime = mimeResolvido,
                tamanhoBytes = resp.tamanhoBytes ?: bytes.size.toLong(),
                arquivoLocalCache = arquivoLocal,
                // Se já está salvo no cache em disco, evita duplicar arquivos grandes em RAM.
                dadosBytes = if (arquivoLocal == null) bytes else null,
                transferenciaId = resp.transferenciaId,
            )
        }

        // 4) Arquivo vazio (0 bytes) ou resposta sem payload nem descritor
        return EntradaPastaTrabalho(
            caminho = caminhoFinal,
            pasta = false,
            tamanho = tamanhoTexto,
            conteudo = "",
            mime = mimeResolvido,
            tamanhoBytes = resp.tamanhoBytes,
        )
    }

    private fun montarRequisicaoAbrirArquivo(
        reqId: String,
        caminho: String,
        origem: String,
        caminhoCitado: String?,
        abaId: String?,
        documentoCodigo: String?,
        suportaMidia: Boolean,
    ): QuadroRpc.ConversaArquivoAbrirReq? {
        val limiteInline = if (suportaMidia) LIMITE_INLINE_MIDIA_BYTES else null
        return when (origem) {
            ORIGEM_ABA_BANCADA -> {
                if (suportaMidia && !abaId.isNullOrBlank()) {
                    QuadroRpc.ConversaArquivoAbrirReq(
                        requestUuid = reqId,
                        workspaceId = workspaceId,
                        conversaUuid = "",
                        caminhoRelativo = caminho,
                        incluirDiff = false,
                        origem = ORIGEM_ABA_BANCADA,
                        abaId = abaId,
                        inlineAteBytes = limiteInline,
                    )
                } else {
                    // Fallback para servidor antigo sem conversa_arquivo_midia: tenta pasta_trabalho se relativo seguro.
                    if (!caminhoRelativoSeguro(caminho)) return null
                    val conversaId = conversaAtualParaPastaTrabalho() ?: return null
                    QuadroRpc.ConversaArquivoAbrirReq(
                        requestUuid = reqId,
                        workspaceId = workspaceId,
                        conversaUuid = conversaId,
                        caminhoRelativo = caminho,
                        incluirDiff = true,
                    )
                }
            }
            ORIGEM_CITADO_NO_DOCUMENTO -> {
                val citado = caminhoCitado?.takeIf { it.isNotBlank() } ?: caminho
                if (suportaMidia && !documentoCodigo.isNullOrBlank()) {
                    QuadroRpc.ConversaArquivoAbrirReq(
                        requestUuid = reqId,
                        workspaceId = workspaceId,
                        conversaUuid = "",
                        caminhoRelativo = caminho,
                        incluirDiff = false,
                        origem = ORIGEM_CITADO_NO_DOCUMENTO,
                        caminhoCitado = citado,
                        documentoCodigo = documentoCodigo,
                        inlineAteBytes = limiteInline,
                    )
                } else {
                    // Fallback para servidor antigo: só aceita se for caminho relativo seguro na conversa atual.
                    val candidato = citado.substringBefore('#').substringBefore('?')
                    if (!caminhoRelativoSeguro(candidato)) return null
                    val conversaId = conversaAtualParaPastaTrabalho() ?: return null
                    QuadroRpc.ConversaArquivoAbrirReq(
                        requestUuid = reqId,
                        workspaceId = workspaceId,
                        conversaUuid = conversaId,
                        caminhoRelativo = candidato,
                        incluirDiff = true,
                    )
                }
            }
            ORIGEM_CITADO_NA_CONVERSA -> {
                val conversaId = conversaAtualParaPastaTrabalho() ?: return null
                val citado = caminhoCitado?.takeIf { it.isNotBlank() } ?: caminho
                if (suportaMidia) {
                    QuadroRpc.ConversaArquivoAbrirReq(
                        requestUuid = reqId,
                        workspaceId = workspaceId,
                        conversaUuid = conversaId,
                        caminhoRelativo = caminho,
                        incluirDiff = false,
                        origem = ORIGEM_CITADO_NA_CONVERSA,
                        caminhoCitado = citado,
                        inlineAteBytes = limiteInline,
                    )
                } else {
                    // Fallback para servidor antigo: só aceita se for caminho relativo seguro da pasta de trabalho.
                    val candidato = citado.substringBefore('#').substringBefore('?')
                    if (!caminhoRelativoSeguro(candidato)) return null
                    QuadroRpc.ConversaArquivoAbrirReq(
                        requestUuid = reqId,
                        workspaceId = workspaceId,
                        conversaUuid = conversaId,
                        caminhoRelativo = candidato,
                        incluirDiff = true,
                    )
                }
            }
            ORIGEM_ANEXOS_CONVERSA -> {
                val conversaId = conversaAtualParaPastaTrabalho() ?: return null
                if (suportaMidia) {
                    QuadroRpc.ConversaArquivoAbrirReq(
                        requestUuid = reqId,
                        workspaceId = workspaceId,
                        conversaUuid = conversaId,
                        caminhoRelativo = caminho,
                        incluirDiff = false,
                        origem = ORIGEM_ANEXOS_CONVERSA,
                        caminhoCitado = caminhoCitado,
                        inlineAteBytes = limiteInline,
                    )
                } else {
                    if (!caminhoRelativoSeguro(caminho)) return null
                    QuadroRpc.ConversaArquivoAbrirReq(
                        requestUuid = reqId,
                        workspaceId = workspaceId,
                        conversaUuid = conversaId,
                        caminhoRelativo = caminho,
                        incluirDiff = true,
                    )
                }
            }
            else -> {
                if (!caminhoRelativoSeguro(caminho)) return null
                val conversaId = conversaAtualParaPastaTrabalho() ?: return null
                QuadroRpc.ConversaArquivoAbrirReq(
                    requestUuid = reqId,
                    workspaceId = workspaceId,
                    conversaUuid = conversaId,
                    caminhoRelativo = caminho,
                    incluirDiff = true,
                    origem = if (suportaMidia) ORIGEM_PASTA_TRABALHO else null,
                    inlineAteBytes = limiteInline,
                )
            }
        }
    }

    private suspend fun baixarViaP0ComFallback(
        chaveCache: String,
        descritorJson: String,
        aoProgredir: (Float) -> Unit,
    ): ByteArray? =
        travaDownloadP0.withLock {
            if (ponte.suportaTransferenciaP0Bytes) {
                return@withLock ponte.baixarTransferenciaP0Bytes(chaveCache, descritorJson, aoProgredir)
            }
            val bytesDiretos = ponte.baixarTransferenciaP0Bytes(chaveCache, descritorJson, aoProgredir)
            if (bytesDiretos != null) return@withLock bytesDiretos
            val baixou = ponte.baixarTransferenciaP0(chaveCache, descritorJson, aoProgredir)
            if (!baixou) return@withLock null
            val arquivo = diretorioCacheP0?.let { TipoArquivoMidia.arquivoCacheP0(it, chaveCache) }
            if (arquivo != null && arquivo.exists()) {
                withContext(Dispatchers.IO) { arquivo.readBytes() }
            } else {
                ByteArray(0)
            }
        }

    private fun chaveCacheArquivoP0(transferenciaId: String?, caminho: String): String {
        val prefixo = transferenciaId?.take(12)?.replace(Regex("[^A-Za-z0-9_-]"), "").orEmpty()
        val nome = caminho.substringBefore('#').substringBefore('?').substringAfterLast('/').ifBlank { "arquivo" }
        return if (prefixo.isNotEmpty()) "${prefixo}_$nome" else nome
    }

    private fun montarDescritorP0(resp: QuadroRpc.ConversaArquivoAbrirResp): String? {
        return JSONObject()
            .put("transferencia_id", resp.transferenciaId ?: return null)
            .put("tamanho_bytes", resp.tamanhoBytes ?: return null)
            .put("tamanho_chunk", resp.tamanhoChunk ?: return null)
            .put("total_chunks", resp.totalChunks ?: return null)
            .put("sha256", resp.sha256 ?: return null)
            .put("expira_em", resp.expiraEm ?: return null)
            .toString()
    }

    override suspend fun abrirDiff(caminho: String): DiffUnificado? {
        if (!caminhoRelativoSeguro(caminho)) return null
        diffsCache[caminho]?.let { return it }
        abrirArquivo(caminho)
        return diffsCache[caminho]
    }

    override suspend fun baixar(caminho: String) {
        if (!caminhoRelativoSeguro(caminho)) return
        val anterior = transferencia.value
        if (anterior != null && !anterior.cancelada && anterior.progresso < 1f) return
        val mimeInicial = TipoArquivoMidia.mimeResolvido(null, caminho)
        transferencia.value = TransferenciaP0(caminho, 0f, mime = mimeInicial)
        val tarefa =
            escopoRepo.launch {
                try {
                    val aoProgredir: (Float) -> Unit = { progresso ->
                        transferencia.update { atual ->
                            if (atual == null || atual.cancelada) atual
                            else atual.copy(progresso = progresso.coerceIn(0f, 1f))
                        }
                    }
                    val respMeta = metaDescritorP0(caminho)
                    val descritor = respMeta?.let(::montarDescritorP0)
                    val tamanhoRotulo =
                        respMeta?.tamanho?.ifBlank { null }
                            ?: respMeta?.tamanhoBytes?.let { formatarTamanhoAnexo(it) }
                    val mime = respMeta?.mime ?: mimeInicial
                    if (tamanhoRotulo != null) {
                        transferencia.update { atual ->
                            if (atual == null || atual.cancelada) atual
                            else atual.copy(tamanho = tamanhoRotulo, mime = mime)
                        }
                    }
                    var arquivoLocal: File? = null
                    val concluido =
                        if (descritor != null) {
                            val bytes = baixarViaP0ComFallback(caminho, descritor, aoProgredir)
                            if (bytes != null) {
                                arquivoLocal =
                                    diretorioCacheP0?.let { pasta ->
                                        withContext(Dispatchers.IO) {
                                            pasta.mkdirs()
                                            TipoArquivoMidia.podarCacheP0Antigos(pasta)
                                            val destino = TipoArquivoMidia.arquivoCacheP0(pasta, caminho)
                                            if (!destino.exists() || (bytes.isNotEmpty() && destino.length() != bytes.size.toLong())) {
                                                destino.writeBytes(bytes)
                                            }
                                            destino
                                        }
                                    }
                                true
                            } else {
                                false
                            }
                        } else {
                            travaDownloadP0.withLock {
                                ponte.baixarCargaP0(workspaceId, caminho, aoProgredir)
                            }
                        }
                    if (concluido) {
                        transferencia.update { atual ->
                            if (atual == null || atual.cancelada) atual
                            else atual.copy(
                                progresso = 1f,
                                tamanho = tamanhoRotulo ?: atual.tamanho,
                                arquivoLocal = arquivoLocal,
                                mime = mime,
                            )
                        }
                    }
                } catch (_: CancellationException) {
                    transferencia.update { it?.copy(cancelada = true) }
                }
            }
        jobCargaP0 = tarefa
        tarefa.join()
    }

    /** Pede ao PC o descritor P0 do arquivo (`conversa_arquivo_abrir_resp`). */
    private suspend fun metaDescritorP0(caminho: String): QuadroRpc.ConversaArquivoAbrirResp? {
        val conversaId = conversaAtualParaPastaTrabalho() ?: return null
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaArquivoAbrirResp>(
                reqId,
                QuadroRpc.ConversaArquivoAbrirReq(
                    reqId,
                    workspaceId,
                    conversaId,
                    caminho,
                    incluirDiff = false,
                ),
                mutante = false,
            ) ?: return null
        return resp.takeIf { it.ok }
    }

    override suspend fun cancelarTransferencia() {
        jobCargaP0?.cancel()
        jobCargaP0 = null
        ponte.cancelarCargaP0()
        transferencia.update { it?.copy(cancelada = true) }
    }

    override suspend fun marcarLido(canal: String) {
        canais.update { lista -> lista.map { if (it.id == canal) it.copy(novas = 0) else it } }
    }

    override suspend fun responderAjudaSwarm(canal: String, texto: String) {
        if (somenteLeitura.value || texto.isBlank()) return
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.SwarmCanalResponderResp>(
                reqId,
                QuadroRpc.SwarmCanalResponderReq(reqId, workspaceId, canal, texto.trim()),
                mutante = true,
            ) ?: return
        if (resp.ok) {
            mensagens.update { lista ->
                lista.map { if (it.canal == canal) it.copy(ajuda = false) else it } +
                    MensagemSwarm(canal, "Paulo", "Você", "@$deviceId", texto.trim())
            }
            removerPendenciasPorTipoEDestino(TipoPendencia.AJUDA, canal)
        }
    }

    // ---------- Bancadas (Mesas), Documento e Terminal PTY ----------

    override suspend fun listarDocumentos(
        busca: String?, visaoId: String?, somenteFavoritos: Boolean, deslocamento: Int,
    ): CatalogoDocumentos? {
        if (capacidades.value?.contains("documento_listar") == false) return null
        val ws = workspaceId
        val id = gerarUuid()
        val resposta = requisitar<QuadroRpc.CompanionDocumentosListarResp>(
            id, QuadroRpc.CompanionDocumentosListarReq(id, ws, busca, visaoId, somenteFavoritos, 50, deslocamento),
            mutante = false,
        ) ?: return null
        if (!resposta.ok || ws != workspaceId || ws != resposta.workspaceId) return null
        return CatalogoDocumentos(resposta.visoes, resposta.documentos, resposta.proximoDeslocamento)
    }

    override suspend fun listarHistorico(busca: String?, deslocamento: Int): PaginaConversas? {
        val ws = workspaceId
        val id = gerarUuid()
        val resposta = requisitar<QuadroRpc.ConversaListarResp>(
            id, QuadroRpc.ConversaListarReq(id, ws, incluirHistorico = true, busca = busca, deslocamento = deslocamento),
            mutante = false,
        ) ?: return null
        if (ws != workspaceId || !resposta.ok) return null
        resposta.conversas.forEach { geracoesPorConversa[it.conversaUuid] = it.mandatarioGeracao }
        return PaginaConversas(resposta.conversas.map { it.paraModelo() }, resposta.proximoDeslocamento)
    }

    // O protocolo não grava o layout do PC. Só preservamos aberturas explícitas nesta sessão.
    private val abasLocais = mutableMapOf<String, List<AbaMesa>>()

    private fun adicionarAba(chave: String, aba: AbaMesa) = synchronized(travaWorkspace) {
        val mesa = _mesas.value.find { it.chave == chave } ?: return@synchronized
        if (mesa.abrirAba(aba) == mesa) return@synchronized
        abasLocais[chave] = abasLocais[chave].orEmpty() + aba
        _mesas.update { lista -> lista.map { if (it.chave == chave) it.abrirAba(aba) else it } }
    }

    override suspend fun abrirDocumentoComoAba(mesaChave: String, documento: DocumentoResumo) {
        adicionarAba(mesaChave, AbaMesa("documento", documento.titulo, docCodigo = documento.codigo))
    }

    override suspend fun atualizarMesas() {
        atualizarMesasComStatus()
    }

    private suspend fun atualizarMesasComStatus(): Boolean {
        val ws = workspaceId
        if (ws.isEmpty()) return true
        if (!capacidades.value.suportaMesas()) {
            val abas = conversas.value.filter { it.aoVivo }.map {
                AbaMesa("conversa", it.titulo, conversaUuid = it.id, agente = it.agente,
                    emAndamento = it.emAndamento, ativa = it.id == _conversaAtiva.value)
            }
            val geral = MesaResumo("geral", "Geral", aberta = true, ativa = true, abas = abas)
            synchronized(travaWorkspace) {
                if (workspaceId != ws) return true
                _mesas.value = listOf(abasLocais["geral"].orEmpty().fold(geral, MesaResumo::abrirAba))
                _mesaAtiva.value = "geral"
            }
            return false // A Bancada local não valida o canal RPC.
        }
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.CompanionMesasListarResp>(
                reqId,
                QuadroRpc.CompanionMesasListarReq(reqId, ws),
                mutante = false,
            ) ?: return false
        if (!resp.ok) {
            registrarErro("mesas_listar_erro", resp.erro ?: "falha ao listar bancadas")
            return true
        }
        if (workspaceId != ws) return true
        val lista = resp.mesas.filterNot { it.arquivada }.map { it.paraModelo() }
        synchronized(travaWorkspace) {
            if (workspaceId != ws) return true
            _mesas.value = lista.map { mesa ->
                val locais = abasLocais[mesa.chave].orEmpty().filter { mesa.abrirAba(it) != mesa }
                abasLocais[mesa.chave] = locais
                locais.fold(mesa, MesaResumo::abrirAba)
            }
        }
        val ativa = _mesaAtiva.value
        if (ativa == null || lista.none { it.chave == ativa }) {
            val escolhida =
                lista.firstOrNull { it.ativa }
                    ?: lista.firstOrNull { it.aberta }
                    ?: lista.firstOrNull()
            _mesaAtiva.value = escolhida?.chave
        }
        return true
    }

    override suspend fun selecionarMesa(mesaChave: String) {
        val anterior = _mesaAtiva.value
        _mesaAtiva.value = mesaChave
        if (anterior != mesaChave) {
            desassinarTerminal()
            _terminais.value = emptyList()
        }
        if (!capacidades.value.suportaMesas()) return
        escopoRepo.launch { seguro("terminal_listar_erro") { atualizarTerminais(mesaChave) } }
    }

    override suspend fun carregarDocumento(codigo: String) {
        val ws = workspaceId
        val chave = codigo.trim().removePrefix("#").lowercase()
        if (ws.isEmpty() || chave.isEmpty()) return
        val reqId = gerarUuid()
        pedidosDocumento.update { it + (chave to reqId) }
        try {
            val resp = requisitar<QuadroRpc.CompanionDocumentoLerResp>(
                reqId, QuadroRpc.CompanionDocumentoLerReq(reqId, ws, chave), mutante = false,
            ) ?: return
            synchronized(travaWorkspace) {
                if (workspaceId != ws || pedidosDocumento.value[chave] != reqId) return
                if (resp.ok) {
                    // Fixe as abas abertas. Leituras avulsas do catálogo não devem crescer sem limite.
                    val abertos = _mesas.value.flatMap { it.abas }
                        .filter { it.tipo.equals("documento", true) }
                        .mapNotNull { it.referencia?.removePrefix("#")?.lowercase() }.toSet()
                    val cache = documentos.value - chave
                    val antigos = cache.keys.filterNot { it in abertos }.dropLast(7)
                    documentos.value = cache - antigos.toSet() + (chave to resp.paraModelo())
                } else {
                    registrarErro("documento_ler_erro", resp.erro ?: "falha ao carregar documento")
                }
            }
        } finally {
            pedidosDocumento.update { if (it[chave] == reqId) it - chave else it }
        }
    }

    override suspend fun atualizarTerminais(mesaChave: String?) {
        val ws = workspaceId
        if (ws.isEmpty()) return
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.CompanionTerminalListarResp>(
                reqId,
                QuadroRpc.CompanionTerminalListarReq(reqId, ws, mesaChave),
                mutante = false,
            ) ?: return
        if (workspaceId != ws) return
        if (!resp.ok) {
            registrarErro("terminal_listar_erro", resp.erro ?: "falha ao listar terminais")
            return
        }
        val lista = resp.terminais.map { it.paraModelo() }
        _terminais.value = lista
        val ativo = _terminalAtivo.value
        if (ativo != null && lista.none { it.terminalId == ativo }) {
            _terminalEncerrado.value = true
        }
    }

    override suspend fun abrirTerminal(mesaChave: String, cols: Int, rows: Int) {
        val ws = workspaceId
        if (ws.isEmpty()) return
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.CompanionTerminalAbrirResp>(
                reqId,
                QuadroRpc.CompanionTerminalAbrirReq(reqId, ws, mesaChave, cols, rows),
                mutante = true,
            ) ?: return
        if (!resp.ok) {
            registrarErro("terminal_abrir_erro", resp.erro ?: "falha ao abrir terminal")
            return
        }
        if (ws != workspaceId) return
        val criado = resp.terminal?.paraModelo() ?: return
        adicionarAba(mesaChave, AbaMesa("terminal", criado.titulo, terminalId = criado.terminalId))
        if (mesaChave != _mesaAtiva.value && _mesaAtiva.value != null) return
        _terminais.update { atual ->
            atual.filterNot { it.terminalId == criado.terminalId } + criado
        }
        assinarTerminal(criado.terminalId)
    }

    override suspend fun assinarTerminal(terminalId: String) {
        val ws = workspaceId
        if (ws.isEmpty() || terminalId.isBlank()) return
        val anterior = terminalAssinadoId
        if (anterior == terminalId) return
        if (anterior != null) {
            enviar(QuadroRpc.CompanionTerminalDesassinar(ws, anterior))
        }
        _saidaTerminal.value = ""
        _terminalEncerrado.value = false
        _terminalAtivo.value = terminalId
        terminalAssinadoId = terminalId
        enviar(QuadroRpc.CompanionTerminalAssinar(ws, terminalId))
    }

    override suspend fun desassinarTerminal() {
        val anterior = terminalAssinadoId
        terminalAssinadoId = null
        _terminalAtivo.value = null
        _saidaTerminal.value = ""
        _terminalEncerrado.value = false
        val ws = workspaceId
        if (anterior != null && ws.isNotEmpty()) {
            enviar(QuadroRpc.CompanionTerminalDesassinar(ws, anterior))
        }
    }

    override suspend fun escreverTerminal(dados: ByteArray) {
        val ws = workspaceId
        val termId = _terminalAtivo.value ?: return
        if (ws.isEmpty() || dados.isEmpty()) return
        val b64 = Base64.getEncoder().encodeToString(dados)
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.CompanionTerminalEscreverResp>(
                reqId,
                QuadroRpc.CompanionTerminalEscreverReq(reqId, ws, termId, b64),
                mutante = true,
            ) ?: return
        if (!resp.ok) {
            registrarErro("terminal_escrever_erro", resp.erro ?: "falha ao escrever no terminal")
        }
    }

    override suspend fun redimensionarTerminal(cols: Int, rows: Int) {
        val ws = workspaceId
        val termId = _terminalAtivo.value ?: return
        if (ws.isEmpty() || cols <= 0 || rows <= 0) return
        enviar(QuadroRpc.CompanionTerminalRedimensionar(ws, termId, cols, rows))
    }

    override suspend fun fecharTerminal(terminalId: String) {
        val ws = workspaceId
        if (ws.isEmpty() || terminalId.isBlank()) return
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.CompanionTerminalFecharResp>(
                reqId,
                QuadroRpc.CompanionTerminalFecharReq(reqId, ws, terminalId),
                mutante = true,
            ) ?: return
        if (!resp.ok) {
            registrarErro("terminal_fechar_erro", resp.erro ?: "falha ao fechar terminal")
            return
        }
        if (ws != workspaceId) return
        fun remover(abas: List<AbaMesa>) =
            abas.filterNot { it.tipo.equals("terminal", true) && it.referencia == terminalId }
        synchronized(travaWorkspace) {
            abasLocais.replaceAll { _, abas -> remover(abas) }
            _mesas.update { lista -> lista.map { it.copy(abas = remover(it.abas)) } }
        }
        _terminais.update { lista -> lista.filterNot { it.terminalId == terminalId } }
        if (_terminalAtivo.value == terminalId) {
            terminalAssinadoId = null
            _terminalAtivo.value = null
            _saidaTerminal.value = ""
            _terminalEncerrado.value = false
        }
    }

    private fun processarSaidaTerminal(quadro: QuadroRpc.CompanionTerminalSaida) {
        if (quadro.workspaceId != workspaceId || quadro.terminalId != _terminalAtivo.value) return
        if (quadro.dadosB64.isNotEmpty()) {
            val texto =
                runCatching {
                    val bytes = Base64.getDecoder().decode(quadro.dadosB64)
                    String(bytes, Charsets.UTF_8)
                }.getOrDefault("")
            if (texto.isNotEmpty()) {
                _saidaTerminal.update { acumulado -> AnsiTerminal.aplicar(acumulado, texto) }
            }
        }
        if (quadro.encerrado) {
            _terminalEncerrado.value = true
        }
    }

    // ---------- Ditado nativo no PC ----------

    override suspend fun iniciarDitadoPc(idioma: String): Result<SessaoDitadoPc> {
        val reqId = gerarUuid()
        val resp =
            requisitarDitado<QuadroRpc.DitadoIniciarResp>(
                reqId,
                QuadroRpc.DitadoIniciarReq(reqId, idioma),
            ) ?: return Result.failure(
                ErroDitadoPc("sem_conexao", "Sem resposta do PC para iniciar o ditado.")
            )
        if (!resp.ok || resp.sessaoId.isNullOrBlank()) {
            return Result.failure(
                ErroDitadoPc(resp.codigo, resp.erro ?: "Ditado nativo indisponível no PC.")
            )
        }
        return Result.success(SessaoDitadoPc(sessaoId = resp.sessaoId, motor = resp.motor))
    }

    override suspend fun enviarAudioDitadoPc(
        sessaoId: String,
        seq: Long,
        pcm16: ByteArray,
    ): Result<String> {
        val reqId = gerarUuid()
        val b64 = Base64.getEncoder().encodeToString(pcm16)
        val resp =
            requisitarDitado<QuadroRpc.DitadoAudioResp>(
                reqId,
                QuadroRpc.DitadoAudioReq(reqId, sessaoId, seq, b64),
            ) ?: return Result.failure(
                ErroDitadoPc("sem_conexao", "Sem resposta do PC ao enviar áudio do ditado.")
            )
        if (!resp.ok) {
            return Result.failure(
                ErroDitadoPc(resp.codigo, resp.erro ?: "Falha ao transcrever áudio no PC.")
            )
        }
        return Result.success(resp.texto.orEmpty())
    }

    override suspend fun finalizarDitadoPc(sessaoId: String): Result<String> {
        val reqId = gerarUuid()
        val resp =
            requisitarDitado<QuadroRpc.DitadoFinalizarResp>(
                reqId,
                QuadroRpc.DitadoFinalizarReq(reqId, sessaoId),
            ) ?: return Result.failure(
                ErroDitadoPc("sem_conexao", "Sem resposta do PC ao finalizar o ditado.")
            )
        if (!resp.ok) {
            return Result.failure(
                ErroDitadoPc(resp.codigo, resp.erro ?: "Falha ao finalizar o ditado no PC.")
            )
        }
        return Result.success(resp.texto.orEmpty())
    }

    override suspend fun cancelarDitadoPc(sessaoId: String) {
        if (sessaoId.isBlank()) return
        runCatching {
            val reqId = gerarUuid()
            requisitarDitado<QuadroRpc.DitadoCancelarResp>(
                reqId,
                QuadroRpc.DitadoCancelarReq(reqId, sessaoId),
                limiteMs = minOf(timeoutMs, 2_000L),
            )
        }
    }

    private suspend inline fun <reified T : QuadroRpc> requisitarDitado(
        requestUuid: String,
        quadro: QuadroRpc,
        limiteMs: Long = timeoutMs,
    ): T? {
        if (!ponte.conectado.value || !ponte.estaConectado()) return null
        val deferred = CompletableDeferred<QuadroRpc?>()
        pendentes[requestUuid] = deferred
        pendentesMutantes.add(requestUuid)
        try {
            if (!enviar(quadro)) return null
            val resposta = withTimeoutOrNull(limiteMs) { deferred.await() }
            return resposta as? T
        } finally {
            pendentes.remove(requestUuid, deferred)
            pendentesMutantes.remove(requestUuid)
        }
    }

    // ---------- Internos de protocolo ----------

    private suspend fun executarComandoMutanteUmaVez(
        requestUuid: String,
        conversaUuid: String,
        geracaoEsperada: Long,
        acao: AcaoConversaWire,
        assinaturaPermissaoV2: AssinaturaPermissaoV2Wire? = null,
        prepararEnvio: ((String) -> Unit)? = null,
    ): QuadroRpc.ConversaCmdResp? {
        val quadro =
            QuadroRpc.ConversaCmd(
                requestUuid = requestUuid,
                workspaceId = workspaceId,
                conversaUuid = conversaUuid,
                geracaoEsperada = geracaoEsperada,
                acao = acao,
                assinaturaPermissaoV2 = assinaturaPermissaoV2,
            )
        return requisitar(requestUuid, quadro, mutante = true, prepararEnvio = prepararEnvio)
    }

    private suspend fun enviarComandoMutante(
        requestUuid: String,
        conversaUuid: String,
        acao: AcaoConversaWire,
        assinaturaPermissaoV2: AssinaturaPermissaoV2Wire? = null,
        prepararEnvio: ((String) -> Unit)? = null,
        novaChaveAoCorrigirGeracao: Boolean = true,
    ): QuadroRpc.ConversaCmdResp? {
        if (somenteLeitura.value) {
            registrarErro("somente_leitura", "Este celular está em somente leitura.")
            return null
        }
        val geracaoEnviada = geracoesPorConversa[conversaUuid] ?: 0L
        val resp =
            executarComandoMutanteUmaVez(
                requestUuid = requestUuid,
                conversaUuid = conversaUuid,
                geracaoEsperada = geracaoEnviada,
                acao = acao,
                assinaturaPermissaoV2 = assinaturaPermissaoV2,
                prepararEnvio = prepararEnvio,
            ) ?: return null
        if (resp.ok) return resp

        val codigo = resp.codigo ?: "erro_rpc"
        val mensagem = resp.erro ?: "comando remoto recusado"
        if (codigo == CODIGO_GERACAO_DIVERGENTE) {
            val novaGeracao = resolverGeracaoDivergente(conversaUuid, geracaoEnviada, resp)
            if (novaGeracao != null && novaGeracao != geracaoEnviada) {
                val retryResp =
                    executarComandoMutanteUmaVez(
                        requestUuid = if (novaChaveAoCorrigirGeracao) gerarUuid() else requestUuid,
                        conversaUuid = conversaUuid,
                        geracaoEsperada = novaGeracao,
                        acao = acao,
                        assinaturaPermissaoV2 = assinaturaPermissaoV2,
                        prepararEnvio = prepararEnvio,
                    )
                if (retryResp != null && retryResp.ok) {
                    limparErroSe { it.codigo == CODIGO_GERACAO_DIVERGENTE }
                    return retryResp
                }
                if (retryResp != null) {
                    val retryCodigo = retryResp.codigo ?: "erro_rpc"
                    val retryMsg = retryResp.erro ?: "comando remoto recusado"
                    if (retryCodigo == CODIGO_NAO_EH_MANDATARIO || retryCodigo == CODIGO_GERACAO_DIVERGENTE) {
                        tratarRedirecionamentoMandatario(conversaUuid, retryResp)
                    } else {
                        registrarErro(retryCodigo, retryMsg, redirecionado = false)
                    }
                }
                return retryResp
            }
            return resp
        }

        if (codigo == CODIGO_NAO_EH_MANDATARIO) {
            tratarRedirecionamentoMandatario(conversaUuid, resp)
        } else {
            registrarErro(codigo, mensagem, redirecionado = false)
        }
        return resp
    }

    /**
     * Quando o servidor devolve `geracao_divergente`, obtém a nova geração via campo inline
     * (`nova_geracao`), via `atualizarConversas()` ou, se a conversa não estiver na lista de ativas
     * (compatibilidade com Desktop v0.9.2-rc.2), aguardando brevemente o snapshot `tudo` da re-assinatura.
     */
    private suspend fun resolverGeracaoDivergente(
        conversaUuid: String,
        geracaoAnterior: Long,
        resp: QuadroRpc.ConversaCmdResp,
    ): Long? {
        val espera = CompletableDeferred<Long>()
        esperasGeracao[conversaUuid] = espera
        try {
            tratarRedirecionamentoMandatario(conversaUuid, resp)
            val atual = geracoesPorConversa[conversaUuid]
            if (atual != null && atual != geracaoAnterior) return atual
            val recebida = withTimeoutOrNull(ESPERA_NOVA_GERACAO_MS) { espera.await() }
            return recebida ?: geracoesPorConversa[conversaUuid]
        } finally {
            esperasGeracao.remove(conversaUuid, espera)
        }
    }

    private suspend fun tratarRedirecionamentoMandatario(
        conversaUuid: String,
        resp: QuadroRpc.ConversaCmdResp,
    ) {
        val codigo = resp.codigo ?: CODIGO_NAO_EH_MANDATARIO
        registrarErro(
            codigo = codigo,
            mensagem = resp.erro ?: "mandatário ou geração da conversa mudou",
            redirecionado = true,
        )
        resp.novaGeracao?.let { geracoesPorConversa[conversaUuid] = it }
        resp.novoMandatarioDeviceId?.let { novoDev ->
            conversas.update { lista ->
                lista.map {
                    if (it.id == conversaUuid) it.copy(mandatarioDeviceId = novoDev) else it
                }
            }
            conexao.update { atual ->
                atual?.copy(mandatario = atual.mandatario.copy(deviceId = novoDev))
            }
        }
        // Reconcilia catálogo quando o servidor não trouxe os metadados inline e re-assina (idempotente).
        val precisaListar =
            (codigo == CODIGO_GERACAO_DIVERGENTE && resp.novaGeracao == null) ||
                (codigo == CODIGO_NAO_EH_MANDATARIO &&
                    (resp.novaGeracao == null || resp.novoMandatarioDeviceId == null))
        if (precisaListar) {
            atualizarConversas()
        }
        if (_conversaAtiva.value == conversaUuid) {
            enviarAssinatura(workspaceId, conversaUuid)
        } else {
            enviar(QuadroRpc.ConversaAssinar(workspaceId, conversaUuid, ultimoEvento = null))
        }
    }

    private suspend inline fun <reified T : QuadroRpc> requisitar(
        requestUuid: String,
        quadro: QuadroRpc,
        mutante: Boolean,
        noinline prepararEnvio: ((String) -> Unit)? = null,
    ): T? {
        if (!ponte.conectado.value || !ponte.estaConectado()) {
            registrarErro("sem_conexao", "Reconectando à Rede Pessoal…")
            if (supervisaoAtiva && !desconectadoManualmente) {
                agendarReconexaoAutomatica(rotaPreferida(), imediata = false)
            }
            return null
        }
        val deferred = CompletableDeferred<QuadroRpc?>()
        pendentes[requestUuid] = deferred
        if (mutante) pendentesMutantes.add(requestUuid)
        try {
            var enviou = false
            val resposta = withTimeoutOrNull(timeoutMs) {
                enviou = if (prepararEnvio == null) enviar(quadro) else travaCanal.withLock {
                    prepararEnvio(requestUuid)
                    enviar(quadro)
                }
                if (enviou) deferred.await() else null
            }
            if (!enviou && resposta == null) {
                if (mutante) registrarErro("sem_conexao", "Não foi possível enviar para a Rede Pessoal.")
                if (!ponte.estaConectado() && supervisaoAtiva && !desconectadoManualmente) {
                    agendarReconexaoAutomatica(rotaPreferida(), imediata = false)
                }
            } else if (resposta == null && deferred.isActive && mutante) {
                registrarErro("timeout_rpc", "A Rede Pessoal demorou demais para responder.")
            }
            return resposta as? T
        } finally {
            pendentes.remove(requestUuid, deferred)
            if (mutante) pendentesMutantes.remove(requestUuid)
        }
    }

    private fun cancelarComandosMutantesPendentes(motivo: String) {
        val ids = pendentesMutantes.toList()
        pendentesMutantes.clear()
        if (ids.isNotEmpty() && motivo == "conexao_perdida") {
            registrarErro("sem_conexao", "Reconectando à Rede Pessoal…")
        }
        ids.forEach { id ->
            pendentes.remove(id)?.complete(null)
        }
    }

    private suspend fun enviar(quadro: QuadroRpc): Boolean {
        val envio = (quadro as? QuadroRpc.ConversaCmd)?.acao as? AcaoConversaWire.Enviar
        if (envio != null && envio.anexosUuids.isNotEmpty() && (!helloConfirmado.value || !suportaUploadAnexo.value || somenteLeitura.value)) {
            return false
        }
        return ponte.enviarQuadro(CodecQuadrosRpc.serializar(quadro))
    }

    private suspend fun processarQuadroRecebido(quadro: QuadroRpc) {
        when (quadro) {
            is QuadroRpc.CompanionHelloResp -> helloPendente?.complete(quadro)
            is QuadroRpc.CompanionEstadoRede -> processarEstadoRede(quadro)
            is QuadroRpc.CompanionMesasListarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.CompanionDocumentosListarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.CompanionDocumentoLerResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.CompanionTerminalListarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.CompanionTerminalAbrirResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.CompanionTerminalEscreverResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.CompanionTerminalFecharResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.CompanionTerminalSaida -> processarSaidaTerminal(quadro)
            is QuadroRpc.ConversaCmdResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaListarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaExplorarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaArquivoAbrirResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaPlanoResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaHistoricoResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.SwarmCanaisListarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.SwarmCanalLerResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.SwarmCanalResponderResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaStreaming -> processarStreaming(quadro)
            is QuadroRpc.SinalAtencao -> processarSinalAtencao(quadro)
            is QuadroRpc.DitadoIniciarResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.DitadoAudioResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.DitadoFinalizarResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.DitadoCancelarResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ErroControle -> {
                registrarErro(quadro.codigo, quadro.mensagem)
                synchronized(travaWorkspace) {
                    assinatura?.takeIf { !it.confirmada }?.primeiraFoto?.complete(false)
                }
            }
            else -> {}
        }
    }

    private suspend fun processarStreaming(quadro: QuadroRpc.ConversaStreaming) {
        val conversa = quadro.conversaUuid
        val reassinar = synchronized(travaWorkspace) {
            if (quadro.workspaceId != workspaceId || !helloConfirmado.value) return
            val geracaoAnterior = geracoesPorConversa.put(conversa, quadro.mandatarioGeracao)
            if (quadro.op == OpStreaming.TUDO || geracaoAnterior != quadro.mandatarioGeracao) {
                esperasGeracao[conversa]?.complete(quadro.mandatarioGeracao)
            }
            if (!ehAtual(conversa)) return
            val atual = assinatura?.takeIf { assinaturaAtual(it) }
            when (quadro.op) {
                OpStreaming.ATRASOU -> {
                    if (atual != null && !atual.confirmada &&
                        (atual.monitor?.isActive == true || !atual.primeiraFoto.isCompleted)
                    ) {
                        atual.primeiraFoto.complete(false)
                        false
                    } else {
                        true
                    }
                }
                OpStreaming.TUDO -> {
                    val foto = runCatching { JSONObject(quadro.eventoJson) }.getOrNull() ?: return
                    aplicarSnapshot(conversa, foto, quadro.eventoJson)
                    if (atual != null && !atual.confirmada) {
                        atual.confirmada = true
                        atual.primeiraFoto.complete(true)
                        registrarLogCompanion("assinatura", "estado=foto_aplicada epoca=${atual.epoca}")
                        limparErroSe { it.codigo == "conversa_assinar_erro" }
                    }
                    false
                }
                OpStreaming.DELTA -> {
                    aplicarDelta(conversa, quadro.eventoJson)
                    false
                }
            }
        }
        // O receptor deve ficar livre para aplicar a foto da nova assinatura.
        if (reassinar) escopoRepo.launch { enviarAssinatura(quadro.workspaceId, conversa) }
    }

    /** `trabalhando` do servidor decide se a conversa está em turno (botão de parar). */
    private fun refletirTrabalhando(conversa: String, trabalhando: Boolean) {
        conversas.update { l ->
            l.map { if (it.id == conversa && it.emAndamento != trabalhando) it.copy(emAndamento = trabalhando) else it }
        }
        if (trabalhando) {
            emResposta.value = conversa
        } else if (emResposta.value == conversa) {
            emResposta.value = null
        }
    }

    /** `foto.conversa.agente` / `meta.conversa.agente`: o agente real da conversa (`antigravity`…). */
    private fun atualizarAgenteDaConversa(conversa: String, obj: JSONObject) {
        val agente =
            (obj.optJSONObject("conversa") ?: obj.optJSONObject("meta"))
                ?.takeIf { it.has("agente") && !it.isNull("agente") }
                ?.optString("agente", "")
                ?.trim()
                ?.takeIf { it.isNotEmpty() } ?: return
        conversas.update { lista ->
            if (lista.none { it.id == conversa && it.agente != agente }) lista
            else lista.map { if (it.id == conversa) it.copy(agente = agente) else it }
        }
    }

    private fun aplicarSnapshot(conversa: String, obj: JSONObject, json: String) {
        atualizarAgenteDaConversa(conversa, obj)
        atualizarFila(conversa, obj)
        atualizarPlanoDoEstado(obj)
        esperasEstado = emptyList()
        atualizarEsperasDoEstado(obj)
        publicarTarefasCombinadas()
        if (obj.has("equipe")) atualizarEquipe(obj)
        val arr = obj.optJSONArray("eventos")
        val nativo =
            arr != null &&
                (0 until arr.length()).any { arr.optJSONObject(it)?.has("tipo") == true }
        if (nativo || arr?.length() == 0) {
            // Formato real do atelier: cada item traz o `seq` (índice original no desktop); sem
            // `seq` (testes legados) vale a posição no array. O snapshot é só a última página.
            val mapa = TreeMap<Int, JSONObject>()
            for (i in 0 until (arr?.length() ?: 0)) {
                val ev = arr?.optJSONObject(i) ?: JSONObject()
                mapa[ev.optInt("seq", i)] = ProjecaoConversa.compactar(ev)
            }
            // Reconexão/ATRASOU: se a janela em memória já tem eventos mais antigos que o snapshot
            // (o usuário paginou ou está lendo ali), eles ficam; a lista nunca encolhe por baixo da tela.
            val abertas = mapa.filterValues(ProjecaoConversa::ehPerguntaAberta).keys
            reconciliarPendenciasDaFoto(conversa, abertas)
            val menorNovo = obj.optInt("primeiro_seq", -1).takeIf { it >= 0 } ?: mapa.firstEntry()?.key
            val preservou =
                synchronized(brutosPorConversa) {
                    val antigo = brutosPorConversa[conversa]
                    val mais = antigo?.takeIf { donoPaginacao == conversa && menorNovo != null }
                        ?.headMap(menorNovo!!, false)
                        ?.takeIf { it.isNotEmpty() }
                    if (mais != null) {
                        val fundido = TreeMap<Int, JSONObject>()
                        mais.forEach { (seq, ev) ->
                            fundido[seq] = if (seq !in abertas && ProjecaoConversa.ehPerguntaAberta(ev)) {
                                JSONObject(ev.toString()).put("encerrada_na_foto", true)
                            } else ev
                        }
                        fundido.putAll(mapa)
                        brutosPorConversa[conversa] = fundido
                        true
                    } else {
                        brutosPorConversa[conversa] = mapa
                        false
                    }
                }
            donoPaginacao = conversa
            if (!preservou) {
                temMaisAnteriores.value = obj.optBoolean("tem_mais", false)
                primeiroSeq =
                    if (obj.has("primeiro_seq") && !obj.isNull("primeiro_seq")) obj.optLong("primeiro_seq")
                    else mapa.firstEntry()?.key?.toLong()
            }
            // preservou: o cursor/tem_mais já carregados (mais antigos) continuam valendo
            reprojetar(conversa)
        } else {
            // Formato legado/de teste: `{ evento|id, texto, de_paulo, acoes, arquivo }`.
            synchronized(brutosPorConversa) { brutosPorConversa.remove(conversa) }
            if (donoPaginacao == conversa) zerarPaginacao()
            reconciliarPendenciasDaFoto(conversa, emptySet())
            hidratarPerguntaDoFio(conversa, null)
            val lista = extrairEventosDeSnapshot(conversa, json)
            eventos.update { atual -> atual.filterNot { it.conversa == conversa } + lista }
        }
        if (obj.has("trabalhando") && !obj.isNull("trabalhando")) {
            refletirTrabalhando(conversa, obj.optBoolean("trabalhando", false))
        }
    }

    private fun reconciliarPendenciasDaFoto(conversa: String, abertas: Set<Int>) {
        synchronized(pendenciasPorEventoId) {
            pendenciasPorEventoId.values.removeAll {
                it.tipo == TipoPendencia.PERGUNTA && it.destino == conversa &&
                    it.pergunta?.evento?.toInt() !in abertas
            }
            pendencias.value = pendenciasPorEventoId.values.toList()
        }
    }

    private fun aplicarDelta(conversa: String, json: String) {
        val obj = runCatching { JSONObject(json) }.getOrNull() ?: return
        when (val op = obj.optString("op", "")) {
            "ev" -> {
                val novo =
                    (obj.optJSONObject("ev") ?: obj.optJSONObject("e") ?: obj.optJSONObject("evento"))
                        ?: return
                val i = obj.optInt("i", -1)
                if (i < 0) return
                // o fio local é só uma janela: o `seq` real entra direto, sem exigir 0..i-1
                synchronized(brutosPorConversa) {
                    brutosPorConversa.getOrPut(conversa) { TreeMap() }[i] = ProjecaoConversa.compactar(novo)
                }
                if (novo.optString("tipo", "") == "usuario") {
                    reconciliarOtimistaPorEventoUsuario(conversa, novo)
                }
                reprojetar(conversa)
            }
            "texto" -> {
                // pedaço incremental no evento `i` (o desktop atual manda o evento inteiro em "ev")
                val i = obj.optInt("i", -1)
                val pedaco = obj.optString("d", obj.optString("texto", ""))
                val aplicou =
                    synchronized(brutosPorConversa) {
                        val ev = brutosPorConversa[conversa]?.get(i)
                        if (ev != null && pedaco.isNotEmpty()) {
                            ev.put("texto", ev.optString("texto", "") + pedaco)
                            true
                        } else false
                    }
                if (aplicou) reprojetar(conversa)
            }
            "meta", "trabalhando", "estado" -> {
                atualizarAgenteDaConversa(conversa, obj)
                if (op == "meta" || op == "estado") atualizarFila(conversa, obj)
                if (op == "meta") {
                    atualizarPlanoDoEstado(obj)
                    atualizarEsperasDoEstado(obj)
                }
                val chave =
                    listOf("trabalhando", "ocupado").firstOrNull { obj.has(it) && !obj.isNull(it) }
                if (chave != null) refletirTrabalhando(conversa, obj.optBoolean(chave, false))
            }
            "fim" -> refletirTrabalhando(conversa, false)
            "limpar" -> {
                synchronized(brutosPorConversa) { brutosPorConversa[conversa] = TreeMap() }
                if (donoPaginacao == conversa) zerarPaginacao()
                eventos.update { atual -> atual.filterNot { it.conversa == conversa } }
            }
            "apagada" -> {
                synchronized(brutosPorConversa) { brutosPorConversa.remove(conversa) }
                if (donoPaginacao == conversa) zerarPaginacao()
                eventos.update { atual -> atual.filterNot { it.conversa == conversa } }
            }
            "equipe" -> atualizarEquipe(obj)
            "pendencias", "editar_da_fila", "erro" -> Unit
            else -> {
                // Legado: `{ evento, texto, de_paulo, concluido }`.
                if (op.isNotEmpty()) return
                val item = extrairEventoObjeto(conversa, obj) ?: return
                eventos.update { atual ->
                    val idx = atual.indexOfFirst {
                        it.conversa == item.conversa && it.evento == item.evento
                    }
                    if (idx >= 0) atual.toMutableList().also { it[idx] = item } else atual + item
                }
                if (obj.optBoolean("concluido", false) && emResposta.value == conversa) {
                    emResposta.value = null
                }
            }
        }
    }

    /** Recalcula as mensagens e destaca os cartões abertos do fio. */
    private fun reprojetar(conversa: String) {
        val brutos = synchronized(brutosPorConversa) { brutosPorConversa[conversa]?.let { TreeMap(it) } }
            ?: return
        val aberta = ProjecaoConversa.perguntaAberta(conversa, brutos)
        val autorizacao = ProjecaoConversa.permissaoAberta(conversa, brutos, agora(), gerarUuid, permissao.value)
        val lista = ProjecaoConversa.projetar(conversa, brutos, aberta?.first, autorizacao?.evento?.toInt())
        permissao.update { atual ->
            when {
                autorizacao != null -> autorizacao
                atual.conversa == conversa && brutos.containsKey(atual.evento.toInt()) ->
                    CartaoPermissao(0L, "", "", "", 0L)
                else -> atual
            }
        }
        eventos.update { atual -> atual.filterNot { it.conversa == conversa } + lista }
        hidratarPerguntaDoFio(conversa, aberta?.second)
    }

    private fun hidratarPerguntaDoFio(conversa: String, aberta: CartaoPergunta?) {
        pergunta.update { atual ->
            when {
                aberta != null ->
                    // preserva a resposta já enviada daqui para o mesmo evento; um cartão vindo do sinal (sem opções)
                    // ganha as opções reais do fio
                    if (atual.conversa == conversa && atual.evento == aberta.evento) enriquecerPergunta(atual, aberta) else aberta
                // respondida em outro lugar (ou dispensada): o cartão desta conversa some
                atual.conversa == conversa && atual.resposta == null ->
                    CartaoPergunta(0L, "", "", emptyList(), textoLivre = false)
                else -> atual
            }
        }
        if (aberta != null) enriquecerPendenciasDePergunta(conversa, aberta)
    }

    /**
     * [atual] veio do `SinalAtencao` e pode estar sem as opções (servidor antigo); [doFio] é o cartão lido do fio da
     * conversa, com a spec inteira. Mesmo evento: completa o que faltar, sem perder a resposta já dada daqui.
     */
    private fun enriquecerPergunta(atual: CartaoPergunta, doFio: CartaoPergunta): CartaoPergunta {
        if (atual.resposta != null || atual.conversa != doFio.conversa || atual.evento != doFio.evento) return atual
        val faltaOpcao = atual.opcoes.isEmpty() && doFio.opcoes.isNotEmpty()
        val faltaDetalhe = atual.detalhe.isNullOrBlank() && !doFio.detalhe.isNullOrBlank()
        if (!faltaOpcao && !faltaDetalhe) return atual
        return atual.copy(
            titulo = if (faltaOpcao || atual.titulo.isBlank()) doFio.titulo.ifBlank { atual.titulo } else atual.titulo,
            opcoes = if (faltaOpcao) doFio.opcoes else atual.opcoes,
            textoLivre = if (faltaOpcao) doFio.textoLivre else atual.textoLivre,
            detalhe = if (faltaDetalhe) doFio.detalhe else atual.detalhe,
        )
    }

    /** A `FolhaAtencao` (🔔) também ganha as opções reais assim que o fio da conversa é lido. */
    private fun enriquecerPendenciasDePergunta(conversa: String, aberta: CartaoPergunta) {
        synchronized(pendenciasPorEventoId) {
            var mudou = false
            for ((id, p) in pendenciasPorEventoId.entries.toList()) {
                if (p.tipo != TipoPendencia.PERGUNTA || p.destino != conversa) continue
                val atual = p.pergunta
                val nova =
                    when {
                        atual == null -> aberta
                        atual.evento == aberta.evento && atual.opcoes.isEmpty() -> enriquecerPergunta(atual, aberta)
                        else -> atual
                    }
                if (nova != atual) {
                    pendenciasPorEventoId[id] = p.copy(pergunta = nova)
                    mudou = true
                }
            }
            if (mudou) pendencias.value = pendenciasPorEventoId.values.toList()
        }
    }

    private suspend fun processarSinalAtencao(quadro: QuadroRpc.SinalAtencao) {
        val ack = synchronized(travaWorkspace) {
            if (quadro.workspaceId != workspaceId) return
            val duplicado =
                quadro.cursor <= _cursorAtencao.value && quadro.eventoId in eventosAtencaoProcessados
            if (duplicado) return

            eventosAtencaoProcessados.add(quadro.eventoId)
            synchronized(pendenciasPorEventoId) {
                if (quadro.resolvido) {
                    val removida = pendenciasPorEventoId.remove(quadro.eventoId)
                    // Também limpa entrada correspondente se o evento de resolução usou novo eventoId.
                    val iter = pendenciasPorEventoId.entries.iterator()
                    while (iter.hasNext()) {
                        val p = iter.next().value
                        if (removida == null && p.tipo == quadro.pendenciaTipo && p.destino == quadro.destino) {
                            iter.remove()
                        }
                    }
                } else {
                    pendenciasPorEventoId[quadro.eventoId] = hidratarCartaoDeSinal(quadro)
                }
                pendencias.value = pendenciasPorEventoId.values.toList()
            }

            if (quadro.cursor > _cursorAtencao.value) {
                _cursorAtencao.value = quadro.cursor
            }
            QuadroRpc.SinalAtencaoAck(workspaceId, _cursorAtencao.value)
        }
        enviar(ack)
    }

    private fun hidratarCartaoDeSinal(quadro: QuadroRpc.SinalAtencao): PendenciaAtencao {
        val pendencia = PendenciaAtencao(
            quadro.pendenciaTipo, quadro.destino, quadro.titulo,
            quadro.mesaChave, quadro.abaId, quadro.agente, quadro.escopoNome,
        )
        val obj = quadro.payloadJson?.let { runCatching { JSONObject(it) }.getOrNull() } ?: return pendencia
        val evento = obj.optLong("evento", -1L)
        if (evento < 0) return pendencia
        return when (quadro.pendenciaTipo) {
            TipoPendencia.PERMISSAO -> {
                val cartao = ProjecaoConversa.permissao(quadro.destino, evento, obj, agora(), gerarUuid)
                    ?: return pendencia
                permissao.value = cartao
                pendencia.copy(permissao = cartao)
            }
            TipoPendencia.PERGUNTA -> {
                val opcoes = obj.optJSONArray("opcoes")?.let(ProjecaoConversa::opcoesDe).orEmpty()
                val doSinal = CartaoPergunta(
                    evento, quadro.destino, obj.opt("titulo") as? String ?: quadro.titulo, opcoes,
                    textoLivre = obj.optBoolean("texto_livre", opcoes.isEmpty()),
                    detalhe = obj.opt("detalhe") as? String,
                )
                // Sinal sem opções (servidor antigo): nunca sobrescreve o cartão completo que o fio já trouxe.
                val cartao = if (opcoes.isEmpty()) completarComPerguntaConhecida(doSinal) else doSinal
                pergunta.value = cartao
                pendencia.copy(pergunta = cartao)
            }
            TipoPendencia.AJUDA -> pendencia
        }
    }

    /** O cartão que já temos para a mesma `(conversa, evento)`: o aberto agora ou o da pergunta aberta no fio guardado. */
    private fun completarComPerguntaConhecida(doSinal: CartaoPergunta): CartaoPergunta {
        val conhecidoAgora = pergunta.value.takeIf { it.conversa == doSinal.conversa && it.evento == doSinal.evento }
        val doFio =
            synchronized(brutosPorConversa) { brutosPorConversa[doSinal.conversa]?.let { TreeMap(it) } }
                ?.let { ProjecaoConversa.perguntaAberta(doSinal.conversa, it) }
                ?.takeIf { it.first.toLong() == doSinal.evento }?.second
        val melhor =
            listOfNotNull(conhecidoAgora, doFio).firstOrNull { it.opcoes.isNotEmpty() }
                ?: listOfNotNull(conhecidoAgora, doFio).firstOrNull { !it.detalhe.isNullOrBlank() }
                ?: return doSinal
        // a resposta já enviada daqui, se houver, fica
        return melhor.copy(resposta = conhecidoAgora?.resposta ?: melhor.resposta)
    }

    private fun removerPendenciasPorTipoEDestino(tipo: TipoPendencia, destino: String, evento: Long? = null) {
        synchronized(pendenciasPorEventoId) {
            val iter = pendenciasPorEventoId.entries.iterator()
            while (iter.hasNext()) {
                val p = iter.next().value
                val indice = p.pergunta?.evento ?: p.permissao?.evento
                if (p.tipo == tipo && p.destino == destino && (indice == null || indice == evento)) iter.remove()
            }
            pendencias.value = pendenciasPorEventoId.values.toList()
        }
    }

    private fun extrairEventosDeSnapshot(conversaUuid: String, json: String): List<EventoConversa> {
        val obj = runCatching { JSONObject(json) }.getOrNull() ?: return emptyList()
        val arr = obj.optJSONArray("eventos") ?: return listOfNotNull(extrairEventoObjeto(conversaUuid, obj))
        return buildList {
            for (i in 0 until arr.length()) {
                arr.optJSONObject(i)?.let { ev ->
                    extrairEventoObjeto(conversaUuid, ev)?.let(::add)
                }
            }
        }
    }

    private fun extrairEventoUnico(conversaUuid: String, json: String): EventoConversa? {
        val obj = runCatching { JSONObject(json) }.getOrNull() ?: return null
        return extrairEventoObjeto(conversaUuid, obj)
    }

    private fun extrairEventoObjeto(conversaUuid: String, obj: JSONObject): EventoConversa? {
        val id = if (obj.has("evento")) obj.optLong("evento", -1L) else obj.optLong("id", -1L)
        if (id < 0L) return null
        val acoesArr: JSONArray? = obj.optJSONArray("acoes")
        val acoes =
            if (acoesArr != null) List(acoesArr.length()) { acoesArr.getString(it) } else emptyList()
        val arquivo = if (!obj.has("arquivo") || obj.isNull("arquivo")) null else obj.getString("arquivo")
        return EventoConversa(
            evento = id,
            conversa = conversaUuid,
            texto = obj.optString("texto", ""),
            dePaulo = obj.optBoolean("de_paulo", false),
            acoes = acoes,
            arquivo = arquivo,
        )
    }

    private fun conversaAtualParaPastaTrabalho(): String? =
        _conversaAtiva.value ?: conversas.value.firstOrNull()?.id

    companion object {
        const val LIMITE_PAGINA = 15
        private const val ESPERA_NOVA_GERACAO_MS = 2_000L
        private const val PRAZO_GRACA_OTIMISTA_MS = 3_000L
        private const val LIMITE_LISTA_BYTE_LEGADO = 262_144
        private const val LIMITE_TEXTO_MEMORIA_BYTES = 4 * 1024 * 1024
        private val ESTADOS_FINAIS = setOf("pronta", "falhou", "parada", "interrompida", "cancelada")
        const val CODIGO_NAO_EH_MANDATARIO = "nao_eh_mandatario"
        const val CODIGO_GERACAO_DIVERGENTE = "geracao_divergente"

        /** Validação defensiva local alinhada com `core/src/rede/rpc.rs::validar_caminho_anexo_conversa`. */
        fun caminhoRelativoSeguro(caminho: String): Boolean {
            val s = caminho.trim()
            if (s.isEmpty()) return false
            if (s.contains('\u0000') || s.contains(':') || s.startsWith('/') || s.startsWith('\\')) {
                return false
            }
            if (s.lowercase().contains("cofre.db")) return false
            val segmentos = s.split('/', '\\')
            return segmentos.none { it.isEmpty() || it == "." || it == ".." }
        }
    }
}
