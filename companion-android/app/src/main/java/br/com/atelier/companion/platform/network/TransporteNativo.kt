package br.com.atelier.companion.platform.network

enum class CodigoErroTransporte {
    FALHA_LOCAL,
    QR_INVALIDO,
    ENDERECO_INVALIDO,
    IDENTIDADE_INVALIDA,
    ESTADO_INVALIDO,
    PAREAMENTO_RECUSADO,
    CONEXAO_INDISPONIVEL,
    DESCONECTADO,
    PRAZO_ESGOTADO,
    QUADRO_INVALIDO,
    TRANSFERENCIA_INVALIDA,
    TRANSFERENCIA_RECUSADA,
    TRANSFERENCIA_EM_ANDAMENTO,
}

/** Erro do transporte nativo; [message] já vem em português, pronta para a tela. */
class ErroTransporte(val codigo: CodigoErroTransporte, mensagem: String, causa: Throwable? = null) :
    Exception(mensagem, causa)

data class QrNativo(
    val versao: Int,
    val fpSha256: String,
    val token: String,
    val enderecos: List<String>,
)

data class EstadoPareado(
    val estadoJson: String,
    val deviceId: String,
    val mandatarioNome: String,
    val mandatarioDeviceId: String,
    val vigenciaAte: Long,
    val enderecos: List<String>,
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

    @Throws(ErroTransporte::class)
    fun parearComQr(identidadeJson: String, qrTexto: String, nomeDispositivo: String): EstadoPareado

    @Throws(ErroTransporte::class)
    fun conectar(estadoJson: String, enderecosOverride: List<String> = emptyList()): InfoConexao

    @Throws(ErroTransporte::class) fun enviarQuadroUrgente(json: String)

    /** `null` se nenhum quadro chegou em [timeoutMs]; [CodigoErroTransporte.DESCONECTADO] se a conexão caiu. */
    @Throws(ErroTransporte::class) fun receberQuadroUrgente(timeoutMs: Int): String?

    @Throws(ErroTransporte::class) fun baixarTransferenciaP0(descritorJson: String): ByteArray

    fun desconectar()

    fun estaConectado(): Boolean
}
