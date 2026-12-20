package br.com.atelier.companion.platform.network

/** Ordena endereços candidatos para a tentativa de conexão conforme a rota atual. */
object PoliticaRota {
    fun ordenar(enderecos: List<EnderecoRede>, rota: RotaRede = RotaRede.LAN): List<EnderecoRede> {
        val preferencia =
            when (rota) {
                RotaRede.TAILSCALE ->
                    listOf(TipoEndereco.TAILSCALE, TipoEndereco.LAN, TipoEndereco.OUTRO)
                else -> listOf(TipoEndereco.LAN, TipoEndereco.TAILSCALE, TipoEndereco.OUTRO)
            }
        return enderecos.sortedBy { preferencia.indexOf(it.tipo) }
    }
}
