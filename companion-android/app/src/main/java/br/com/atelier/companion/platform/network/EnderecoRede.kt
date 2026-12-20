package br.com.atelier.companion.platform.network

/** Endereço `host:porta` já validado e classificado (LAN, Tailscale ou outro). */
data class EnderecoRede(val host: String, val porta: Int, val tipo: TipoEndereco) {
    val texto: String
        get() = if (':' in host) "[$host]:$porta" else "$host:$porta"

    companion object {
        private val IPV4 = Regex("""\d{1,3}(\.\d{1,3}){3}""")
        private val IPV6 = Regex("""[0-9a-fA-F:.]+""")
        private val NOME = Regex("""[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?)*""")

        /** Aceita `1.2.3.4:5`, `[fd7a::1]:5` e `maquina.tailnet.ts.net:5`; devolve `null` se inválido. */
        fun interpretar(bruto: String): EnderecoRede? {
            val texto = bruto.trim()
            val host: String
            val portaTexto: String
            if (texto.startsWith("[")) {
                val fim = texto.indexOf("]:")
                if (fim < 0) return null
                host = texto.substring(1, fim)
                portaTexto = texto.substring(fim + 2)
                if (!ipv6Valido(host)) return null
            } else {
                val corte = texto.lastIndexOf(':')
                if (corte <= 0) return null
                host = texto.substring(0, corte)
                portaTexto = texto.substring(corte + 1)
                val valido = if (IPV4.matches(host)) octetos(host) != null else NOME.matches(host)
                if (!valido) return null
            }
            if (portaTexto.isEmpty() || portaTexto.length > 5 || !portaTexto.all { it in '0'..'9' }) {
                return null
            }
            val porta = portaTexto.toInt()
            if (porta !in 1..65535) return null
            return EnderecoRede(host.lowercase(), porta, classificar(host.lowercase()))
        }

        fun classificar(host: String): TipoEndereco {
            octetos(host)?.let { (a, b) ->
                return when {
                    a == 100 && b in 64..127 -> TipoEndereco.TAILSCALE
                    a == 10 || a == 127 -> TipoEndereco.LAN
                    a == 172 && b in 16..31 -> TipoEndereco.LAN
                    a == 192 && b == 168 -> TipoEndereco.LAN
                    a == 169 && b == 254 -> TipoEndereco.LAN
                    else -> TipoEndereco.OUTRO
                }
            }
            return when {
                host.endsWith(".ts.net") -> TipoEndereco.TAILSCALE
                host.startsWith("fd7a:115c:a1e0:") -> TipoEndereco.TAILSCALE
                host == "::1" || host.startsWith("fe80:") || host.startsWith("fd") || host.startsWith("fc") ->
                    TipoEndereco.LAN
                host.endsWith(".local") -> TipoEndereco.LAN
                else -> TipoEndereco.OUTRO
            }
        }

        private fun octetos(host: String): List<Int>? {
            if (!IPV4.matches(host)) return null
            val partes = host.split('.').map { it.toInt() }
            return partes.takeIf { p -> p.all { it in 0..255 } }
        }

        private fun ipv6Valido(host: String): Boolean {
            if (!IPV6.matches(host) || ':' !in host || ":::" in host) return false
            if (host.split("::").size > 2) return false
            return host.split(':').all { it.length <= 4 || '.' in it }
        }
    }
}
