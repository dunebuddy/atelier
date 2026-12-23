package br.com.atelier.companion.platform.network

/** Um monitor anunciado pelo hospedeiro no Portal Remoto de Tela. */
data class MonitorRemoto(
    val id: String,
    val nome: String,
    val x: Int,
    val y: Int,
    val largura: Int,
    val altura: Int,
    val primario: Boolean,
)

/** Modo efetivo da sessão de tela. Toda sessão nasce obrigatoriamente em [SOMENTE_VER]. */
enum class ModoTelaRemota {
    SOMENTE_VER,
    CONTROLAR;

    companion object {
        fun deProtocolo(valor: String): ModoTelaRemota =
            when (valor.trim().lowercase()) {
                "controlar" -> CONTROLAR
                else -> SOMENTE_VER
            }
    }
}

/** Metadados retornados ao abrir o canal dedicado `CANAL_TELA = 0x03`. */
data class SessaoTelaAberta(
    val sessaoId: String,
    val hospedeiroDeviceId: String,
    val monitorAtivo: String,
    val monitores: List<MonitorRemoto>,
    val largura: Int,
    val altura: Int,
    val modo: String,
)

/** Um tile WebP sem perdas posicionado em `(x, y)` com `w × h` pixels. */
data class TileWebp(
    val x: Int,
    val y: Int,
    val w: Int,
    val h: Int,
    val dados: ByteArray,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is TileWebp) return false
        return x == other.x &&
            y == other.y &&
            w == other.w &&
            h == other.h &&
            dados.contentEquals(other.dados)
    }

    override fun hashCode(): Int {
        var r = x
        r = 31 * r + y
        r = 31 * r + w
        r = 31 * r + h
        r = 31 * r + dados.contentHashCode()
        return r
    }
}

/** Eventos recebidos do hospedeiro no canal de tela. */
sealed interface EventoTela {
    data class Quadro(
        val geracao: Long,
        val largura: Int,
        val altura: Int,
        val completo: Boolean,
        val tiles: List<TileWebp>,
    ) : EventoTela

    data class Estado(
        val modo: String,
        val motivo: String?,
        val monitorAtivo: String,
    ) : EventoTela

    data class Encerrada(val motivo: String) : EventoTela

    data class Erro(val codigo: String, val mensagem: String) : EventoTela
}

/**
 * Fronteira testável sobre o canal dedicado de tela (`CANAL_TELA = 0x03`) na biblioteca Rust.
 * Todos os métodos bloqueiam e devem rodar em `Dispatchers.IO`.
 */
interface ClienteTelaNativo {
    @Throws(ErroTransporte::class)
    fun abrirTelaRemota(
        estadoJson: String,
        parDeviceId: String?,
        enderecosOverride: List<String> = emptyList(),
        monitorId: String? = null,
        larguraMax: Int = 1280,
        fpsMax: Int = 15,
    ): SessaoTelaAberta

    @Throws(ErroTransporte::class) fun receberEventoTela(timeoutMs: Int): EventoTela?

    @Throws(ErroTransporte::class) fun enviarAckTela(geracao: Long)

    @Throws(ErroTransporte::class) fun trocarMonitorTela(monitorId: String)

    fun mensagemElevarControleTela(
        sessaoId: String,
        hospedeiroDeviceId: String,
        companionDeviceId: String,
        nonceCliente: String,
        expiraEm: Long,
    ): ByteArray

    @Throws(ErroTransporte::class)
    fun elevarControleTela(
        nonceCliente: String,
        expiraEm: Long,
        chavePubSpkiB64: String,
        assinaturaDerB64: String,
    )

    @Throws(ErroTransporte::class) fun rebaixarVerTela()

    @Throws(ErroTransporte::class) fun enviarMouseMoveTela(xNorm: Float, yNorm: Float)

    @Throws(ErroTransporte::class)
    fun enviarMouseBotaoTela(botao: Int, pressionado: Boolean, xNorm: Float, yNorm: Float)

    @Throws(ErroTransporte::class) fun enviarRodaTela(dx: Int, dy: Int)

    @Throws(ErroTransporte::class) fun enviarTeclaTela(codigo: String, pressionado: Boolean, mods: Int)

    @Throws(ErroTransporte::class) fun enviarColarTextoTela(texto: String)

    fun fecharTelaRemota()
}
