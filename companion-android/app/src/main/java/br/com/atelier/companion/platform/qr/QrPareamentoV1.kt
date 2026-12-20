package br.com.atelier.companion.platform.qr

import br.com.atelier.companion.platform.network.EnderecoRede
import br.com.atelier.companion.platform.network.PoliticaRota
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/** Payload do QR de pareamento, espelho estrito de `PayloadQrPareamento` (core/src/rede/pareamento.rs). */
data class QrPareamentoV1(
    val fpSha256: String,
    val token: String,
    val enderecos: List<EnderecoRede>,
) {
    /** Endereços na ordem de tentativa: LAN antes de Tailscale. */
    val enderecosPreferidos: List<EnderecoRede>
        get() = PoliticaRota.ordenar(enderecos)

    companion object {
        private val HEX64 = Regex("[0-9a-fA-F]{64}")

        fun interpretar(json: String): ResultadoQr {
            val raiz =
                try {
                    JSONObject(json.trim())
                } catch (_: JSONException) {
                    return ResultadoQr.Invalido("O conteúdo não é um QR do Atelier.")
                }
            val versao = raiz.opt("v")
            if (versao !is Int || versao != 1) {
                return ResultadoQr.Invalido("Versão de QR não suportada: ${versao ?: "ausente"}.")
            }
            val fp = raiz.opt("fp_sha256") as? String
            if (fp == null || !HEX64.matches(fp)) {
                return ResultadoQr.Invalido("Impressão digital (fp_sha256) inválida: esperado 64 hex.")
            }
            val token = raiz.opt("token") as? String
            if (token.isNullOrBlank()) return ResultadoQr.Invalido("Token ausente no QR.")
            if (!HEX64.matches(token)) {
                return ResultadoQr.Invalido("Token inválido: esperado 64 hex (32 bytes).")
            }
            val lista = raiz.opt("enderecos") as? JSONArray
            if (lista == null || lista.length() == 0) {
                return ResultadoQr.Invalido("O QR não traz nenhum endereço.")
            }
            val enderecos = mutableListOf<EnderecoRede>()
            for (i in 0 until lista.length()) {
                val bruto = lista.opt(i) as? String
                val endereco =
                    bruto?.let(EnderecoRede::interpretar)
                        ?: return ResultadoQr.Invalido("Endereço inválido no QR: ${bruto ?: "?"}.")
                enderecos += endereco
            }
            return ResultadoQr.Valido(QrPareamentoV1(fp.lowercase(), token.lowercase(), enderecos))
        }
    }
}
