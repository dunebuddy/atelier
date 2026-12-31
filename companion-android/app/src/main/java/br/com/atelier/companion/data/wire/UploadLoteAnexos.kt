package br.com.atelier.companion.data.wire

import br.com.atelier.companion.model.AnexoRascunho
import br.com.atelier.companion.model.EnvioAnexosCancelado
import br.com.atelier.companion.model.ProgressoUploadAnexo
import br.com.atelier.companion.model.TAMANHO_CHUNK_ANEXO
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.TransporteCompanion
import br.com.atelier.companion.platform.network.UploadFinalizadoTransporte
import java.io.RandomAccessFile
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext

internal class UploadLoteAnexos(
    private val transporte: TransporteCompanion,
    private val workspace: String,
    private val conversa: String,
    val geracao: Long,
    private val anexos: List<AnexoRascunho>,
    private val validarEnvio: () -> Unit,
    private val validarConexao: () -> Unit,
    private val progredir: (ProgressoUploadAnexo) -> Unit,
) {
    private enum class Estado { UPLOAD, CANCELADO, CONFIRMANDO }

    private val estado = AtomicReference(Estado.UPLOAD)
    private val total = anexos.sumOf { it.tamanhoBytes }
    private val ids = mutableListOf<String>()

    fun cancelar() {
        estado.compareAndSet(Estado.UPLOAD, Estado.CANCELADO)
    }

    fun foiCancelado(): Boolean = estado.get() == Estado.CANCELADO

    fun confirmar() {
        if (!estado.compareAndSet(Estado.UPLOAD, Estado.CONFIRMANDO)) throw EnvioAnexosCancelado()
        progredir(ProgressoUploadAnexo(conversa, anexos.last().nome, total, total, cancelavel = false))
    }

    private suspend fun verificar() {
        currentCoroutineContext().ensureActive()
        if (estado.get() == Estado.CANCELADO) throw EnvioAnexosCancelado()
        validarEnvio()
    }

    suspend fun subir(): List<UploadFinalizadoTransporte> = withContext(Dispatchers.IO) {
        var concluidos = 0L
        anexos.map { anexo ->
            verificar()
            progredir(ProgressoUploadAnexo(conversa, anexo.nome, concluidos, total))
            val iniciado = transporte.iniciarUploadAnexo(
                workspace, conversa, geracao, anexo.nome, anexo.mime, anexo.tamanhoBytes, anexo.sha256,
            )
            ids += iniciado.uploadId
            verificar()
            val totalChunks = (anexo.tamanhoBytes + TAMANHO_CHUNK_ANEXO - 1) / TAMANHO_CHUNK_ANEXO
            check(
                iniciado.uploadId.isNotBlank() && iniciado.tamanhoChunk == TAMANHO_CHUNK_ANEXO &&
                    iniciado.totalChunks == totalChunks && iniciado.proximoIndice in 0L..totalChunks
            ) { "A Rede Pessoal retornou dados inválidos para iniciar o upload de ${anexo.nome}." }
            var indice = iniciado.proximoIndice
            var confirmados = minOf(indice * TAMANHO_CHUNK_ANEXO, anexo.tamanhoBytes)
            progredir(ProgressoUploadAnexo(conversa, anexo.nome, concluidos + confirmados, total))
            RandomAccessFile(anexo.arquivoLocal, "r").use { arquivo ->
                check(arquivo.length() == anexo.tamanhoBytes) { "O anexo ${anexo.nome} mudou no celular." }
                arquivo.seek(confirmados)
                while (indice < totalChunks) {
                    verificar()
                    val dados = ByteArray(minOf(TAMANHO_CHUNK_ANEXO, anexo.tamanhoBytes - confirmados).toInt())
                    arquivo.readFully(dados)
                    val ack = try {
                        transporte.enviarChunkUploadAnexo(iniciado.uploadId, indice, dados)
                    } catch (e: ErroTransporte) {
                        if (!foiCancelado() && (e.codigo == CodigoErroTransporte.PRAZO_ESGOTADO ||
                                e.codigoServidor == "sha_chunk_divergente")
                        ) {
                            // O próximo iniciar recupera o parcial e o índice confirmado pelo PC.
                            ids.remove(iniciado.uploadId)
                        }
                        throw e
                    }
                    check(ack.uploadId == iniciado.uploadId && ack.indice == indice &&
                        ack.proximoIndice == indice + 1 && ack.totalChunks == totalChunks
                    ) { "A Rede Pessoal retornou uma confirmação inválida para ${anexo.nome}." }
                    indice = ack.proximoIndice
                    confirmados += dados.size
                    progredir(ProgressoUploadAnexo(conversa, anexo.nome, concluidos + confirmados, total))
                }
            }
            verificar()
            val finalizado = transporte.finalizarUploadAnexo(iniciado.uploadId, geracao)
            check(finalizado.uploadId == iniciado.uploadId) { "A Rede Pessoal finalizou um upload diferente do solicitado." }
            concluidos += anexo.tamanhoBytes
            finalizado
        }
    }

    suspend fun limparRemoto() = withContext(NonCancellable + Dispatchers.IO) {
        ids.asReversed().forEach { id ->
            runCatching {
                validarConexao()
                transporte.cancelarUploadAnexo(id)
            }
        }
    }
}
