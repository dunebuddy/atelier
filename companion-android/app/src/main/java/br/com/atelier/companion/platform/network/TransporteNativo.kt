package br.com.atelier.companion.platform.network

import br.com.atelier.companion.model.DesafioIngresso

enum class CodigoErroTransporte {
    FALHA_LOCAL,
    QR_INVALIDO,
    ENDERECO_INVALIDO,
    IDENTIDADE_INVALIDA,
    ESTADO_INVALIDO,
    DISPOSITIVO_REVOGADO,
    AUTENTICACAO_RECUSADA,
    PAREAMENTO_RECUSADO,
    CONEXAO_INDISPONIVEL,
    DESCONECTADO,
    PRAZO_ESGOTADO,
    QUADRO_INVALIDO,
    TRANSFERENCIA_INVALIDA,
    TRANSFERENCIA_RECUSADA,
    TRANSFERENCIA_EM_ANDAMENTO,
    INGRESSO_RECUSADO,
    INGRESSO_CANCELADO,
    INGRESSO_INEXISTENTE,
    TELA_RECUSADA,
    UPLOAD_INVALIDO,
    UPLOAD_RECUSADO,
}

internal fun CodigoErroTransporte.exigeNovoPareamento(): Boolean =
    this == CodigoErroTransporte.DISPOSITIVO_REVOGADO

/**
 * Erro do transporte nativo; [message] já vem em português, pronta para a tela. Em
 * [CodigoErroTransporte.UPLOAD_RECUSADO], [codigoServidor] traz o código estável do PC
 * (ex.: `sha_divergente`) e [message] só a parte legível.
 */
class ErroTransporte(
    val codigo: CodigoErroTransporte,
    mensagem: String,
    causa: Throwable? = null,
    val codigoServidor: String? = null,
) : Exception(mensagem, causa)

data class QrNativo(
    val versao: Int,
    val fpSha256: String,
    val token: String,
    val enderecos: List<String>,
)

/** Computador `Par` da Rede Pessoal guardado no estado pareado (Multi-PC), com os endereços conhecidos. */
data class ParEstado(
    val deviceId: String,
    val nome: String,
    val enderecos: List<String>,
    /** `true` no computador que fez o pareamento; ignorado ao atualizar os endereços. */
    val mandatario: Boolean = false,
)

data class EstadoPareado(
    val estadoJson: String,
    val deviceId: String,
    val mandatarioNome: String,
    val mandatarioDeviceId: String,
    val vigenciaAte: Long,
    val enderecos: List<String>,
    val pares: List<ParEstado> = emptyList(),
)

data class InfoConexao(
    val endereco: String,
    val rota: RotaConexao,
    val deviceId: String,
    val mandatarioNome: String,
    val mandatarioDeviceId: String,
    val vigenciaAte: Long,
)

enum class RotaConexao { LAN, TAILSCALE, OUTRA }

/**
 * Fronteira fina sobre a biblioteca Rust (UniFFI). Todos os métodos bloqueiam e devem rodar em
 * `Dispatchers.IO`. Existe para a orquestração ([PonteTransporteUniFfi], `Sessao`) ser testável na
 * JVM sem carregar a `.so`; a implementação real é [TransporteNativoUniFfi].
 */
interface TransporteNativo {
    @Throws(ErroTransporte::class) fun decodificarQr(texto: String): QrNativo

    @Throws(ErroTransporte::class) fun gerarIdentidadeJson(nomeDispositivo: String): String

    @Throws(ErroTransporte::class) fun informarIdentidadeJson(identidadeJson: String)

    /** Retira o estado atualizado pela recuperação ou renovação de credenciais da Rede Pessoal. */
    fun tomarEstadoAtualizadoJson(): String?

    @Throws(ErroTransporte::class)
    fun parearComQr(identidadeJson: String, qrTexto: String, nomeDispositivo: String): EstadoPareado

    /** Só autentica o computador mandatário; para a rede inteira use [conectarPar]. */
    @Throws(ErroTransporte::class)
    fun conectar(estadoJson: String, enderecosOverride: List<String> = emptyList()): InfoConexao

    /**
     * Conecta a um computador `Par` da Rede Pessoal (Multi-PC). Com [parDeviceId] só esse computador
     * autentica; sem ele, qualquer `Par` ativo e online da rede (LAN, depois Tailscale, depois outra).
     */
    @Throws(ErroTransporte::class)
    fun conectarPar(
        estadoJson: String,
        parDeviceId: String?,
        enderecosOverride: List<String> = emptyList(),
    ): InfoConexao

    /**
     * Ingresso direto, etapa 1: bate na porta do PC por nome ou IP e devolve o código de 6 dígitos
     * para o celular mostrar enquanto o usuário clica Aceitar no PC.
     */
    @Throws(ErroTransporte::class)
    fun iniciarIngressoDireto(
        identidadeJson: String,
        hostOuIp: String,
        nomeDispositivo: String,
    ): DesafioIngresso

    /** Ingresso direto, etapa 2: bloqueia até o Aceitar/Recusar no PC (ou o cancelamento). */
    @Throws(ErroTransporte::class) fun aguardarAprovacaoIngresso(sessaoId: String): EstadoPareado

    /** Aborta o pedido direto e acorda [aguardarAprovacaoIngresso], se estiver esperando. */
    fun cancelarIngressoDireto(sessaoId: String)

    /** Junta os endereços descobertos da rede ao estado e devolve o estado novo para persistir. */
    @Throws(ErroTransporte::class)
    fun atualizarParesEstadoJson(estadoJson: String, pares: List<ParEstado>): EstadoPareado

    @Throws(ErroTransporte::class) fun enviarQuadroUrgente(json: String)

    /** `null` se nenhum quadro chegou em [timeoutMs]; [CodigoErroTransporte.DESCONECTADO] se a conexão caiu. */
    @Throws(ErroTransporte::class) fun receberQuadroUrgente(timeoutMs: Int): String?

    @Throws(ErroTransporte::class) fun baixarTransferenciaP0(descritorJson: String): ByteArray

    /** Abre um upload de anexo no PC (`conversa_upload_iniciar`); [sha256] é o hash hex do arquivo inteiro. */
    @Throws(ErroTransporte::class)
    fun iniciarUploadAnexo(
        bancadaId: String,
        conversaUuid: String,
        geracaoEsperada: Long,
        nome: String,
        mime: String?,
        tamanhoBytes: Long,
        sha256: String,
    ): UploadIniciadoTransporte

    /** Envia um chunk (até 512 KiB) do upload e devolve a confirmação do PC. */
    @Throws(ErroTransporte::class)
    fun enviarChunkUploadAnexo(uploadId: String, indice: Long, dados: ByteArray): UploadChunkAckTransporte

    /** Fecha o upload: o PC confere o SHA-256 do arquivo inteiro e devolve o anexo montado. */
    @Throws(ErroTransporte::class)
    fun finalizarUploadAnexo(uploadId: String, geracaoEsperada: Long): UploadFinalizadoTransporte

    /** Descarta um upload em andamento no PC. */
    @Throws(ErroTransporte::class) fun cancelarUploadAnexo(uploadId: String)

    fun desconectar()

    fun estaConectado(): Boolean
}
