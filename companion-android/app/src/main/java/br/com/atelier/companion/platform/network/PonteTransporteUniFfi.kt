package br.com.atelier.companion.platform.network

import br.com.atelier.companion.data.wire.registrarLogCompanion
import br.com.atelier.companion.model.DesafioIngresso
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/**
 * [PonteTransporte] real: canal urgente mTLS e transferência P0 sobre a biblioteca Rust, com a
 * identidade e o estado de pareamento cifrados no [CofreEstadoTransporte] (Keystore).
 *
 * Toda chamada nativa bloqueia, então roda em [io]. A escuta de quadros fica parada enquanto não
 * há conexão (espera o [conectado] mudar, sem laço de verificação) e, conectada, bloqueia no
 * Rust por até [esperaEscutaMs] por vez.
 */
class PonteTransporteUniFfi(
    private val nativo: TransporteNativo,
    private val cofre: CofreEstadoTransporte,
    private val nomeDispositivo: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    private val esperaEscutaMs: Int = 500,
    private val pausaAposErroMs: Long = 500,
    /** Destino do arquivo baixado por P0 (o app grava no cache privado). */
    private val salvarArquivo: suspend (caminho: String, dados: ByteArray) -> Unit = { _, _ -> },
) : PonteTransporte {
    override suspend fun iniciarUploadAnexo(
        bancadaId: String,
        conversaUuid: String,
        geracaoEsperada: Long,
        nome: String,
        mime: String?,
        tamanhoBytes: Long,
        sha256: String,
    ): UploadIniciadoTransporte =
        comUpload {
            nativo.iniciarUploadAnexo(
                bancadaId, conversaUuid, geracaoEsperada, nome, mime, tamanhoBytes, sha256,
            )
        }

    override suspend fun enviarChunkUploadAnexo(
        uploadId: String,
        indice: Long,
        dados: ByteArray,
    ): UploadChunkAckTransporte = comUpload { nativo.enviarChunkUploadAnexo(uploadId, indice, dados) }

    override suspend fun finalizarUploadAnexo(
        uploadId: String,
        geracaoEsperada: Long,
    ): UploadFinalizadoTransporte = comUpload { nativo.finalizarUploadAnexo(uploadId, geracaoEsperada) }

    override suspend fun cancelarUploadAnexo(uploadId: String): Unit =
        comUpload { nativo.cancelarUploadAnexo(uploadId) }

    /**
     * Roda a chamada nativa bloqueante em [io]. A falha volta ao chamador (que decide entre retomar
     * e desistir); só queda de conexão atualiza o estado do transporte. Recusas do PC
     * (`UPLOAD_RECUSADO`/`UPLOAD_INVALIDO`) não mexem na conexão.
     */
    private suspend fun <T> comUpload(bloco: () -> T): T =
        withContext(io) {
            try {
                bloco()
            } catch (e: ErroTransporte) {
                if (e.codigo != CodigoErroTransporte.UPLOAD_RECUSADO && e.codigo != CodigoErroTransporte.UPLOAD_INVALIDO) {
                    registrarFalha(e)
                }
                throw e
            }
        }

    private val _conectado = MutableStateFlow(false)

    /** `true` entre uma conexão aberta e a queda/desconexão. */
    override val conectado: StateFlow<Boolean> = _conectado

    override fun estaConectado(): Boolean = _conectado.value && nativo.estaConectado()

    override fun sinalizarDesconectado() {
        runCatching { desconectar() }
    }

    private val _conexao = MutableStateFlow<InfoConexao?>(null)
    val conexao: StateFlow<InfoConexao?> = _conexao

    private val _ultimoErro = MutableStateFlow<ErroTransporte?>(null)
    val ultimoErro: StateFlow<ErroTransporte?> = _ultimoErro

    private val _falhasAutenticacaoConsecutivas = MutableStateFlow(0)
    val falhasAutenticacaoConsecutivas: StateFlow<Int> = _falhasAutenticacaoConsecutivas

    override val ultimoCodigoErro: CodigoErroTransporte?
        get() = _ultimoErro.value?.codigo

    override val precisaReparear: Boolean
        get() = _ultimoErro.value?.codigo?.exigeNovoPareamento() == true

    private val discagem = Mutex()
    private var identidadeInformada = false

    /** Computador escolhido à mão (Multi-PC): reconexões tentam ele primeiro e, se falhar, qualquer um. */
    @Volatile private var parPreferido: String? = null
    @Volatile private var p0Cancelado = false

    val temEstadoPareado: Boolean
        get() = cofre.temEstadoPareado

    /** Devolve a identidade do aparelho, gerando e guardando (cifrada) na primeira vez. */
    suspend fun gerarOuCarregarIdentidade(nome: String = nomeDispositivo): String =
        withContext(io) {
            cofre.lerIdentidade()
                ?: nativo.gerarIdentidadeJson(nome).also { cofre.salvarIdentidade(it) }
        }

    /**
     * Pareia com o PC do QR, guarda o estado cifrado e abre a conexão mTLS. Falha de pareamento
     * (QR inválido, PC recusou ou inacessível) lança [ErroTransporte] e não grava nada. Se o
     * pareamento passa mas a conexão logo em seguida falha, o estado fica salvo e a falha fica em
     * [ultimoErro]: o app reconecta com [reconectar].
     */
    suspend fun parearComQr(qrTexto: String, nome: String = nomeDispositivo): EstadoPareado =
        withContext(io) {
            discagem.withLock {
                val identidade = gerarOuCarregarIdentidade(nome)
                val estado = nativo.parearComQr(identidade, qrTexto, nome)
                cofre.salvarEstado(estado.estadoJson)
                runCatchingTransporte { abrirConexao(estado.estadoJson) }
                estado
            }
        }

    /**
     * Ingresso direto, etapa 1: bate na porta do PC por [hostOuIp] (nome, IP ou `host:porta`) e devolve
     * o código de 6 dígitos para a tela. Nada é gravado até o PC aceitar.
     */
    suspend fun iniciarIngressoDireto(hostOuIp: String, nome: String = nomeDispositivo): DesafioIngresso =
        withContext(io) {
            val identidade = gerarOuCarregarIdentidade(nome)
            nativo.iniciarIngressoDireto(identidade, hostOuIp.trim(), nome)
        }

    /**
     * Ingresso direto, etapa 2: espera o Aceitar no PC (sem segurar o [discagem], para o cancelamento
     * e a reconexão não travarem), guarda o estado cifrado e abre a conexão mTLS. Se o pedido passa
     * mas a conexão falha em seguida, o estado fica salvo e a falha fica em [ultimoErro].
     */
    suspend fun aguardarAprovacaoIngresso(sessaoId: String): EstadoPareado =
        withContext(io) {
            val estado = nativo.aguardarAprovacaoIngresso(sessaoId)
            discagem.withLock {
                cofre.salvarEstado(estado.estadoJson)
                parPreferido = null
                runCatchingTransporte { abrirConexao(estado.estadoJson) }
            }
            estado
        }

    /** Aborta o pedido direto e acorda a espera da etapa 2. */
    suspend fun cancelarIngressoDireto(sessaoId: String) {
        withContext(io) { nativo.cancelarIngressoDireto(sessaoId) }
    }

    override suspend fun registrarParesRede(pares: List<ParEstado>) {
        if (pares.isEmpty()) return
        withContext(io) {
            discagem.withLock {
                val estado = cofre.lerEstado() ?: return@withLock
                try {
                    val novo = nativo.atualizarParesEstadoJson(estado, pares)
                    if (novo.estadoJson != estado) cofre.salvarEstado(novo.estadoJson)
                } catch (_: ErroTransporte) {
                    // Endereço velho no estado só atrasa a próxima reconexão; nunca derruba a atual.
                }
            }
        }
    }

    override suspend fun conectarNoPar(deviceId: String): Boolean =
        withContext(io) {
            discagem.withLock {
                val estado = cofre.lerEstado() ?: return@withLock false
                desconectar()
                parPreferido = deviceId
                if (runCatchingTransporte { abrirConexao(estado, deviceId, recuarParaQualquer = false) }) {
                    return@withLock true
                }
                // O PC pedido não respondeu: segue em qualquer outro para não deixar o celular sem rede.
                parPreferido = null
                runCatchingTransporte { abrirConexao(estado, null, recuarParaQualquer = false) }
            }
        }

    fun decodificarQrNativo(texto: String): QrNativo = nativo.decodificarQr(texto)

    /** Reabre a conexão com o estado guardado; reaproveita a atual se ainda estiver de pé. */
    suspend fun conectar(): Boolean = reconectar(RotaRede.LAN)

    override suspend fun reconectar(rota: RotaRede): Boolean =
        withContext(io) {
            if (rota == RotaRede.NENHUMA) return@withContext false
            discagem.withLock {
                if (nativo.estaConectado()) {
                    _conectado.value = true
                    return@withLock true
                }
                val estado = cofre.lerEstado() ?: return@withLock false
                runCatchingTransporte { abrirConexao(estado) }
            }
        }

    override suspend fun enviarQuadro(json: String): Boolean =
        withContext(io) {
            try {
                nativo.enviarQuadroUrgente(json)
                true
            } catch (e: CancellationException) {
                throw e
            } catch (e: ErroTransporte) {
                // Quem enviou trata a falha imediatamente (sem esperar 15s); nunca derruba o app.
                registrarFalha(e)
                false
            } catch (t: Throwable) {
                _conectado.value = false
                _ultimoErro.value =
                    ErroTransporte(
                        CodigoErroTransporte.FALHA_LOCAL,
                        t.message ?: "falha ao enviar quadro",
                        t,
                    )
                false
            }
        }

    override fun quadrosRecebidos(): Flow<String> =
        flow {
                while (true) {
                    _conectado.first { it }
                    val quadro =
                        try {
                            try {
                                nativo.receberQuadroUrgente(esperaEscutaMs)
                            } finally {
                                discagem.withLock {
                                    // O canal pode cair junto com o push. Só o despareamento invalida o cofre.
                                    if (identidadeInformada) persistirEstadoAtualizado()
                                }
                            }
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: ErroTransporte) {
                            registrarFalha(e)
                            if (e.codigo != CodigoErroTransporte.DESCONECTADO) {
                                delay(pausaAposErroMs)
                            }
                            null
                        } catch (t: Throwable) {
                            _conectado.value = false
                            _ultimoErro.value =
                                ErroTransporte(
                                    CodigoErroTransporte.FALHA_LOCAL,
                                    t.message ?: "falha ao receber quadro",
                                    t,
                                )
                            delay(pausaAposErroMs)
                            null
                        }
                    if (quadro != null) emit(quadro)
                }
            }
            .flowOn(io)

    override suspend fun baixarCargaP0(
        workspaceId: String,
        caminho: String,
        aoProgredir: (Float) -> Unit,
    ): Boolean = false // sem descritor não há o que baixar; veja baixarTransferenciaP0

    override val suportaTransferenciaP0Bytes: Boolean = true

    override suspend fun baixarTransferenciaP0(
        caminho: String,
        descritorJson: String,
        aoProgredir: (Float) -> Unit,
    ): Boolean = baixarTransferenciaP0Bytes(caminho, descritorJson, aoProgredir) != null

    override suspend fun baixarTransferenciaP0Bytes(
        caminho: String,
        descritorJson: String,
        aoProgredir: (Float) -> Unit,
    ): ByteArray? =
        withContext(io) {
            p0Cancelado = false
            aoProgredir(0f)
            try {
                val dados = nativo.baixarTransferenciaP0(descritorJson)
                if (p0Cancelado) return@withContext null
                salvarArquivo(caminho, dados)
                aoProgredir(1f)
                dados
            } catch (e: ErroTransporte) {
                registrarFalha(e)
                null
            }
        }

    /** O Rust não interrompe um download no meio: o resultado é descartado ao terminar. */
    override suspend fun cancelarCargaP0() {
        p0Cancelado = true
    }

    override fun desconectar() {
        try {
            nativo.desconectar()
        } finally {
            _conectado.value = false
            _conexao.value = null
        }
    }

    /** Desconecta e apaga identidade, estado e a chave do Keystore. */
    suspend fun desparear() = withContext(io) {
        discagem.withLock {
            desconectar()
            nativo.tomarEstadoAtualizadoJson()
            cofre.apagarTudo()
            identidadeInformada = false
            _ultimoErro.value = null
            _falhasAutenticacaoConsecutivas.value = 0
        }
    }

    /**
     * Conecta em qualquer `Par` online da Rede Pessoal (ou, com [par], só nele; falhando, volta a
     * qualquer um quando [recuarParaQualquer]).
     */
    private fun abrirConexao(
        estadoJson: String,
        par: String? = parPreferido,
        recuarParaQualquer: Boolean = true,
    ) {
        if (!identidadeInformada) {
            try {
                cofre.lerIdentidade()?.let { nativo.informarIdentidadeJson(it) }
                identidadeInformada = true
            } catch (t: Throwable) {
                registrarLogCompanion(
                    "informar_identidade",
                    "estado=falha erro=${t.javaClass.simpleName}",
                    falha = true,
                )
            }
        }
        val info =
            try {
                nativo.conectarPar(estadoJson, par, emptyList())
            } catch (e: ErroTransporte) {
                if (par == null || !recuarParaQualquer) throw e
                parPreferido = null
                nativo.conectarPar(estadoJson, null, emptyList())
            } finally {
                persistirEstadoAtualizado()
            }
        _conexao.value = info
        _ultimoErro.value = null
        _falhasAutenticacaoConsecutivas.value = 0
        _conectado.value = true
    }

    private fun persistirEstadoAtualizado() {
        val atualizado = runCatching { nativo.tomarEstadoAtualizadoJson() }.getOrNull() ?: return
        try {
            cofre.salvarEstado(atualizado)
        } catch (t: Throwable) {
            registrarLogCompanion(
                "salvar_estado",
                "estado=falha erro=${t.javaClass.simpleName}",
                falha = true,
            )
        }
    }

    private fun registrarFalha(e: ErroTransporte) {
        if (!precisaReparear) _ultimoErro.value = e
        if (e.codigo == CodigoErroTransporte.AUTENTICACAO_RECUSADA) {
            _falhasAutenticacaoConsecutivas.value += 1
        } else if (e.codigo != CodigoErroTransporte.DESCONECTADO) {
            _falhasAutenticacaoConsecutivas.value = 0
        }
        if (e.codigo == CodigoErroTransporte.DESCONECTADO || !nativo.estaConectado()) {
            // Uma queda atrasada de uma conexão antiga não pode derrubar a nova.
            _conectado.value = nativo.estaConectado()
        }
    }

    private inline fun runCatchingTransporte(bloco: () -> Unit): Boolean =
        try {
            bloco()
            true
        } catch (e: ErroTransporte) {
            _conectado.value = false
            _conexao.value = null
            _ultimoErro.value = e
            if (e.codigo == CodigoErroTransporte.AUTENTICACAO_RECUSADA) {
                _falhasAutenticacaoConsecutivas.value += 1
            } else {
                _falhasAutenticacaoConsecutivas.value = 0
            }
            false
        }
}
