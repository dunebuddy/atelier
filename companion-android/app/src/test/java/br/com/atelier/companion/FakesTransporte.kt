package br.com.atelier.companion

import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.EstadoPareado
import br.com.atelier.companion.platform.network.InfoConexao
import br.com.atelier.companion.platform.network.QrNativo
import br.com.atelier.companion.platform.network.RotaConexao
import br.com.atelier.companion.platform.network.TransporteNativo
import br.com.atelier.companion.platform.security.ArmazemBlobs
import br.com.atelier.companion.platform.security.CifraTransporte
import java.security.GeneralSecurityException
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/** Cifra reversível de teste (XOR com chave); `apagar` torna os blobs antigos ilegíveis. */
class CifraFalsa : CifraTransporte {
    @Volatile var chave: Byte = 0x5A
    var apagada = false

    override fun cifrar(claro: ByteArray, associado: ByteArray) =
        byteArrayOf(chave) + claro.map { (it.toInt() xor chave.toInt()).toByte() }.toByteArray()

    override fun decifrar(blob: ByteArray, associado: ByteArray): ByteArray {
        if (blob.isEmpty() || blob[0] != chave) throw GeneralSecurityException("chave perdida")
        return blob.drop(1).map { (it.toInt() xor chave.toInt()).toByte() }.toByteArray()
    }

    override fun apagar() {
        apagada = true
        chave = 0x11
    }
}

class ArmazemMemoria : ArmazemBlobs {
    val blobs = LinkedHashMap<String, ByteArray>()

    override fun ler(nome: String) = blobs[nome]

    override fun gravar(nome: String, dados: ByteArray) {
        blobs[nome] = dados
    }

    override fun apagar(nome: String) {
        blobs.remove(nome)
    }
}

/**
 * Transporte nativo de mentira. Reproduz o suficiente do PC: responde `companion_hello`,
 * `conversa_listar_req` e `conversa_arquivo_abrir_req` pela fila de quadros recebidos.
 */
class NativoFalso : TransporteNativo {
    val recebidos = LinkedBlockingQueue<String>()
    val enviados = mutableListOf<String>()
    val chamadasConectar = mutableListOf<String>()
    val chamadasReceber = AtomicInteger()
    val conectado = AtomicBoolean(false)
    var identidadesGeradas = 0
    var erroParear: ErroTransporte? = null
    var erroConectar: ErroTransporte? = null
    var erroEnviar: ErroTransporte? = null
    var arquivoP0: ByteArray = ByteArray(0)
    var desparearChamado = false
    var workspaces = listOf("bancada-1")

    override fun decodificarQr(texto: String): QrNativo =
        if (texto.startsWith("{")) QrNativo(1, "ab".repeat(32), "cd".repeat(32), listOf("127.0.0.1:1"))
        else throw ErroTransporte(CodigoErroTransporte.QR_INVALIDO, "QR inválido")

    override fun gerarIdentidadeJson(nomeDispositivo: String): String {
        identidadesGeradas++
        return """{"identidade":"segredo-$identidadesGeradas","nome":"$nomeDispositivo"}"""
    }

    override fun parearComQr(identidadeJson: String, qrTexto: String, nomeDispositivo: String): EstadoPareado {
        erroParear?.let { throw it }
        return EstadoPareado(
            estadoJson = """{"estado":"pareado","identidade":$identidadeJson}""",
            deviceId = "celular-1",
            mandatarioNome = "PC do Paulo",
            mandatarioDeviceId = "pc-1",
            vigenciaAte = 1_900_000_000,
            enderecos = listOf("127.0.0.1:1"),
        )
    }

    override fun conectar(estadoJson: String, enderecosOverride: List<String>): InfoConexao {
        chamadasConectar += estadoJson
        erroConectar?.let { throw it }
        conectado.set(true)
        return InfoConexao("127.0.0.1:1", RotaConexao.LAN, "celular-1", "PC do Paulo", "pc-1", 1_900_000_000)
    }

    override fun enviarQuadroUrgente(json: String) {
        erroEnviar?.let { throw it }
        enviados += json
        when (val q = CodecQuadrosRpc.desserializar(json)) {
            is QuadroRpc.CompanionHello ->
                recebidos += CodecQuadrosRpc.serializar(
                    QuadroRpc.CompanionHelloResp(
                        ok = true,
                        mandatarioDeviceId = "pc-1",
                        mandatarioNome = "PC do Paulo",
                        rota = "LAN",
                        vigenciaAte = 1_900_000_000,
                        workspacesAutorizados = workspaces,
                        servidorUnix = 1_800_000_000,
                    )
                )
            is QuadroRpc.ConversaListarReq ->
                recebidos += CodecQuadrosRpc.serializar(
                    QuadroRpc.ConversaListarResp(
                        q.requestUuid,
                        true,
                        listOf(ConversaResumoWire("conv-1", "Conversa", "pc-1", 1, CapacidadesConversa())),
                    )
                )
            is QuadroRpc.ConversaArquivoAbrirReq ->
                recebidos += CodecQuadrosRpc.serializar(
                    QuadroRpc.ConversaArquivoAbrirResp(
                        requestUuid = q.requestUuid,
                        ok = true,
                        caminhoRelativo = q.caminhoRelativo,
                        transferenciaId = "t-1",
                        tamanhoBytes = arquivoP0.size.toLong(),
                        sha256 = "ab".repeat(32),
                        tamanhoChunk = 65_536,
                        totalChunks = 1,
                        expiraEm = 1_900_000_000,
                    )
                )
            else -> {}
        }
    }

    override fun receberQuadroUrgente(timeoutMs: Int): String? {
        chamadasReceber.incrementAndGet()
        if (!conectado.get()) throw ErroTransporte(CodigoErroTransporte.DESCONECTADO, "Desconectado")
        return recebidos.poll(timeoutMs.toLong(), TimeUnit.MILLISECONDS)
    }

    var descritoresP0 = mutableListOf<String>()

    override fun baixarTransferenciaP0(descritorJson: String): ByteArray {
        descritoresP0 += descritorJson
        return arquivoP0
    }

    override fun desconectar() {
        conectado.set(false)
        desparearChamado = true
    }

    override fun estaConectado() = conectado.get()
}
