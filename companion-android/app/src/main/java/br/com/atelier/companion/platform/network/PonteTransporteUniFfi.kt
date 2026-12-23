package br.com.atelier.companion.platform.network

import br.com.atelier.companion.platform.security.CofreEstadoTransporte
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
    private val _conectado = MutableStateFlow(false)

    /** `true` entre uma conexão aberta e a queda/desconexão. */
    val conectado: StateFlow<Boolean> = _conectado

    private val _conexao = MutableStateFlow<InfoConexao?>(null)
    val conexao: StateFlow<InfoConexao?> = _conexao

    private val _ultimoErro = MutableStateFlow<ErroTransporte?>(null)
    val ultimoErro: StateFlow<ErroTransporte?> = _ultimoErro

    private val discagem = Mutex()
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

    override suspend fun enviarQuadro(json: String) {
        withContext(io) {
            try {
                nativo.enviarQuadroUrgente(json)
            } catch (e: ErroTransporte) {
                // Quem enviou espera a resposta com prazo e trata a falta dela; nunca derruba o app.
                registrarFalha(e)
            }
        }
    }

    override fun quadrosRecebidos(): Flow<String> =
        flow {
                while (true) {
                    _conectado.first { it }
                    val quadro =
                        try {
                            nativo.receberQuadroUrgente(esperaEscutaMs)
                        } catch (e: ErroTransporte) {
                            registrarFalha(e)
                            if (e.codigo != CodigoErroTransporte.DESCONECTADO) {
                                delay(pausaAposErroMs)
                            }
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

    override suspend fun baixarTransferenciaP0(
        caminho: String,
        descritorJson: String,
        aoProgredir: (Float) -> Unit,
    ): Boolean =
        withContext(io) {
            p0Cancelado = false
            aoProgredir(0f)
            try {
                val dados = nativo.baixarTransferenciaP0(descritorJson)
                if (p0Cancelado) return@withContext false
                salvarArquivo(caminho, dados)
                aoProgredir(1f)
                true
            } catch (e: ErroTransporte) {
                registrarFalha(e)
                false
            }
        }

    /** O Rust não interrompe um download no meio: o resultado é descartado ao terminar. */
    override suspend fun cancelarCargaP0() {
        p0Cancelado = true
    }

    fun desconectar() {
        nativo.desconectar()
        _conectado.value = false
        _conexao.value = null
    }

    /** Desconecta e apaga identidade, estado e a chave do Keystore. */
    fun desparear() {
        desconectar()
        cofre.apagarTudo()
    }

    private fun abrirConexao(estadoJson: String) {
        val info = nativo.conectar(estadoJson, emptyList())
        _conexao.value = info
        _ultimoErro.value = null
        _conectado.value = true
    }

    private fun registrarFalha(e: ErroTransporte) {
        _ultimoErro.value = e
        if (e.codigo == CodigoErroTransporte.DESCONECTADO) {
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
            false
        }
}
