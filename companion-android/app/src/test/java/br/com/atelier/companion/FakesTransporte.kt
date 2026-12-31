package br.com.atelier.companion

import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.data.wire.ParRedeWire
import br.com.atelier.companion.model.DesafioIngresso
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.EstadoPareado
import br.com.atelier.companion.platform.network.InfoConexao
import br.com.atelier.companion.platform.network.ParEstado
import br.com.atelier.companion.platform.network.QrNativo
import br.com.atelier.companion.platform.network.RotaConexao
import br.com.atelier.companion.platform.network.TransporteNativo
import br.com.atelier.companion.platform.network.UploadChunkAckTransporte
import br.com.atelier.companion.platform.network.UploadFinalizadoTransporte
import br.com.atelier.companion.platform.network.UploadIniciadoTransporte
import br.com.atelier.companion.platform.security.ArmazemBlobs
import br.com.atelier.companion.platform.security.CifraTransporte
import java.security.GeneralSecurityException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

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
    val blobs = ConcurrentHashMap<String, ByteArray>()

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
    val enviados = CopyOnWriteArrayList<String>()
    val chamadasConectar = CopyOnWriteArrayList<String>()
    val identidadesInformadas = mutableListOf<String>()
    val estadoAtualizado = AtomicReference<String?>()
    var aoConectar: () -> Unit = {}
    val chamadasReceber = AtomicInteger()
    val conectado = AtomicBoolean(false)
    var identidadesGeradas = 0
    var erroParear: ErroTransporte? = null
    @Volatile var erroConectar: ErroTransporte? = null
    var erroEnviar: ErroTransporte? = null
    var arquivoP0: ByteArray = ByteArray(0)
    var desparearChamado = false
    var workspaces = listOf("bancada-1")
    var paresRede: List<ParRedeWire> = emptyList()

    /** O PC que responde o hello: o último `conectarPar` com id, ou o mandatário. */
    @Volatile var pcConectado = "pc-1"

    /** Computadores que o `conectarPar` recebeu (`null` = qualquer um). */
    val paresConectados = mutableListOf<String?>()
    val hostsIngresso = mutableListOf<String>()
    val ingressosCancelados = mutableListOf<String>()
    val paresAtualizados = mutableListOf<List<ParEstado>>()
    var erroIngresso: ErroTransporte? = null

    /** Computadores que não respondem ao `conectarPar` com id (o PC pedido está fora do ar). */
    val paresForaDoAr = mutableSetOf<String>()

    /** O que o PC responde ao pedido direto: "aceitar" ou "recusar" (o cancelamento entra como "cancelar"). */
    val respostaIngresso = LinkedBlockingQueue<String>()
    var aceitarIngressoSozinho = true

    override fun decodificarQr(texto: String): QrNativo =
        if (texto.startsWith("{")) QrNativo(1, "ab".repeat(32), "cd".repeat(32), listOf("127.0.0.1:1"))
        else throw ErroTransporte(CodigoErroTransporte.QR_INVALIDO, "QR inválido")

    override fun gerarIdentidadeJson(nomeDispositivo: String): String {
        identidadesGeradas++
        return """{"identidade":"segredo-$identidadesGeradas","nome":"$nomeDispositivo"}"""
    }

    override fun informarIdentidadeJson(identidadeJson: String) {
        identidadesInformadas += identidadeJson
    }

    override fun tomarEstadoAtualizadoJson(): String? = estadoAtualizado.getAndSet(null)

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
        aoConectar()
        conectado.set(true)
        return InfoConexao("127.0.0.1:1", RotaConexao.LAN, "celular-1", "PC do Paulo", "pc-1", 1_900_000_000)
    }

    override fun conectarPar(
        estadoJson: String,
        parDeviceId: String?,
        enderecosOverride: List<String>,
    ): InfoConexao {
        paresConectados += parDeviceId
        if (parDeviceId != null && parDeviceId in paresForaDoAr) {
            throw ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "fora do ar")
        }
        chamadasConectar += estadoJson
        erroConectar?.let { throw it }
        aoConectar()
        pcConectado = parDeviceId ?: "pc-1"
        conectado.set(true)
        return InfoConexao(
            "127.0.0.1:1",
            RotaConexao.LAN,
            "celular-1",
            "PC do Paulo",
            pcConectado,
            1_900_000_000,
        )
    }

    override fun iniciarIngressoDireto(
        identidadeJson: String,
        hostOuIp: String,
        nomeDispositivo: String,
    ): DesafioIngresso {
        hostsIngresso += hostOuIp
        erroIngresso?.let { throw it }
        return DesafioIngresso("sessao-1", "482917", "PC do Paulo", "127.0.0.1:7478")
    }

    override fun aguardarAprovacaoIngresso(sessaoId: String): EstadoPareado {
        if (aceitarIngressoSozinho) respostaIngresso.offer("aceitar")
        when (respostaIngresso.poll(5, TimeUnit.SECONDS)) {
            "aceitar" -> {}
            "cancelar" ->
                throw ErroTransporte(CodigoErroTransporte.INGRESSO_CANCELADO, "cancelado")
            else -> throw ErroTransporte(CodigoErroTransporte.INGRESSO_RECUSADO, "recusado")
        }
        return EstadoPareado(
            estadoJson = """{"estado":"pareado","via":"ingresso_direto"}""",
            deviceId = "celular-1",
            mandatarioNome = "PC do Paulo",
            mandatarioDeviceId = "pc-1",
            vigenciaAte = 1_900_000_000,
            enderecos = listOf("127.0.0.1:7478"),
        )
    }

    override fun cancelarIngressoDireto(sessaoId: String) {
        ingressosCancelados += sessaoId
        respostaIngresso.offer("cancelar")
    }

    override fun atualizarParesEstadoJson(estadoJson: String, pares: List<ParEstado>): EstadoPareado {
        paresAtualizados += pares
        val novo = estadoJson.substringBefore("|pares=") + "|pares=" + pares.joinToString(",") { it.deviceId + "@" + it.enderecos.joinToString("+") }
        return EstadoPareado(novo, "celular-1", "PC do Paulo", "pc-1", 1_900_000_000, emptyList())
    }

    override fun enviarQuadroUrgente(json: String) {
        erroEnviar?.let { throw it }
        enviados += json
        when (val q = CodecQuadrosRpc.desserializar(json)) {
            is QuadroRpc.CompanionHello ->
                recebidos += CodecQuadrosRpc.serializar(
                    QuadroRpc.CompanionHelloResp(
                        ok = true,
                        mandatarioDeviceId = pcConectado,
                        mandatarioNome = "PC do Paulo",
                        rota = "LAN",
                        vigenciaAte = 1_900_000_000,
                        workspacesAutorizados = workspaces,
                        servidorUnix = 1_800_000_000,
                        paresRede = paresRede,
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

    val operacoesUpload = CopyOnWriteArrayList<String>()
    var erroUpload: ErroTransporte? = null

    override fun iniciarUploadAnexo(
        bancadaId: String,
        conversaUuid: String,
        geracaoEsperada: Long,
        nome: String,
        mime: String?,
        tamanhoBytes: Long,
        sha256: String,
    ): UploadIniciadoTransporte {
        erroUpload?.let { throw it }
        operacoesUpload += "iniciar:$nome"
        val total = (tamanhoBytes + 512 * 1024 - 1) / (512 * 1024)
        return UploadIniciadoTransporte("a".repeat(32), 512L * 1024, total, 0, 1_900_000_000)
    }

    override fun enviarChunkUploadAnexo(uploadId: String, indice: Long, dados: ByteArray): UploadChunkAckTransporte {
        erroUpload?.let { throw it }
        operacoesUpload += "chunk:$indice:${dados.size}"
        return UploadChunkAckTransporte(uploadId, indice, indice + 1, indice + 1)
    }

    override fun finalizarUploadAnexo(uploadId: String, geracaoEsperada: Long): UploadFinalizadoTransporte {
        erroUpload?.let { throw it }
        operacoesUpload += "finalizar:$uploadId"
        return UploadFinalizadoTransporte(uploadId, "foto.png", "imagem", "image/png", 1, "0".repeat(64), 1_900_000_000)
    }

    override fun cancelarUploadAnexo(uploadId: String) {
        erroUpload?.let { throw it }
        operacoesUpload += "cancelar:$uploadId"
    }

    override fun desconectar() {
        conectado.set(false)
        desparearChamado = true
    }

    override fun estaConectado() = conectado.get()
}
