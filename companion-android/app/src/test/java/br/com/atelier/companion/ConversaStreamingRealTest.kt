package br.com.atelier.companion

import br.com.atelier.companion.data.wire.AcaoConversaWire
import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.OpStreaming
import br.com.atelier.companion.data.wire.ProjecaoConversa
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.Tema
import br.com.atelier.companion.model.TipoPendencia
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * `conversa_streaming` no formato nativo do desktop (`core/src/rede/gerente.rs` +
 * `core/src/conversa/mod.rs`): o `op` vem DENTRO de `evento` e o fio é indexado pela posição.
 */
class ConversaStreamingRealTest {
    private val conv = "conv-43"

    private fun quadro(evento: String, opRaiz: String? = null, workspace: String = "banc-1"): String =
        buildString {
            append("""{"tipo":"conversa_streaming","bancada_id":"$workspace","conversa_uuid":"$conv",""")
            append(""""mandatario_geracao":1,""")
            if (opRaiz != null) append(""""op":"$opRaiz",""")
            append(""""evento":$evento}""")
        }

    private val snapshot =
        """
        {
          "op": "tudo",
          "conversa": {"id": 43, "titulo": "Conversa 43", "mandatario_geracao": 1},
          "estado": {}, "trabalhando": true, "iniciando": false, "fila": [], "equipe": [], "pendencias": [],
          "eventos": [
            {"tipo":"usuario","texto":"Corrige o Companion","anexos":[],"hora":"2026-12-20T10:00:00-03:00"},
            {"tipo":"pensamento","agente":"claude","texto":"hmm, devo olhar o repositório...","fim":"x"},
            {"tipo":"texto","agente":"claude","texto":"Vou ler os arquivos."},
            {"tipo":"ferramenta","agente":"claude","id":"t1","titulo":"Read Quadros.kt","kind":"read","status":"completed",
             "diffs":[],"saida":"${"x".repeat(5000)}","locais":["/src/Quadros.kt"]},
            {"tipo":"ferramenta","agente":"claude","id":"t2","titulo":"gradlew test","kind":"execute","status":"completed",
             "diffs":[],"saida":"ok","locais":[]},
            {"tipo":"ferramenta","agente":"claude","id":"t3","titulo":"Edit Quadros.kt","kind":"edit","status":"completed",
             "diffs":[{"caminho":"/src/Quadros.kt","antes":"a","depois":"b"}],"saida":"","locais":["/src/Quadros.kt"]},
            {"tipo":"ferramenta","agente":"claude","id":"t4","titulo":"passo do subagente","kind":"read","pai":"t0","status":"completed"},
            {"tipo":"texto","agente":"claude","texto":"Pronto, ajustei."},
            {"tipo":"aviso","texto":"Servidor lento","nivel":"info"},
            {"tipo":"pergunta","agente":"claude","spec":{"pergunta":"Sobe a versão?","opcoes":["Sim","Não"],"livre":false},"resposta":null},
            {"tipo":"ferramenta","agente":"claude","id":"t5","titulo":"git status","kind":"execute","status":"pending"}
          ]
        }
        """
            .trimIndent()

    private fun brutos(json: String): List<JSONObject> {
        val arr = JSONObject(json).getJSONArray("eventos")
        return List(arr.length()) { ProjecaoConversa.compactar(arr.getJSONObject(it)) }
    }

    // ---- codec ----

    @Test
    fun `op dentro de evento vira TUDO sem op na raiz`() {
        val q = CodecQuadrosRpc.desserializar(quadro(snapshot)) as QuadroRpc.ConversaStreaming
        assertEquals(OpStreaming.TUDO, q.op)
        assertEquals(1L, q.mandatarioGeracao)
    }

    @Test
    fun `op atrasou e lag dentro de evento viram ATRASOU`() {
        for (op in listOf("atrasou", "lag")) {
            val q =
                CodecQuadrosRpc.desserializar(quadro("""{"op":"$op"}""")) as QuadroRpc.ConversaStreaming
            assertEquals(OpStreaming.ATRASOU, q.op)
        }
    }

    @Test
    fun `ev meta e fim dentro de evento viram DELTA`() {
        for (op in listOf("ev", "texto", "pensando", "trabalhando", "meta", "fim", "limpar")) {
            val q =
                CodecQuadrosRpc.desserializar(quadro("""{"op":"$op","i":0}""")) as QuadroRpc.ConversaStreaming
            assertEquals(op, OpStreaming.DELTA, q.op)
        }
    }

    @Test
    fun `op na raiz continua valendo e evento sem op e DELTA`() {
        val raiz = CodecQuadrosRpc.desserializar(quadro("""{"eventos":[]}""", "tudo")) as QuadroRpc.ConversaStreaming
        assertEquals(OpStreaming.TUDO, raiz.op)
        val sem = CodecQuadrosRpc.desserializar(quadro("""{"id":9,"texto":"ok"}""")) as QuadroRpc.ConversaStreaming
        assertEquals(OpStreaming.DELTA, sem.op)
    }

    // ---- projeção ----

    @Test
    fun `projecao agrupa as acoes e separa os blocos antes e depois da pergunta`() {
        val msgs = ProjecaoConversa.projetar(conv, brutos(snapshot), ocultarPerguntaEm = 9)
        assertEquals(listOf(0L, 2L, 10L), msgs.map { it.evento })
        assertTrue(msgs[0].dePaulo)
        assertEquals("Corrige o Companion", msgs[0].texto)
        assertEquals(null, msgs[0].agente)
        val card = msgs[1]
        assertFalse(card.dePaulo)
        assertEquals("claude", card.agente)
        assertEquals("Vou ler os arquivos.\n\nPronto, ajustei.\n\nServidor lento", card.texto)
        assertEquals(
            listOf("Leu Quadros.kt", "Executou gradlew test", "Editou Quadros.kt"),
            card.acoes,
        )
        assertEquals("/src/Quadros.kt", card.arquivo)
        assertEquals(listOf("/src/Quadros.kt"), card.arquivos)
        assertEquals(listOf("Executou git status"), msgs[2].acoes)
    }

    @Test
    fun `cada mensagem do Paulo abre um novo card e o evento e o seq do primeiro do turno`() {
        val j =
            """{"eventos":[
            {"tipo":"usuario","texto":"a"},
            {"tipo":"texto","agente":"antigravity","texto":"r1"},
            {"tipo":"ferramenta","agente":"antigravity","titulo":"ls","kind":"execute"},
            {"tipo":"ferramenta","agente":"antigravity","titulo":"Edit A.kt","kind":"edit","diffs":[{"caminho":"/A.kt"}]},
            {"tipo":"ferramenta","agente":"antigravity","titulo":"Edit B.kt","kind":"edit","diffs":[{"caminho":"/B.kt"}]},
            {"tipo":"texto","agente":"antigravity","texto":"**r2**"},
            {"tipo":"usuario","texto":"b"},
            {"tipo":"ferramenta","agente":"codex","titulo":"pwd","kind":"execute"},
            {"tipo":"texto","agente":"codex","texto":"r3"}]}"""
        val msgs = ProjecaoConversa.projetar(conv, brutos(j))
        assertEquals(listOf(0L, 1L, 6L, 7L), msgs.map { it.evento })
        assertEquals(listOf(true, false, true, false), msgs.map { it.dePaulo })
        assertEquals("r1\n\n**r2**", msgs[1].texto)
        assertEquals("antigravity", msgs[1].agente)
        assertEquals(listOf("/A.kt", "/B.kt"), msgs[1].arquivos)
        assertEquals("/A.kt", msgs[1].arquivo)
        assertEquals("codex", msgs[3].agente)
        assertEquals(listOf("Executou pwd"), msgs[3].acoes)
    }

    @Test
    fun `ferramenta logo apos mensagem do usuario vira bloco proprio`() {
        val j =
            """{"eventos":[{"tipo":"usuario","texto":"oi"},
            {"tipo":"ferramenta","titulo":"ls","kind":"execute","status":"pending"}]}"""
        val msgs = ProjecaoConversa.projetar(conv, brutos(j))
        assertEquals(2, msgs.size)
        assertEquals(1L, msgs[1].evento)
        assertEquals("", msgs[1].texto)
        assertEquals(listOf("Executou ls"), msgs[1].acoes)
    }

    @Test
    fun `dois turnos depois de pergunta aberta aparecem abaixo do cartao`() {
        val brutos = sortedMapOf(
            10 to JSONObject("""{"tipo":"texto","texto":"Antes da pergunta"}"""),
            11 to JSONObject("""{"tipo":"pergunta","spec":{"pergunta":"Posso seguir?"}}"""),
            15 to JSONObject("""{"tipo":"texto","texto":"Primeiro turno depois da pergunta"}"""),
            20 to JSONObject("""{"tipo":"texto","texto":"Segundo turno depois da pergunta","novo_bloco":true}"""),
        )
        val pergunta = ProjecaoConversa.perguntaAberta(conv, brutos)!!
        val mensagens = ProjecaoConversa.projetar(conv, brutos, ocultarPerguntaEm = pergunta.first)
        val (antes, depois) = mensagens.partition { it.evento < pergunta.second.evento }

        assertEquals(11L, pergunta.second.evento)
        assertEquals(listOf("Antes da pergunta"), antes.map { it.texto })
        assertEquals(listOf(15L, 20L), depois.map { it.evento })
        assertEquals(listOf("Primeiro turno depois da pergunta", "Segundo turno depois da pergunta"),
            depois.map { it.texto })
    }

    @Test
    fun `usuario so com anexo mostra o nome e texto vazio some`() {
        val j =
            """{"eventos":[{"tipo":"usuario","texto":"","anexos":[{"nome":"foto.png","tipo":"imagem","tamanho":3072},
                {"nome":"relatorio.pdf","tipo":"arquivo","tamanho_bytes":8192}]},
            {"tipo":"texto","texto":"   "},{"tipo":"usuario","texto":""}]}"""
        val msgs = ProjecaoConversa.projetar(conv, brutos(j))
        assertEquals(1, msgs.size)
        assertEquals("", msgs.single().texto)
        assertEquals(
            listOf(
                br.com.atelier.companion.model.AnexoMensagem("foto.png", "imagem", 3072L),
                br.com.atelier.companion.model.AnexoMensagem("relatorio.pdf", "arquivo", 8192L),
            ),
            msgs.single().anexos,
        )
    }

    @Test
    fun `pergunta respondida aparece no historico e dispensada nao`() {
        val j =
            """{"eventos":[
            {"tipo":"pergunta","spec":{"pergunta":"Qual?","opcoes":["A","B"]},"resposta":"A"},
            {"tipo":"pergunta","spec":{"pergunta":"Velha?"},"resposta":null,"dispensada":true}]}"""
        val b = brutos(j)
        val msgs = ProjecaoConversa.projetar(conv, b)
        assertEquals(1, msgs.size)
        assertEquals("Qual?\n→ A", msgs[0].texto)
        assertNull(ProjecaoConversa.perguntaAberta(conv, b))
    }

    @Test
    fun `pergunta aberta vira cartao com opcoes`() {
        val (i, cartao) = ProjecaoConversa.perguntaAberta(conv, brutos(snapshot))!!
        assertEquals(9, i)
        assertEquals(9L, cartao.evento)
        assertEquals("Sobe a versão?", cartao.titulo)
        assertEquals(listOf("Sim", "Não"), cartao.opcoes)
        assertFalse(cartao.textoLivre)
    }

    @Test
    fun `compactar descarta saida enorme da ferramenta`() {
        val c = ProjecaoConversa.compactar(brutos(snapshot)[3])
        assertFalse(c.has("saida"))
        assertEquals("/src/Quadros.kt", c.getJSONArray("locais").getString(0))
    }

    // ---- repositório de ponta a ponta ----

    private class Ponte : PonteTransporte {
        val enviadas = CopyOnWriteArrayList<QuadroRpc>()
        val recebidas = MutableSharedFlow<String>(extraBufferCapacity = 256)
        /** Gancho de teste: o que o "servidor" devolve a um `conversa_cmd` (nada = sem resposta). */
        var aoComando: (suspend (QuadroRpc.ConversaCmd) -> Unit)? = null

        var respostaPlano: ((QuadroRpc.ConversaPlanoReq) -> QuadroRpc.ConversaPlanoResp)? = null

        /** Workspaces que o "PC" libera no hello. */
        var workspacesHello = listOf("banc-1")
        var mandatarioDeviceId = "dev-arch"

        override suspend fun reconectar(rota: RotaRede) = true

        override suspend fun conectarNoPar(deviceId: String): Boolean {
            mandatarioDeviceId = deviceId
            return true
        }

        override suspend fun enviarQuadro(json: String): Boolean {
            val q = CodecQuadrosRpc.desserializar(json)
            enviadas.add(q)
            val resposta: QuadroRpc =
                when (q) {
                    is QuadroRpc.CompanionHello ->
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = mandatarioDeviceId,
                            mandatarioNome = "Arch",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = workspacesHello,
                        )
                    is QuadroRpc.ConversaCmd -> {
                        aoComando?.invoke(q)
                        return true
                    }
                    is QuadroRpc.ConversaListarReq -> QuadroRpc.ConversaListarResp(q.requestUuid, true, emptyList())
                    is QuadroRpc.SwarmCanaisListarReq -> QuadroRpc.SwarmCanaisListarResp(q.requestUuid, true)
                    is QuadroRpc.ConversaPlanoReq ->
                        respostaPlano?.invoke(q)
                            ?: QuadroRpc.ConversaPlanoResp(q.requestUuid, true)
                    else -> return true
                }
            recebidas.subscriptionCount.first { it > 0 }
            recebidas.emit(CodecQuadrosRpc.serializar(resposta))
            return true
        }

        override fun quadrosRecebidos(): Flow<String> = recebidas

        override suspend fun baixarCargaP0(workspaceId: String, caminho: String, aoProgredir: (Float) -> Unit) = true

        override suspend fun cancelarCargaP0() {}
    }

    private suspend fun aguardar(condicao: () -> Boolean) =
        withTimeout(3_000L) { while (!condicao()) delay(10) }

    private fun comRepo(
        workspace: String = "banc-1",
        hello: List<String> = listOf("banc-1"),
        bloco: suspend (RpcCompanionRepository, Ponte) -> Unit,
    ) = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = Ponte().also { it.workspacesHello = hello }
        var seq = 0
        val repo =
            RpcCompanionRepository(
                ponte = ponte,
                escopo = escopo,
                workspaceId = workspace,
                deviceId = "cel-01",
                timeoutMs = 2_000L,
                gerarUuid = { "req-${++seq}" },
                agora = { 1_800_000_000L },
            )
        try {
            assertTrue(repo.conectar(RotaRede.LAN))
            ponte.recebidas.subscriptionCount.first { it > 0 }
            if (workspace in hello) repo.assinarConversa(conv)
            bloco(repo, ponte)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `permissao aberta no evento zero vira cartao e sai quando respondida`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"tudo","eventos":[
            {"tipo":"permissao","comando":"pwd","expira_em":1800000123}]}"""))
        aguardar { repo.permissao.value.conversa == conv }
        val cartao = repo.permissao.value
        assertEquals(0L, cartao.evento)
        assertEquals("pwd", cartao.comando)
        assertEquals(1800000123L, cartao.expiraEm)
        assertEquals(64, cartao.sha256Comando.length)
        assertTrue(cartao.requestUuid.isNotBlank())
        assertTrue(repo.eventos.value.isEmpty())
        ponte.recebidas.emit(quadro("""{"op":"ev","i":0,"ev":{"tipo":"permissao","resposta":"reject_once"}}"""))
        aguardar { repo.permissao.value.conversa.isEmpty() && repo.eventos.value.isNotEmpty() }
        assertTrue(repo.eventos.value.single().texto.contains("Permissão respondida"))
    }

    @Test
    fun `snapshot real preenche mensagens, em resposta e cartao de pergunta`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro(snapshot))
        aguardar { repo.emResposta.value == conv && repo.pergunta.value.evento == 9L }
        val msgs = repo.eventos.value.filter { it.conversa == conv }
        // A pergunta aberta vira um cartão entre os blocos dos eventos 2 e 10.
        assertEquals(listOf(0L, 2L, 10L), msgs.map { it.evento })
        assertEquals(conv, repo.emResposta.value)
        assertEquals(9L, repo.pergunta.value.evento)
        assertEquals(conv, repo.pergunta.value.conversa)
        assertEquals(listOf("Sim", "Não"), repo.pergunta.value.opcoes)
    }

    @Test
    fun `snapshot com trabalhando false limpa em resposta`() = comRepo { repo, ponte ->
        repo.emResposta.value = conv
        ponte.recebidas.emit(
            quadro("""{"op":"tudo","trabalhando":false,"eventos":[{"tipo":"texto","texto":"oi"}]}""")
        )
        aguardar { repo.eventos.value.isNotEmpty() }
        assertNull(repo.emResposta.value)
        assertEquals("oi", repo.eventos.value.single().texto)
    }

    @Test
    fun `deltas ev meta e fim atualizam o fio`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(
            quadro("""{"op":"tudo","trabalhando":false,"eventos":[{"tipo":"usuario","texto":"oi"}]}""")
        )
        aguardar { repo.eventos.value.size == 1 }

        // evento novo no fim (i == tamanho)
        ponte.recebidas.emit(quadro("""{"op":"ev","i":1,"ev":{"tipo":"texto","agente":"claude","texto":"Olá"}}"""))
        aguardar { repo.eventos.value.size == 2 }
        assertEquals("Olá", repo.eventos.value[1].texto)

        // o mesmo evento, agora com mais texto (substitui, não duplica)
        ponte.recebidas.emit(quadro("""{"op":"ev","i":1,"ev":{"tipo":"texto","agente":"claude","texto":"Olá, Paulo"}}"""))
        aguardar { repo.eventos.value[1].texto == "Olá, Paulo" }
        assertEquals(2, repo.eventos.value.size)

        // ferramenta chega e se junta à mensagem anterior como ação
        ponte.recebidas.emit(
            quadro("""{"op":"ev","i":2,"ev":{"tipo":"ferramenta","id":"t","titulo":"ls","kind":"execute","status":"pending"}}""")
        )
        aguardar { repo.eventos.value[1].acoes.isNotEmpty() }
        assertEquals(listOf("Executou ls"), repo.eventos.value[1].acoes)
        assertEquals(2, repo.eventos.value.size)

        // meta com trabalhando true / fim
        ponte.recebidas.emit(quadro("""{"op":"meta","trabalhando":true,"iniciando":false,"fila":[]}"""))
        aguardar { repo.emResposta.value == conv }
        ponte.recebidas.emit(quadro("""{"op":"fim","motivo":"fim"}"""))
        aguardar { repo.emResposta.value == null }
    }

    @Test
    fun `delta com seq longe entra direto no fio sem pedir snapshot`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"tudo","eventos":[{"tipo":"usuario","texto":"a"}]}"""))
        aguardar { repo.eventos.value.size == 1 }
        ponte.recebidas.emit(quadro("""{"op":"ev","i":7,"ev":{"tipo":"texto","texto":"longe"}}"""))
        aguardar { repo.eventos.value.size == 2 }
        assertEquals(listOf(0L, 7L), repo.eventos.value.map { it.evento })
        assertEquals(1, ponte.enviadasDe { it is QuadroRpc.ConversaAssinar })
    }

    @Test
    fun `atrasou dentro de evento pede snapshot completo`() = comRepo { _, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"atrasou"}"""))
        aguardar { ponte.enviadasDe { it is QuadroRpc.ConversaAssinar && it.ultimoEvento == null } == 2 }
    }

    @Test
    fun `limpar esvazia a conversa e chunk de texto concatena`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"tudo","eventos":[{"tipo":"texto","texto":"abc"}]}"""))
        aguardar { repo.eventos.value.size == 1 }
        ponte.recebidas.emit(quadro("""{"op":"texto","i":0,"d":"def"}"""))
        aguardar { repo.eventos.value.single().texto == "abcdef" }
        ponte.recebidas.emit(quadro("""{"op":"limpar"}"""))
        aguardar { repo.eventos.value.isEmpty() }
    }

    @Test
    fun `formato legado de teste segue funcionando`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(
            quadro("""{"eventos":[{"evento":1,"texto":"Inicio","de_paulo":true}]}""", "tudo")
        )
        aguardar { repo.eventos.value.size == 1 }
        assertTrue(repo.eventos.value[0].dePaulo)
        ponte.recebidas.emit(quadro("""{"evento":2,"texto":"Resposta","de_paulo":false}"""))
        aguardar { repo.eventos.value.size == 2 }
        assertEquals(listOf(1L, 2L), repo.eventos.value.map { it.evento })
        repo.emResposta.value = conv
        ponte.recebidas.emit(quadro("""{"evento":2,"texto":"Resposta final","concluido":true}"""))
        aguardar { repo.emResposta.value == null }
        assertEquals("Resposta final", repo.eventos.value[1].texto)
    }

    private fun cmdResp(req: String, ok: Boolean) =
        CodecQuadrosRpc.serializar(
            QuadroRpc.ConversaCmdResp(req, ok, if (ok) null else "recusado", if (ok) null else "erro_x")
        )

    @Test
    fun `enviar ativa em resposta na hora e fim limpa`() = comRepo { repo, ponte ->
        ponte.aoComando = { q ->
            // o PC ainda não confirmou o comando, e o turno já começou
            ponte.recebidas.emit(quadro("""{"op":"meta","trabalhando":true}"""))
            ponte.recebidas.emit(cmdResp(q.requestUuid, true))
        }
        repo.enviarMensagem(conv, "oi")
        assertEquals(conv, repo.emResposta.value)
        ponte.recebidas.emit(quadro("""{"op":"fim"}"""))
        aguardar { repo.emResposta.value == null }
    }

    @Test
    fun `fim antes do ok do comando nao deixa em resposta preso`() = comRepo { repo, ponte ->
        ponte.aoComando = { q ->
            ponte.recebidas.emit(quadro("""{"op":"fim"}"""))
            kotlinx.coroutines.delay(100)
            ponte.recebidas.emit(cmdResp(q.requestUuid, true))
        }
        repo.emResposta.value = null
        repo.enviarMensagem(conv, "oi")
        assertNull(repo.emResposta.value)
    }

    @Test
    fun `meta trabalhando false limpa em resposta`() = comRepo { repo, ponte ->
        repo.emResposta.value = conv
        ponte.recebidas.emit(quadro("""{"op":"meta","trabalhando":false}"""))
        aguardar { repo.emResposta.value == null }
    }

    @Test
    fun `comando recusado reverte em resposta`() = comRepo { repo, ponte ->
        ponte.aoComando = { q -> ponte.recebidas.emit(cmdResp(q.requestUuid, false)) }
        repo.enviarMensagem(conv, "oi")
        assertNull(repo.emResposta.value)
    }

    // ---- fila ("Na fila") ----

    private val filaJson =
        """[{"id":12,"texto":"primeira","oculto":false,"retorno":null},
        {"id":13,"texto":"escondida","oculto":true,"retorno":null},
        {"id":14,"texto":"voltou","oculto":false,"retorno":"x"},
        {"id":15,"texto":"segunda","oculto":false,"retorno":""}]"""

    @Test
    fun `snapshot tudo e delta meta atualizam a fila ignorando oculto e retorno`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"tudo","trabalhando":true,"fila":$filaJson,"eventos":[]}"""))
        aguardar { repo.fila.value.isNotEmpty() }
        assertEquals(listOf(12L, 15L), repo.fila.value.map { it.id })
        assertEquals("primeira", repo.fila.value[0].texto)
        // meta sem a chave "fila" não apaga
        ponte.recebidas.emit(quadro("""{"op":"meta","trabalhando":true}"""))
        aguardar { repo.emResposta.value == conv }
        assertEquals(2, repo.fila.value.size)
        // meta.fila (aninhada) substitui
        ponte.recebidas.emit(quadro("""{"op":"meta","meta":{"fila":[{"id":20,"texto":"nova","oculto":false,"retorno":null}]}}"""))
        aguardar { repo.fila.value.map { it.id } == listOf(20L) }
    }

    @Test
    fun `enviar com agente ja respondendo cria item otimista e meta fila reconcilia`() = comRepo { repo, ponte ->
        repo.emResposta.value = conv
        ponte.aoComando = { q ->
            // o comando ainda está em voo: o item otimista precisa estar visível
            assertEquals(listOf(true), repo.fila.value.map { it.pendente })
            assertTrue(repo.fila.value.single().id < 0)
            assertEquals("segue", repo.fila.value.single().texto)
            ponte.recebidas.emit(quadro("""{"op":"meta","fila":[{"id":33,"texto":"segue","oculto":false,"retorno":null}]}"""))
            ponte.recebidas.emit(cmdResp(q.requestUuid, true))
        }
        repo.enviarMensagem(conv, " segue ")
        aguardar { repo.fila.value.map { it.id } == listOf(33L) }
        assertFalse(repo.fila.value.single().pendente)
        assertEquals(conv, repo.emResposta.value)
    }

    @Test
    fun `enviar recusado com agente respondendo marca o item como falho e mantem em resposta`() = comRepo { repo, ponte ->
        repo.emResposta.value = conv
        ponte.aoComando = { q -> ponte.recebidas.emit(cmdResp(q.requestUuid, false)) }
        repo.enviarMensagem(conv, "segue")
        val falho = repo.fila.value.single()
        assertEquals("segue", falho.texto)
        assertFalse(falho.pendente)
        assertTrue(falho.falhou)
        assertEquals("recusado", falho.erro)
        assertEquals(conv, repo.emResposta.value)
    }

    @Test
    fun `tirarDaFila remove e envia TirarDaFila e restaura se falhar`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"tudo","fila":$filaJson,"eventos":[]}"""))
        aguardar { repo.fila.value.size == 2 }
        ponte.aoComando = { q ->
            assertEquals(listOf(15L), repo.fila.value.map { it.id })
            ponte.recebidas.emit(cmdResp(q.requestUuid, true))
        }
        repo.tirarDaFila(conv, 12L)
        val cmd = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaCmd>().last()
        assertEquals(AcaoConversaWire.TirarDaFila(12L), cmd.acao)
        assertEquals(listOf(15L), repo.fila.value.map { it.id })

        ponte.aoComando = { q -> ponte.recebidas.emit(cmdResp(q.requestUuid, false)) }
        repo.tirarDaFila(conv, 15L)
        assertEquals(listOf(15L), repo.fila.value.map { it.id })

        // id otimista (<= 0) é ignorado: nada vai ao PC
        val antes = ponte.enviadas.size
        repo.tirarDaFila(conv, -1L)
        assertEquals(antes, ponte.enviadas.size)
    }

    @Test
    fun `segundo tudo apos reconexao nao apaga eventos anteriores ja carregados`() = comRepo { repo, ponte ->
        // janela já carregada (como depois de carregarAnteriores): seq 0..3, começo real da conversa
        ponte.recebidas.emit(
            quadro(
                """{"op":"tudo","tem_mais":false,"primeiro_seq":0,"eventos":[
                {"seq":0,"tipo":"usuario","texto":"a"},{"seq":1,"tipo":"texto","agente":"claude","texto":"r1"},
                {"seq":2,"tipo":"usuario","texto":"b"},{"seq":3,"tipo":"texto","agente":"claude","texto":"r2"}]}"""
            )
        )
        aguardar { repo.eventos.value.size == 4 }
        // reconexão: o snapshot novo só traz a última página (seq 2..4) e diz que há mais antes
        ponte.recebidas.emit(
            quadro(
                """{"op":"tudo","tem_mais":true,"primeiro_seq":2,"eventos":[
                {"seq":2,"tipo":"usuario","texto":"b"},{"seq":3,"tipo":"texto","agente":"claude","texto":"r2"},
                {"seq":4,"tipo":"usuario","texto":"c"}]}"""
            )
        )
        aguardar { repo.eventos.value.any { it.texto == "c" } }
        val textos = repo.eventos.value.map { it.texto }
        assertTrue(textos.toString(), textos.contains("a") && textos.contains("r1") && textos.contains("b"))
        assertEquals(listOf(0L, 1L, 2L, 3L, 4L), repo.eventos.value.map { it.evento })
        // o cursor já carregado (mais antigo) continua valendo
        assertFalse(repo.temMaisAnteriores.value)
    }

    // ---- aba Tarefas ao vivo: plano, esperas e equipe ----

    private val estadoComEspera =
        """{"conversa":{"estado":{"plano":{"itens":[
            {"texto":"Ler código","estado":"feito"},{"texto":"Editar","estado":"fazendo"},{"texto":"Testar","estado":"pendente"},{"texto":"  "}]},
          "esperas":[{"o_que":"CI do GitHub Actions","vigiado":true,"fim":null,"detalhe":null}]}}}"""

    @Test
    fun `tudo e meta com estado plano e esperas atualizam plano e tarefas`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"tudo","eventos":[],${estadoComEspera.trim().removeSurrounding("{", "}")}}"""))
        aguardar { repo.tarefas.value.isNotEmpty() }
        assertEquals(listOf("Ler código", "Editar", "Testar"), repo.plano.value.map { it.titulo })
        assertEquals(listOf(true, false, false), repo.plano.value.map { it.concluido })
        assertTrue(repo.plano.value[1].atual)
        val espera = repo.tarefas.value.single()
        assertEquals("CI do GitHub Actions", espera.titulo)
        assertEquals("Vigia automático", espera.responsavel)
        assertEquals("Acompanhando CI", espera.agora)
        assertTrue(espera.vigiado)
        assertTrue(espera.ehEsperaDeFora)
        assertEquals("esperando", espera.estado)
        assertTrue(espera.esperaExterna)
        assertFalse(espera.concluida)

        // meta mínimo, sem conversa.estado, não apaga nada
        ponte.recebidas.emit(quadro("""{"op":"meta","trabalhando":true}"""))
        aguardar { repo.emResposta.value == conv }
        assertEquals(3, repo.plano.value.size)
        assertEquals(1, repo.tarefas.value.size)

        // meta fecha a espera
        ponte.recebidas.emit(
            quadro(
                """{"op":"meta","conversa":{"estado":{"esperas":[{"o_que":"CI do GitHub Actions","vigiado":true,"fim":"ok","detalhe":"CI verde"}]}}}"""
            )
        )
        aguardar { repo.tarefas.value.single().concluida }
        assertEquals("CI verde", repo.tarefas.value.single().agora)
        assertEquals("ok", repo.tarefas.value.single().estado)
        assertEquals(3, repo.plano.value.size)
    }

    @Test
    fun `delta equipe atualiza tarefas preservando esperas abertas`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"tudo","eventos":[],${estadoComEspera.trim().removeSurrounding("{", "}")}}"""))
        aguardar { repo.tarefas.value.size == 1 }
        ponte.recebidas.emit(
            quadro(
                """{"op":"equipe","equipe":[
                {"tarefa":"Revisar","modelo":"sonnet","estado":"rodando"},
                {"tarefa":"Aguardar deploy","agente":"codex","estado":"esperando"},
                {"titulo":"Feita","estado":"pronta"}]}"""
            )
        )
        aguardar { repo.tarefas.value.size == 4 }
        val t = repo.tarefas.value
        // ativas por estado (esperando, rodando), depois as concluídas
        assertEquals(listOf("CI do GitHub Actions", "Aguardar deploy", "Revisar", "Feita"), t.map { it.titulo })
        assertEquals("sonnet", t[2].responsavel)
        assertFalse(t[2].esperaExterna)
        assertTrue(t[1].esperaExterna)
        assertEquals("Codex", t[1].responsavel)
        assertTrue(t[3].concluida)
        assertEquals("Agente", t[3].responsavel)
        // não concluídas primeiro
        assertEquals(listOf(false, false, false, true), t.map { it.concluida })
    }

    @Test
    fun `atualizarPlano nao apaga esperas vindas do streaming`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro("""{"op":"tudo","eventos":[],${estadoComEspera.trim().removeSurrounding("{", "}")}}"""))
        aguardar { repo.tarefas.value.size == 1 }
        ponte.respostaPlano = { q ->
            QuadroRpc.ConversaPlanoResp(
                q.requestUuid,
                true,
                emptyList(),
                listOf(
                    br.com.atelier.companion.data.wire.TarefaOrquestradorWire("Agente X", "opus", false, false)
                ),
            )
        }
        repo.atualizarPlano(conv)
        assertEquals(listOf("CI do GitHub Actions", "Agente X"), repo.tarefas.value.map { it.titulo })
        // plano do servidor vazio não apaga o plano do streaming
        assertEquals(3, repo.plano.value.size)
    }

    // ---- aba Tarefas: campos ricos, ordem e proteção do streaming ----

    @Test
    fun `estado na raiz do quadro, como o desktop manda no tudo e no meta, atualiza plano e esperas ao vivo`() =
        comRepo { repo, ponte ->
            // Quadro::resumo() põe "estado" na RAIZ, fora de "conversa" (core/src/conversa/mod.rs).
            ponte.recebidas.emit(
                quadro(
                    """{"op":"tudo","conversa":{"id":43,"titulo":"Conversa 43","mandatario_geracao":1},
                    "estado":{"plano":{"itens":[
                        {"texto":"Ler código","estado":"feito"},{"texto":"Editar","estado":"fazendo"},{"texto":"Testar","estado":"pendente"}]},
                      "esperas":[{"o_que":"CI do GitHub Actions","vigiado":true,"fim":null,"detalhe":null}]},
                    "trabalhando":true,"iniciando":false,"fila":[],"equipe":[],"pendencias":[],"eventos":[]}"""
                )
            )
            aguardar { repo.tarefas.value.isNotEmpty() }
            assertEquals(listOf("Ler código", "Editar", "Testar"), repo.plano.value.map { it.titulo })
            assertEquals(listOf(true, false, false), repo.plano.value.map { it.concluido })
            assertTrue(repo.plano.value[1].atual)
            val espera = repo.tarefas.value.single()
            assertEquals("CI do GitHub Actions", espera.titulo)
            assertEquals("Acompanhando CI", espera.agora)
            assertEquals("esperando", espera.estado)
            assertFalse(espera.concluida)

            // delta meta com "estado" na raiz: plano avança e a espera fecha
            ponte.recebidas.emit(
                quadro(
                    """{"op":"meta","conversa":{"id":43,"mandatario_geracao":1},
                    "estado":{"plano":{"itens":[
                        {"texto":"Ler código","estado":"feito"},{"texto":"Editar","estado":"feito"},{"texto":"Testar","estado":"fazendo"}]},
                      "esperas":[{"o_que":"CI do GitHub Actions","vigiado":true,"fim":"ok","detalhe":"CI verde"}]},
                    "trabalhando":true,"fila":[],"equipe":[]}"""
                )
            )
            aguardar { repo.tarefas.value.single().concluida }
            assertEquals(listOf(true, true, false), repo.plano.value.map { it.concluido })
            assertTrue(repo.plano.value[2].atual)
            assertEquals("CI verde", repo.tarefas.value.single().agora)
            assertEquals("ok", repo.tarefas.value.single().estado)
            assertEquals(3, repo.plano.value.size)
        }

    private val equipeRica =
        """{"op":"equipe","equipe":[
          {"id":1,"tarefa":"Primeira feita","agente":"codex","modelo":"GPT 5","estado":"pronta",
           "resultado":"Tudo certo","comecou_em":"2026-12-22T10:00:00-03:00","terminou_em":"2026-12-22T10:05:00-03:00"},
          {"id":2,"tarefa":"Segunda falhou","agente":"claude-code","modelo":"Sonnet 5.5","estado":"falhou",
           "motivo":"Escolhido pelo custo","comecou_em":"2026-12-22T10:10:00-03:00","terminou_em":"2026-12-22T10:12:00-03:00"},
          {"id":3,"tarefa":"Na fila","agente":"antigravity","modelo":"Gemini 3","estado":"fila","motivo_fila":"pasta"},
          {"id":4,"tarefa":"Rodando agora","agente":"claude-code","modelo":"Opus 5.5","estado":"rodando",
           "agora":"cargo test","esforco":"high","esforco_aplicado":"medium","comecou_em":"2026-12-22T10:20:00-03:00"},
          {"id":5,"tarefa":"Pedindo","agente":"gemini-cli","modelo":"","estado":"esperando",
           "agora":"lendo","espera":{"evento":9,"titulo":"rm -rf build","opcoes":[]}}]}"""

    @Test
    fun `equipe le todos os campos ricos do desktop`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro(equipeRica))
        aguardar { repo.tarefas.value.size == 5 }
        val por = repo.tarefas.value.associateBy { it.titulo }

        val rodando = por.getValue("Rodando agora")
        assertEquals("claude-code", rodando.agente)
        assertEquals("Opus 5.5", rodando.responsavel)
        assertEquals("rodando", rodando.estado)
        assertEquals("cargo test", rodando.agora)
        assertEquals("medium", rodando.esforco) // esforco_aplicado vence
        assertEquals("2026-12-22T10:20:00-03:00", rodando.inicioEm)
        assertNull(rodando.fimEm)
        assertFalse(rodando.concluida)
        assertFalse(rodando.ehEsperaDeFora)

        val fila = por.getValue("Na fila")
        assertEquals("fila", fila.estado)
        assertEquals("pasta", fila.motivoFila)
        assertEquals("antigravity", fila.agente)

        val pede = por.getValue("Pedindo")
        assertEquals("esperando", pede.estado)
        assertTrue(pede.esperaExterna)
        assertEquals("Gemini", pede.responsavel) // sem modelo: nome do agente
        assertEquals("Pede permissão: rm -rf build", pede.agora)

        val feita = por.getValue("Primeira feita")
        assertTrue(feita.concluida)
        assertEquals("Tudo certo", feita.detalhe)
        assertEquals("2026-12-22T10:05:00-03:00", feita.fimEm)

        val falhou = por.getValue("Segunda falhou")
        assertTrue(falhou.concluida)
        assertEquals("falhou", falhou.estado)
        assertEquals("Escolhido pelo custo", falhou.detalhe) // sem resultado: motivo
    }

    @Test
    fun `ordem ativas primeiro e concluidas da mais recente para a mais antiga`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro(equipeRica))
        aguardar { repo.tarefas.value.size == 5 }
        assertEquals(
            listOf("Pedindo", "Rodando agora", "Na fila", "Segunda falhou", "Primeira feita"),
            repo.tarefas.value.map { it.titulo },
        )
    }

    @Test
    fun `esperas leem os campos ricos e as concluidas ficam da mais recente para a mais antiga`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(
            quadro(
                """{"op":"meta","conversa":{"estado":{"esperas":[
                {"o_que":"CI antigo","vigiado":true,"fim":"falhou","detalhe":"teste quebrou","desde":"2026-12-22T09:00:00-03:00","terminou_em":"2026-12-22T09:10:00-03:00","link":"https://github.com/x/y/actions/runs/1"},
                {"o_que":"CI novo","vigiado":true,"fim":"ok","desde":"2026-12-22T09:30:00-03:00","terminou_em":"2026-12-22T09:40:00-03:00"},
                {"o_que":"Deploy manual","vigiado":false,"fim":null,"desde":"2026-12-22T09:50:00-03:00"},
                {"o_que":"Vigiando PR","vigiado":true,"fim":null,"detalhe":"2 de 3 jobs","desde":"2026-12-22T09:55:00-03:00","link":"https://github.com/x/y/pull/2"}]}}}"""
            )
        )
        aguardar { repo.tarefas.value.size == 4 }
        val t = repo.tarefas.value
        assertEquals(listOf("Deploy manual", "Vigiando PR", "CI novo", "CI antigo"), t.map { it.titulo })
        assertTrue(t.all { it.ehEsperaDeFora && it.esperaExterna })

        val manual = t[0]
        assertFalse(manual.vigiado)
        assertEquals("Espera externa", manual.responsavel)
        assertNull(manual.agora)
        assertEquals("esperando", manual.estado)
        assertEquals("2026-12-22T09:50:00-03:00", manual.inicioEm)

        val vigia = t[1]
        assertTrue(vigia.vigiado)
        assertEquals("Vigia automático", vigia.responsavel)
        assertEquals("2 de 3 jobs", vigia.agora)
        assertEquals("https://github.com/x/y/pull/2", vigia.link)

        val velho = t[3]
        assertTrue(velho.concluida)
        assertEquals("falhou", velho.estado)
        assertEquals("teste quebrou", velho.detalhe)
        assertEquals("2026-12-22T09:10:00-03:00", velho.fimEm)
        assertEquals("ok", t[2].estado)
    }

    @Test
    fun `atualizarPlano nao sobrescreve equipe rica vinda do streaming`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro(equipeRica))
        aguardar { repo.tarefas.value.size == 5 }
        ponte.respostaPlano = { q ->
            QuadroRpc.ConversaPlanoResp(
                q.requestUuid,
                true,
                emptyList(),
                listOf(br.com.atelier.companion.data.wire.TarefaOrquestradorWire("Pobre", "x")),
            )
        }
        repo.atualizarPlano(conv)
        assertEquals(5, repo.tarefas.value.size)
        assertEquals("claude-code", repo.tarefas.value.first { it.titulo == "Rodando agora" }.agente)
        assertTrue(repo.tarefas.value.none { it.titulo == "Pobre" })
    }

    @Test
    fun `reconectar reabre o caminho para o plano preencher a equipe`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro(equipeRica))
        aguardar { repo.tarefas.value.size == 5 }
        repo.reconectar()
        aguardar { repo.tarefas.value.isEmpty() }
        ponte.respostaPlano = { q ->
            QuadroRpc.ConversaPlanoResp(
                q.requestUuid,
                true,
                emptyList(),
                listOf(br.com.atelier.companion.data.wire.TarefaOrquestradorWire("Do plano", "opus")),
            )
        }
        repo.atualizarPlano(conv)
        assertEquals(listOf("Do plano"), repo.tarefas.value.map { it.titulo })
    }

    // ---- push `companion_estado_rede` (Workspaces, somente leitura, PCs e tema ao vivo) ----

    private fun estadoRede(
        workspaces: List<String>,
        somenteLeitura: Boolean = false,
        pares: String = "[]",
        tema: String? = null,
    ) =
        buildString {
            append("""{"tipo":"companion_estado_rede","bancadas_autorizadas":[""")
            append(workspaces.joinToString(",") { "\"$it\"" })
            append("""],"somente_leitura":$somenteLeitura,"pares_rede":$pares""")
            if (tema != null) append(""","tema_ativo":"$tema"""")
            append("}")
        }

    private fun Ponte.enviadasDe(bloco: (QuadroRpc) -> Boolean) = enviadas.count(bloco)

    @Test
    fun `push libera o primeiro Workspace ao vivo sem reconectar`() =
        comRepo(workspace = "", hello = emptyList()) { repo, ponte ->
            // Recém-pareado por ingresso direto: conectado, sem Workspace, sem erro e sem pedir conversas.
            assertNotNull(repo.conexao.value)
            assertNull(repo.workspaceAtivo.value)
            assertEquals(emptyList<String>(), repo.workspacesAutorizados.value)
            assertFalse(repo.carregandoConversas.value)
            assertNull(repo.ultimoErroRpc.value)
            assertEquals(0, ponte.enviadasDe { it is QuadroRpc.ConversaListarReq })

            ponte.recebidas.emit(
                estadoRede(
                    listOf("banc-9"),
                    somenteLeitura = true,
                    pares =
                        """[{"device_id":"dev-arch","nome":"Arch","enderecos":["10.0.0.2:7478"],"online":true,
                            "escopos":["banc-9"],"local":true},
                           {"device_id":"dev-nb","nome":"Notebook","enderecos":[],"online":false,"escopos":[]}]""",
                    tema = "nord",
                )
            )
            aguardar { repo.workspaceAtivo.value == "banc-9" }
            assertEquals(listOf("banc-9"), repo.workspacesAutorizados.value)
            assertTrue(repo.somenteLeitura.value)
            assertEquals(listOf("dev-arch", "dev-nb"), repo.paresRede.value.map { it.deviceId })
            assertTrue(repo.paresRede.value.first().atual)
            assertFalse(repo.paresRede.value.last().online)
            assertEquals(Tema.NORD, repo.temaDesktop.value)
            // Conversas e Swarm do Workspace novo são pedidos na hora, na mesma conexão.
            aguardar {
                ponte.enviadas.any { it is QuadroRpc.ConversaListarReq && it.workspaceId == "banc-9" } &&
                    ponte.enviadas.any { it is QuadroRpc.SwarmCanaisListarReq && it.workspaceId == "banc-9" } &&
                    ponte.enviadas.any { it is QuadroRpc.SinalAtencaoAssinar && it.workspaceId == "banc-9" }
            }
            assertEquals(1, ponte.enviadasDe { it is QuadroRpc.CompanionHello })
        }

    @Test
    fun `push com o Workspace ativo ainda autorizado atualiza as conversas quando somente leitura muda`() =
        comRepo { repo, ponte ->
            assertFalse(repo.somenteLeitura.value)
            assertEquals(1, ponte.enviadasDe { it is QuadroRpc.ConversaListarReq })
            // Só PC/endereço mudou: nada a recarregar.
            ponte.recebidas.emit(estadoRede(listOf("banc-1")))
            delay(150)
            assertEquals(1, ponte.enviadasDe { it is QuadroRpc.ConversaListarReq })

            ponte.recebidas.emit(estadoRede(listOf("banc-1"), somenteLeitura = true))
            aguardar { repo.somenteLeitura.value }
            aguardar { ponte.enviadasDe { it is QuadroRpc.ConversaListarReq } == 2 }
            assertEquals("banc-1", repo.workspaceAtivo.value)
        }

    @Test
    fun `push que remove o Workspace ativo escolhe outro e depois cai em Aguardando`() =
        comRepo(hello = listOf("banc-1", "banc-2")) { repo, ponte ->
            ponte.recebidas.emit(quadro(snapshot))
            aguardar { repo.eventos.value.isNotEmpty() }
            assertEquals("banc-1", repo.workspaceAtivo.value)

            ponte.recebidas.emit(estadoRede(listOf("banc-2")))
            aguardar { repo.workspaceAtivo.value == "banc-2" }
            // O fio do Workspace que saiu some; o novo é carregado.
            assertTrue(repo.eventos.value.isEmpty())
            assertNull(repo.emResposta.value)
            aguardar {
                ponte.enviadas.any { it is QuadroRpc.ConversaListarReq && it.workspaceId == "banc-2" }
            }

            ponte.recebidas.emit(estadoRede(emptyList()))
            aguardar { repo.workspaceAtivo.value == null }
            assertEquals(emptyList<String>(), repo.workspacesAutorizados.value)
            assertTrue(repo.conversas.value.isEmpty())
            assertNotNull(repo.conexao.value)
        }

    @Test
    fun `selecionarWorkspace limpa fio e fila, carrega o novo e ignora ids nao liberados`() =
        comRepo(hello = listOf("banc-1", "banc-2")) { repo, ponte ->
            ponte.recebidas.emit(quadro(snapshot))
            aguardar { repo.eventos.value.isNotEmpty() }
            assertEquals(conv, repo.emResposta.value)

            repo.selecionarWorkspace("banc-x")
            assertEquals("banc-1", repo.workspaceAtivo.value)

            repo.selecionarWorkspace("banc-2")
            assertEquals("banc-2", repo.workspaceAtivo.value)
            assertTrue(repo.eventos.value.isEmpty())
            assertNull(repo.emResposta.value)
            assertTrue(repo.fila.value.isEmpty())
            assertTrue(repo.plano.value.isEmpty())
            assertTrue(ponte.enviadas.any { it is QuadroRpc.ConversaListarReq && it.workspaceId == "banc-2" })
            assertTrue(ponte.enviadas.any { it is QuadroRpc.SwarmCanaisListarReq && it.workspaceId == "banc-2" })
        }
    @Test
    fun `trocar de PC no mesmo Workspace reinicia o cursor e aceita a primeira pendencia`() =
        comRepo { repo, ponte ->
            suspend fun sinal(cursor: Long, titulo: String) {
                val quadro = QuadroRpc.SinalAtencao(
                    cursor, "evento-compartilhado", "banc-1", TipoPendencia.PERMISSAO, conv, titulo,
                )
                ponte.recebidas.emit(CodecQuadrosRpc.serializar(quadro))
            }
            ponte.recebidas.emit(quadro(snapshot))
            aguardar { repo.eventos.value.isNotEmpty() }
            sinal(42L, "Pendência do PC-A")
            aguardar { repo.cursorAtencao.value == 42L }

            repo.conectarNoPc("pc-b")
            assertEquals("pc-b", repo.conexao.value?.mandatario?.deviceId)
            assertEquals("banc-1", repo.workspaceAtivo.value)
            assertEquals(0L, repo.cursorAtencao.value)
            assertTrue(repo.eventos.value.isEmpty())
            assertTrue(repo.pendencias.value.isEmpty())
            val assinatura = ponte.enviadas.filterIsInstance<QuadroRpc.SinalAtencaoAssinar>().last()
            assertEquals("banc-1", assinatura.workspaceId)
            assertEquals(0L, assinatura.aposCursor)

            sinal(1L, "Pendência do PC-B")
            aguardar { ponte.enviadas.any { it is QuadroRpc.SinalAtencaoAck && it.cursor == 1L } }
            assertEquals(1L, repo.cursorAtencao.value)
            assertEquals("Pendência do PC-B", repo.pendencias.value.single().titulo)
        }

    @Test
    fun `quadros atrasados nao restauram o fio apos trocar de Workspace`() =
        comRepo(hello = listOf("banc-1", "banc-2")) { repo, ponte ->
            repo.selecionarWorkspace("banc-2")
            assertNull(repo.conversaAtiva.value)

            ponte.recebidas.emit(quadro(snapshot))
            ponte.recebidas.emit(quadro(snapshot, workspace = "banc-2"))
            // O ack comprova que a escuta já tratou ambos os quadros anteriores.
            val sinal = QuadroRpc.SinalAtencao(1L, "verificar", "banc-2", TipoPendencia.PERMISSAO, conv, "")
            ponte.recebidas.emit(CodecQuadrosRpc.serializar(sinal))
            aguardar { ponte.enviadas.any { it is QuadroRpc.SinalAtencaoAck && it.workspaceId == "banc-2" } }
            assertTrue(repo.eventos.value.isEmpty())
            assertTrue(repo.fila.value.isEmpty())
            assertTrue(repo.plano.value.isEmpty())

            // Mesmo UUID em ambos os Workspaces. Só entram dados do Workspace ativo.
            repo.assinarConversa(conv)
            ponte.recebidas.emit(quadro(snapshot, workspace = "banc-2"))
            aguardar { repo.eventos.value.isNotEmpty() }
            val eventos = repo.eventos.value
            ponte.recebidas.emit(quadro("""{"op":"limpar"}"""))
            ponte.recebidas.emit(CodecQuadrosRpc.serializar(sinal.copy(cursor = 2L)))
            aguardar { ponte.enviadas.any { it is QuadroRpc.SinalAtencaoAck && it.cursor == 2L } }
            assertEquals(eventos, repo.eventos.value)
        }

    // ---- SinalAtencao de pergunta sem opções × cartão completo do fio ----

    private suspend fun sinalDePergunta(ponte: Ponte, cursor: Long, evento: Int, opcoesJson: String = "[]") {
        val payload = """{"evento":$evento,"titulo":"Sobe a versão?","opcoes":$opcoesJson}"""
        val q = QuadroRpc.SinalAtencao(
            cursor, "pergunta-$cursor", "banc-1", TipoPendencia.PERGUNTA, conv, "Sobe a versão?", payloadJson = payload,
        )
        ponte.recebidas.emit(CodecQuadrosRpc.serializar(q))
        aguardar { ponte.enviadas.any { it is QuadroRpc.SinalAtencaoAck && it.cursor == cursor } }
    }

    @Test
    fun `sinal sem opcoes nao apaga as opcoes do cartao que o fio ja trouxe`() = comRepo { repo, ponte ->
        ponte.recebidas.emit(quadro(snapshot))
        aguardar { repo.pergunta.value.conversa == conv }
        val doFio = repo.pergunta.value
        assertEquals(listOf("Sim", "Não"), doFio.opcoes)

        sinalDePergunta(ponte, 1L, doFio.evento.toInt())

        assertEquals(listOf("Sim", "Não"), repo.pergunta.value.opcoes)
        assertFalse(repo.pergunta.value.textoLivre)
        assertEquals(listOf("Sim", "Não"), repo.pendencias.value.single().pergunta!!.opcoes)
    }

    @Test
    fun `fio lido depois enriquece o cartao e a pendencia vindos do sinal sem opcoes`() = comRepo { repo, ponte ->
        // o sinal chega antes do fio: cartão pobre (só texto livre)
        sinalDePergunta(ponte, 1L, 9)
        assertTrue(repo.pergunta.value.opcoes.isEmpty())
        assertTrue(repo.pendencias.value.single().pergunta!!.opcoes.isEmpty())

        ponte.recebidas.emit(quadro(snapshot))
        aguardar { repo.pergunta.value.opcoes.isNotEmpty() }

        assertEquals(listOf("Sim", "Não"), repo.pergunta.value.opcoes)
        assertFalse(repo.pergunta.value.textoLivre)
        aguardar { repo.pendencias.value.single().pergunta!!.opcoes.isNotEmpty() }
        assertEquals(listOf("Sim", "Não"), repo.pendencias.value.single().pergunta!!.opcoes)
    }

    @Test
    fun `sinal com opcoes continua valendo`() = comRepo { repo, ponte ->
        sinalDePergunta(ponte, 1L, 3, """["A","B"]""")
        assertEquals(listOf("A", "B"), repo.pergunta.value.opcoes)
        assertEquals(listOf("A", "B"), repo.pendencias.value.single().pergunta!!.opcoes)
    }
}
