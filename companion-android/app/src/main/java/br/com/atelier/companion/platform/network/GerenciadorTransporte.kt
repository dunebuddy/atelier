package br.com.atelier.companion.platform.network

import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.DesafioIngresso
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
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
    private val escopo: CoroutineScope? = null,
    private val backoffColdStart: BackoffReconexao = BackoffReconexao(baseMs = 1_000L, tetoMs = 15_000L),
    private val backoffAutenticacaoRecusada: BackoffReconexao = BackoffReconexao(baseMs = 15_000L, tetoMs = 120_000L),
) {
    private val _repositorio = MutableStateFlow<RpcCompanionRepository?>(null)
    val repositorio: StateFlow<RpcCompanionRepository?> = _repositorio

    private val _estado = MutableStateFlow<EstadoPareamento>(EstadoPareamento.Ocioso)
    val estado: StateFlow<EstadoPareamento> = _estado

    private var ponte: PonteTransporteUniFfi? = null
    @Volatile private var nativoAtual: TransporteNativo? = null
    private var jobColdStart: Job? = null
    private var jobErrosTransporte: Job? = null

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
            val resultado = conectarRepositorio(repo)
            if (resultado is ResultadoPareamento.Falha && deveRetentarAutomaticamente()) {
                agendarReconexaoColdStart(repo)
            }
            true
        } catch (e: ErroTransporte) {
            _estado.value = EstadoPareamento.Erro(mensagemParaUsuario(e))
            val repo = _repositorio.value
            if (repo != null && e.codigo != CodigoErroTransporte.ESTADO_INVALIDO && !e.codigo.exigeNovoPareamento()) {
                agendarReconexaoColdStart(repo)
            }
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
            conectarRepositorio(instalar(nova, pareado.deviceId))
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
            conectarRepositorio(instalar(pendente.ponte, pareado.deviceId))
        } catch (e: ErroTransporte) {
            ingresso = null
            if (cancelados.remove(sessaoId) || e.codigo == CodigoErroTransporte.INGRESSO_CANCELADO) {
                _estado.value = EstadoPareamento.Ocioso
                ResultadoPareamento.Falha("Pedido cancelado.")
            } else if (
                e.codigo == CodigoErroTransporte.INGRESSO_RECUSADO ||
                    e.codigo == CodigoErroTransporte.PAREAMENTO_RECUSADO
            ) {
                falha("O pareamento com a Rede Pessoal foi recusado ou o pedido expirou. Tente de novo.")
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

    /** Tenta de novo a conexão com o PC já pareado (botão "Reconectar" ou banner). */
    suspend fun reconectar(): ResultadoPareamento {
        val repo = _repositorio.value ?: return falha("Este celular ainda não foi pareado com a Rede Pessoal.")
        jobColdStart?.cancel()
        return try {
            val res = conectarRepositorio(repo)
            if (res is ResultadoPareamento.Falha && repo.conexao.value == null && deveRetentarAutomaticamente()) {
                agendarReconexaoColdStart(repo)
            }
            res
        } catch (e: ErroTransporte) {
            falha(mensagemParaUsuario(e))
        }
    }

    /**
     * Chamado quando o app abre ou volta ao primeiro plano:
     * - Se desconectado (ou em cold start): cancela o backoff e tenta reconectar imediatamente.
     * - Se conectado: atualiza bancadas, conversas, conversa ativa, plano e documento.
     */
    suspend fun aoEntrarEmPrimeiroPlano() {
        val repo = _repositorio.value
        if (repo == null) {
            if (temPareamentoSalvo) restaurar()
            return
        }
        val p = ponte
        if (p?.precisaReparear == true) return
        if (repo.conexao.value == null) {
            jobColdStart?.cancel()
            val res = conectarRepositorio(repo)
            if (res is ResultadoPareamento.Falha && deveRetentarAutomaticamente()) {
                agendarReconexaoColdStart(repo)
            }
            return
        }
        if (p == null || !p.conectado.value || !p.estaConectado()) {
            repo.forcarReconexaoImediata()
            return
        }
        repo.sincronizarAoVoltarAoPrimeiroPlano()
    }

    /** Reage a trocas de rede (Wi-Fi ↔ dados móveis ↔ VPN/Tailscale). */
    suspend fun aoMudarRota(rota: RotaRede) {
        val repo = _repositorio.value ?: return
        if (ponte?.precisaReparear == true) return
        if (rota == RotaRede.NENHUMA) {
            if (repo.conexao.value != null) repo.marcarReconectando(true)
            return
        }
        if (repo.conexao.value == null) {
            jobColdStart?.cancel()
            val res = conectarRepositorio(repo, rota)
            if (res is ResultadoPareamento.Falha && deveRetentarAutomaticamente()) {
                agendarReconexaoColdStart(repo, rota)
            }
            return
        }
        val p = ponte
        if (p == null || !p.conectado.value || !p.estaConectado() || repo.conexao.value?.reconectando == true) {
            repo.forcarReconexaoImediata(rota)
        } else {
            repo.sincronizarAoVoltarAoPrimeiroPlano()
        }
    }

    /** Desconecta e apaga identidade, estado e chave do Keystore. O PC ainda lista o aparelho. */
    suspend fun desparear() {
        descartarAtual(apagarCofre = true)
        _estado.value = EstadoPareamento.Ocioso
    }

    private fun deveRetentarAutomaticamente(): Boolean =
        ponte?.ultimoErro?.value?.codigo?.let { codigo ->
            codigo != CodigoErroTransporte.ESTADO_INVALIDO && !codigo.exigeNovoPareamento()
        } ?: true

    private fun agendarReconexaoColdStart(
        repo: RpcCompanionRepository,
        rota: RotaRede = RotaRede.LAN,
    ) {
        val alvo = escopo ?: return
        jobColdStart?.cancel()
        backoffColdStart.reiniciar()
        backoffAutenticacaoRecusada.reiniciar()
        jobColdStart =
            alvo.launch {
                while (isActive && _repositorio.value === repo && repo.conexao.value == null) {
                    val esperaMs =
                        if (ponte?.ultimoCodigoErro == CodigoErroTransporte.AUTENTICACAO_RECUSADA) {
                            backoffAutenticacaoRecusada.proximo()
                        } else {
                            backoffColdStart.proximo()
                        }
                    delay(esperaMs)
                    if (_repositorio.value !== repo || repo.conexao.value != null || !deveRetentarAutomaticamente()) {
                        return@launch
                    }
                    val res = conectarRepositorio(repo, rota)
                    if (res is ResultadoPareamento.Sucesso || !deveRetentarAutomaticamente()) {
                        return@launch
                    }
                }
            }
    }

    private suspend fun instalar(deviceId: String): RpcCompanionRepository {
        val nativo = withContext(io) { criarNativo().also { nativoAtual = it } }
        val nova = withContext(io) { criarPonte(nativo) }
        return instalar(nova, deviceId)
    }

    private fun instalar(nova: PonteTransporteUniFfi, deviceId: String): RpcCompanionRepository {
        ponte = nova
        jobErrosTransporte?.cancel()
        jobErrosTransporte = escopo?.launch {
            launch {
                nova.ultimoErro.collect { erro ->
                    if (erro != null && erro.codigo.exigeNovoPareamento() && nova.ultimoErro.value === erro) {
                        falha(mensagemParaUsuario(erro))
                    }
                }
            }
            launch {
                nova.falhasAutenticacaoConsecutivas.collect { falhas ->
                    if (falhas >= LIMITE_AVISO_AUTENTICACAO_RECUSADA) {
                        val erro = nova.ultimoErro.value
                        if (erro != null && erro.codigo == CodigoErroTransporte.AUTENTICACAO_RECUSADA) {
                            _estado.value = EstadoPareamento.Erro(mensagemParaUsuario(erro))
                        }
                    } else if (falhas == 0 && nova.conectado.value && _estado.value is EstadoPareamento.Erro) {
                        _estado.value = EstadoPareamento.Ocioso
                    }
                }
            }
            launch {
                nova.conectado.collect { vivo ->
                    if (vivo && _estado.value is EstadoPareamento.Erro) {
                        _estado.value = EstadoPareamento.Ocioso
                    }
                }
            }
        }
        return criarRepositorio(nova, deviceId).also { _repositorio.value = it }
    }

    private suspend fun conectarRepositorio(
        repo: RpcCompanionRepository,
        rota: RotaRede = RotaRede.LAN,
    ): ResultadoPareamento {
        _estado.value = EstadoPareamento.Reconectando
        return if (repo.conectar(rota)) {
            _estado.value = EstadoPareamento.Ocioso
            ResultadoPareamento.Sucesso
        } else {
            val erro = ponte?.ultimoErro?.value
            if (erro?.codigo == CodigoErroTransporte.AUTENTICACAO_RECUSADA) {
                val falhas = ponte?.falhasAutenticacaoConsecutivas?.value ?: 0
                val mensagem = mensagemParaUsuario(erro)
                if (falhas >= LIMITE_AVISO_AUTENTICACAO_RECUSADA) {
                    return falha(mensagem)
                }
                _estado.value = EstadoPareamento.Reconectando
                return ResultadoPareamento.Falha(mensagem)
            }
            val motivo = erro?.let(::mensagemParaUsuario)
            falha(
                motivo
                    ?: repo.ultimoErroRpc.value?.mensagem
                    ?: "Não foi possível conectar à Rede Pessoal agora."
            )
        }
    }

    private suspend fun descartarAtual(apagarCofre: Boolean) {
        jobColdStart?.cancel()
        jobColdStart = null
        jobErrosTransporte?.cancel()
        jobErrosTransporte = null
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
        const val LIMITE_AVISO_AUTENTICACAO_RECUSADA = 3

        fun mensagemParaUsuario(e: ErroTransporte): String =
            when (e.codigo) {
                CodigoErroTransporte.QR_INVALIDO ->
                    "Esse QR não é de pareamento do Atelier. Gere um novo no PC (Rede → adicionar dispositivo)."
                CodigoErroTransporte.ENDERECO_INVALIDO ->
                    "Não entendi esse nome ou IP. Use algo como weltall ou 192.168.1.10."
                CodigoErroTransporte.PAREAMENTO_RECUSADO ->
                    "O pareamento com a Rede Pessoal foi recusado ou a janela de pareamento foi fechada. Abra uma nova no Atelier do PC e leia o QR de novo."
                CodigoErroTransporte.CONEXAO_INDISPONIVEL ->
                    "Não consegui conectar à Rede Pessoal. Confira se o Atelier está aberto e se o celular está na mesma rede (ou no Tailscale)."
                CodigoErroTransporte.PRAZO_ESGOTADO ->
                    "A Rede Pessoal demorou demais para responder. Tente de novo."
                CodigoErroTransporte.ESTADO_INVALIDO ->
                    "O pareamento deste celular com a Rede Pessoal venceu ou foi revogado. Desparear e parear de novo resolve."
                CodigoErroTransporte.DISPOSITIVO_REVOGADO ->
                    "Este celular foi revogado na Rede Pessoal. Despareie e pareie novamente na Rede Pessoal."
                CodigoErroTransporte.AUTENTICACAO_RECUSADA ->
                    "A Rede Pessoal recusou a autenticação deste celular nas últimas tentativas. O app continuará tentando reconectar automaticamente; se persistir, confira o PC."
                else -> e.message ?: "Falha na conexão com a Rede Pessoal."
            }
    }
}
