package br.com.atelier.companion.platform.network

import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.DesafioIngresso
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

    /** Ingresso direto, etapa 1: procurando o PC pelo nome ou IP digitado. */
    data object Procurando : EstadoPareamento

    /** Ingresso direto, etapa 2: o celular mostra [desafio] e espera o Aceitar no PC. */
    data class AguardandoAprovacao(val desafio: DesafioIngresso) : EstadoPareamento

    data class Erro(val mensagem: String) : EstadoPareamento
}

/** Resultado da etapa 1 do ingresso direto. */
sealed interface ResultadoIngresso {
    data class Desafio(val desafio: DesafioIngresso) : ResultadoIngresso

    data class Falha(val mensagem: String) : ResultadoIngresso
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
    @Volatile private var nativoAtual: TransporteNativo? = null

    /** Transporte nativo atualmente instanciado (reaproveitado pelo canal dedicado de tela). */
    fun obterNativoAtual(): TransporteNativo? = nativoAtual

    /** Pedido direto entre as duas etapas: a ponte que bateu na porta e os que o usuário cancelou. */
    private class IngressoPendente(val ponte: PonteTransporteUniFfi, val desafio: DesafioIngresso)

    private var ingresso: IngressoPendente? = null
    private val cancelados = HashSet<String>()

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
            val nativo = withContext(io) { criarNativo().also { nativoAtual = it } }
            val nova = withContext(io) { criarPonte(nativo) }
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

    /**
     * Ingresso direto por Nome/IP, etapa 1: bate na porta do PC e devolve o código de 6 dígitos para a
     * tela (também em [estado] como [EstadoPareamento.AguardandoAprovacao]). Nada é gravado ainda.
     */
    suspend fun iniciarIngressoDireto(hostOuIp: String): ResultadoIngresso {
        if (hostOuIp.isBlank()) return ResultadoIngresso.Falha("Digite o nome ou o IP do PC.")
        _estado.value = EstadoPareamento.Procurando
        return try {
            val nativo = withContext(io) { criarNativo().also { nativoAtual = it } }
            val nova = withContext(io) { criarPonte(nativo) }
            val desafio = nova.iniciarIngressoDireto(hostOuIp)
            ingresso = IngressoPendente(nova, desafio)
            _estado.value = EstadoPareamento.AguardandoAprovacao(desafio)
            ResultadoIngresso.Desafio(desafio)
        } catch (e: ErroTransporte) {
            val mensagem = mensagemParaUsuario(e)
            _estado.value = EstadoPareamento.Erro(mensagem)
            ResultadoIngresso.Falha(mensagem)
        }
    }

    /**
     * Ingresso direto, etapa 2: espera o Aceitar no PC, guarda o estado no Keystore e conecta sozinho
     * (o repositório ao vivo assume como no pareamento por QR). Cancelar vira [EstadoPareamento.Ocioso].
     */
    suspend fun aguardarAprovacaoIngresso(sessaoId: String): ResultadoPareamento {
        if (cancelados.remove(sessaoId)) return ResultadoPareamento.Falha("Pedido cancelado.")
        val pendente = ingresso?.takeIf { it.desafio.sessaoId == sessaoId }
            ?: return falha("Não há pedido de conexão em andamento.")
        return try {
            val pareado = pendente.ponte.aguardarAprovacaoIngresso(sessaoId)
            ingresso = null
            withContext(io) { cofre.salvarDeviceId(pareado.deviceId) }
            descartarAtual(apagarCofre = false)
            ponte = pendente.ponte
            val repo =
                criarRepositorio(pendente.ponte, pareado.deviceId).also { _repositorio.value = it }
            conectarRepositorio(repo)
        } catch (e: ErroTransporte) {
            ingresso = null
            if (cancelados.remove(sessaoId) || e.codigo == CodigoErroTransporte.INGRESSO_CANCELADO) {
                _estado.value = EstadoPareamento.Ocioso
                ResultadoPareamento.Falha("Pedido cancelado.")
            } else if (
                e.codigo == CodigoErroTransporte.INGRESSO_RECUSADO ||
                    e.codigo == CodigoErroTransporte.PAREAMENTO_RECUSADO
            ) {
                falha("O PC recusou o pedido ou ele expirou. Tente de novo.")
            } else {
                falha(mensagemParaUsuario(e))
            }
        }
    }

    /** Aborta o pedido direto (botão Cancelar): fecha a conexão com o PC e volta ao estado ocioso. */
    suspend fun cancelarIngressoDireto(sessaoId: String) {
        val pendente = ingresso?.takeIf { it.desafio.sessaoId == sessaoId } ?: return
        cancelados.add(sessaoId)
        ingresso = null
        _estado.value = EstadoPareamento.Ocioso
        try {
            pendente.ponte.cancelarIngressoDireto(sessaoId)
        } catch (_: ErroTransporte) {
            // O pedido já tinha caído sozinho; o importante é a tela voltar ao normal.
        }
    }

    /**
     * Multi-PC: troca para o computador [deviceId] da rede. Se ele não responde mas outro sim, segue
     * conectado no outro e o motivo fica em `ultimoErroRpc` do repositório.
     */
    suspend fun conectarNoPc(deviceId: String) {
        _repositorio.value?.conectarNoPc(deviceId)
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
        val nativo = withContext(io) { criarNativo().also { nativoAtual = it } }
        val nova = withContext(io) { criarPonte(nativo) }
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
                CodigoErroTransporte.ENDERECO_INVALIDO ->
                    "Não entendi esse nome ou IP. Use algo como weltall ou 192.168.1.10."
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
