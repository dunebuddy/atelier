package br.com.atelier.companion.data.wire

import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.ArquivoAlterado
import br.com.atelier.companion.model.CanalSwarm
import br.com.atelier.companion.model.CartaoPergunta
import br.com.atelier.companion.model.CartaoPermissao
import br.com.atelier.companion.model.ConversaResumo
import br.com.atelier.companion.model.DiffUnificado
import br.com.atelier.companion.model.EntradaWorkspace
import br.com.atelier.companion.model.EstadoConexao
import br.com.atelier.companion.model.EventoConversa
import br.com.atelier.companion.model.MandatarioInfo
import br.com.atelier.companion.model.MensagemSwarm
import br.com.atelier.companion.model.PendenciaAtencao
import br.com.atelier.companion.model.PlanoItem
import br.com.atelier.companion.model.TarefaOrquestrador
import br.com.atelier.companion.model.Tema
import br.com.atelier.companion.model.TipoPendencia
import br.com.atelier.companion.model.TransferenciaP0
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import java.util.Base64
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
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
    bancadaId: String,
    private val deviceId: String,
    private val appVersao: String = "0.1.0",
    temaInicial: Tema = Tema.ESCURO,
    temaDesktopInicial: Tema? = null,
    cursorInicial: Long = 0L,
    private val timeoutMs: Long = 15_000L,
    private val gerarUuid: () -> String = { UUID.randomUUID().toString() },
    private val agora: () -> Long = { System.currentTimeMillis() / 1000 },
) : CompanionRepository {

    override val tema = MutableStateFlow(temaInicial)
    override val temaDesktop = MutableStateFlow(temaDesktopInicial)
    override val conexao = MutableStateFlow<EstadoConexao?>(null)
    override val conversas = MutableStateFlow<List<ConversaResumo>>(emptyList())
    override val eventos = MutableStateFlow<List<EventoConversa>>(emptyList())
    override val emResposta = MutableStateFlow<String?>(null)
    override val pergunta =
        MutableStateFlow(CartaoPergunta(0L, "", "", emptyList(), textoLivre = false))
    override val permissao = MutableStateFlow(CartaoPermissao(0L, "", "", "", 0L))
    override val pendencias = MutableStateFlow<List<PendenciaAtencao>>(emptyList())
    override val alterados = MutableStateFlow<List<ArquivoAlterado>>(emptyList())
    override val transferencia = MutableStateFlow<TransferenciaP0?>(null)
    override val plano = MutableStateFlow<List<PlanoItem>>(emptyList())
    override val tarefas = MutableStateFlow<List<TarefaOrquestrador>>(emptyList())
    override val canais = MutableStateFlow<List<CanalSwarm>>(emptyList())
    override val mensagens = MutableStateFlow<List<MensagemSwarm>>(emptyList())

    private val _cursorAtencao = MutableStateFlow(cursorInicial)
    val cursorAtencao: StateFlow<Long> = _cursorAtencao

    private val _ultimoErroRpc = MutableStateFlow<ErroRpc?>(null)
    val ultimoErroRpc: StateFlow<ErroRpc?> = _ultimoErroRpc

    private val _conversaAtiva = MutableStateFlow<String?>(null)
    val conversaAtiva: StateFlow<String?> = _conversaAtiva

    /**
     * Vazio até o `companion_hello_resp`: o QR de pareamento não traz a bancada, então ela é
     * descoberta pelas `bancadas_autorizadas` do mandatário (a primeira visível).
     */
    @Volatile private var bancadaId: String = bancadaId

    private val geracoesPorConversa = ConcurrentHashMap<String, Long>()
    private val pendenciasPorEventoId = LinkedHashMap<String, PendenciaAtencao>()
    private val eventosAtencaoProcessados = HashSet<String>()
    private val diffsCache = ConcurrentHashMap<String, DiffUnificado>()

    private val pendentes = ConcurrentHashMap<String, CompletableDeferred<QuadroRpc>>()
    private val pendentesMutantes = ConcurrentHashMap.newKeySet<String>()
    @Volatile private var helloPendente: CompletableDeferred<QuadroRpc.CompanionHelloResp>? = null

    private var jobEscuta: Job? = null
    private var jobCargaP0: Job? = null

    init {
        iniciarEscuta()
    }

    private fun iniciarEscuta() {
        jobEscuta?.cancel()
        jobEscuta =
            escopo.launch {
                ponte.quadrosRecebidos().collect { bruto ->
                    val quadro =
                        try {
                            CodecQuadrosRpc.desserializar(bruto)
                        } catch (_: IllegalArgumentException) {
                            return@collect
                        }
                    processarQuadroRecebido(quadro)
                }
            }
    }

    fun encerrar() {
        cancelarComandosMutantesPendentes("repositorio_encerrado")
        pendentes.values.forEach { it.cancel() }
        pendentes.clear()
        helloPendente?.cancel()
        helloPendente = null
        jobCargaP0?.cancel()
        jobEscuta?.cancel()
    }

    /** Conecta pela [rota], faz `companion_hello`, reconcilia `sinal_atencao` e atualiza conversas. */
    suspend fun conectar(rota: RotaRede = RotaRede.LAN): Boolean {
        val voltou = ponte.reconectar(rota)
        if (!voltou) {
            conexao.update { it?.copy(reconectando = false) }
            return false
        }
        val esperaHello = CompletableDeferred<QuadroRpc.CompanionHelloResp>()
        helloPendente = esperaHello
        enviar(
            QuadroRpc.CompanionHello(
                appVersao = appVersao,
                deviceId = deviceId,
                bancadasSolicitadas = listOfNotNull(bancadaId.ifEmpty { null }),
                ultimoCursorAtencao = _cursorAtencao.value,
            )
        )
        val respHello = withTimeoutOrNull(timeoutMs) { esperaHello.await() }
        helloPendente = null
        if (respHello == null || !respHello.ok) {
            _ultimoErroRpc.value =
                ErroRpc("hello_falhou", respHello?.erro ?: "sem resposta ao companion_hello")
            conexao.update { it?.copy(reconectando = false) }
            return false
        }

        if (bancadaId.isEmpty()) {
            val descoberta = respHello.bancadasAutorizadas.firstOrNull()
            if (descoberta == null) {
                _ultimoErroRpc.value =
                    ErroRpc("sem_bancada", "o PC não liberou nenhuma bancada para este celular")
                conexao.update { it?.copy(reconectando = false) }
                return false
            }
            bancadaId = descoberta
        }

        Tema.nativoPorSlug(respHello.temaAtivo)?.let { temaDesktop.value = it }

        conexao.value =
            EstadoConexao(
                mandatario =
                    MandatarioInfo(
                        deviceId = respHello.mandatarioDeviceId,
                        nome = respHello.mandatarioNome,
                        rota = respHello.rota,
                        ultimoContato = respHello.servidorUnix.takeIf { it > 0 } ?: agora(),
                        vigenciaAte = respHello.vigenciaAte,
                    ),
                reconectando = false,
            )

        // Somente operações idempotentes após conectar/reconectar:
        enviar(QuadroRpc.SinalAtencaoAssinar(bancadaId, _cursorAtencao.value))
        atualizarConversas()
        _conversaAtiva.value?.let { assinarConversa(it) }
        return true
    }

    /** Seleciona e assina o streaming de uma conversa específica. */
    suspend fun assinarConversa(conversaUuid: String) {
        val anterior = _conversaAtiva.value
        if (anterior != null && anterior != conversaUuid) {
            enviar(QuadroRpc.ConversaDesassinar(bancadaId, anterior))
        }
        _conversaAtiva.value = conversaUuid
        val ultimoId = eventos.value.filter { it.conversa == conversaUuid }.maxOfOrNull { it.evento }
        enviar(QuadroRpc.ConversaAssinar(bancadaId, conversaUuid, ultimoEvento = ultimoId))
    }

    suspend fun atualizarConversas(): List<ConversaResumo> {
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaListarResp>(
                reqId,
                QuadroRpc.ConversaListarReq(reqId, bancadaId),
                mutante = false,
            ) ?: return conversas.value
        if (!resp.ok) {
            _ultimoErroRpc.value = ErroRpc("conversa_listar_erro", resp.erro ?: "falha ao listar")
            return conversas.value
        }
        resp.conversas.forEach { geracoesPorConversa[it.conversaUuid] = it.mandatarioGeracao }
        val lista = resp.conversas.map { it.paraModelo() }
        conversas.value = lista
        if (_conversaAtiva.value == null && lista.isNotEmpty()) {
            _conversaAtiva.value = lista.first().id
        }
        return lista
    }

    suspend fun atualizarPlano(conversaUuid: String) {
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaPlanoResp>(
                reqId,
                QuadroRpc.ConversaPlanoReq(reqId, bancadaId, conversaUuid),
                mutante = false,
            ) ?: return
        if (resp.ok) {
            plano.value = resp.plano.map { it.paraModelo() }
            tarefas.value = resp.tarefas.map { it.paraModelo() }
        }
    }

    suspend fun atualizarCanaisSwarm() {
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.SwarmCanaisListarResp>(
                reqId,
                QuadroRpc.SwarmCanaisListarReq(reqId, bancadaId),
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
                QuadroRpc.SwarmCanalLerReq(reqId, bancadaId, canalId, aposSeq),
                mutante = false,
            ) ?: return
        if (resp.ok) {
            val novas = resp.mensagens.map { it.paraModelo() }
            mensagens.update { atual -> atual.filterNot { it.canal == canalId } + novas }
        }
    }

    override suspend fun parearDemo() {
        conectar(RotaRede.LAN)
    }

    override suspend fun reconectar() {
        // Regra de ouro: NUNCA reenviar comandos mutantes pendentes ao reconectar.
        cancelarComandosMutantesPendentes("reconexao_em_curso")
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
        val conversaId = atual.conversa.ifEmpty { _conversaAtiva.value ?: return }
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
                if (p.evento == evento) p.copy(resposta = valor.trim()) else p
            }
            removerPendenciasPorTipoEDestino(TipoPendencia.PERGUNTA, conversaId)
        }
    }

    override suspend fun aprovarPermissao(cartao: CartaoPermissao, assinatura: ByteArray?) {
        if (cartao.opcao != null) return
        if (cartao.expiraEm <= agora()) {
            permissao.compareAndSet(cartao, cartao.copy(opcao = "expirada"))
            removerPendenciasPorTipoEDestino(TipoPendencia.PERMISSAO, cartao.conversa)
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
            removerPendenciasPorTipoEDestino(TipoPendencia.PERMISSAO, cartao.conversa)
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
            removerPendenciasPorTipoEDestino(TipoPendencia.PERMISSAO, cartao.conversa)
        }
    }

    override suspend fun enviarMensagem(conversa: String, texto: String) {
        if (texto.isBlank()) return
        val reqId = gerarUuid()
        val resp =
            enviarComandoMutante(
                requestUuid = reqId,
                conversaUuid = conversa,
                acao = AcaoConversaWire.Enviar(texto = texto.trim()),
            ) ?: return
        if (resp.ok) {
            emResposta.value = conversa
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

    override suspend fun listarPasta(caminho: String): List<EntradaWorkspace> {
        if (caminho.isNotEmpty() && !caminhoRelativoSeguro(caminho)) return emptyList()
        val conversaId = conversaAtualParaWorkspace() ?: return emptyList()
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaExplorarResp>(
                reqId,
                QuadroRpc.ConversaExplorarReq(reqId, bancadaId, conversaId, caminho),
                mutante = false,
            ) ?: return emptyList()
        if (!resp.ok) return emptyList()
        if (caminho.isEmpty() && resp.alterados.isNotEmpty()) {
            alterados.value = resp.alterados.map { it.paraModelo() }
        }
        return resp.entradas.map { it.paraModelo() }
    }

    override suspend fun abrirArquivo(caminho: String): EntradaWorkspace? {
        if (!caminhoRelativoSeguro(caminho)) return null
        val conversaId = conversaAtualParaWorkspace() ?: return null
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaArquivoAbrirResp>(
                reqId,
                QuadroRpc.ConversaArquivoAbrirReq(
                    reqId,
                    bancadaId,
                    conversaId,
                    caminho,
                    incluirDiff = true,
                ),
                mutante = false,
            ) ?: return null
        if (!resp.ok) return null
        resp.diff?.let { diffsCache[caminho] = it.paraModelo() }
        val bytes =
            resp.dadosB64?.let { b64 ->
                runCatching { Base64.getDecoder().decode(b64).toList() }.getOrNull()
            }
        return EntradaWorkspace(
            caminho = resp.caminhoRelativo,
            pasta = false,
            tamanho = resp.tamanho,
            conteudo = resp.conteudo.orEmpty(),
            imagem = bytes,
        )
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
        transferencia.value = TransferenciaP0(caminho, 0f)
        val tarefa =
            escopo.launch {
                try {
                    val aoProgredir: (Float) -> Unit = { progresso ->
                        transferencia.update { atual ->
                            if (atual == null || atual.cancelada) atual
                            else atual.copy(progresso = progresso.coerceIn(0f, 1f))
                        }
                    }
                    val descritor = descritorP0(caminho)
                    val concluido =
                        if (descritor != null) ponte.baixarTransferenciaP0(caminho, descritor, aoProgredir)
                        else ponte.baixarCargaP0(bancadaId, caminho, aoProgredir)
                    if (concluido) {
                        transferencia.update { atual ->
                            if (atual == null || atual.cancelada) atual else atual.copy(progresso = 1f)
                        }
                    }
                } catch (_: CancellationException) {
                    transferencia.update { it?.copy(cancelada = true) }
                }
            }
        jobCargaP0 = tarefa
        tarefa.join()
    }

    /** Pede ao PC o descritor P0 do arquivo (`conversa_arquivo_abrir_resp`) em JSON para a ponte. */
    private suspend fun descritorP0(caminho: String): String? {
        val conversaId = conversaAtualParaWorkspace() ?: return null
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.ConversaArquivoAbrirResp>(
                reqId,
                QuadroRpc.ConversaArquivoAbrirReq(
                    reqId,
                    bancadaId,
                    conversaId,
                    caminho,
                    incluirDiff = false,
                ),
                mutante = false,
            ) ?: return null
        if (!resp.ok) return null
        return JSONObject()
            .put("transferencia_id", resp.transferenciaId ?: return null)
            .put("tamanho_bytes", resp.tamanhoBytes ?: return null)
            .put("tamanho_chunk", resp.tamanhoChunk ?: return null)
            .put("total_chunks", resp.totalChunks ?: return null)
            .put("sha256", resp.sha256 ?: return null)
            .put("expira_em", resp.expiraEm ?: return null)
            .toString()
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
        if (texto.isBlank()) return
        val reqId = gerarUuid()
        val resp =
            requisitar<QuadroRpc.SwarmCanalResponderResp>(
                reqId,
                QuadroRpc.SwarmCanalResponderReq(reqId, bancadaId, canal, texto.trim()),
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

    // ---------- Internos de protocolo ----------

    private suspend fun enviarComandoMutante(
        requestUuid: String,
        conversaUuid: String,
        acao: AcaoConversaWire,
        assinaturaPermissaoV2: AssinaturaPermissaoV2Wire? = null,
    ): QuadroRpc.ConversaCmdResp? {
        val geracao = geracoesPorConversa[conversaUuid] ?: 0L
        val quadro =
            QuadroRpc.ConversaCmd(
                requestUuid = requestUuid,
                bancadaId = bancadaId,
                conversaUuid = conversaUuid,
                geracaoEsperada = geracao,
                acao = acao,
                assinaturaPermissaoV2 = assinaturaPermissaoV2,
            )
        val resp = requisitar<QuadroRpc.ConversaCmdResp>(requestUuid, quadro, mutante = true)
            ?: return null
        if (!resp.ok) {
            val codigo = resp.codigo ?: "erro_rpc"
            val mensagem = resp.erro ?: "comando remoto recusado"
            if (codigo == CODIGO_NAO_EH_MANDATARIO || codigo == CODIGO_GERACAO_DIVERGENTE) {
                tratarRedirecionamentoMandatario(conversaUuid, resp)
            } else {
                _ultimoErroRpc.value = ErroRpc(codigo, mensagem, redirecionado = false)
            }
        }
        return resp
    }

    private suspend fun tratarRedirecionamentoMandatario(
        conversaUuid: String,
        resp: QuadroRpc.ConversaCmdResp,
    ) {
        val codigo = resp.codigo ?: CODIGO_NAO_EH_MANDATARIO
        _ultimoErroRpc.value =
            ErroRpc(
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
        if (resp.novaGeracao == null || resp.novoMandatarioDeviceId == null) {
            atualizarConversas()
        }
        enviar(QuadroRpc.ConversaAssinar(bancadaId, conversaUuid, ultimoEvento = null))
    }

    private suspend inline fun <reified T : QuadroRpc> requisitar(
        requestUuid: String,
        quadro: QuadroRpc,
        mutante: Boolean,
    ): T? {
        val deferred = CompletableDeferred<QuadroRpc>()
        pendentes[requestUuid] = deferred
        if (mutante) pendentesMutantes.add(requestUuid)
        try {
            enviar(quadro)
            val resposta = withTimeoutOrNull(timeoutMs) { deferred.await() }
            return resposta as? T
        } catch (_: CancellationException) {
            return null
        } finally {
            pendentes.remove(requestUuid, deferred)
            if (mutante) pendentesMutantes.remove(requestUuid)
        }
    }

    private fun cancelarComandosMutantesPendentes(motivo: String) {
        val ids = pendentesMutantes.toList()
        pendentesMutantes.clear()
        ids.forEach { id ->
            pendentes.remove(id)?.cancel(CancellationException(motivo))
        }
    }

    private suspend fun enviar(quadro: QuadroRpc) {
        ponte.enviarQuadro(CodecQuadrosRpc.serializar(quadro))
    }

    private suspend fun processarQuadroRecebido(quadro: QuadroRpc) {
        when (quadro) {
            is QuadroRpc.CompanionHelloResp -> helloPendente?.complete(quadro)
            is QuadroRpc.ConversaCmdResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaListarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaExplorarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaArquivoAbrirResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaPlanoResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.SwarmCanaisListarResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.SwarmCanalLerResp -> pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.SwarmCanalResponderResp ->
                pendentes.remove(quadro.requestUuid)?.complete(quadro)
            is QuadroRpc.ConversaStreaming -> processarStreaming(quadro)
            is QuadroRpc.SinalAtencao -> processarSinalAtencao(quadro)
            else -> {}
        }
    }

    private suspend fun processarStreaming(quadro: QuadroRpc.ConversaStreaming) {
        geracoesPorConversa[quadro.conversaUuid] = quadro.mandatarioGeracao
        when (quadro.op) {
            OpStreaming.ATRASOU -> {
                // O servidor sinalizou lag no canal: solicita snapshot completo novamente.
                enviar(QuadroRpc.ConversaAssinar(bancadaId, quadro.conversaUuid, ultimoEvento = null))
            }
            OpStreaming.TUDO -> {
                val lista = extrairEventosDeSnapshot(quadro.conversaUuid, quadro.eventoJson)
                eventos.update { atual ->
                    atual.filterNot { it.conversa == quadro.conversaUuid } + lista
                }
            }
            OpStreaming.DELTA -> {
                val item = extrairEventoUnico(quadro.conversaUuid, quadro.eventoJson) ?: return
                eventos.update { atual ->
                    val idx = atual.indexOfFirst {
                        it.conversa == item.conversa && it.evento == item.evento
                    }
                    if (idx >= 0) atual.toMutableList().also { it[idx] = item } else atual + item
                }
                val obj = runCatching { JSONObject(quadro.eventoJson) }.getOrNull()
                if (obj?.optBoolean("concluido", false) == true && emResposta.value == quadro.conversaUuid) {
                    emResposta.value = null
                }
            }
        }
    }

    private suspend fun processarSinalAtencao(quadro: QuadroRpc.SinalAtencao) {
        if (quadro.bancadaId != bancadaId) return
        val duplicado =
            quadro.cursor <= _cursorAtencao.value && quadro.eventoId in eventosAtencaoProcessados
        if (duplicado) return

        eventosAtencaoProcessados.add(quadro.eventoId)
        synchronized(pendenciasPorEventoId) {
            if (quadro.resolvido) {
                pendenciasPorEventoId.remove(quadro.eventoId)
                // Também limpa entrada correspondente se o evento de resolução usou novo eventoId.
                val iter = pendenciasPorEventoId.entries.iterator()
                while (iter.hasNext()) {
                    val p = iter.next().value
                    if (p.tipo == quadro.pendenciaTipo && p.destino == quadro.destino) {
                        iter.remove()
                    }
                }
            } else {
                pendenciasPorEventoId[quadro.eventoId] =
                    PendenciaAtencao(quadro.pendenciaTipo, quadro.destino, quadro.titulo)
            }
            pendencias.value = pendenciasPorEventoId.values.toList()
        }

        if (!quadro.resolvido && quadro.payloadJson != null) {
            hidratarCartaoDeSinal(quadro)
        }

        if (quadro.cursor > _cursorAtencao.value) {
            _cursorAtencao.value = quadro.cursor
        }
        enviar(QuadroRpc.SinalAtencaoAck(bancadaId, _cursorAtencao.value))
    }

    private fun hidratarCartaoDeSinal(quadro: QuadroRpc.SinalAtencao) {
        val obj = runCatching { JSONObject(quadro.payloadJson!!) }.getOrNull() ?: return
        when (quadro.pendenciaTipo) {
            TipoPendencia.PERMISSAO -> {
                val evento = obj.optLong("evento", 0L)
                val comando = obj.optString("comando", "")
                val sha = obj.optString("sha256_comando", "")
                val expira = obj.optLong("expira_em", agora() + 300)
                if (evento > 0 && comando.isNotEmpty() && sha.isNotEmpty()) {
                    permissao.value =
                        CartaoPermissao(
                            evento = evento,
                            conversa = quadro.destino,
                            comando = comando,
                            sha256Comando = sha,
                            expiraEm = expira,
                            requestUuid = obj.optString("request_uuid", ""),
                        )
                }
            }
            TipoPendencia.PERGUNTA -> {
                val evento = obj.optLong("evento", 0L)
                val titulo = obj.optString("titulo", quadro.titulo)
                val opcoesArr = obj.optJSONArray("opcoes")
                val opcoes =
                    if (opcoesArr != null) List(opcoesArr.length()) { opcoesArr.getString(it) }
                    else emptyList()
                if (evento > 0) {
                    pergunta.value =
                        CartaoPergunta(
                            evento = evento,
                            conversa = quadro.destino,
                            titulo = titulo,
                            opcoes = opcoes,
                            textoLivre = obj.optBoolean("texto_livre", false),
                        )
                }
            }
            TipoPendencia.AJUDA -> {}
        }
    }

    private fun removerPendenciasPorTipoEDestino(tipo: TipoPendencia, destino: String) {
        synchronized(pendenciasPorEventoId) {
            val iter = pendenciasPorEventoId.entries.iterator()
            while (iter.hasNext()) {
                val p = iter.next().value
                if (p.tipo == tipo && p.destino == destino) iter.remove()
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

    private fun conversaAtualParaWorkspace(): String? =
        _conversaAtiva.value ?: conversas.value.firstOrNull()?.id

    companion object {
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
