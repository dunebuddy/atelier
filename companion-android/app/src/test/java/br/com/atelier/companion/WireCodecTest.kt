package br.com.atelier.companion

import br.com.atelier.companion.data.wire.AbaMesaWire
import br.com.atelier.companion.data.wire.AcaoConversaWire
import br.com.atelier.companion.data.wire.ArquivoAlteradoWire
import br.com.atelier.companion.data.wire.AssinaturaPermissaoV1Wire
import br.com.atelier.companion.data.wire.AssinaturaPermissaoV2Wire
import br.com.atelier.companion.data.wire.CanalSwarmWire
import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.DiffUnificadoWire
import br.com.atelier.companion.data.wire.EntradaPastaTrabalhoWire
import br.com.atelier.companion.data.wire.MensagemSwarmWire
import br.com.atelier.companion.data.wire.MesaResumoWire
import br.com.atelier.companion.data.wire.NotaDocWire
import br.com.atelier.companion.data.wire.OpStreaming
import br.com.atelier.companion.data.wire.ParRedeWire
import br.com.atelier.companion.data.wire.PlanoItemWire
import br.com.atelier.companion.data.wire.PropriedadeDocWire
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.data.wire.TarefaOrquestradorWire
import br.com.atelier.companion.data.wire.TerminalResumoWire
import br.com.atelier.companion.data.wire.TrechoDiffWire
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.model.CartaoPermissao
import br.com.atelier.companion.model.Tema
import br.com.atelier.companion.model.TipoPendencia
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import br.com.atelier.companion.platform.security.AssinaturaPermissaoV2
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WireCodecTest {

    // ---------- Round-trip completo de todos os quadros ----------

    @Test
    fun `round-trip completo de todos os quadros RPC e delta v0_6_0`() {
        val sha = AssinaturaPermissaoV2.sha256Hex("psql -f custos.sql")
        val der = byteArrayOf(0x30, 0x44, 0x02, 0x20, 0x11, 0x22, 0x33)
        val spki = byteArrayOf(0x30, 0x59, 0x30, 0x13, 0x06, 0x07)
        val ed = ByteArray(64) { (it + 1).toByte() }

        val quadros =
            listOf<QuadroRpc>(
                QuadroRpc.ConversaAssinar("banc-1", "conv-1", ultimoEvento = 12L),
                QuadroRpc.ConversaDesassinar("banc-1", "conv-1"),
                QuadroRpc.ConversaStreaming(
                    "banc-1",
                    "conv-1",
                    mandatarioGeracao = 4L,
                    op = OpStreaming.TUDO,
                    eventoJson = """{"eventos":[{"evento":1,"texto":"oi"}]}""",
                ),
                QuadroRpc.ConversaStreaming(
                    "banc-1",
                    "conv-1",
                    mandatarioGeracao = 4L,
                    op = OpStreaming.DELTA,
                    eventoJson = """{"evento":2,"texto":"parcial"}""",
                ),
                QuadroRpc.ConversaStreaming(
                    "banc-1",
                    "conv-1",
                    mandatarioGeracao = 5L,
                    op = OpStreaming.ATRASOU,
                    eventoJson = "{}",
                ),
                QuadroRpc.ConversaCmd(
                    requestUuid = "req-resp",
                    workspaceId = "banc-1",
                    conversaUuid = "conv-1",
                    geracaoEsperada = 4L,
                    acao = AcaoConversaWire.Responder(4L, """{"respostas":"Mês anterior"}"""),
                ),
                QuadroRpc.ConversaCmd(
                    requestUuid = "req-parar",
                    workspaceId = "banc-1",
                    conversaUuid = "conv-1",
                    geracaoEsperada = 4L,
                    acao = AcaoConversaWire.Parar,
                ),
                QuadroRpc.ConversaCmd(
                    requestUuid = "req-enviar",
                    workspaceId = "banc-1",
                    conversaUuid = "conv-1",
                    geracaoEsperada = 4L,
                    acao =
                        AcaoConversaWire.Enviar(
                            texto = "Resumo de novembro",
                            anexosUuids = listOf("anexo-1"),
                            referenciasJson = listOf("""{"caminho":"@bancada/notas.md"}"""),
                        ),
                ),
                QuadroRpc.ConversaCmd(
                    requestUuid = "req-perm-v2",
                    workspaceId = "banc-1",
                    conversaUuid = "conv-1",
                    geracaoEsperada = 4L,
                    acao = AcaoConversaWire.Permissao(3L, "allow_once", sha, 1_800_000_300L),
                    assinaturaPermissao = AssinaturaPermissaoV1Wire(ed),
                    assinaturaPermissaoV2 = AssinaturaPermissaoV2Wire(der, spki),
                ),
                QuadroRpc.ConversaCmdResp(
                    requestUuid = "req-perm-v2",
                    ok = false,
                    erro = "este dispositivo não detém o bastão",
                    codigo = "nao_eh_mandatario",
                    duplicata = true,
                    novoMandatarioDeviceId = "dev-casa",
                    novaGeracao = 9L,
                ),
                QuadroRpc.CompanionHello(
                    protocoloVersao = 1,
                    appVersao = "0.6.0",
                    deviceId = "cel-pixel7",
                    workspacesSolicitados = listOf("banc-1"),
                    ultimoCursorAtencao = 42L,
                ),
                QuadroRpc.CompanionHelloResp(
                    ok = true,
                    mandatarioDeviceId = "dev-arch",
                    mandatarioNome = "Arch",
                    rota = "LAN",
                    vigenciaAte = 1_900_000_000L,
                    workspacesAutorizados = listOf("banc-1"),
                    servidorUnix = 1_800_000_000L,
                ),
                QuadroRpc.ConversaListarReq("req-list", "banc-1"),
                QuadroRpc.ConversaListarResp(
                    requestUuid = "req-list",
                    ok = true,
                    conversas =
                        listOf(
                            ConversaResumoWire(
                                conversaUuid = "conv-1",
                                titulo = "Painel de custos",
                                mandatarioDeviceId = "dev-arch",
                                mandatarioGeracao = 4L,
                                capacidades = CapacidadesConversa(enviar = true, permissao = true),
                                emAndamento = true,
                                temPastaTrabalho = true,
                                temPlano = true,
                            )
                        ),
                ),
                QuadroRpc.ConversaExplorarReq("req-exp", "banc-1", "conv-1", "artefatos"),
                QuadroRpc.ConversaExplorarResp(
                    requestUuid = "req-exp",
                    ok = true,
                    entradas = listOf(EntradaPastaTrabalhoWire("artefatos/custos.sql", false, "1 KB", "text/sql")),
                    alterados = listOf(ArquivoAlteradoWire("artefatos/custos.sql", 18, 6, "14:32")),
                ),
                QuadroRpc.ConversaArquivoAbrirReq("req-arq", "banc-1", "conv-1", "artefatos/custos.sql", true),
                QuadroRpc.ConversaArquivoAbrirResp(
                    requestUuid = "req-arq",
                    ok = true,
                    caminhoRelativo = "artefatos/custos.sql",
                    tamanho = "1 KB",
                    mime = "text/sql",
                    conteudo = "SELECT 1;",
                    diff =
                        DiffUnificadoWire(
                            "artefatos/custos.sql",
                            listOf(TrechoDiffWire(1, 1, listOf("-SELECT 0;", "+SELECT 1;"))),
                        ),
                ),
                QuadroRpc.ConversaPlanoReq("req-plano", "banc-1", "conv-1"),
                QuadroRpc.ConversaPlanoResp(
                    requestUuid = "req-plano",
                    ok = true,
                    plano = listOf(PlanoItemWire("Validar consulta", concluido = false, atual = true)),
                    tarefas = listOf(TarefaOrquestradorWire("Importar lote", "Ingestão", esperaExterna = true)),
                ),
                QuadroRpc.SwarmCanaisListarReq("req-sw-list", "banc-1"),
                QuadroRpc.SwarmCanaisListarResp(
                    requestUuid = "req-sw-list",
                    ok = true,
                    canais = listOf(CanalSwarmWire("arquitetura", "#arquitetura", false, 2, 3)),
                ),
                QuadroRpc.SwarmCanalLerReq("req-sw-ler", "banc-1", "arquitetura", aposSeq = 5L),
                QuadroRpc.SwarmCanalLerResp(
                    requestUuid = "req-sw-ler",
                    ok = true,
                    canalId = "arquitetura",
                    mensagens =
                        listOf(
                            MensagemSwarmWire(
                                "arquitetura",
                                "Caio",
                                "Dados",
                                "@arch/04",
                                "Consolidado ou diário?",
                                ajuda = true,
                                seq = 6L,
                            )
                        ),
                ),
                QuadroRpc.SwarmCanalResponderReq("req-sw-resp", "banc-1", "arquitetura", "Consolidado"),
                QuadroRpc.SwarmCanalResponderResp("req-sw-resp", ok = true, duplicata = false),
                QuadroRpc.SinalAtencaoAssinar("banc-1", aposCursor = 42L),
                QuadroRpc.SinalAtencao(
                    cursor = 43L,
                    eventoId = "ev-perm-3",
                    workspaceId = "banc-1",
                    pendenciaTipo = TipoPendencia.PERMISSAO,
                    destino = "conv-1",
                    titulo = "Validar consulta SQL",
                    resolvido = false,
                    payloadJson = """{"comando":"psql -f custos.sql","evento":3}""",
                ),
                QuadroRpc.SinalAtencaoAck("banc-1", cursor = 43L),
            )

        for (original in quadros) {
            val json = CodecQuadrosRpc.serializar(original)
            val lido = CodecQuadrosRpc.desserializar(json)
            assertEquals("Falha de round-trip para ${original.tipo}", original, lido)
        }
    }

    // ---------- Fixtures JSON compatíveis com core/src/rede/rpc.rs ----------

    @Test
    fun `TirarDaFila serializa como tirar_da_fila com id e desserializa de volta`() {
        val q = QuadroRpc.ConversaCmd("req-f", "banc", "conv", 2L, AcaoConversaWire.TirarDaFila(42L))
        val json = JSONObject(CodecQuadrosRpc.serializar(q))
        assertEquals("tirar_da_fila", json.getJSONObject("acao").getString("acao"))
        assertEquals(42L, json.getJSONObject("acao").getLong("id"))
        val volta = CodecQuadrosRpc.desserializar(CodecQuadrosRpc.serializar(q)) as QuadroRpc.ConversaCmd
        assertEquals(AcaoConversaWire.TirarDaFila(42L), volta.acao)
        val rust = """{"tipo":"conversa_cmd","request_uuid":"r","bancada_id":"b","conversa_uuid":"c","geracao_esperada":1,"acao":{"acao":"tirar_da_fila","id":12}}"""
        assertEquals(AcaoConversaWire.TirarDaFila(12L), (CodecQuadrosRpc.desserializar(rust) as QuadroRpc.ConversaCmd).acao)
    }

    @Test
    fun `decodifica fixtures exatas emitidas pelo serde do core rust`() {
        val b64Sig = Base64.getEncoder().encodeToString(ByteArray(64) { 7 })
        val sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"

        // Fixture exatamente como serde_json serializa MensagemRpc::ConversaCmd em core/src/rede/rpc.rs
        val fixtureCmdRust =
            """
            {
              "tipo": "conversa_cmd",
              "request_uuid": "req-rust-1",
              "bancada_id": "banc-principal",
              "conversa_uuid": "conv-abc",
              "geracao_esperada": 3,
              "acao": {
                "acao": "permissao",
                "evento": 7,
                "opcao": "allow_once",
                "sha256_comando": "$sha",
                "expira_em": 1700000300
              },
              "assinatura_permissao": {
                "assinatura_ed25519": "$b64Sig"
              }
            }
            """
                .trimIndent()

        val cmd = CodecQuadrosRpc.desserializar(fixtureCmdRust) as QuadroRpc.ConversaCmd
        assertEquals("req-rust-1", cmd.requestUuid)
        assertEquals(3L, cmd.geracaoEsperada)
        val acao = cmd.acao as AcaoConversaWire.Permissao
        assertEquals(7L, acao.evento)
        assertEquals("allow_once", acao.opcao)
        assertEquals(sha, acao.sha256Comando)
        assertArrayEquals(ByteArray(64) { 7 }, cmd.assinaturaPermissao!!.assinaturaEd25519)

        // Fixture v0.5.0 de conversa_streaming sem campo 'op' deve assumir DELTA
        val fixtureStreamingV050 =
            """
            {
              "tipo": "conversa_streaming",
              "bancada_id": "banc-principal",
              "conversa_uuid": "conv-abc",
              "mandatario_geracao": 3,
              "evento": {"id": 9, "texto": "ok"}
            }
            """
                .trimIndent()
        val streaming = CodecQuadrosRpc.desserializar(fixtureStreamingV050) as QuadroRpc.ConversaStreaming
        assertEquals(OpStreaming.DELTA, streaming.op)
        assertEquals(3L, streaming.mandatarioGeracao)
        assertEquals(9, JSONObject(streaming.eventoJson).getInt("id"))

        // Fixture de ConversaCmdResp do Rust omitindo campos opcionais
        val fixtureRespRust = """{"tipo":"conversa_cmd_resp","request_uuid":"req-rust-1","ok":true}"""
        val resp = CodecQuadrosRpc.desserializar(fixtureRespRust) as QuadroRpc.ConversaCmdResp
        assertTrue(resp.ok)
        assertFalse(resp.duplicata)
        assertNull(resp.codigo)
        assertNull(resp.erro)
    }

    @Test(expected = IllegalArgumentException::class)
    fun `rejeita acao fora da allowlist anti-RCE`() {
        CodecQuadrosRpc.desserializar(
            """
            {
              "tipo": "conversa_cmd",
              "request_uuid": "r-bad",
              "bancada_id": "b1",
              "conversa_uuid": "c1",
              "geracao_esperada": 1,
              "acao": {"acao": "yolo"}
            }
            """
                .trimIndent()
        )
    }

    // ---------- Comportamento do RpcCompanionRepository sobre PonteTransporte fake ----------

    private class PonteFake : PonteTransporte {
        val enviadas = CopyOnWriteArrayList<QuadroRpc>()
        val recebidas = MutableSharedFlow<String>(extraBufferCapacity = 64)
        var reconexoes = 0
        var cancelarP0Chamado = false
        var liberarP0 = CompletableDeferred<Unit>()
        var manipuladorEnvio: (suspend (QuadroRpc, PonteFake) -> Unit)? = null

        override suspend fun reconectar(rota: RotaRede): Boolean {
            reconexoes++
            return true
        }

        override suspend fun enviarQuadro(json: String): Boolean {
            val q = CodecQuadrosRpc.desserializar(json)
            enviadas.add(q)
            manipuladorEnvio?.invoke(q, this)
            return true
        }

        override fun quadrosRecebidos(): Flow<String> = recebidas

        suspend fun injetar(quadro: QuadroRpc) {
            // O repositório assina a escuta de forma assíncrona; sem assinante o quadro se perderia.
            recebidas.subscriptionCount.first { it > 0 }
            recebidas.emit(CodecQuadrosRpc.serializar(quadro))
        }

        override suspend fun baixarCargaP0(
            workspaceId: String,
            caminho: String,
            aoProgredir: (Float) -> Unit,
        ): Boolean {
            aoProgredir(0.35f)
            liberarP0.await()
            aoProgredir(1f)
            return true
        }

        override suspend fun cancelarCargaP0() {
            cancelarP0Chamado = true
        }
    }

    private fun criarRepo(
        ponte: PonteFake,
        escopo: CoroutineScope,
        cursorInicial: Long = 0L,
        agora: () -> Long = { 1_800_000_000L },
    ): RpcCompanionRepository {
        var seq = 0
        return RpcCompanionRepository(
            ponte = ponte,
            escopo = escopo,
            workspaceId = "banc-1",
            deviceId = "cel-01",
            cursorInicial = cursorInicial,
            timeoutMs = 2_000L,
            gerarUuid = { "req-${++seq}" },
            agora = agora,
        )
    }

    @Test
    fun `sinal de pergunta aceita evento zero com opcoes e detalhe`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteFake()
        val repo = criarRepo(ponte, escopo)
        try {
            ponte.injetar(QuadroRpc.SinalAtencao(
                1, "ev", "banc-1", TipoPendencia.PERGUNTA, "c", "Qual?",
                payloadJson = """{"evento":0,"opcoes":["A","B"],"texto_livre":true,"detalhe":"contexto"}""",
            ))
            val cartao = withTimeout(2000) { repo.pendencias.first { it.isNotEmpty() }.single().pergunta!! }
            assertEquals(0L, cartao.evento)
            assertEquals(listOf("A", "B"), cartao.opcoes)
            assertTrue(cartao.textoLivre)
            assertEquals("contexto", cartao.detalhe)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `leituras fora de ordem e selecao de mesa preservam ambos os documentos`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteFake()
        val repo = criarRepo(ponte, escopo)
        val liberar = CompletableDeferred<Unit>()
        ponte.manipuladorEnvio = { q, fake ->
            when (q) {
                is QuadroRpc.CompanionDocumentoLerReq -> {
                    if (q.codigo == "a") liberar.await()
                    fake.injetar(QuadroRpc.CompanionDocumentoLerResp(
                        q.requestUuid, true, q.codigo, q.codigo, corpo = "Texto ${q.codigo}",
                    ))
                }
                is QuadroRpc.CompanionTerminalListarReq ->
                    fake.injetar(QuadroRpc.CompanionTerminalListarResp(q.requestUuid, true))
                else -> Unit
            }
        }
        try {
            val primeira = launch(start = CoroutineStart.UNDISPATCHED) { repo.carregarDocumento("a") }
            repo.carregarDocumento("b")
            repo.selecionarMesa("geral")
            liberar.complete(Unit)
            primeira.join()
            assertEquals("Texto a", repo.documentos.value["a"]?.corpo)
            assertEquals("Texto b", repo.documentos.value["b"]?.corpo)
            assertTrue(repo.pedidosDocumento.value.isEmpty())
        } finally {
            liberar.complete(Unit)
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `pc antigo usa Geral e nao pede catalogo sem capacidade`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteFake()
        val repo = criarRepo(ponte, escopo)
        ponte.manipuladorEnvio = { q, fake ->
            when (q) {
                is QuadroRpc.CompanionHello -> fake.injetar(QuadroRpc.CompanionHelloResp(
                    true, "pc", "PC", "LAN", 1900000000L, listOf("banc-1"), capacidades = listOf("conversa_listar"),
                ))
                is QuadroRpc.ConversaListarReq -> fake.injetar(QuadroRpc.ConversaListarResp(
                    q.requestUuid, true, listOf(ConversaResumoWire("c", "Chat", "pc", 1, CapacidadesConversa())),
                ))
                else -> Unit
            }
        }
        try {
            assertTrue(repo.conectar())
            assertEquals(listOf("conversa_listar"), repo.capacidades.value)
            assertNull(withTimeout(500) { repo.listarDocumentos() })
            val geral = withTimeout(2000) { repo.mesas.first { it.isNotEmpty() }.single() }
            assertEquals("Geral", geral.titulo)
            assertEquals("c", geral.abas.single().conversaUuid)
            assertFalse(ponte.enviadas.any { it is QuadroRpc.CompanionDocumentosListarReq || it is QuadroRpc.CompanionMesasListarReq })
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `catalogos preservam a bancada e a lista de conversas ao vivo`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteFake()
        val repo = criarRepo(ponte, escopo)
        ponte.manipuladorEnvio = { q, fake ->
            when (q) {
                is QuadroRpc.CompanionDocumentosListarReq -> {
                    assertEquals("banc-1", q.workspaceId)
                    if (q.busca == "falha") {
                        fake.injetar(QuadroRpc.CompanionDocumentosListarResp(
                            q.requestUuid, q.workspaceId, emptyList(), emptyList(), ok = false, erro = "indisponível",
                        ))
                    } else {
                        assertEquals("#42", q.busca)
                        assertTrue(q.somenteFavoritos)
                        assertEquals(50, q.deslocamento)
                        fake.injetar(QuadroRpc.CompanionDocumentosListarResp(
                            q.requestUuid, q.workspaceId, emptyList(),
                            listOf(br.com.atelier.companion.model.DocumentoResumo("42", "Ata", "Nota")),
                        ))
                    }
                }
                is QuadroRpc.ConversaListarReq -> {
                    assertTrue(q.incluirHistorico)
                    assertEquals("Ata", q.busca)
                    val antiga = ConversaResumoWire("c", "Ata", "pc", 2, CapacidadesConversa(), aberta = false)
                    assertEquals(50, q.deslocamento)
                    fake.injetar(QuadroRpc.ConversaListarResp(q.requestUuid, true, listOf(antiga), proximoDeslocamento = 100))
                }
                else -> Unit
            }
        }
        try {
            assertEquals("42", repo.listarDocumentos("#42", "12", true, 50)?.documentos?.single()?.codigo)
            assertNull(repo.listarDocumentos("falha"))
            val pagina = repo.listarHistorico("Ata", 50)
            assertEquals("c", pagina?.conversas?.single()?.id)
            assertEquals(100, pagina?.proximoDeslocamento)
            assertTrue(repo.conversas.value.isEmpty())
            assertTrue(repo.mesas.value.isEmpty())
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `nao_eh_mandatario redireciona conversa e nao reenvia comando mutante`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteFake()
        ponte.manipuladorEnvio = { quadro, fake ->
            when (quadro) {
                is QuadroRpc.CompanionHello ->
                    fake.injetar(
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = "dev-arch",
                            mandatarioNome = "Arch",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = listOf("banc-1"),
                        )
                    )
                is QuadroRpc.ConversaListarReq ->
                    fake.injetar(
                        QuadroRpc.ConversaListarResp(
                            requestUuid = quadro.requestUuid,
                            ok = true,
                            conversas =
                                listOf(
                                    ConversaResumoWire(
                                        "conv-1",
                                        "Painel",
                                        "dev-arch",
                                        mandatarioGeracao = 2L,
                                        capacidades = CapacidadesConversa(enviar = true),
                                    )
                                ),
                        )
                    )
                is QuadroRpc.ConversaCmd ->
                    fake.injetar(
                        QuadroRpc.ConversaCmdResp(
                            requestUuid = quadro.requestUuid,
                            ok = false,
                            codigo = "nao_eh_mandatario",
                            erro = "bastão transferido para dev-casa",
                            novoMandatarioDeviceId = "dev-casa",
                            novaGeracao = 5L,
                        )
                    )
                else -> {}
            }
        }
        val repo = criarRepo(ponte, escopo)
        try {
            assertTrue(repo.conectar(RotaRede.LAN))
            repo.enviarMensagem("conv-1", "Atualize os custos")

            val erro = repo.ultimoErroRpc.value
            assertNotNull(erro)
            assertEquals("nao_eh_mandatario", erro!!.codigo)
            assertTrue(erro.redirecionado)
            assertEquals("dev-casa", repo.conversas.value.single().mandatarioDeviceId)
            assertEquals("dev-casa", repo.conexao.value!!.mandatario.deviceId)

            // Confirmou re-assinatura idempotente, e apenas UM ConversaCmd foi enviado (sem retry automático).
            assertEquals(1, ponte.enviadas.count { it is QuadroRpc.ConversaCmd })
            assertTrue(
                ponte.enviadas.any {
                    it is QuadroRpc.ConversaAssinar && it.conversaUuid == "conv-1"
                }
            )
            assertNull(repo.emResposta.value)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `duplicata e aceita como idempotente e reconexao nunca reenvia comando mutante`() =
        runBlocking {
            val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val ponte = PonteFake()
            val bloquearSegundoCmd = CompletableDeferred<Unit>()
            var cmdsRecebidos = 0

            ponte.manipuladorEnvio = { quadro, fake ->
                when (quadro) {
                    is QuadroRpc.CompanionHello ->
                        fake.injetar(
                            QuadroRpc.CompanionHelloResp(
                                ok = true,
                                mandatarioDeviceId = "dev-arch",
                                mandatarioNome = "Arch",
                                rota = "LAN",
                                vigenciaAte = 1_900_000_000L,
                            )
                        )
                    is QuadroRpc.ConversaListarReq ->
                        fake.injetar(
                            QuadroRpc.ConversaListarResp(
                                quadro.requestUuid,
                                true,
                                listOf(
                                    ConversaResumoWire(
                                        "conv-1",
                                        "Painel",
                                        "dev-arch",
                                        3L,
                                        CapacidadesConversa(enviar = true, permissao = true),
                                    )
                                ),
                            )
                        )
                    is QuadroRpc.ConversaCmd -> {
                        cmdsRecebidos++
                        if (cmdsRecebidos == 1) {
                            fake.injetar(
                                QuadroRpc.ConversaCmdResp(
                                    requestUuid = quadro.requestUuid,
                                    ok = true,
                                    duplicata = true,
                                )
                            )
                        } else {
                            // Simula queda de conexão antes da resposta chegar.
                            bloquearSegundoCmd.complete(Unit)
                        }
                    }
                    else -> {}
                }
            }

            val repo = criarRepo(ponte, escopo)
            try {
                assertTrue(repo.conectar(RotaRede.LAN))
                val sha = AssinaturaPermissaoV2.sha256Hex("psql -f custos.sql")
                val cartao = CartaoPermissao(3L, "conv-1", "psql -f custos.sql", sha, 1_800_000_300L, requestUuid = "perm-dup-1")
                repo.permissao.value = cartao
                val sigDer = byteArrayOf(0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x02)

                // 1) Resposta com duplicata=true conclui normalmente e envia assinatura_permissao_v2.
                repo.aprovarPermissao(cartao, sigDer)
                assertEquals("allow_once", repo.permissao.value.opcao)
                val cmdPerm = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaCmd>().single()
                assertArrayEquals(sigDer, cmdPerm.assinaturaPermissaoV2!!.assinaturaEcdsaDer)

                // 2) Segundo comando fica sem resposta; ao reconectar, é cancelado e NUNCA reenviado!
                val jobEnvio = launch { repo.enviarMensagem("conv-1", "Não pode duplicar") }
                bloquearSegundoCmd.await()
                val totalCmdsAntes = ponte.enviadas.count { it is QuadroRpc.ConversaCmd }
                assertEquals(2, totalCmdsAntes)

                repo.reconectar()
                jobEnvio.join()

                val totalCmdsDepois = ponte.enviadas.count { it is QuadroRpc.ConversaCmd }
                assertEquals(
                    "Reconexão não pode reenviar comando mutante automaticamente",
                    totalCmdsAntes,
                    totalCmdsDepois,
                )
            } finally {
                repo.encerrar()
                escopo.cancel()
            }
        }

    @Test
    fun `sinal_atencao reconcilia cursor, hidrata cartao, envia ack e remove ao resolver`() =
        runBlocking {
            val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val ponte = PonteFake()
            val repo = criarRepo(ponte, escopo, cursorInicial = 10L)
            try {
                val sha = AssinaturaPermissaoV2.sha256Hex("psql -f custos.sql")
                ponte.injetar(
                    QuadroRpc.SinalAtencao(
                        cursor = 11L,
                        eventoId = "ev-11",
                        workspaceId = "banc-1",
                        pendenciaTipo = TipoPendencia.PERMISSAO,
                        destino = "conv-1",
                        titulo = "Validar SQL",
                        mesaChave = "geral",
                        abaId = "aba-1",
                        agente = "codex",
                        escopoNome = "Atelier",
                        resolvido = false,
                        payloadJson =
                            """{"evento":0,"comando":"psql -f custos.sql","sha256_comando":"$sha","expira_em":1800000300}""",
                    )
                )
                delay(80)
                assertEquals(11L, repo.cursorAtencao.value)
                assertEquals(1, repo.pendencias.value.size)
                val pendencia = repo.pendencias.value.single()
                assertEquals("Validar SQL", pendencia.titulo)
                assertEquals("geral", pendencia.mesaChave)
                assertEquals("aba-1", pendencia.abaId)
                assertEquals("codex", pendencia.agente)
                assertEquals("Atelier", pendencia.escopoNome)
                assertEquals(0L, pendencia.permissao?.evento)
                assertEquals(1800000300L, pendencia.permissao?.expiraEm)
                assertTrue(repo.permissao.value.requestUuid.isNotBlank())
                assertEquals("psql -f custos.sql", repo.permissao.value.comando)
                assertTrue(
                    ponte.enviadas.any { it is QuadroRpc.SinalAtencaoAck && it.cursor == 11L }
                )

                // Replay duplicado do mesmo cursor/evento não duplica pendência nem envia outro ACK
                val acksAntes = ponte.enviadas.count { it is QuadroRpc.SinalAtencaoAck }
                ponte.injetar(
                    QuadroRpc.SinalAtencao(
                        cursor = 11L,
                        eventoId = "ev-11",
                        workspaceId = "banc-1",
                        pendenciaTipo = TipoPendencia.PERMISSAO,
                        destino = "conv-1",
                        titulo = "Validar SQL",
                        resolvido = false,
                    )
                )
                delay(60)
                assertEquals(1, repo.pendencias.value.size)
                assertEquals(acksAntes, ponte.enviadas.count { it is QuadroRpc.SinalAtencaoAck })

                // Resolução vinda do PC limpa a pendência e avança cursor
                ponte.injetar(
                    QuadroRpc.SinalAtencao(
                        cursor = 12L,
                        eventoId = "ev-11-fim",
                        workspaceId = "banc-1",
                        pendenciaTipo = TipoPendencia.PERMISSAO,
                        destino = "conv-1",
                        titulo = "Validar SQL",
                        resolvido = true,
                    )
                )
                delay(80)
                assertEquals(12L, repo.cursorAtencao.value)
                assertTrue(repo.pendencias.value.isEmpty())
                assertTrue(
                    ponte.enviadas.any { it is QuadroRpc.SinalAtencaoAck && it.cursor == 12L }
                )
            } finally {
                repo.encerrar()
                escopo.cancel()
            }
        }

    @Test
    fun `streaming atrasou dispara nova assinatura e cancelamento P0 preserva progresso`() =
        runBlocking {
            val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val ponte = PonteFake()
            ponte.manipuladorEnvio = { q, fake ->
                when (q) {
                    is QuadroRpc.CompanionHello -> fake.injetar(
                        QuadroRpc.CompanionHelloResp(true, "par", "Par", "LAN", 100L, listOf("banc-1"))
                    )
                    is QuadroRpc.ConversaListarReq -> fake.injetar(
                        QuadroRpc.ConversaListarResp(q.requestUuid, true, emptyList())
                    )
                    else -> Unit
                }
            }
            val repo = criarRepo(ponte, escopo)
            try {
                assertTrue(repo.conectar())
                repo.assinarConversa("conv-1")
                // Streaming TUDO + DELTA + ATRASOU
                ponte.injetar(
                    QuadroRpc.ConversaStreaming(
                        "banc-1",
                        "conv-1",
                        mandatarioGeracao = 2L,
                        op = OpStreaming.TUDO,
                        eventoJson = """{"eventos":[{"evento":1,"texto":"Inicio","de_paulo":true}]}""",
                    )
                )
                ponte.injetar(
                    QuadroRpc.ConversaStreaming(
                        "banc-1",
                        "conv-1",
                        mandatarioGeracao = 2L,
                        op = OpStreaming.DELTA,
                        eventoJson = """{"evento":2,"texto":"Resposta","de_paulo":false}""",
                    )
                )
                ponte.injetar(
                    QuadroRpc.ConversaStreaming(
                        "banc-1",
                        "conv-1",
                        mandatarioGeracao = 3L,
                        op = OpStreaming.ATRASOU,
                        eventoJson = "{}",
                    )
                )
                withTimeout(2_000L) {
                    repo.eventos.first { it.size == 2 }
                    while (ponte.enviadas.filterIsInstance<QuadroRpc.ConversaAssinar>().count {
                        it.conversaUuid == "conv-1" && it.ultimoEvento == null
                    } < 2) delay(10L)
                }

                // Segurança local: path traversal e cofre.db nunca chegam na rede
                for (invalido in listOf("..", "../cofre.db", "/etc/passwd", "artefatos/../x", "cofre.db")) {
                    assertTrue(repo.listarPasta(invalido).isEmpty())
                    assertNull(repo.abrirArquivo(invalido))
                }
                assertTrue(ponte.enviadas.none { it is QuadroRpc.ConversaExplorarReq })
                assertTrue(ponte.enviadas.none { it is QuadroRpc.ConversaArquivoAbrirReq })

                // Simula um servidor sem descritor P0, que usa baixarCargaP0 na ponte.
                ponte.manipuladorEnvio = { q, fake ->
                    if (q is QuadroRpc.ConversaArquivoAbrirReq) {
                        fake.injetar(QuadroRpc.ConversaArquivoAbrirResp(q.requestUuid, true, q.caminhoRelativo))
                    }
                }
                val carga = launch(start = CoroutineStart.UNDISPATCHED) { repo.baixar("relatorio.pdf") }
                withTimeout(2_000L) { repo.transferencia.first { it?.progresso == 0.35f } }
                repo.cancelarTransferencia()
                carga.join()
                val estadoCarga = repo.transferencia.value!!
                assertTrue(estadoCarga.cancelada)
                assertEquals(0.35f, estadoCarga.progresso, 0.001f)
                assertTrue(ponte.cancelarP0Chamado)
            } finally {
                repo.encerrar()
                escopo.cancel()
            }
        }

    @Test
    fun `companion_hello_resp le tema_ativo e tolera ausencia, vazio e null`() {
        fun resp(extra: String) =
            CodecQuadrosRpc.desserializar(
                """{"tipo":"companion_hello_resp","ok":true,"mandatario_device_id":"d","mandatario_nome":"A",
                    "rota":"LAN","vigencia_ate":1$extra}"""
            ) as QuadroRpc.CompanionHelloResp
        assertEquals("nord", resp(""","tema_ativo":"nord"""").temaAtivo)
        assertNull(resp("").temaAtivo)
        assertNull(resp(""","tema_ativo":""""").temaAtivo)
        assertNull(resp(""","tema_ativo":null""").temaAtivo)
        assertEquals("tema-novo", resp(""","tema_ativo":"tema-novo"""").temaAtivo)

        val ida = QuadroRpc.CompanionHelloResp(true, "d", "A", "LAN", 1L, temaAtivo = "dracula")
        val volta = CodecQuadrosRpc.desserializar(CodecQuadrosRpc.serializar(ida))
        assertEquals("dracula", (volta as QuadroRpc.CompanionHelloResp).temaAtivo)
    }

    @Test
    fun `hello com tema_ativo valido atualiza temaDesktop e invalido preserva o anterior`() =
        runBlocking {
            for ((enviado, esperado) in
                listOf("catppuccin-mocha" to Tema.CATPPUCCIN_MOCHA, "xyz" to null, null to null)) {
                val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
                val ponte = PonteFake()
                ponte.manipuladorEnvio = { quadro, fake ->
                    if (quadro is QuadroRpc.CompanionHello)
                        fake.injetar(
                            QuadroRpc.CompanionHelloResp(
                                ok = true,
                                mandatarioDeviceId = "dev-arch",
                                mandatarioNome = "Arch",
                                rota = "LAN",
                                vigenciaAte = 1_900_000_000L,
                                temaAtivo = enviado,
                            )
                        )
                }
                val repo = criarRepo(ponte, escopo)
                try {
                    assertNull(repo.temaDesktop.value)
                    assertTrue(repo.conectar(RotaRede.LAN))
                    assertEquals(esperado, repo.temaDesktop.value)
                } finally {
                    repo.encerrar()
                    escopo.cancel()
                }
            }
        }

    private val paresDeExemplo =
        listOf(
            ParRedeWire("pc-1", "Arch", listOf("192.168.1.10:7478", "100.64.0.1:7478"), true, listOf("ws-a"), true),
            ParRedeWire("pc-2", "Notebook", emptyList(), false, emptyList()),
        )

    @Test
    fun `companion_estado_rede faz round-trip e mantem a chave congelada bancadas_autorizadas`() {
        val ida =
            QuadroRpc.CompanionEstadoRede(
                bancadasAutorizadas = listOf("ws-a", "ws-b"),
                somenteLeitura = true,
                paresRede = paresDeExemplo,
                temaAtivo = "nord",
            )
        val json = CodecQuadrosRpc.serializar(ida)
        val obj = JSONObject(json)
        assertEquals("companion_estado_rede", obj.getString("tipo"))
        // contrato v1 congelado: a chave do fio continua "bancadas_autorizadas"
        assertEquals(2, obj.getJSONArray("bancadas_autorizadas").length())
        assertFalse(obj.has("workspaces_autorizados"))
        assertEquals(ida, CodecQuadrosRpc.desserializar(json))
    }

    @Test
    fun `companion_estado_rede do desktop tolera campos ausentes e ignora pares sem id`() {
        val q =
            CodecQuadrosRpc.desserializar(
                """{"tipo":"companion_estado_rede","pares_rede":[{"nome":"sem id"},
                    {"device_id":"pc-9","nome":"Mesa","online":true,"local":false}]}"""
            ) as QuadroRpc.CompanionEstadoRede
        assertEquals(emptyList<String>(), q.bancadasAutorizadas)
        assertFalse(q.somenteLeitura)
        assertNull(q.temaAtivo)
        assertEquals(listOf("pc-9"), q.paresRede.map { it.deviceId })
        assertTrue(q.paresRede.single().online)
        assertEquals(emptyList<String>(), q.paresRede.single().enderecos)
    }

    @Test
    fun `companion_hello_resp le pares_rede e continua valido sem o campo`() {
        val comPares =
            CodecQuadrosRpc.desserializar(
                """{"tipo":"companion_hello_resp","ok":true,"mandatario_device_id":"pc-1","mandatario_nome":"Arch",
                    "rota":"LAN","vigencia_ate":1,"bancadas_autorizadas":["ws-a"],
                    "pares_rede":[{"device_id":"pc-1","nome":"Arch","enderecos":["192.168.1.10:7478"],
                    "online":true,"escopos":["ws-a"],"local":true}]}"""
            ) as QuadroRpc.CompanionHelloResp
        val par = comPares.paresRede.single()
        assertEquals(ParRedeWire("pc-1", "Arch", listOf("192.168.1.10:7478"), true, listOf("ws-a"), true), par)

        val antigo =
            CodecQuadrosRpc.desserializar(
                """{"tipo":"companion_hello_resp","ok":true,"mandatario_device_id":"pc-1","mandatario_nome":"Arch",
                    "rota":"LAN","vigencia_ate":1}"""
            ) as QuadroRpc.CompanionHelloResp
        assertEquals(emptyList<ParRedeWire>(), antigo.paresRede)
        // sem pares o quadro serializado não ganha a chave nova (servidor antigo ignora de qualquer jeito)
        assertFalse(JSONObject(CodecQuadrosRpc.serializar(antigo)).has("pares_rede"))

        val ida = QuadroRpc.CompanionHelloResp(true, "pc-1", "Arch", "LAN", 1L, paresRede = paresDeExemplo)
        assertEquals(ida, CodecQuadrosRpc.desserializar(CodecQuadrosRpc.serializar(ida)))
    }

    @Test
    fun `round-trip completo de todos os quadros da Onda 2 (mesas, documento e terminal)`() {
        val b64Cmd = Base64.getEncoder().encodeToString("ls -la\r".toByteArray(Charsets.UTF_8))
        val b64Out = Base64.getEncoder().encodeToString("README.md\r\n".toByteArray(Charsets.UTF_8))

        val mesa =
            MesaResumoWire(
                chave = "item:42",
                titulo = "Atelier Multi-dispositivo",
                documentoCodigo = "4bbbee3",
                documentoTipo = "Horizonte",
                aberta = true,
                ativa = true,
                conversasAtivas = 2,
                totalConversas = 3,
                pendencias = 1,
                terminaisAtivos = 1,
                abas =
                    listOf(
                        AbaMesaWire("documento", "Atelier Multi-dispositivo", "4bbbee3", ativa = false),
                        AbaMesaWire("conversa", "Onda 2B", "conv-1", ativa = true),
                        AbaMesaWire("terminal", "bash · wt", "term-1", ativa = false),
                    ),
            )
        val term =
            TerminalResumoWire(
                terminalId = "term-1",
                mesaChave = "item:42",
                titulo = "bash · wt",
                cwdRelativo = "itens/4bbbee3",
                criadoPorCompanion = true,
            )

        val quadros =
            listOf<QuadroRpc>(
                QuadroRpc.CompanionMesasListarReq("req-m1", "ws-1"),
                QuadroRpc.CompanionMesasListarResp("req-m1", true, listOf(mesa)),
                QuadroRpc.CompanionDocumentoLerReq("req-d1", "ws-1", "4bbbee3"),
                QuadroRpc.CompanionDocumentoLerResp(
                    requestUuid = "req-d1",
                    ok = true,
                    codigo = "4bbbee3",
                    titulo = "Atelier Multi-dispositivo",
                    tipoDoc = "Horizonte",
                    propriedades =
                        listOf(
                            PropriedadeDocWire(1L, "Status", "selecao", "Em andamento"),
                            PropriedadeDocWire(2L, "Prioridade", "selecao", "Alta"),
                        ),
                    corpo = "# Titulo\n\nCorpo markdown.",
                    atualizadoEm = "2026-12-23T12:00:00Z",
                    notas =
                        listOf(
                            NotaDocWire(
                                id = 10L,
                                texto = "Onda 2A pronta",
                                autor = "Paulo",
                                criadoEm = "2026-12-23T11:30:00Z",
                                editadoEm = null,
                            )
                        ),
                ),
                QuadroRpc.CompanionTerminalListarReq("req-tl1", "ws-1", "item:42"),
                QuadroRpc.CompanionTerminalListarReq("req-tl2", "ws-1", null),
                QuadroRpc.CompanionTerminalListarResp("req-tl1", true, listOf(term)),
                QuadroRpc.CompanionTerminalAbrirReq("req-ta1", "ws-1", "item:42", cols = 100, rows = 30),
                QuadroRpc.CompanionTerminalAbrirResp("req-ta1", true, term),
                QuadroRpc.CompanionTerminalAssinar("ws-1", "term-1"),
                QuadroRpc.CompanionTerminalDesassinar("ws-1", "term-1"),
                QuadroRpc.CompanionTerminalSaida("ws-1", "term-1", b64Out, encerrado = false),
                QuadroRpc.CompanionTerminalSaida("ws-1", "term-1", "", encerrado = true),
                QuadroRpc.CompanionTerminalEscreverReq("req-te1", "ws-1", "term-1", b64Cmd),
                QuadroRpc.CompanionTerminalEscreverResp("req-te1", true),
                QuadroRpc.CompanionTerminalRedimensionar("ws-1", "term-1", cols = 120, rows = 40),
                QuadroRpc.CompanionTerminalFecharReq("req-tf1", "ws-1", "term-1"),
                QuadroRpc.CompanionTerminalFecharResp("req-tf1", true),
                QuadroRpc.ConversaListarResp(
                    requestUuid = "req-cl",
                    ok = true,
                    conversas =
                        listOf(
                            ConversaResumoWire(
                                conversaUuid = "conv-1",
                                titulo = "Onda 2B",
                                mandatarioDeviceId = "dev-arch",
                                mandatarioGeracao = 1L,
                                capacidades = CapacidadesConversa(enviar = true),
                                mesaChave = "item:42",
                                documentoCodigo = "4bbbee3",
                                documentoTitulo = "Atelier Multi-dispositivo",
                            )
                        ),
                ),
            )

        for (original in quadros) {
            val json = CodecQuadrosRpc.serializar(original)
            val obj = JSONObject(json)
            if (obj.has("bancada_id")) {
                assertFalse("Chave congelada v1 deve ser bancada_id", obj.has("workspace_id"))
            }
            val volta = CodecQuadrosRpc.desserializar(json)
            assertEquals("Falha de round-trip para ${original.tipo}", original, volta)
        }
    }

    @Test
    fun `decodifica PropriedadeDocWire do Rust com valor string, numero, booleano e array`() {
        val rustJson =
            """
            {
              "tipo": "companion_documento_ler_resp",
              "request_uuid": "r-doc",
              "ok": true,
              "codigo": "4bbbee3",
              "titulo": "Doc",
              "tipo_doc": "Fatia",
              "propriedades": [
                {"id": 1, "nome": "Status", "especie": "selecao", "valor": "Fazendo"},
                {"id": 2, "nome": "Pontos", "especie": "numero", "valor": 8},
                {"id": 3, "nome": "Ativo", "especie": "booleano", "valor": true},
                {"id": 4, "nome": "Tags", "especie": "multi", "valor": ["android", "rpc"]}
              ],
              "corpo": "Texto",
              "atualizado_em": "2026-12-23",
              "notas": []
            }
            """
                .trimIndent()
        val resp = CodecQuadrosRpc.desserializar(rustJson) as QuadroRpc.CompanionDocumentoLerResp
        val doc = resp.paraModelo()
        assertEquals(4, doc.propriedades.size)
        assertEquals("Fazendo", doc.propriedades[0].valor)
        assertEquals("8", doc.propriedades[1].valor)
        assertEquals("true", doc.propriedades[2].valor)
        assertEquals("android, rpc", doc.propriedades[3].valor)
    }
}
