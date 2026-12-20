package br.com.atelier.companion.platform.notifications

/** Categorias de alerta; cada uma tem o texto genérico mostrado com a tela bloqueada. */
enum class TipoAlerta(val textoPublico: String, val tituloPrivado: String) {
    PERGUNTA("Atelier · Um agente precisa da sua resposta", "Pergunta de um agente"),
    PERMISSAO("Atelier · Um agente pediu sua permissão", "Pedido de permissão"),
    AJUDA_SWARM("Atelier · Um agente do Swarm pede ajuda", "Pedido de ajuda do Swarm"),
    SEGURANCA_REDE("Atelier · Há um aviso de segurança na sua rede", "Segurança da rede"),
}
