package br.com.atelier.companion.data.wire

import java.io.File
import java.io.FileOutputStream
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
import org.json.JSONArray
import org.json.JSONObject

internal enum class EstadoTextoPendente { ENVIANDO, NAO_ENVIADA, ENTREGA_INCERTA }

internal data class TextoPendente(
    val id: Long,
    val workspaceId: String,
    val conversaUuid: String,
    val requestUuid: String,
    val texto: String,
    val criadoEm: Long,
    val pcAlvoId: String?,
    val estado: EstadoTextoPendente = EstadoTextoPendente.ENVIANDO,
    val motivo: String? = null,
    val despachada: Boolean = false,
    val recusada: Boolean = false,
)

private const val MOTIVO_INCERTO = "Entrega incerta. Toque em Reenviar para confirmar o envio."
private const val MOTIVO_NAO_ENVIADA = "Mensagem não enviada. Toque em Reenviar."

/** Fila local do app, compartilhada pelas sessões. Sem arquivo, funciona em memória para testes. */
class FilaTextoPendente(private val arquivo: File? = null) {
    private var itens: List<TextoPendente>? = null
    private var proximoId = Long.MIN_VALUE

    @Synchronized
    internal fun listar(workspace: String, conversa: String): List<TextoPendente> =
        carregar().filter { it.workspaceId == workspace && it.conversaUuid == conversa }

    @Synchronized
    internal fun incluir(workspace: String, conversa: String, uuid: String, texto: String, agora: Long, par: String?): TextoPendente {
        val atuais = carregar()
        val item = TextoPendente(proximoId++, workspace, conversa, uuid, texto, agora, par)
        salvar(atuais + item, atualizarMemoriaSeFalhar = false)
        return item
    }

    @Synchronized
    internal fun alterar(id: Long, mudar: (TextoPendente) -> TextoPendente?): TextoPendente? {
        val atuais = carregar()
        val indice = atuais.indexOfFirst { it.id == id }
        if (indice < 0) return null
        val anterior = atuais[indice]
        val novo = mudar(anterior)
        if (novo != anterior) {
            val lista = atuais.toMutableList()
            if (novo == null) lista.removeAt(indice) else lista[indice] = novo
            salvar(lista, atualizarMemoriaSeFalhar = true)
        }
        return novo
    }

    @Synchronized
    internal fun limparTudo() {
        itens = emptyList()
        proximoId = Long.MIN_VALUE
        arquivo?.let { arq ->
            runCatching { arq.delete() }
            runCatching { File(arq.parentFile, "${arq.name}.tmp").delete() }
            runCatching { File(arq.parentFile, "${arq.name}.corrompido").delete() }
        }
    }

    private fun carregar(): List<TextoPendente> {
        itens?.let { return it }
        val arq = arquivo
        if (arq?.exists() != true) {
            itens = emptyList()
            return emptyList()
        }
        val lidos = try {
            val lista = JSONArray(arq.readText(Charsets.UTF_8))
            (0 until lista.length()).map { i ->
                val obj = lista.getJSONObject(i)
                TextoPendente(
                    id = obj.getLong("id"),
                    workspaceId = obj.getString("workspaceId"),
                    conversaUuid = obj.getString("conversaUuid"),
                    requestUuid = obj.getString("requestUuid"),
                    texto = obj.getString("texto"),
                    criadoEm = obj.getLong("criadoEm"),
                    pcAlvoId = obj.optString("pcAlvoId").ifEmpty { null },
                    estado = EstadoTextoPendente.valueOf(obj.getString("estado")),
                    motivo = obj.optString("motivo").ifEmpty { null },
                    despachada = obj.optBoolean("despachada"),
                    recusada = obj.optBoolean("recusada"),
                )
            }
        } catch (e: Exception) {
            isolarArquivoCorrompido(arq)
            registrarLogCompanion(
                "fila_texto",
                "estado=arquivo_corrompido erro=${e::class.java.simpleName}",
                falha = true,
            )
            itens = emptyList()
            proximoId = Long.MIN_VALUE
            return emptyList()
        }
        val restaurados = lidos.map {
            if (it.estado == EstadoTextoPendente.ENVIANDO) it.comFalha() else it
        }
        proximoId = restaurados.maxOfOrNull { it.id }?.plus(1L) ?: Long.MIN_VALUE
        if (restaurados != lidos) {
            runCatching { salvar(restaurados, atualizarMemoriaSeFalhar = true) }.onFailure { itens = restaurados }
        } else {
            itens = restaurados
        }
        return restaurados
    }

    private fun isolarArquivoCorrompido(origem: File) {
        runCatching {
            val destino = File(origem.parentFile, "${origem.name}.corrompido")
            Files.move(origem.toPath(), destino.toPath(), REPLACE_EXISTING)
        }.onFailure {
            runCatching { origem.delete() }
        }
    }

    private fun salvar(lista: List<TextoPendente>, atualizarMemoriaSeFalhar: Boolean = true) {
        if (atualizarMemoriaSeFalhar) itens = lista
        if (arquivo != null) {
            val json = JSONArray()
            for (item in lista) {
                json.put(JSONObject()
                    .put("id", item.id)
                    .put("workspaceId", item.workspaceId)
                    .put("conversaUuid", item.conversaUuid)
                    .put("requestUuid", item.requestUuid)
                    .put("texto", item.texto)
                    .put("criadoEm", item.criadoEm)
                    .put("pcAlvoId", item.pcAlvoId)
                    .put("estado", item.estado.name)
                    .put("motivo", item.motivo)
                    .put("despachada", item.despachada)
                    .put("recusada", item.recusada))
            }
            arquivo.parentFile?.mkdirs()
            val temporario = File(arquivo.parentFile, "${arquivo.name}.tmp")
            try {
                FileOutputStream(temporario).use {
                    it.write(json.toString().toByteArray(Charsets.UTF_8))
                    it.fd.sync()
                }
                try {
                    Files.move(temporario.toPath(), arquivo.toPath(), REPLACE_EXISTING, ATOMIC_MOVE)
                } catch (_: AtomicMoveNotSupportedException) {
                    Files.move(temporario.toPath(), arquivo.toPath(), REPLACE_EXISTING)
                }
            } finally {
                temporario.delete()
            }
        }
        itens = lista
    }
}

internal fun TextoPendente.comFalha(motivo: String? = null): TextoPendente =
    if (despachada) {
        copy(estado = EstadoTextoPendente.ENTREGA_INCERTA, motivo = motivo ?: MOTIVO_INCERTO)
    } else {
        copy(estado = EstadoTextoPendente.NAO_ENVIADA, motivo = motivo ?: MOTIVO_NAO_ENVIADA)
    }
