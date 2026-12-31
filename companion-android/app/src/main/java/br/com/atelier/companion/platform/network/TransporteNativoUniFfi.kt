package br.com.atelier.companion.platform.network

import br.com.atelier.companion.ffi.ErroCompanionFfi
import br.com.atelier.companion.ffi.EstadoPareadoFfi
import br.com.atelier.companion.ffi.InfoConexaoFfi
import br.com.atelier.companion.ffi.ParRedeFfi
import br.com.atelier.companion.ffi.RotaConexaoFfi
import br.com.atelier.companion.ffi.SessaoTransporteFfi
import br.com.atelier.companion.ffi.decodificarQrV1
import br.com.atelier.companion.model.DesafioIngresso

/** [TransporteNativo] sobre o binding UniFFI gerado (`libatelier_companion_ffi.so` via JNA). */
class TransporteNativoUniFfi(
    private val sessao: SessaoTransporteFfi = criarSessao(),
) : TransporteNativo {
    override fun decodificarQr(texto: String): QrNativo =
        traduzir {
            val qr = decodificarQrV1(texto)
            QrNativo(qr.v.toInt(), qr.fpSha256, qr.token, qr.enderecos)
        }

    override fun gerarIdentidadeJson(nomeDispositivo: String): String =
        traduzir { sessao.gerarIdentidadeJson(nomeDispositivo) }

    override fun informarIdentidadeJson(identidadeJson: String) =
        traduzir { sessao.informarIdentidadeJson(identidadeJson) }

    override fun tomarEstadoAtualizadoJson(): String? =
        traduzir { sessao.tomarEstadoAtualizadoJson() }

    override fun parearComQr(
        identidadeJson: String,
        qrTexto: String,
        nomeDispositivo: String,
    ): EstadoPareado =
        traduzir { sessao.parearComQr(identidadeJson, qrTexto, nomeDispositivo).paraEstado() }

    override fun conectar(estadoJson: String, enderecosOverride: List<String>): InfoConexao =
        traduzir { sessao.conectar(estadoJson, enderecosOverride).paraInfo() }

    override fun conectarPar(
        estadoJson: String,
        parDeviceId: String?,
        enderecosOverride: List<String>,
    ): InfoConexao = traduzir { sessao.conectarPar(estadoJson, parDeviceId, enderecosOverride).paraInfo() }

    override fun iniciarIngressoDireto(
        identidadeJson: String,
        hostOuIp: String,
        nomeDispositivo: String,
    ): DesafioIngresso =
        traduzir {
            val d = sessao.iniciarIngressoDireto(identidadeJson, hostOuIp, nomeDispositivo)
            DesafioIngresso(d.sessaoId, d.sas, d.nomeServidor, d.enderecoResolvido)
        }

    override fun aguardarAprovacaoIngresso(sessaoId: String): EstadoPareado =
        traduzir { sessao.aguardarAprovacaoIngresso(sessaoId).paraEstado() }

    override fun cancelarIngressoDireto(sessaoId: String) = sessao.cancelarIngressoDireto(sessaoId)

    override fun atualizarParesEstadoJson(estadoJson: String, pares: List<ParEstado>): EstadoPareado =
        traduzir {
            sessao
                .atualizarParesEstadoJson(
                    estadoJson,
                    pares.map { ParRedeFfi(it.deviceId, it.nome, it.enderecos, it.mandatario) },
                )
                .paraEstado()
        }

    override fun enviarQuadroUrgente(json: String) = traduzir { sessao.enviarQuadroUrgente(json) }

    override fun receberQuadroUrgente(timeoutMs: Int): String? =
        traduzir { sessao.receberQuadroUrgente(timeoutMs.coerceAtLeast(0).toUInt()) }

    override fun baixarTransferenciaP0(descritorJson: String): ByteArray =
        traduzir { sessao.baixarTransferenciaP0(descritorJson) }

    override fun iniciarUploadAnexo(
        bancadaId: String,
        conversaUuid: String,
        geracaoEsperada: Long,
        nome: String,
        mime: String?,
        tamanhoBytes: Long,
        sha256: String,
    ): UploadIniciadoTransporte =
        traduzir {
            sessao
                .iniciarUploadAnexo(
                    bancadaId,
                    conversaUuid,
                    geracaoEsperada.paraU64(),
                    nome,
                    mime,
                    tamanhoBytes.paraU64(),
                    sha256,
                )
                .let {
                    UploadIniciadoTransporte(
                        it.uploadId,
                        it.tamanhoChunk.toLong(),
                        it.totalChunks.toLong(),
                        it.proximoIndice.toLong(),
                        it.expiraEm,
                    )
                }
        }

    override fun enviarChunkUploadAnexo(
        uploadId: String,
        indice: Long,
        dados: ByteArray,
    ): UploadChunkAckTransporte =
        traduzir {
            sessao.enviarChunkUploadAnexo(uploadId, indice.paraU64(), dados).let {
                UploadChunkAckTransporte(
                    it.uploadId,
                    it.indice.toLong(),
                    it.proximoIndice.toLong(),
                    it.totalChunks.toLong(),
                )
            }
        }

    override fun finalizarUploadAnexo(uploadId: String, geracaoEsperada: Long): UploadFinalizadoTransporte =
        traduzir {
            sessao.finalizarUploadAnexo(uploadId, geracaoEsperada.paraU64()).let {
                UploadFinalizadoTransporte(
                    it.uploadId,
                    it.nome,
                    it.anexoTipo,
                    it.mime,
                    it.tamanhoBytes.toLong(),
                    it.sha256,
                    it.expiraEm,
                )
            }
        }

    override fun cancelarUploadAnexo(uploadId: String) = traduzir { sessao.cancelarUploadAnexo(uploadId) }

    override fun desconectar() = sessao.desconectar()

    override fun estaConectado(): Boolean = sessao.estaConectado()

    /** Cria o cliente do canal dedicado de tela (`CANAL_TELA = 0x03`) sobre a mesma sessão nativa. */
    fun clienteTela(): ClienteTelaNativo = ClienteTelaUniFfi(sessao)

    companion object {
        private fun EstadoPareadoFfi.paraEstado() =
            EstadoPareado(
                estadoJson,
                deviceId,
                mandatarioNome,
                mandatarioDeviceId,
                vigenciaAte,
                enderecos,
                pares.map { ParEstado(it.deviceId, it.nome, it.enderecos, it.mandatario) },
            )

        private fun InfoConexaoFfi.paraInfo() =
            InfoConexao(
                endereco,
                when (rota) {
                    RotaConexaoFfi.LAN -> RotaConexao.LAN
                    RotaConexaoFfi.TAILSCALE -> RotaConexao.TAILSCALE
                    RotaConexaoFfi.OUTRA -> RotaConexao.OUTRA
                },
                deviceId,
                mandatarioNome,
                mandatarioDeviceId,
                vigenciaAte,
            )

        private fun criarSessao(): SessaoTransporteFfi = traduzir { SessaoTransporteFfi.nova() }

        private inline fun <T> traduzir(bloco: () -> T): T =
            try {
                bloco()
            } catch (e: ErroCompanionFfi.UploadRecusado) {
                val (codigoServidor, mensagem) = separarRecusaUpload(e.message)
                throw ErroTransporte(CodigoErroTransporte.UPLOAD_RECUSADO, mensagem, e, codigoServidor)
            } catch (e: ErroCompanionFfi) {
                throw ErroTransporte(codigoDe(e), e.message ?: "Falha no transporte.", e)
            } catch (e: UnsatisfiedLinkError) {
                // A .so não está no APK (build-nativo.sh não rodou) ou não é desta ABI.
                throw ErroTransporte(
                    CodigoErroTransporte.FALHA_LOCAL,
                    "A biblioteca nativa do transporte não pôde ser carregada.",
                    e,
                )
            }

        internal fun Long.paraU64(): ULong {
            if (this < 0L) {
                throw ErroTransporte(CodigoErroTransporte.UPLOAD_INVALIDO, "O upload recebeu um valor negativo.")
            }
            return toULong()
        }

        /** `"<codigo>: <erro>"` do Rust vira (código estável do PC, mensagem legível). */
        internal fun separarRecusaUpload(texto: String?): Pair<String?, String> {
            val bruto = texto?.trim().orEmpty()
            val corte = bruto.indexOf(": ")
            if (corte <= 0 || bruto.take(corte).any { it.isWhitespace() }) {
                return null to bruto.ifEmpty { "A Rede Pessoal recusou o upload." }
            }
            val mensagem = bruto.substring(corte + 2).trim()
            return bruto.take(corte) to mensagem.ifEmpty { "A Rede Pessoal recusou o upload." }
        }

        internal fun codigoDe(e: ErroCompanionFfi): CodigoErroTransporte =
            when (e) {
                is ErroCompanionFfi.FalhaLocal -> CodigoErroTransporte.FALHA_LOCAL
                is ErroCompanionFfi.QrInvalido -> CodigoErroTransporte.QR_INVALIDO
                is ErroCompanionFfi.EnderecoInvalido -> CodigoErroTransporte.ENDERECO_INVALIDO
                is ErroCompanionFfi.IdentidadeInvalida -> CodigoErroTransporte.IDENTIDADE_INVALIDA
                is ErroCompanionFfi.EstadoInvalido -> CodigoErroTransporte.ESTADO_INVALIDO
                is ErroCompanionFfi.DispositivoRevogado -> CodigoErroTransporte.DISPOSITIVO_REVOGADO
                is ErroCompanionFfi.AutenticacaoRecusada -> CodigoErroTransporte.AUTENTICACAO_RECUSADA
                is ErroCompanionFfi.PareamentoRecusado -> CodigoErroTransporte.PAREAMENTO_RECUSADO
                is ErroCompanionFfi.ConexaoIndisponivel -> CodigoErroTransporte.CONEXAO_INDISPONIVEL
                is ErroCompanionFfi.Desconectado -> CodigoErroTransporte.DESCONECTADO
                is ErroCompanionFfi.PrazoEsgotado -> CodigoErroTransporte.PRAZO_ESGOTADO
                is ErroCompanionFfi.QuadroInvalido -> CodigoErroTransporte.QUADRO_INVALIDO
                is ErroCompanionFfi.TransferenciaInvalida -> CodigoErroTransporte.TRANSFERENCIA_INVALIDA
                is ErroCompanionFfi.TransferenciaRecusada -> CodigoErroTransporte.TRANSFERENCIA_RECUSADA
                is ErroCompanionFfi.TransferenciaEmAndamento ->
                    CodigoErroTransporte.TRANSFERENCIA_EM_ANDAMENTO
                is ErroCompanionFfi.IngressoRecusado -> CodigoErroTransporte.INGRESSO_RECUSADO
                is ErroCompanionFfi.IngressoCancelado -> CodigoErroTransporte.INGRESSO_CANCELADO
                is ErroCompanionFfi.IngressoInexistente -> CodigoErroTransporte.INGRESSO_INEXISTENTE
                is ErroCompanionFfi.TelaRecusada -> CodigoErroTransporte.TELA_RECUSADA
                is ErroCompanionFfi.UploadInvalido -> CodigoErroTransporte.UPLOAD_INVALIDO
                is ErroCompanionFfi.UploadRecusado -> CodigoErroTransporte.UPLOAD_RECUSADO
            }
    }
}
