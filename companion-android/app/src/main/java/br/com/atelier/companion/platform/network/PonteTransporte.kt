package br.com.atelier.companion.platform.network

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.emptyFlow

private val SEMPRE_CONECTADO = MutableStateFlow(true)

/**
 * Ponto de encaixe da bridge Rust (UniFFI). Mantém `reconectar` como único método abstrato para
 * preservar compatibilidade com [CoordenadorReconexao] e expõe as primitivas de transporte
 * (`canal_urgente` JSON e `canal_carga` P0) usadas por `RpcCompanionRepository`.
 */
fun interface PonteTransporte : TransporteCompanion {
    /** Tenta reconectar pela [rota] indicada; `true` se o transporte voltou. */
    suspend fun reconectar(rota: RotaRede): Boolean

    /** Estado vivo da conexão de transporte (`false` quando o canal caiu ou foi fechado). */
    val conectado: StateFlow<Boolean>
        get() = SEMPRE_CONECTADO

    /** A última falha exige que o usuário refaça o pareamento (exclusivo de revogação confirmada). */
    val precisaReparear: Boolean
        get() = false

    /** Código do último erro de transporte (usado para escolher backoff longo em recusa de autenticação). */
    val ultimoCodigoErro: CodigoErroTransporte?
        get() = null

    /** Confere se o transporte ainda está conectado (incluindo o socket nativo, quando houver). */
    fun estaConectado(): Boolean = conectado.value

    /** Força o estado desconectado quando uma sonda ou refresh detecta queda silenciosa do canal. */
    fun sinalizarDesconectado() {}

    /** Fecha o canal nativo antes de uma nova discagem. */
    fun desconectar() = sinalizarDesconectado()

    /** Envia um quadro JSON UTF-8 pelo `canal_urgente` autenticado por mTLS; `false` se desconectado ou falhar. */
    suspend fun enviarQuadro(json: String): Boolean = true

    /** Fluxo contínuo de quadros JSON UTF-8 recebidos pelo `canal_urgente`. */
    fun quadrosRecebidos(): Flow<String> = emptyFlow()

    /**
     * Inicia transferência sob demanda pelo `canal_carga` (P0), reportando progresso `0f..1f`.
     * Retorna `true` se o download terminou por completo, `false` se falhou ou foi cancelado.
     */
    suspend fun baixarCargaP0(
        workspaceId: String,
        caminho: String,
        aoProgredir: (Float) -> Unit,
    ): Boolean = false

    /**
     * Baixa um arquivo pelo descritor P0 (`conversa_arquivo_abrir_resp` em JSON), validando os
     * hashes de cada chunk e do arquivo inteiro. `true` se o arquivo chegou íntegro.
     */
    suspend fun baixarTransferenciaP0(
        caminho: String,
        descritorJson: String,
        aoProgredir: (Float) -> Unit,
    ): Boolean = false

    /**
     * `true` quando [baixarTransferenciaP0Bytes] já executa a transferência real; nesse caso `null`
     * significa falha/cancelamento e o repositório não deve repetir a chamada via [baixarTransferenciaP0].
     */
    val suportaTransferenciaP0Bytes: Boolean
        get() = false

    /**
     * Baixa um arquivo pelo descritor P0 e devolve os bytes íntegros (`null` se falhar/cancelar),
     * gravando no cache quando configurado. Fakes antigos podem implementar só [baixarTransferenciaP0].
     */
    suspend fun baixarTransferenciaP0Bytes(
        caminho: String,
        descritorJson: String,
        aoProgredir: (Float) -> Unit,
    ): ByteArray? = null

    /** Solicita cancelamento da transferência P0 ativa no transporte. */
    suspend fun cancelarCargaP0() {}

    /**
     * Guarda no estado pareado (cifrado) os endereços mais frescos dos computadores da rede
     * (`pares_rede` do hello e do push `companion_estado_rede`), para reconectar em qualquer um.
     */
    suspend fun registrarParesRede(pares: List<ParEstado>) {}

    /**
     * Multi-PC: derruba a conexão atual e conecta no computador [deviceId]. Se ele não responde,
     * volta a qualquer outro `Par` online. `true` se o transporte ficou conectado (em qualquer PC);
     * quem chamou descobre o PC efetivo pelo `companion_hello` seguinte.
     */
    suspend fun conectarNoPar(deviceId: String): Boolean = false
}

object PonteTransporteInativa : PonteTransporte {
    override suspend fun reconectar(rota: RotaRede): Boolean = true
}
