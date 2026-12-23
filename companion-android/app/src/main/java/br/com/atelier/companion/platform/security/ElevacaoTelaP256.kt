package br.com.atelier.companion.platform.security

import android.content.Context
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.CancellationSignal
import java.security.SecureRandom
import java.util.Base64

/** Dados canônicos prontos para assinar com a chave biométrica P-256 na elevação de tela. */
data class PedidoElevacaoTela(
    val nonceCliente: String,
    val expiraEm: Long,
    val mensagem: ByteArray,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is PedidoElevacaoTela) return false
        return nonceCliente == other.nonceCliente &&
            expiraEm == other.expiraEm &&
            mensagem.contentEquals(other.mensagem)
    }

    override fun hashCode(): Int {
        var r = nonceCliente.hashCode()
        r = 31 * r + expiraEm.hashCode()
        r = 31 * r + mensagem.contentHashCode()
        return r
    }
}

/** Assinatura ECDSA P-256/SHA-256 pronta para `elevarControleTela(...)`. */
data class AssinaturaElevacaoTela(
    val nonceCliente: String,
    val expiraEm: Long,
    val chavePubSpkiB64: String,
    val assinaturaDerB64: String,
)

/**
 * Infraestrutura de elevação biométrica ECDSA P-256 do Portal Remoto de Tela (`#150`).
 *
 * Reaproveita [ChaveBiometricaPermissao] (a chave P-256 já guardada no AndroidKeyStore e fixada no
 * hospedeiro) para assinar exatamente os bytes retornados por `mensagemElevarControleTela(...)` do
 * `companion-ffi` (`atelier-tela-controlar-v1\0` + campos).
 */
object ElevacaoTelaP256 {
    /** Validade do pedido assinado (em segundos), alinhada a `TTL_MAX_ELEVACAO_SEGS` do servidor. */
    const val TTL_ELEVACAO_SEGS: Long = 120L

    private val aleatorio = SecureRandom()

    /** Gera 16 bytes aleatórios em hex minúsculo (32 caracteres) para anti-replay do `nonce_cliente`. */
    fun gerarNonceAleatorio(): String {
        val bytes = ByteArray(16)
        aleatorio.nextBytes(bytes)
        return bytes.joinToString("") { "%02x".format(it) }
    }

    /**
     * Monta o pedido canônico com `nonce_cliente` aleatório e `expira_em = agoraUnix + 120`, usando
     * [gerarMensagem] (em produção, `ClienteTelaNativo.mensagemElevarControleTela`).
     */
    fun prepararPedido(
        sessaoId: String,
        hospedeiroDeviceId: String,
        companionDeviceId: String,
        agoraUnix: Long = System.currentTimeMillis() / 1000L,
        geradorNonce: () -> String = ::gerarNonceAleatorio,
        gerarMensagem: (
            sessaoId: String,
            hospedeiroDeviceId: String,
            companionDeviceId: String,
            nonceCliente: String,
            expiraEm: Long,
        ) -> ByteArray,
    ): PedidoElevacaoTela {
        val nonce = geradorNonce()
        val expiraEm = agoraUnix + TTL_ELEVACAO_SEGS
        val msg = gerarMensagem(sessaoId, hospedeiroDeviceId, companionDeviceId, nonce, expiraEm)
        return PedidoElevacaoTela(nonceCliente = nonce, expiraEm = expiraEm, mensagem = msg)
    }

    /** Empacota chave pública SPKI DER e assinatura ECDSA DER em Base64 padrão. */
    fun empacotarAssinatura(
        pedido: PedidoElevacaoTela,
        chavePubSpkiDer: ByteArray,
        assinaturaDer: ByteArray,
    ): AssinaturaElevacaoTela {
        val enc = Base64.getEncoder()
        return AssinaturaElevacaoTela(
            nonceCliente = pedido.nonceCliente,
            expiraEm = pedido.expiraEm,
            chavePubSpkiB64 = enc.encodeToString(chavePubSpkiDer),
            assinaturaDerB64 = enc.encodeToString(assinaturaDer),
        )
    }

    /**
     * Dispara o `BiometricPrompt` forte do Android com a chave [ChaveBiometricaPermissao] e assina
     * [pedido]. Retorna o [CancellationSignal] ativo ou `null` se falhar antes de abrir o prompt.
     */
    fun autenticarEAssinar(
        contexto: Context,
        chave: ChaveBiometricaPermissao,
        nomePc: String,
        pedido: PedidoElevacaoTela,
        aoAssinar: (AssinaturaElevacaoTela) -> Unit,
        aoFalhar: (String) -> Unit,
        aoCancelar: () -> Unit = {},
    ): CancellationSignal? {
        val tipo = BiometricManager.Authenticators.BIOMETRIC_STRONG
        val biometria = contexto.getSystemService(BiometricManager::class.java)
        if (biometria?.canAuthenticate(tipo) != BiometricManager.BIOMETRIC_SUCCESS) {
            aoFalhar(
                "Biometria forte indisponível neste aparelho. Sem biometria o visor fica em Somente ver."
            )
            return null
        }
        val cripto =
            try {
                chave.criarCryptoObject()
            } catch (_: Exception) {
                aoFalhar(
                    "A chave biométrica foi invalidada. Pareie este celular de novo para controlar a tela."
                )
                return null
            }
        val spki =
            try {
                chave.chavePublicaSpki()
            } catch (_: Exception) {
                aoFalhar("Não foi possível ler a chave pública P-256 do Keystore.")
                return null
            }
        val sinal = CancellationSignal()
        BiometricPrompt.Builder(contexto)
            .setTitle("Controlar $nomePc")
            .setDescription("Confirme com biometria para enviar toques e texto por até 2 minutos.")
            .setAllowedAuthenticators(tipo)
            .setNegativeButton("Cancelar", contexto.mainExecutor) { _, _ -> aoCancelar() }
            .build()
            .authenticate(
                cripto,
                sinal,
                contexto.mainExecutor,
                object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(
                        result: BiometricPrompt.AuthenticationResult
                    ) {
                        if (sinal.isCanceled) return
                        try {
                            val assinatura = chave.assinar(result.cryptoObject, pedido.mensagem)
                            if (!chave.verificar(pedido.mensagem, assinatura)) {
                                aoFalhar("A assinatura biométrica não conferiu. Controle não ativado.")
                                return
                            }
                            aoAssinar(empacotarAssinatura(pedido, spki, assinatura))
                        } catch (_: Exception) {
                            aoFalhar("Não foi possível assinar o pedido de controle.")
                        }
                    }

                    override fun onAuthenticationError(errorCode: Int, errString: CharSequence?) {
                        if (sinal.isCanceled) return
                        if (
                            errorCode == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED ||
                                errorCode == BiometricPrompt.BIOMETRIC_ERROR_CANCELED
                        ) {
                            aoCancelar()
                        } else {
                            aoFalhar(errString?.toString() ?: "Autenticação biométrica cancelada.")
                        }
                    }
                },
            )
        return sinal
    }
}
