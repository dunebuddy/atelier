package br.com.atelier.companion.model

const val AVISO_ANEXOS_INCOMPATIVEIS =
    "Esta versão do Atelier na Rede Pessoal ainda não oferece envio de anexos."

const val AVISO_RECONEXAO = "Reconectando à Rede Pessoal…"

enum class EstadoEnvioAnexos(val permiteAnexar: Boolean, val permiteEnviar: Boolean, val aviso: String?) {
    AGUARDANDO_REDE(true, false, AVISO_RECONEXAO),
    DISPONIVEL(true, true, null),
    INCOMPATIVEL(false, false, AVISO_ANEXOS_INCOMPATIVEIS);

    companion object {
        fun daSessao(helloConfirmado: Boolean, suportaUpload: Boolean): EstadoEnvioAnexos = when {
            !helloConfirmado -> AGUARDANDO_REDE
            suportaUpload -> DISPONIVEL
            else -> INCOMPATIVEL
        }
    }
}
