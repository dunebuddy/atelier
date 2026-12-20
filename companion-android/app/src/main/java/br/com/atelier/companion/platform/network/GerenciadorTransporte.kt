package br.com.atelier.companion.platform.network

import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.withContext

/** O que a tela de pareamento mostra enquanto o celular fala com o PC. */
sealed interface EstadoPareamento {
    data object Ocioso : EstadoPareamento

    data object Pareando : EstadoPareamento

    data object Reconectando : EstadoPareamento

    data class Erro(val mensagem: String) : EstadoPareamento
}

sealed interface ResultadoPareamento {
    data object Sucesso : ResultadoPareamento

    data class Falha(val mensagem: String) : ResultadoPareamento
}

/**
 * Orquestra o modo real: restaura o pareamento guardado no cofre, pareia por QR, reconecta e
 * desfaz o pareamento. Mantém o [RpcCompanionRepository] ao vivo em [repositorio] (null = o app
 * está na prévia). A criação do transporte nativo é adiada até o primeiro uso, e o repositório é
 * fabricado por [criarRepositorio], o que mantém tudo isso testável na JVM.
 */
class GerenciadorTransporte(
    private val cofre: CofreEstadoTransporte,
    private val nomeDispositivo: String,
    private val criarNativo: () -> TransporteNativo,
    private val criarRepositorio: (PonteTransporteUniFfi, deviceId: String) -> RpcCompanionRepository,
    private val criarPonte: (TransporteNativo) -> PonteTransporteUniFfi = { nativo ->
        PonteTransporteUniFfi(nativo, cofre, nomeDispositivo)
    },
    private val io: CoroutineDispatcher = Dispatchers.IO,
) {
    private val _repositorio = MutableStateFlow<RpcCompanionRepository?>(null)
    val repositorio: StateFlow<RpcCompanionRepository?> = _repositorio

    private val _estado = MutableStateFlow<EstadoPareamento>(EstadoPareamento.Ocioso)
    val estado: StateFlow<EstadoPareamento> = _estado

    private var ponte: PonteTransporteUniFfi? = null

    /** Há pareamento guardado (sem tocar no Keystore): o app deve abrir em modo real. */
    val temPareamentoSalvo: Boolean
        get() = cofre.temEstadoPareado

    /**
     * Abre em modo real com o pareamento guardado e reconecta. `false` se não há pareamento
     * utilizável (nada salvo, ou a chave do Keystore se perdeu e o estado foi descartado).
     * Se o PC está inacessível o modo real continua, com o erro em [estado] e [reconectar] à mão.
     */
    suspend fun restaurar(): Boolean {
        if (_repositorio.value != null) return true
        val havia = cofre.temEstadoPareado
        val deviceId = withContext(io) { cofre.lerEstado()?.let { cofre.lerDeviceId() } }
        if (deviceId == null) {
            // Chave do Keystore perdida ou blob corrompido: o pareamento não tem volta.
            if (havia) withContext(io) { cofre.apagarTudo() }
            return false
        }
        return try {
            val repo = instalar(deviceId)
            conectarRepositorio(repo)
            true
        } catch (e: ErroTransporte) {
            _estado.value = EstadoPareamento.Erro(mensagemParaUsuario(e))
            false
        }
    }

    /** Pareia de verdade com o PC do QR e passa para o repositório ao vivo. */
    suspend fun parear(qrTexto: String): ResultadoPareamento {
        _estado.value = EstadoPareamento.Pareando
        return try {
            val nova = withContext(io) { criarPonte(criarNativo()) }
            val pareado = nova.parearComQr(qrTexto.trim())
            withContext(io) { cofre.salvarDeviceId(pareado.deviceId) }
            descartarAtual(apagarCofre = false)
            ponte = nova
            val repo = criarRepositorio(nova, pareado.deviceId).also { _repositorio.value = it }
            conectarRepositorio(repo)
        } catch (e: ErroTransporte) {
            falha(mensagemParaUsuario(e))
        }
    }

    /** Tenta de novo a conexão com o PC já pareado (botão "Reconectar" da tela de pareamento). */
    suspend fun reconectar(): ResultadoPareamento {
        val repo = _repositorio.value ?: return falha("Este celular ainda não foi pareado com um PC.")
        return try {
            conectarRepositorio(repo)
        } catch (e: ErroTransporte) {
            falha(mensagemParaUsuario(e))
        }
    }

    /** Desconecta e apaga identidade, estado e chave do Keystore. O PC ainda lista o aparelho. */
    suspend fun desparear() {
        descartarAtual(apagarCofre = true)
        _estado.value = EstadoPareamento.Ocioso
    }

    private suspend fun instalar(deviceId: String): RpcCompanionRepository {
        val nova = withContext(io) { criarPonte(criarNativo()) }
        ponte = nova
        return criarRepositorio(nova, deviceId).also { _repositorio.value = it }
    }

    private suspend fun conectarRepositorio(repo: RpcCompanionRepository): ResultadoPareamento {
        _estado.value = EstadoPareamento.Reconectando
        return if (repo.conectar(RotaRede.LAN)) {
            _estado.value = EstadoPareamento.Ocioso
            ResultadoPareamento.Sucesso
        } else {
            val motivo = ponte?.ultimoErro?.value?.let(::mensagemParaUsuario)
            falha(
                motivo
                    ?: repo.ultimoErroRpc.value?.mensagem
                    ?: "Não foi possível falar com o PC agora."
            )
        }
    }

    private suspend fun descartarAtual(apagarCofre: Boolean) {
        _repositorio.value?.encerrar()
        _repositorio.value = null
        val atual = ponte
        ponte = null
        withContext(io) {
            if (apagarCofre) atual?.desparear() ?: cofre.apagarTudo() else atual?.desconectar()
        }
    }

    private fun falha(mensagem: String): ResultadoPareamento.Falha {
        _estado.value = EstadoPareamento.Erro(mensagem)
        return ResultadoPareamento.Falha(mensagem)
    }

    companion object {
        fun mensagemParaUsuario(e: ErroTransporte): String =
            when (e.codigo) {
                CodigoErroTransporte.QR_INVALIDO ->
                    "Esse QR não é de pareamento do Atelier. Gere um novo no PC (Rede → adicionar dispositivo)."
                CodigoErroTransporte.PAREAMENTO_RECUSADO ->
                    "O PC recusou o pareamento ou a janela de pareamento foi fechada. Abra uma nova no Atelier do PC e leia o QR de novo."
                CodigoErroTransporte.CONEXAO_INDISPONIVEL ->
                    "Não consegui alcançar o PC. Confira se o Atelier está aberto e se o celular está na mesma rede (ou no Tailscale)."
                CodigoErroTransporte.PRAZO_ESGOTADO ->
                    "O PC demorou demais para responder. Tente de novo."
                CodigoErroTransporte.ESTADO_INVALIDO ->
                    "O pareamento deste celular venceu ou foi revogado no PC. Desparear e parear de novo resolve."
                else -> e.message ?: "Falha na conexão com o PC."
            }
    }
}
