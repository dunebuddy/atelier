package br.com.atelier.companion.platform.network

/** Origem de um endereço de pareamento; a ordem da declaração é a preferência de uso. */
enum class TipoEndereco {
    LAN,
    TAILSCALE,
    OUTRO,
}
