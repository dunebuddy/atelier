package br.com.atelier.companion.platform.network

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow

/**
 * Ponto de encaixe da bridge Rust (UniFFI). Mantém `reconectar` como único método abstrato para
 * preservar compatibilidade com [CoordenadorReconexao] e expõe as primitivas de transporte
 * (`canal_urgente` JSON e `canal_carga` P0) usadas por `RpcCompanionRepository`.
 */
fun interface PonteTransporte {
    /** Tenta reconectar pela [rota] indicada; `true` se o transporte voltou. */
    suspend fun reconectar(rota: RotaRede): Boolean

    /** Envia um quadro JSON UTF-8 pelo `canal_urgente` autenticado por mTLS. */
    suspend fun enviarQuadro(json: String) {}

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

    /** Solicita cancelamento da transferência P0 ativa no transporte. */
    suspend fun cancelarCargaP0() {}
}

object PonteTransporteInativa : PonteTransporte {
    override suspend fun reconectar(rota: RotaRede): Boolean = true
}
