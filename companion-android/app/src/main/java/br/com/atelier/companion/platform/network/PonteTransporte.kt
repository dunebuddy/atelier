package br.com.atelier.companion.platform.network

/**
 * Ponto de encaixe da bridge Rust (UniFFI, Fatia 3). Enquanto ela não existe, o serviço usa
 * [PonteTransporteInativa], que só considera a reconexão concluída.
 */
fun interface PonteTransporte {
    /** Tenta reconectar pela [rota] indicada; `true` se o transporte voltou. */
    suspend fun reconectar(rota: RotaRede): Boolean
}

object PonteTransporteInativa : PonteTransporte {
    override suspend fun reconectar(rota: RotaRede): Boolean = true
}
