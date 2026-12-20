package br.com.atelier.companion.platform.security

import java.io.File
import java.security.GeneralSecurityException

/** Cifra/decifra blobs do transporte. Em produção é o [CofreTransporteKeystore] (AES-GCM no Keystore). */
interface CifraTransporte {
    fun cifrar(claro: ByteArray, associado: ByteArray = ByteArray(0)): ByteArray

    fun decifrar(blob: ByteArray, associado: ByteArray = ByteArray(0)): ByteArray

    /** Descarta a chave: todo blob cifrado antes deixa de ser legível. */
    fun apagar()
}

/** Armazenamento de blobs já cifrados (no app, arquivos privados em `filesDir`). */
interface ArmazemBlobs {
    fun ler(nome: String): ByteArray?

    fun gravar(nome: String, dados: ByteArray)

    fun apagar(nome: String)
}

/** Grava por arquivo temporário + rename, para nunca deixar um blob pela metade. */
class ArmazemArquivos(private val pasta: File) : ArmazemBlobs {
    override fun ler(nome: String): ByteArray? =
        File(pasta, nome).takeIf { it.isFile }?.readBytes()

    override fun gravar(nome: String, dados: ByteArray) {
        pasta.mkdirs()
        val alvo = File(pasta, nome)
        val temporario = File(pasta, "$nome.tmp")
        temporario.writeBytes(dados)
        if (!temporario.renameTo(alvo)) {
            alvo.delete()
            check(temporario.renameTo(alvo)) { "Não foi possível gravar $nome" }
        }
    }

    override fun apagar(nome: String) {
        File(pasta, nome).delete()
        File(pasta, "$nome.tmp").delete()
    }
}

/**
 * Guarda a identidade do Companion e o estado de pareamento (JSONs opacos do Rust) cifrados.
 * O texto claro só existe em memória; o nome de cada blob entra como dado associado do GCM,
 * então um blob não pode ser trocado por outro.
 */
class CofreEstadoTransporte(
    private val cifra: CifraTransporte,
    private val armazem: ArmazemBlobs,
) {
    /** Verificação barata (sem tocar no Keystore): há um pareamento salvo? */
    val temEstadoPareado: Boolean
        get() = armazem.ler(ESTADO) != null

    fun lerIdentidade(): String? = ler(IDENTIDADE)

    fun salvarIdentidade(json: String) = salvar(IDENTIDADE, json)

    fun lerEstado(): String? = ler(ESTADO)

    fun salvarEstado(json: String) = salvar(ESTADO, json)

    fun lerDeviceId(): String? = ler(DEVICE_ID)

    fun salvarDeviceId(id: String) = salvar(DEVICE_ID, id)

    /** Desparear: apaga identidade, estado e a chave do Keystore. */
    fun apagarTudo() {
        armazem.apagar(ESTADO)
        armazem.apagar(IDENTIDADE)
        armazem.apagar(DEVICE_ID)
        cifra.apagar()
    }

    private fun salvar(nome: String, json: String) {
        armazem.gravar(nome, cifra.cifrar(json.toByteArray(Charsets.UTF_8), nome.toByteArray()))
    }

    private fun ler(nome: String): String? {
        val blob = armazem.ler(nome) ?: return null
        return try {
            String(cifra.decifrar(blob, nome.toByteArray()), Charsets.UTF_8)
        } catch (_: GeneralSecurityException) {
            descartar(nome)
        } catch (_: IllegalArgumentException) {
            descartar(nome)
        }
    }

    // Chave perdida ou blob corrompido: não há como recuperar, o aparelho precisa parear de novo.
    private fun descartar(nome: String): String? {
        armazem.apagar(nome)
        return null
    }

    companion object {
        const val IDENTIDADE = "identidade.bin"
        const val ESTADO = "estado_pareado.bin"
        const val DEVICE_ID = "device_id.bin"
    }
}
