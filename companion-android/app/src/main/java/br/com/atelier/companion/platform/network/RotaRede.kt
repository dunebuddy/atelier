package br.com.atelier.companion.platform.network

/** Melhor caminho disponível agora até o PC mandatário. LAN prevalece sobre Tailscale. */
enum class RotaRede {
    LAN,
    TAILSCALE,
    NENHUMA;

    companion object {
        /** Wi-Fi/Ethernet permite LAN; sem isso, só uma VPN (Tailscale) alcança o PC. */
        fun classificar(wifiOuEthernet: Boolean, vpn: Boolean): RotaRede =
            when {
                wifiOuEthernet -> LAN
                vpn -> TAILSCALE
                else -> NENHUMA
            }
    }
}
