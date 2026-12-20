package br.com.atelier.companion.platform.security

import android.hardware.biometrics.BiometricPrompt
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.Signature
import java.security.spec.ECGenParameterSpec

/**
 * Par EC P-256 dedicado às aprovações de permissão. A chave privada nunca sai do AndroidKeyStore
 * e cada assinatura exige biometria forte (`timeout = 0`): uma autenticação por uso.
 */
class ChaveBiometricaPermissao(private val alias: String = ALIAS) {
    private val armazem: KeyStore
        get() = KeyStore.getInstance(PROVEDOR).apply { load(null) }

    fun existe(): Boolean = armazem.containsAlias(alias)

    /** Chave pública em SPKI DER, para registrar no pareamento. Gera o par se ainda não existe. */
    fun chavePublicaSpki(): ByteArray {
        garantirPar()
        return armazem.getCertificate(alias).publicKey.encoded
    }

    /**
     * Prepara a assinatura para o `BiometricPrompt`. Lança
     * `KeyPermanentlyInvalidatedException` se a biometria cadastrada mudou: nesse caso a chave é
     * apagada e o dispositivo precisa ser pareado de novo (a pública antiga não vale mais).
     */
    fun criarCryptoObject(): BiometricPrompt.CryptoObject {
        garantirPar()
        val assinatura = Signature.getInstance(ALGORITMO)
        try {
            assinatura.initSign(armazem.getKey(alias, null) as PrivateKey)
        } catch (erro: android.security.keystore.KeyPermanentlyInvalidatedException) {
            apagar()
            throw erro
        }
        return BiometricPrompt.CryptoObject(assinatura)
    }

    /** Conclui a assinatura depois do desbloqueio biométrico. */
    fun assinar(cripto: BiometricPrompt.CryptoObject, mensagem: ByteArray): ByteArray {
        val assinatura = requireNotNull(cripto.signature) { "CryptoObject sem Signature" }
        assinatura.update(mensagem)
        return assinatura.sign()
    }

    fun verificar(mensagem: ByteArray, assinatura: ByteArray): Boolean {
        garantirPar()
        val verificador = Signature.getInstance(ALGORITMO)
        verificador.initVerify(armazem.getCertificate(alias).publicKey)
        verificador.update(mensagem)
        return verificador.verify(assinatura)
    }

    fun apagar() {
        armazem.deleteEntry(alias)
    }

    private fun garantirPar() {
        if (existe()) return
        val gerador = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, PROVEDOR)
        try {
            gerador.initialize(especificacao(forteBox = true))
            gerador.generateKeyPair()
        } catch (_: java.security.ProviderException) {
            // Sem StrongBox neste aparelho: usa o TEE padrão.
            gerador.initialize(especificacao(forteBox = false))
            gerador.generateKeyPair()
        }
    }

    private fun especificacao(forteBox: Boolean) =
        KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN)
            .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
            .setDigests(KeyProperties.DIGEST_SHA256)
            .setUserAuthenticationRequired(true)
            .setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
            .setInvalidatedByBiometricEnrollment(true)
            .apply { if (forteBox) setIsStrongBoxBacked(true) }
            .build()

    companion object {
        const val ALIAS = "atelier_permissao_p256_v1"
        private const val PROVEDOR = "AndroidKeyStore"
        private const val ALGORITMO = "SHA256withECDSA"
    }
}
