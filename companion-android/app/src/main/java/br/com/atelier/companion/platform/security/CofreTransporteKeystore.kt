package br.com.atelier.companion.platform.security

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Cifra o estado da identidade de transporte (Rust) antes de ir ao armazenamento privado.
 *
 * Chave AES-256-GCM no AndroidKeyStore, sem exigir autenticação do usuário: o serviço precisa
 * reconectar com a tela bloqueada, depois do primeiro desbloqueio pós-boot. O app não é
 * copiado em backup (`allowBackup="false"`), então o blob não sai do aparelho.
 * Formato do blob: `[versão=1][iv=12][texto cifrado + tag GCM]`.
 */
class CofreTransporteKeystore(private val alias: String = ALIAS) : CifraTransporte {
    override fun cifrar(claro: ByteArray, associado: ByteArray): ByteArray {
        val cifra = Cipher.getInstance(TRANSFORMACAO)
        cifra.init(Cipher.ENCRYPT_MODE, chave())
        if (associado.isNotEmpty()) cifra.updateAAD(associado)
        val cifrado = cifra.doFinal(claro)
        return byteArrayOf(VERSAO) + cifra.iv + cifrado
    }

    override fun decifrar(blob: ByteArray, associado: ByteArray): ByteArray {
        require(blob.size > 1 + TAMANHO_IV && blob[0] == VERSAO) { "Blob do cofre inválido" }
        val iv = blob.copyOfRange(1, 1 + TAMANHO_IV)
        val cifra = Cipher.getInstance(TRANSFORMACAO)
        cifra.init(Cipher.DECRYPT_MODE, chave(), GCMParameterSpec(TAMANHO_TAG_BITS, iv))
        if (associado.isNotEmpty()) cifra.updateAAD(associado)
        return cifra.doFinal(blob, 1 + TAMANHO_IV, blob.size - 1 - TAMANHO_IV)
    }

    /** Remove a chave (ex.: ao desparear). Blobs antigos deixam de ser legíveis. */
    override fun apagar() {
        KeyStore.getInstance(PROVEDOR).apply { load(null) }.deleteEntry(alias)
    }

    private fun chave(): SecretKey {
        val armazem = KeyStore.getInstance(PROVEDOR).apply { load(null) }
        (armazem.getKey(alias, null) as? SecretKey)?.let { return it }
        val gerador = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, PROVEDOR)
        gerador.init(
            KeyGenParameterSpec.Builder(
                    alias,
                    KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
                )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setUserAuthenticationRequired(false)
                .build()
        )
        return gerador.generateKey()
    }

    companion object {
        const val ALIAS = "atelier_transporte_wrap_v1"
        private const val PROVEDOR = "AndroidKeyStore"
        private const val TRANSFORMACAO = "AES/GCM/NoPadding"
        private const val VERSAO: Byte = 1
        private const val TAMANHO_IV = 12
        private const val TAMANHO_TAG_BITS = 128
    }
}
