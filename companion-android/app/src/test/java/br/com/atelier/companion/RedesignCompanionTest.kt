package br.com.atelier.companion

import br.com.atelier.companion.data.wire.*
import br.com.atelier.companion.model.*
import br.com.atelier.companion.ui.screens.dataCurta
import java.time.ZonedDateTime
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RedesignCompanionTest {
    private fun json(q: QuadroRpc) = JSONObject(CodecQuadrosRpc.serializar(q))

    @Test fun solicitaMesasV2MantendoEscopoCongelado() {
        val pedido = json(QuadroRpc.CompanionMesasListarReq("r", "w"))
        assertEquals("w", pedido.getString("bancada_id"))
        assertEquals(2, pedido.getInt("versao"))
    }

    @Test fun nomesNoHelloPushEParesSemExibirIdsLegados() {
        val campos = """"bancadas_autorizadas":["abc","def"],"escopos_detalhe":[{"id":"abc","nome":"Atelier"}],
            "pares_rede":[{"device_id":"pc","escopos_detalhe":[{"id":"def","nome":"Trabalho"}]}]"""
        val hello = CodecQuadrosRpc.desserializar("""{"tipo":"companion_hello_resp","ok":true,
            "mandatario_device_id":"pc","mandatario_nome":"Arch","rota":"LAN","vigencia_ate":123,$campos}""") as QuadroRpc.CompanionHelloResp
        val push = CodecQuadrosRpc.desserializar("""{"tipo":"companion_estado_rede",$campos}""") as QuadroRpc.CompanionEstadoRede
        assertEquals(hello.escoposDetalhe, push.escoposDetalhe)
        assertEquals("Trabalho", push.paresRede.single().escoposDetalhe.single().nome)
        assertEquals("Atelier", rotuloWorkspace("abc", hello.workspacesAutorizados, hello.escoposDetalhe))
        assertEquals("Workspace 2", rotuloWorkspace("def", hello.workspacesAutorizados))
    }

    @Test fun documentoNaGeralEOrdemDasAbasDaFoto() {
        val resp = CodecQuadrosRpc.desserializar("""{"tipo":"companion_mesas_listar_resp","request_uuid":"r","ok":true,
            "mesas":[{"chave":"geral","titulo":"Geral","abas_fonte":"ultima_foto","abas_em":"2026-12-01T10:00:00Z",
            "conversas_ligadas":["c"],"terminais":["t"],"abas":[
            {"tipo":"Documento","aba_id":"d","ref_id":"antigo","doc_codigo":"42"},
            {"tipo":"Conversa","ativa":true,"conversa_uuid":"c","agente":"codex","em_andamento":true,"pendencias":2},
            {"tipo":"Terminal","terminal_id":"t"},{"tipo":"Visao","ref_id":"v"}]}]}""") as QuadroRpc.CompanionMesasListarResp
        val mesa = resp.mesas.single().paraModelo()
        assertNull(mesa.documentoCodigo)
        assertEquals("ultima_foto", mesa.abasFonte)
        assertEquals("42", mesa.selecionarAba("d")?.referencia)
        assertEquals("c", mesa.selecionarAba(null)?.referencia)
        assertEquals(listOf("42", "c", "t", "v"), mesa.abas.map { it.referencia })
        assertEquals("legado", AbaMesa("documento", "", "legado").referencia)
        assertNull(mesa.copy(abas = emptyList()).selecionarAba(null))
    }

    @Test fun abertasIncluemGeralEGuardadasExcluemArquivadas() {
        val (abertas, guardadas) = listOf(
            MesaResumo("geral","Geral"), MesaResumo("b","Projeto", aberta = true),
            MesaResumo("c","Outra"), MesaResumo("d","Antiga", arquivada = true),
        ).separarBancadas()
        assertEquals(listOf("geral", "b"), abertas.map { it.chave })
        assertEquals("c", guardadas.single().chave)
    }

    @Test fun catalogoPaginadoComVisoes() {
        val req = json(QuadroRpc.CompanionDocumentosListarReq("r","w","#4","4294967297",true,30,0))
        assertEquals("companion_documentos_listar", req.getString("tipo"))
        assertEquals("w", req.getString("bancada_id"))
        assertTrue(req.getBoolean("somente_favoritos"))
        assertEquals(4294967297L, req.get("visao_id"))
        assertFalse(json(QuadroRpc.CompanionDocumentosListarReq("r", "w", visaoId = "Nota")).has("visao_id"))
        val falha = CodecQuadrosRpc.desserializar("""{"tipo":"companion_documentos_listar_resp",
            "request_uuid":"r","bancada_id":"w","ok":false,"erro":"visão ausente"}""") as QuadroRpc.CompanionDocumentosListarResp
        assertFalse(falha.ok)
        assertEquals("visão ausente", falha.erro)
        val resp = CodecQuadrosRpc.desserializar("""{"tipo":"companion_documentos_listar_resp",
            "request_uuid":"r","bancada_id":"w","visoes":[{"id":"v","nome":"Notas","contagem":3}],
            "documentos":[{"codigo":"4","titulo":"Ata","tipo_doc":"Nota","favorito":true,
            "mesa_chave":"b","tem_mesa_aberta":true}],"proximo_deslocamento":1}""") as QuadroRpc.CompanionDocumentosListarResp
        assertTrue(resp.ok)
        assertEquals("Notas", resp.visoes.single().nome)
        assertEquals("Ata", resp.documentos.single().titulo)
        assertEquals(1, resp.proximoDeslocamento)
        assertEquals(resp, CodecQuadrosRpc.desserializar(json(resp).toString()))
    }

    @Test fun terminalEncerradoNaoReaproveitaReferenciaAntiga() {
        val resp = CodecQuadrosRpc.desserializar("""{"tipo":"companion_mesas_listar_resp","request_uuid":"r","ok":true,
            "mesas":[{"chave":"geral","titulo":"Geral","abas_fonte":"ultima_foto","abas":[
            {"tipo":"terminal","titulo":"bash","ref_id":"pty-antigo","terminal_id":null}]}]}""") as QuadroRpc.CompanionMesasListarResp
        val aba = resp.mesas.single().paraModelo().abas.single()
        assertNull(aba.terminalId)
        assertNull(aba.referencia)
    }

    @Test fun datasDeConversaEFotoNoFusoLocal() {
        val agora = ZonedDateTime.parse("2026-12-23T17:00:00-03:00")
        assertEquals("14:32", dataCurta("2026-12-23 14:32:10", agora = agora))
        assertEquals("14:32", dataCurta("2026-12-23T17:32:10Z", agora = agora))
        assertEquals("Ontem", dataCurta("2026-12-23T01:32:10Z", agora = agora))
        assertEquals("18 dez", dataCurta("2026-12-18", agora = agora))
        assertEquals("22 dez às 22:32", dataCurta("2026-12-23T01:32:10Z", true, agora))
        assertEquals("Hoje", dataCurta("Hoje", agora = agora))
    }

    @Test fun historicoOpcionalPreservaListagemAoVivo() {
        assertFalse(json(QuadroRpc.ConversaListarReq("r","w")).has("incluir_historico"))
        val req = json(QuadroRpc.ConversaListarReq("r","w",true,"ata"))
        assertTrue(req.getBoolean("incluir_historico"))
        assertEquals("ata", req.getString("busca"))
        val resp = CodecQuadrosRpc.desserializar("""{"tipo":"conversa_listar_resp","request_uuid":"r","ok":true,
            "conversas":[{"conversa_uuid":"c","titulo":"Ata","mandatario_device_id":"pc","mesa_titulo":"Geral",
            "atualizada_em":"2026-11-10","em_aba":false,"sessao_ligada":false}]}""") as QuadroRpc.ConversaListarResp
        val chat = resp.conversas.single().paraModelo()
        assertEquals(false, chat.emAba)
        assertEquals(false, chat.sessaoLigada)
        assertEquals("Geral", chat.mesaTitulo)
        assertEquals("2026-11-10", chat.atualizadaEm)
    }
}
