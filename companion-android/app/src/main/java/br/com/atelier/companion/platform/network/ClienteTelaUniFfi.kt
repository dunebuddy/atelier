package br.com.atelier.companion.platform.network

import br.com.atelier.companion.ffi.ErroCompanionFfi
import br.com.atelier.companion.ffi.EventoTelaFfi
import br.com.atelier.companion.ffi.SessaoTransporteFfi

/** [ClienteTelaNativo] real sobre o binding UniFFI (`SessaoTransporteFfi`, `CANAL_TELA = 0x03`). */
class ClienteTelaUniFfi(private val sessao: SessaoTransporteFfi) : ClienteTelaNativo {
    override fun abrirTelaRemota(
        estadoJson: String,
        parDeviceId: String?,
        enderecosOverride: List<String>,
        monitorId: String?,
        larguraMax: Int,
        fpsMax: Int,
    ): SessaoTelaAberta =
        traduzir {
            val s =
                sessao.abrirTelaRemota(
                    estadoJson,
                    parDeviceId,
                    enderecosOverride,
                    monitorId,
                    larguraMax.coerceIn(0, UShort.MAX_VALUE.toInt()).toUShort(),
                    fpsMax.coerceIn(1, 30).toUByte(),
                )
            SessaoTelaAberta(
                sessaoId = s.sessaoId,
                hospedeiroDeviceId = s.hospedeiroDeviceId,
                monitorAtivo = s.monitorAtivo,
                monitores =
                    s.monitores.map { m ->
                        MonitorRemoto(
                            id = m.id,
                            nome = m.nome,
                            x = m.x,
                            y = m.y,
                            largura = m.largura.toInt(),
                            altura = m.altura.toInt(),
                            primario = m.primario,
                        )
                    },
                largura = s.largura.toInt(),
                altura = s.altura.toInt(),
                modo = s.modo,
            )
        }

    override fun receberEventoTela(timeoutMs: Int): EventoTela? =
        traduzir {
            when (val ev = sessao.receberEventoTela(timeoutMs.coerceAtLeast(0).toUInt())) {
                null -> null
                is EventoTelaFfi.Quadro ->
                    EventoTela.Quadro(
                        geracao = ev.geracao.toLong(),
                        largura = ev.largura.toInt(),
                        altura = ev.altura.toInt(),
                        completo = ev.completo,
                        tiles =
                            ev.tiles.map { t ->
                                TileWebp(
                                    x = t.x.toInt(),
                                    y = t.y.toInt(),
                                    w = t.w.toInt(),
                                    h = t.h.toInt(),
                                    dados = t.dados,
                                )
                            },
                    )
                is EventoTelaFfi.Estado ->
                    EventoTela.Estado(
                        modo = ev.modo,
                        motivo = ev.motivo,
                        monitorAtivo = ev.monitorAtivo,
                    )
                is EventoTelaFfi.Encerrada -> EventoTela.Encerrada(ev.motivo)
                is EventoTelaFfi.Erro -> EventoTela.Erro(ev.codigo, ev.mensagem)
            }
        }

    override fun enviarAckTela(geracao: Long) =
        traduzir { sessao.enviarAckTela(geracao.coerceAtLeast(0L).toULong()) }

    override fun trocarMonitorTela(monitorId: String) =
        traduzir { sessao.trocarMonitorTela(monitorId) }

    override fun mensagemElevarControleTela(
        sessaoId: String,
        hospedeiroDeviceId: String,
        companionDeviceId: String,
        nonceCliente: String,
        expiraEm: Long,
    ): ByteArray =
        sessao.mensagemElevarControleTela(
            sessaoId,
            hospedeiroDeviceId,
            companionDeviceId,
            nonceCliente,
            expiraEm,
        )

    override fun elevarControleTela(
        nonceCliente: String,
        expiraEm: Long,
        chavePubSpkiB64: String,
        assinaturaDerB64: String,
    ) =
        traduzir {
            sessao.elevarControleTela(nonceCliente, expiraEm, chavePubSpkiB64, assinaturaDerB64)
        }

    override fun rebaixarVerTela() = traduzir { sessao.rebaixarVerTela() }

    override fun enviarMouseMoveTela(xNorm: Float, yNorm: Float) =
        traduzir { sessao.enviarMouseMoveTela(xNorm, yNorm) }

    override fun enviarMouseBotaoTela(
        botao: Int,
        pressionado: Boolean,
        xNorm: Float,
        yNorm: Float,
    ) =
        traduzir {
            sessao.enviarMouseBotaoTela(
                botao.coerceIn(0, 2).toUByte(),
                pressionado,
                xNorm,
                yNorm,
            )
        }

    override fun enviarRodaTela(dx: Int, dy: Int) =
        traduzir {
            sessao.enviarRodaTela(
                dx.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort(),
                dy.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort(),
            )
        }

    override fun enviarTeclaTela(codigo: String, pressionado: Boolean, mods: Int) =
        traduzir { sessao.enviarTeclaTela(codigo, pressionado, mods.coerceIn(0, 255).toUByte()) }

    override fun enviarColarTextoTela(texto: String) =
        traduzir { sessao.enviarColarTextoTela(texto) }

    override fun fecharTelaRemota() = sessao.fecharTelaRemota()

    companion object {
        private inline fun <T> traduzir(bloco: () -> T): T =
            try {
                bloco()
            } catch (e: ErroCompanionFfi) {
                val codigo =
                    when (e) {
                        is ErroCompanionFfi.FalhaLocal -> CodigoErroTransporte.FALHA_LOCAL
                        is ErroCompanionFfi.QrInvalido -> CodigoErroTransporte.QR_INVALIDO
                        is ErroCompanionFfi.EnderecoInvalido ->
                            CodigoErroTransporte.ENDERECO_INVALIDO
                        is ErroCompanionFfi.IdentidadeInvalida ->
                            CodigoErroTransporte.IDENTIDADE_INVALIDA
                        is ErroCompanionFfi.EstadoInvalido -> CodigoErroTransporte.ESTADO_INVALIDO
                        is ErroCompanionFfi.PareamentoRecusado ->
                            CodigoErroTransporte.PAREAMENTO_RECUSADO
                        is ErroCompanionFfi.ConexaoIndisponivel ->
                            CodigoErroTransporte.CONEXAO_INDISPONIVEL
                        is ErroCompanionFfi.Desconectado -> CodigoErroTransporte.DESCONECTADO
                        is ErroCompanionFfi.PrazoEsgotado -> CodigoErroTransporte.PRAZO_ESGOTADO
                        is ErroCompanionFfi.QuadroInvalido -> CodigoErroTransporte.QUADRO_INVALIDO
                        is ErroCompanionFfi.TransferenciaInvalida ->
                            CodigoErroTransporte.TRANSFERENCIA_INVALIDA
                        is ErroCompanionFfi.TransferenciaRecusada ->
                            CodigoErroTransporte.TRANSFERENCIA_RECUSADA
                        is ErroCompanionFfi.TransferenciaEmAndamento ->
                            CodigoErroTransporte.TRANSFERENCIA_EM_ANDAMENTO
                        is ErroCompanionFfi.IngressoRecusado ->
                            CodigoErroTransporte.INGRESSO_RECUSADO
                        is ErroCompanionFfi.IngressoCancelado ->
                            CodigoErroTransporte.INGRESSO_CANCELADO
                        is ErroCompanionFfi.IngressoInexistente ->
                            CodigoErroTransporte.INGRESSO_INEXISTENTE
                        is ErroCompanionFfi.TelaRecusada -> CodigoErroTransporte.TELA_RECUSADA
                        is ErroCompanionFfi.UploadInvalido -> CodigoErroTransporte.UPLOAD_INVALIDO
                        is ErroCompanionFfi.UploadRecusado -> CodigoErroTransporte.UPLOAD_RECUSADO
                    }
                throw ErroTransporte(codigo, e.message ?: "Falha no canal de tela.", e)
            } catch (e: UnsatisfiedLinkError) {
                throw ErroTransporte(
                    CodigoErroTransporte.FALHA_LOCAL,
                    "A biblioteca nativa do transporte não pôde ser carregada.",
                    e,
                )
            }
    }
}
