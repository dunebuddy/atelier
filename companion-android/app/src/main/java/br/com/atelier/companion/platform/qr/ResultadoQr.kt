package br.com.atelier.companion.platform.qr

sealed interface ResultadoQr {
    data class Valido(val qr: QrPareamentoV1) : ResultadoQr

    data class Invalido(val motivo: String) : ResultadoQr
}
