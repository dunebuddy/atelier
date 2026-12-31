package br.com.atelier.companion

import br.com.atelier.companion.data.wire.AbaMesaWire
import br.com.atelier.companion.data.wire.CAPACIDADE_ARQUIVO_MIDIA
import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.ProjecaoConversa
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.AnexoMensagem
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.model.EntradaPastaTrabalho
import br.com.atelier.companion.model.LIMITE_INLINE_MIDIA_BYTES
import br.com.atelier.companion.model.ORIGEM_ABA_BANCADA
import br.com.atelier.companion.model.ORIGEM_ANEXOS_CONVERSA
import br.com.atelier.companion.model.ORIGEM_CITADO_NA_CONVERSA
import br.com.atelier.companion.model.ORIGEM_CITADO_NO_DOCUMENTO
import br.com.atelier.companion.model.ORIGEM_PASTA_TRABALHO
import br.com.atelier.companion.model.TipoArquivoMidia
import br.com.atelier.companion.model.TipoVisualizacaoArquivo
import br.com.atelier.companion.model.referencia
import br.com.atelier.companion.platform.arquivos.AcoesArquivoAndroid
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import br.com.atelier.companion.ui.components.BlocoMd
import br.com.atelier.companion.ui.components.MarkdownBlocos
import br.com.atelier.companion.ui.components.TrechoMd
import java.io.File
import java.nio.file.Files
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ArquivosMidiaRc9Test {

    // ---------- 1. Parser MarkdownBlocos ----------

    @Test
    fun `markdown reconhece imagem em linha propria e inline, links file e url file solta`() {
        val md =
            """
            ![Gráfico de custos](/caminho/fig.png)

            Veja o relatório em [doc.md](file:///home/x/doc.md#L10-L20) ou direto em file:///tmp/a.png.
            Também confira [notas](artefatos/notas.md) e inline ![icone](/tmp/i.png) no meio.
            """.trimIndent()

        val blocos = MarkdownBlocos.blocos(md)
        assertEquals(BlocoMd.Imagem("Gráfico de custos", "/caminho/fig.png"), blocos[0])
        assertTrue(blocos[1] is BlocoMd.Paragrafo)

        val trechos = MarkdownBlocos.trechos((blocos[1] as BlocoMd.Paragrafo).texto)
        assertTrue(
            "Deve reconhecer link markdown file:// com âncora de linhas",
            trechos.contains(TrechoMd("doc.md", link = "file:///home/x/doc.md#L10-L20")),
        )
        assertTrue(
            "Deve reconhecer URL file:// solta sem engolir o ponto final",
            trechos.contains(TrechoMd("file:///tmp/a.png", link = "file:///tmp/a.png")),
        )
        assertTrue(
            "Deve reconhecer link markdown com caminho relativo",
            trechos.contains(TrechoMd("notas", link = "artefatos/notas.md")),
        )
        assertTrue(
            "Deve reconhecer imagem inline dentro de parágrafo",
            trechos.contains(TrechoMd("icone", link = "/tmp/i.png", imagemDestino = "/tmp/i.png")),
        )

        assertTrue(MarkdownBlocos.ehDestinoArquivo("file:///home/x/doc.md#L10-L20"))
        assertTrue(MarkdownBlocos.ehDestinoArquivo("/caminho/fig.png"))
        assertTrue(MarkdownBlocos.ehDestinoArquivo("artefatos/notas.md"))
        assertFalse(MarkdownBlocos.ehDestinoArquivo("https://example.com/doc.md"))
        assertFalse(MarkdownBlocos.ehDestinoArquivo("http://localhost:8080"))
        assertFalse(MarkdownBlocos.ehDestinoArquivo("mailto:paulo@example.com"))
    }

    // ---------- 2. QuadrosRpc ----------

    @Test
    fun `serializacao de ConversaArquivoAbrirReq omite opcionais nulos e preserva novos campos`() {
        assertEquals("conversa_arquivo_midia", CAPACIDADE_ARQUIVO_MIDIA)

        val simples = QuadroRpc.ConversaArquivoAbrirReq("req-1", "banc-1", "conv-1", "notas.md")
        val jsonSimples = JSONObject(CodecQuadrosRpc.serializar(simples))
        assertFalse(jsonSimples.has("origem"))
        assertFalse(jsonSimples.has("caminho_citado"))
        assertFalse(jsonSimples.has("aba_id"))
        assertFalse(jsonSimples.has("inline_ate_bytes"))
        assertFalse(jsonSimples.has("entrada_id"))
        assertEquals(simples, CodecQuadrosRpc.desserializar(jsonSimples.toString()))

        val completo =
            QuadroRpc.ConversaArquivoAbrirReq(
                requestUuid = "req-2",
                workspaceId = "banc-1",
                conversaUuid = "",
                caminhoRelativo = "despesas.png",
                incluirDiff = false,
                entradaId = "ent-9",
                origem = ORIGEM_ABA_BANCADA,
                caminhoCitado = "file:///tmp/despesas.png",
                abaId = "aba-arq-7",
                inlineAteBytes = LIMITE_INLINE_MIDIA_BYTES,
            )
        val jsonCompleto = JSONObject(CodecQuadrosRpc.serializar(completo))
        assertEquals("ent-9", jsonCompleto.getString("entrada_id"))
        assertEquals("aba_bancada", jsonCompleto.getString("origem"))
        assertEquals("file:///tmp/despesas.png", jsonCompleto.getString("caminho_citado"))
        assertEquals("aba-arq-7", jsonCompleto.getString("aba_id"))
        assertEquals(2_097_152L, jsonCompleto.getLong("inline_ate_bytes"))
        assertEquals(completo, CodecQuadrosRpc.desserializar(jsonCompleto.toString()))
    }

    @Test
    fun `parse de AbaMesa preserva arquivo_caminho e arquivo_legivel e capability no hello`() {
        val jsonMesas =
            """
            {
              "tipo": "companion_mesas_listar_resp",
              "request_uuid": "req-m",
              "ok": true,
              "mesas": [
                {
                  "chave": "item:42",
                  "titulo": "Custos",
                  "abas": [
                    {
                      "tipo": "arquivo",
                      "titulo": "diagrama.svg",
                      "aba_id": "aba-svg-1",
                      "arquivo_caminho": "artefatos/diagrama.svg",
                      "arquivo_legivel": true
                    },
                    {
                      "tipo": "arquivo",
                      "titulo": "src",
                      "aba_id": "aba-dir-2",
                      "arquivo_caminho": "/home/paulo/proj/src",
                      "arquivo_legivel": false
                    }
                  ]
                }
              ]
            }
            """.trimIndent()
        val resp = CodecQuadrosRpc.desserializar(jsonMesas) as QuadroRpc.CompanionMesasListarResp
        val abas = resp.mesas.single().paraModelo().abas
        assertEquals(2, abas.size)
        assertEquals("artefatos/diagrama.svg", abas[0].arquivoCaminho)
        assertEquals(true, abas[0].arquivoLegivel)
        assertEquals("artefatos/diagrama.svg", abas[0].referencia)
        assertEquals("/home/paulo/proj/src", abas[1].arquivoCaminho)
        assertEquals(false, abas[1].arquivoLegivel)

        // Round-trip
        val wire = AbaMesaWire("arquivo", "diagrama.svg", abaId = "aba-svg-1", arquivoCaminho = "a.svg", arquivoLegivel = true)
        val roundTrip =
            CodecQuadrosRpc.desserializar(
                CodecQuadrosRpc.serializar(
                    QuadroRpc.CompanionMesasListarResp(
                        "r",
                        true,
                        listOf(
                            br.com.atelier.companion.data.wire.MesaResumoWire("geral", "Geral", abas = listOf(wire))
                        ),
                    )
                )
            ) as QuadroRpc.CompanionMesasListarResp
        assertEquals("a.svg", roundTrip.mesas.single().abas.single().arquivoCaminho)
        assertEquals(true, roundTrip.mesas.single().abas.single().arquivoLegivel)

        val hello =
            CodecQuadrosRpc.desserializar(
                """{"tipo":"companion_hello_resp","ok":true,"mandatario_device_id":"pc","mandatario_nome":"Arch",
                   "rota":"LAN","vigencia_ate":1900000000,"capacidades":["mesas_v2","conversa_arquivo_midia"]}"""
            ) as QuadroRpc.CompanionHelloResp
        assertTrue(CAPACIDADE_ARQUIVO_MIDIA in hello.capacidades.orEmpty())
    }

    // ---------- 3. RpcCompanionRepository ----------

    private class PonteArquivoFake : PonteTransporte {
        val enviadas = CopyOnWriteArrayList<QuadroRpc>()
        val recebidas = MutableSharedFlow<String>(extraBufferCapacity = 64)
        val descritoresBaixados = CopyOnWriteArrayList<String>()
        var bytesP0: ByteArray? = null
        var manipuladorEnvio: (suspend (QuadroRpc, PonteArquivoFake) -> Unit)? = null

        override suspend fun reconectar(rota: RotaRede): Boolean = true

        override suspend fun enviarQuadro(json: String): Boolean {
            val q = CodecQuadrosRpc.desserializar(json)
            enviadas.add(q)
            manipuladorEnvio?.invoke(q, this)
            return true
        }

        override fun quadrosRecebidos(): Flow<String> = recebidas

        suspend fun injetar(quadro: QuadroRpc) {
            recebidas.subscriptionCount.first { it > 0 }
            recebidas.emit(CodecQuadrosRpc.serializar(quadro))
        }

        override suspend fun baixarTransferenciaP0Bytes(
            caminho: String,
            descritorJson: String,
            aoProgredir: (Float) -> Unit,
        ): ByteArray? {
            descritoresBaixados += descritorJson
            aoProgredir(0.25f)
            aoProgredir(1f)
            return bytesP0
        }
    }

    private fun criarRepo(
        ponte: PonteArquivoFake,
        escopo: CoroutineScope,
        cacheP0: File? = null,
    ): RpcCompanionRepository {
        var seq = 0
        return RpcCompanionRepository(
            ponte = ponte,
            escopo = escopo,
            workspaceId = "banc-1",
            deviceId = "cel-01",
            timeoutMs = 2_000L,
            gerarUuid = { "req-${++seq}" },
            diretorioCacheP0 = cacheP0,
        )
    }

    @Test
    fun `abrirArquivo imagem maior que 64KiB dispara fallback automatico P0 e grava cache`() =
        runBlocking {
            val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val cacheDir = Files.createTempDirectory("atelier-p0-test").toFile()
            val ponte = PonteArquivoFake()
            val imagemGrande = ByteArray(100 * 1024) { (it % 251).toByte() }
            ponte.bytesP0 = imagemGrande

            ponte.manipuladorEnvio = { q, fake ->
                when (q) {
                    is QuadroRpc.CompanionHello ->
                        fake.injetar(
                            QuadroRpc.CompanionHelloResp(
                                ok = true,
                                mandatarioDeviceId = "pc-1",
                                mandatarioNome = "Arch",
                                rota = "LAN",
                                vigenciaAte = 1_900_000_000L,
                                workspacesAutorizados = listOf("banc-1"),
                                capacidades = listOf("mesas_v2", CAPACIDADE_ARQUIVO_MIDIA),
                            )
                        )
                    is QuadroRpc.ConversaListarReq ->
                        fake.injetar(
                            QuadroRpc.ConversaListarResp(
                                q.requestUuid,
                                true,
                                listOf(ConversaResumoWire("conv-1", "Custos", "pc-1", 1, CapacidadesConversa())),
                            )
                        )
                    is QuadroRpc.ConversaArquivoAbrirReq ->
                        fake.injetar(
                            QuadroRpc.ConversaArquivoAbrirResp(
                                requestUuid = q.requestUuid,
                                ok = true,
                                caminhoRelativo = q.caminhoRelativo,
                                tamanho = "100 KB",
                                mime = "image/png",
                                conteudo = null,
                                dadosB64 = null,
                                transferenciaId = "tr-img-123",
                                tamanhoBytes = imagemGrande.size.toLong(),
                                sha256 = "ab".repeat(32),
                                tamanhoChunk = 65_536L,
                                totalChunks = 2L,
                                expiraEm = 1_900_000_000L,
                            )
                        )
                    else -> Unit
                }
            }

            val repo = criarRepo(ponte, escopo, cacheDir)
            try {
                assertTrue(repo.conectar())
                assertTrue(repo.suportaArquivoMidia.value)

                val progressos = mutableListOf<Float>()
                val aberto = repo.abrirArquivo("artefatos/foto_grande.png", aoProgredir = { progressos += it })
                assertNotNull(aberto)
                assertEquals("image/png", aberto!!.mime)
                assertEquals(imagemGrande.size.toLong(), aberto.tamanhoBytes)
                assertNotNull("Arquivo P0 deve ficar gravado no cache local", aberto.arquivoLocalCache)
                assertTrue(aberto.arquivoLocalCache!!.exists())
                assertArrayEquals(imagemGrande, aberto.arquivoLocalCache!!.readBytes())
                assertNull("Não deve duplicar arquivo grande em RAM quando já existe arquivoLocalCache", aberto.dadosBytes)
                assertEquals(listOf(0.25f, 1f), progressos)
                assertEquals(1, ponte.descritoresBaixados.size)

                val req = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaArquivoAbrirReq>().single()
                assertEquals(ORIGEM_PASTA_TRABALHO, req.origem)
                assertEquals(LIMITE_INLINE_MIDIA_BYTES, req.inlineAteBytes)
            } finally {
                repo.encerrar()
                escopo.cancel()
                cacheDir.deleteRecursively()
            }
        }

    @Test
    fun `abrirArquivo por citado_na_conversa e por aba_bancada usa contrato exato`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteArquivoFake()

        ponte.manipuladorEnvio = { q, fake ->
            when (q) {
                is QuadroRpc.CompanionHello ->
                    fake.injetar(
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = "pc-1",
                            mandatarioNome = "Arch",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = listOf("banc-1"),
                            capacidades = listOf("mesas_v2", CAPACIDADE_ARQUIVO_MIDIA),
                        )
                    )
                is QuadroRpc.ConversaListarReq ->
                    fake.injetar(
                        QuadroRpc.ConversaListarResp(
                            q.requestUuid,
                            true,
                            listOf(ConversaResumoWire("conv-1", "Custos", "pc-1", 1, CapacidadesConversa())),
                        )
                    )
                is QuadroRpc.ConversaArquivoAbrirReq -> {
                    val resp =
                        when (q.origem) {
                            ORIGEM_CITADO_NA_CONVERSA ->
                                QuadroRpc.ConversaArquivoAbrirResp(
                                    requestUuid = q.requestUuid,
                                    ok = true,
                                    caminhoRelativo = "fig.png",
                                    mime = "image/png",
                                    dadosB64 = Base64.getEncoder().encodeToString(byteArrayOf(1, 2, 3, 4)),
                                )
                            ORIGEM_ABA_BANCADA ->
                                QuadroRpc.ConversaArquivoAbrirResp(
                                    requestUuid = q.requestUuid,
                                    ok = true,
                                    caminhoRelativo = "README.md",
                                    mime = "text/markdown",
                                    conteudo = "# Olá",
                                )
                            ORIGEM_ANEXOS_CONVERSA ->
                                QuadroRpc.ConversaArquivoAbrirResp(
                                    requestUuid = q.requestUuid,
                                    ok = true,
                                    caminhoRelativo = "anexos/foto.jpg",
                                    mime = "image/jpeg",
                                    dadosB64 = Base64.getEncoder().encodeToString(byteArrayOf(9, 8, 7)),
                                )
                            else -> QuadroRpc.ConversaArquivoAbrirResp(q.requestUuid, false, q.caminhoRelativo, erro = "origem inesperada")
                        }
                    fake.injetar(resp)
                }
                else -> Unit
            }
        }

        val repo = criarRepo(ponte, escopo)
        try {
            assertTrue(repo.conectar())

            val citado =
                repo.abrirArquivo(
                    caminho = "fig.png",
                    origem = ORIGEM_CITADO_NA_CONVERSA,
                    caminhoCitado = "file:///home/paulo/fig.png",
                )
            assertNotNull(citado)
            assertArrayEquals(byteArrayOf(1, 2, 3, 4), citado!!.dadosBytes)

            val aba =
                repo.abrirArquivo(
                    caminho = "README.md",
                    origem = ORIGEM_ABA_BANCADA,
                    abaId = "aba-md-1",
                )
            assertNotNull(aba)
            assertEquals("# Olá", aba!!.conteudo)

            val anexo =
                repo.abrirArquivo(
                    caminho = "anexos/foto.jpg",
                    origem = ORIGEM_ANEXOS_CONVERSA,
                )
            assertNotNull(anexo)
            assertArrayEquals(byteArrayOf(9, 8, 7), anexo!!.dadosBytes)

            val reqs = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaArquivoAbrirReq>()
            assertEquals(3, reqs.size)

            assertEquals("conv-1", reqs[0].conversaUuid)
            assertEquals(ORIGEM_CITADO_NA_CONVERSA, reqs[0].origem)
            assertEquals("file:///home/paulo/fig.png", reqs[0].caminhoCitado)
            assertEquals(LIMITE_INLINE_MIDIA_BYTES, reqs[0].inlineAteBytes)

            assertEquals("", reqs[1].conversaUuid)
            assertEquals(ORIGEM_ABA_BANCADA, reqs[1].origem)
            assertEquals("aba-md-1", reqs[1].abaId)
            assertEquals(LIMITE_INLINE_MIDIA_BYTES, reqs[1].inlineAteBytes)

            assertEquals("conv-1", reqs[2].conversaUuid)
            assertEquals(ORIGEM_ANEXOS_CONVERSA, reqs[2].origem)
            assertEquals(LIMITE_INLINE_MIDIA_BYTES, reqs[2].inlineAteBytes)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `servidor antigo sem conversa_arquivo_midia faz fallback para pasta_trabalho sem novos campos`() =
        runBlocking {
            val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val ponte = PonteArquivoFake()

            ponte.manipuladorEnvio = { q, fake ->
                when (q) {
                    is QuadroRpc.CompanionHello ->
                        fake.injetar(
                            QuadroRpc.CompanionHelloResp(
                                ok = true,
                                mandatarioDeviceId = "pc-old",
                                mandatarioNome = "Arch Antigo",
                                rota = "LAN",
                                vigenciaAte = 1_900_000_000L,
                                workspacesAutorizados = listOf("banc-1"),
                                capacidades = listOf("mesas_v2"), // sem conversa_arquivo_midia
                            )
                        )
                    is QuadroRpc.ConversaListarReq ->
                        fake.injetar(
                            QuadroRpc.ConversaListarResp(
                                q.requestUuid,
                                true,
                                listOf(ConversaResumoWire("conv-1", "Custos", "pc-old", 1, CapacidadesConversa())),
                            )
                        )
                    is QuadroRpc.ConversaArquivoAbrirReq ->
                        fake.injetar(
                            QuadroRpc.ConversaArquivoAbrirResp(
                                requestUuid = q.requestUuid,
                                ok = true,
                                caminhoRelativo = q.caminhoRelativo,
                                conteudo = "ok legado",
                            )
                        )
                    else -> Unit
                }
            }

            val repo = criarRepo(ponte, escopo)
            try {
                assertTrue(repo.conectar())
                assertFalse(repo.suportaArquivoMidia.value)

                // Citado relativo seguro funciona em fallback
                val rel =
                    repo.abrirArquivo(
                        caminho = "relatorio.md",
                        origem = ORIGEM_CITADO_NA_CONVERSA,
                        caminhoCitado = "artefatos/relatorio.md#L1-L5",
                    )
                assertNotNull(rel)
                assertEquals("ok legado", rel!!.conteudo)

                // Citado file:// em servidor antigo não dispara RPC e retorna null
                assertNull(
                    repo.abrirArquivo(
                        caminho = "fig.png",
                        origem = ORIGEM_CITADO_NA_CONVERSA,
                        caminhoCitado = "file:///home/paulo/fig.png",
                    )
                )

                // Aba bancada com caminho relativo seguro faz fallback para pasta_trabalho
                val abaRel =
                    repo.abrirArquivo(
                        caminho = "artefatos/custos.sql",
                        origem = ORIGEM_ABA_BANCADA,
                        abaId = "aba-1",
                    )
                assertNotNull(abaRel)

                // Aba bancada com caminho absoluto em servidor antigo retorna null
                assertNull(
                    repo.abrirArquivo(
                        caminho = "/etc/hosts",
                        origem = ORIGEM_ABA_BANCADA,
                        abaId = "aba-2",
                    )
                )

                val reqs = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaArquivoAbrirReq>()
                assertEquals(2, reqs.size)
                reqs.forEach { req ->
                    assertNull(req.origem)
                    assertNull(req.caminhoCitado)
                    assertNull(req.abaId)
                    assertNull(req.inlineAteBytes)
                    assertEquals("conv-1", req.conversaUuid)
                }
                assertEquals("artefatos/relatorio.md", reqs[0].caminhoRelativo)
                assertEquals("artefatos/custos.sql", reqs[1].caminhoRelativo)
            } finally {
                repo.encerrar()
                escopo.cancel()
            }
        }

    // ---------- 4. ProjecaoConversa ----------

    @Test
    fun `ProjecaoConversa preserva caminho e mime em AnexoMensagem`() {
        val snap =
            JSONObject(
                """
                {
                  "eventos": [
                    {
                      "tipo": "usuario",
                      "texto": "Olha esse print e o PDF",
                      "anexos": [
                        {
                          "nome": "print.png",
                          "tipo": "imagem",
                          "tamanho": 45120,
                          "caminho": "anexos/print.png",
                          "mime": "image/png"
                        },
                        {
                          "nome": "fatura.pdf",
                          "tipo": "arquivo",
                          "tamanho_bytes": 120000,
                          "caminho": "/home/paulo/docs/fatura.pdf",
                          "mime": "application/pdf"
                        },
                        {
                          "nome": "legado.txt",
                          "tipo": "arquivo",
                          "tamanho": 512
                        }
                      ]
                    }
                  ]
                }
                """.trimIndent()
            )
        val arr = snap.getJSONArray("eventos")
        val brutos = List(arr.length()) { arr.getJSONObject(it) }
        val msgs = ProjecaoConversa.projetar("conv-1", brutos)
        assertEquals(1, msgs.size)
        assertEquals(
            listOf(
                AnexoMensagem("print.png", "imagem", 45120L, caminho = "anexos/print.png", mime = "image/png"),
                AnexoMensagem("fatura.pdf", "arquivo", 120000L, caminho = "/home/paulo/docs/fatura.pdf", mime = "application/pdf"),
                AnexoMensagem("legado.txt", "arquivo", 512L, caminho = null, mime = null),
            ),
            msgs.single().anexos,
        )
        assertTrue(msgs.single().anexos[0].ehImagem)
        assertFalse(msgs.single().anexos[1].ehImagem)
    }

    // ---------- 5. Classificacao de midia e utilitarios de renderizacao ----------

    @Test
    fun `classificacao de tipos e seguranca de decodificacao e SVG`() {
        assertEquals(
            TipoVisualizacaoArquivo.IMAGEM_RASTER,
            TipoArquivoMidia.classificar(EntradaPastaTrabalho("foto.webp", mime = "image/webp")),
        )
        assertEquals(
            TipoVisualizacaoArquivo.SVG,
            TipoArquivoMidia.classificar(EntradaPastaTrabalho("icone.svg", mime = "image/svg+xml", conteudo = "<svg/>")),
        )
        assertEquals(
            TipoVisualizacaoArquivo.MARKDOWN,
            TipoArquivoMidia.classificar(EntradaPastaTrabalho("docs/guia.md", conteudo = "# Guia")),
        )
        assertEquals(
            TipoVisualizacaoArquivo.TEXTO_CODIGO,
            TipoArquivoMidia.classificar(EntradaPastaTrabalho("src/main.rs", conteudo = "fn main() {}")),
        )
        assertEquals(
            TipoVisualizacaoArquivo.BINARIO_EXTERNO,
            TipoArquivoMidia.classificar(EntradaPastaTrabalho("relatorio.pdf", mime = "application/pdf")),
        )

        assertEquals(1, AcoesArquivoAndroid.calcularInSampleSize(1920, 1080, 4096))
        assertEquals(2, AcoesArquivoAndroid.calcularInSampleSize(6000, 4000, 4096))
        assertEquals(4, AcoesArquivoAndroid.calcularInSampleSize(12000, 8000, 4096))

        val htmlSvg = AcoesArquivoAndroid.montarHtmlSvgSeguro("<svg><script>alert(1)</script><circle/></svg>", "#111111", "#EEEEEE")
        assertFalse(htmlSvg.contains("<script", ignoreCase = true))
        assertFalse("SVG cru não deve ser injetado diretamente no DOM", htmlSvg.contains("<circle/>"))
        val prefixoData = "data:image/svg+xml;base64,"
        assertTrue(htmlSvg.contains("<img src=\"$prefixoData"))
        val b64 = htmlSvg.substringAfter(prefixoData).substringBefore("\"")
        val decodificado = String(Base64.getDecoder().decode(b64), Charsets.UTF_8)
        assertFalse(decodificado.contains("<script", ignoreCase = true))
        assertTrue(decodificado.contains("<circle/>"))
    }

    // ---------- 6. Revisão técnica #439 (M5, M6, M7, M8, m1, m2, m3, m4) ----------

    @Test
    fun `m1 e M5 desserializacao tolera null ou omissao e preserva documento_codigo`() {
        val jsonNulls =
            """
            {
              "tipo": "conversa_arquivo_abrir_req",
              "request_uuid": "req-doc-1",
              "bancada_id": "banc-1",
              "conversa_uuid": null,
              "caminho_relativo": null,
              "origem": "citado_no_documento",
              "caminho_citado": "file:///tmp/plano.md",
              "documento_codigo": "DOC-42"
            }
            """.trimIndent()
        val dec = CodecQuadrosRpc.desserializar(jsonNulls) as QuadroRpc.ConversaArquivoAbrirReq
        assertEquals("", dec.conversaUuid)
        assertEquals("", dec.caminhoRelativo)
        assertEquals(ORIGEM_CITADO_NO_DOCUMENTO, dec.origem)
        assertEquals("DOC-42", dec.documentoCodigo)

        val jsonOmitidos =
            """{"tipo":"conversa_arquivo_abrir_req","request_uuid":"req-doc-2","bancada_id":"banc-1","origem":"aba_bancada","aba_id":"arquivo:j1"}"""
        val decOmit = CodecQuadrosRpc.desserializar(jsonOmitidos) as QuadroRpc.ConversaArquivoAbrirReq
        assertEquals("", decOmit.conversaUuid)
        assertEquals("", decOmit.caminhoRelativo)
        assertEquals("arquivo:j1", decOmit.abaId)
    }

    @Test
    fun `M5 abrirArquivo citado_no_documento funciona mesmo sem nenhuma conversa aberta`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteArquivoFake()
        ponte.manipuladorEnvio = { q, fake ->
            when (q) {
                is QuadroRpc.CompanionHello ->
                    fake.injetar(
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = "pc-1",
                            mandatarioNome = "Arch",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = listOf("banc-1"),
                            capacidades = listOf("mesas_v2", CAPACIDADE_ARQUIVO_MIDIA),
                        )
                    )
                is QuadroRpc.ConversaListarReq ->
                    // Nenhuma conversa aberta no workspace!
                    fake.injetar(QuadroRpc.ConversaListarResp(q.requestUuid, true, emptyList()))
                is QuadroRpc.ConversaArquivoAbrirReq ->
                    fake.injetar(
                        QuadroRpc.ConversaArquivoAbrirResp(
                            requestUuid = q.requestUuid,
                            ok = true,
                            caminhoRelativo = "plano.md",
                            mime = "text/markdown",
                            conteudo = "# Do documento",
                        )
                    )
                else -> Unit
            }
        }
        val repo = criarRepo(ponte, escopo)
        try {
            assertTrue(repo.conectar())
            assertTrue(repo.conversas.value.isEmpty())

            val arq =
                repo.abrirArquivo(
                    caminho = "plano.md",
                    origem = ORIGEM_CITADO_NO_DOCUMENTO,
                    caminhoCitado = "file:///tmp/plano.md",
                    documentoCodigo = "DOC-7",
                )
            assertNotNull(arq)
            assertEquals("# Do documento", arq!!.conteudo)
            val req = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaArquivoAbrirReq>().single()
            assertEquals("", req.conversaUuid)
            assertEquals(ORIGEM_CITADO_NO_DOCUMENTO, req.origem)
            assertEquals("DOC-7", req.documentoCodigo)
            assertEquals("file:///tmp/plano.md", req.caminhoCitado)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `M6 detecta caminhos Windows e UNC estendido como absolutos`() {
        assertTrue(TipoArquivoMidia.ehCaminhoAbsolutoOuUrlArquivo("""C:\Users\paulo\foto.png"""))
        assertTrue(TipoArquivoMidia.ehCaminhoAbsolutoOuUrlArquivo("D:/docs/relatorio.md"))
        assertTrue(TipoArquivoMidia.ehCaminhoAbsolutoOuUrlArquivo("""\\?\C:\caminho\longo\doc.pdf"""))
        assertTrue(TipoArquivoMidia.ehCaminhoAbsolutoOuUrlArquivo("file://C:/Users/paulo/a.png"))
        assertTrue(TipoArquivoMidia.ehCaminhoAbsolutoOuUrlArquivo("/home/paulo/a.png"))
        assertFalse(TipoArquivoMidia.ehCaminhoAbsolutoOuUrlArquivo("anexos/foto.png"))
        assertFalse(TipoArquivoMidia.ehCaminhoAbsolutoOuUrlArquivo("imagem-abc.png"))
    }

    @Test
    fun `M7 serializa downloads P0, evita chamada duplicada e desativa P0 em miniaturas`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val emVoo = AtomicInteger(0)
        val maxSimultaneo = AtomicInteger(0)
        val chamadasBytes = AtomicInteger(0)
        val chamadasLegado = AtomicInteger(0)
        var falharP0 = false

        val ponte =
            object : PonteTransporte {
                val recebidas = MutableSharedFlow<String>(extraBufferCapacity = 64)
                override val suportaTransferenciaP0Bytes: Boolean = true
                override suspend fun reconectar(rota: RotaRede): Boolean = true
                override fun quadrosRecebidos(): Flow<String> = recebidas
                suspend fun injetar(quadro: QuadroRpc) {
                    recebidas.subscriptionCount.first { it > 0 }
                    recebidas.emit(CodecQuadrosRpc.serializar(quadro))
                }
                override suspend fun enviarQuadro(json: String): Boolean {
                    when (val q = CodecQuadrosRpc.desserializar(json)) {
                        is QuadroRpc.CompanionHello ->
                            injetar(
                                QuadroRpc.CompanionHelloResp(
                                    ok = true,
                                    mandatarioDeviceId = "pc-1",
                                    mandatarioNome = "Arch",
                                    rota = "LAN",
                                    vigenciaAte = 1_900_000_000L,
                                    workspacesAutorizados = listOf("banc-1"),
                                    capacidades = listOf("mesas_v2", CAPACIDADE_ARQUIVO_MIDIA),
                                )
                            )
                        is QuadroRpc.ConversaListarReq ->
                            injetar(
                                QuadroRpc.ConversaListarResp(
                                    q.requestUuid,
                                    true,
                                    listOf(ConversaResumoWire("conv-1", "Conv", "pc-1", 1, CapacidadesConversa())),
                                )
                            )
                        is QuadroRpc.ConversaArquivoAbrirReq ->
                            injetar(
                                QuadroRpc.ConversaArquivoAbrirResp(
                                    requestUuid = q.requestUuid,
                                    ok = true,
                                    caminhoRelativo = q.caminhoRelativo,
                                    tamanho = "3 MB",
                                    mime = "image/png",
                                    conteudo = null,
                                    dadosB64 = null,
                                    transferenciaId = "tr-${q.requestUuid}",
                                    tamanhoBytes = 3_000_000L,
                                    sha256 = "cd".repeat(32),
                                    tamanhoChunk = 524_288L,
                                    totalChunks = 6L,
                                    expiraEm = 1_900_000_000L,
                                )
                            )
                        else -> Unit
                    }
                    return true
                }
                override suspend fun baixarTransferenciaP0Bytes(
                    caminho: String,
                    descritorJson: String,
                    aoProgredir: (Float) -> Unit,
                ): ByteArray? {
                    chamadasBytes.incrementAndGet()
                    val ativos = emVoo.incrementAndGet()
                    maxSimultaneo.accumulateAndGet(ativos, Math::max)
                    try {
                        delay(40)
                        return if (falharP0) null else byteArrayOf(1, 2, 3)
                    } finally {
                        emVoo.decrementAndGet()
                    }
                }
                override suspend fun baixarTransferenciaP0(
                    caminho: String,
                    descritorJson: String,
                    aoProgredir: (Float) -> Unit,
                ): Boolean {
                    chamadasLegado.incrementAndGet()
                    return false
                }
            }

        var seq = 0
        val repo =
            RpcCompanionRepository(
                ponte = ponte,
                escopo = escopo,
                workspaceId = "banc-1",
                deviceId = "cel-01",
                timeoutMs = 2_000L,
                gerarUuid = { "req-${++seq}" },
            )
        try {
            assertTrue(repo.conectar())

            // 1) Miniatura (permitirFallbackP0 = false) para imagem > 2 MiB retorna null sem chamar P0
            val mini =
                repo.abrirArquivo(
                    caminho = "grande.png",
                    origem = ORIGEM_CITADO_NA_CONVERSA,
                    caminhoCitado = "/tmp/grande.png",
                    permitirFallbackP0 = false,
                )
            assertNull(mini)
            assertEquals(0, chamadasBytes.get())

            // 2) Dois downloads P0 concorrentes são serializados pelo Mutex (maxSimultaneo == 1)
            val resultados =
                listOf(
                    async { repo.abrirArquivo("a.png") },
                    async { repo.abrirArquivo("b.png") },
                ).awaitAll()
            assertTrue(resultados.all { it != null })
            assertEquals(1, maxSimultaneo.get())
            assertEquals(2, chamadasBytes.get())
            assertEquals(0, chamadasLegado.get())

            // 3) Quando baixarTransferenciaP0Bytes falha (null) com suportaTransferenciaP0Bytes = true,
            //    NÃO faz segunda chamada via baixarTransferenciaP0
            falharP0 = true
            val falho = repo.abrirArquivo("c.png")
            assertNull(falho)
            assertEquals(3, chamadasBytes.get())
            assertEquals(0, chamadasLegado.get())
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `m2 MarkdownBlocos suporta parenteses balanceados e destinos entre colchetes angulares`() {
        val md =
            """
            ![Foto 1](<pasta com espacos/foto (1).png>)

            ![Foto 2](docs/foto_(2).png)

            Veja [relatório](docs/relatorio (final).md) e [guia](<meus docs/guia (v2).md>) e [wiki](https://en.wikipedia.org/wiki/Rust_(lang)).
            """.trimIndent()
        val blocos = MarkdownBlocos.blocos(md)
        assertEquals(BlocoMd.Imagem("Foto 1", "pasta com espacos/foto (1).png"), blocos[0])
        assertEquals(BlocoMd.Imagem("Foto 2", "docs/foto_(2).png"), blocos[1])
        val trechos = MarkdownBlocos.trechos((blocos[2] as BlocoMd.Paragrafo).texto)
        assertTrue(trechos.contains(TrechoMd("relatório", link = "docs/relatorio (final).md")))
        assertTrue(trechos.contains(TrechoMd("guia", link = "meus docs/guia (v2).md")))
        assertTrue(trechos.contains(TrechoMd("wiki", link = "https://en.wikipedia.org/wiki/Rust_(lang)")))
    }

    @Test
    fun `m3 e m4 rotacao EXIF e poda de cache p0 mais antigo que 24h`() {
        assertEquals(0, AcoesArquivoAndroid.rotacaoExifGraus(android.media.ExifInterface.ORIENTATION_NORMAL))
        assertEquals(90, AcoesArquivoAndroid.rotacaoExifGraus(android.media.ExifInterface.ORIENTATION_ROTATE_90))
        assertEquals(180, AcoesArquivoAndroid.rotacaoExifGraus(android.media.ExifInterface.ORIENTATION_ROTATE_180))
        assertEquals(270, AcoesArquivoAndroid.rotacaoExifGraus(android.media.ExifInterface.ORIENTATION_ROTATE_270))

        val pasta = Files.createTempDirectory("atelier-p0-poda").toFile()
        try {
            val agora = System.currentTimeMillis()
            val antigo = File(pasta, "velho.bin").apply {
                writeBytes(byteArrayOf(1, 2, 3))
                setLastModified(agora - TipoArquivoMidia.EXPIRACAO_CACHE_P0_MS - 60_000L)
            }
            val recente = File(pasta, "novo.bin").apply {
                writeBytes(byteArrayOf(4, 5, 6))
                setLastModified(agora - 60_000L)
            }
            TipoArquivoMidia.podarCacheP0Antigos(pasta, agoraMs = agora)
            assertFalse("Arquivo > 24h deve ser podado", antigo.exists())
            assertTrue("Arquivo recente deve ser preservado", recente.exists())
        } finally {
            pasta.deleteRecursively()
        }
    }
}
