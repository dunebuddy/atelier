package br.com.atelier.companion

import br.com.atelier.companion.data.wire.ParRedeWire
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.platform.network.ResultadoIngresso
import br.com.atelier.companion.platform.network.BackoffReconexao
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.EstadoPareamento
import br.com.atelier.companion.platform.network.GerenciadorTransporte
import br.com.atelier.companion.platform.network.PonteTransporteUniFfi
import br.com.atelier.companion.platform.network.ResultadoPareamento
import br.com.atelier.companion.platform.network.RotaRede
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Orquestração do modo real de ponta a ponta (ponte + repositório RPC) sobre um nativo falso. */
class GerenciadorTransporteTest {
    private val nativo = NativoFalso()
    private val cifra = CifraFalsa()
    private val armazem = ArmazemMemoria()
    private val cofre = CofreEstadoTransporte(cifra, armazem)
    private val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val salvos = mutableListOf<Pair<String, ByteArray>>()

    @After fun fechar() = escopo.cancel()

    private fun backoffRapido() = BackoffReconexao(baseMs = 20, tetoMs = 20, fracaoJitter = 0.0)

    private fun gerenciador(ativarReconexao: Boolean = false) =
        GerenciadorTransporte(
            cofre = cofre,
            nomeDispositivo = "Pixel 7",
            criarNativo = { nativo },
            criarPonte = { n ->
                PonteTransporteUniFfi(
                    n,
                    cofre,
                    "Pixel 7",
                    esperaEscutaMs = 20,
                    pausaAposErroMs = 5,
                    salvarArquivo = { c, d -> salvos += c to d },
                )
            },
            criarRepositorio = { ponte, deviceId ->
                RpcCompanionRepository(
                    ponte, escopo, "", deviceId, timeoutMs = 3_000,
                    backoffReconexao = if (ativarReconexao) backoffRapido() else BackoffReconexao(),
                    backoffAutenticacaoRecusada = if (ativarReconexao) backoffRapido() else BackoffReconexao(),
                )
            },
            escopo = escopo.takeIf { ativarReconexao },
            backoffColdStart = backoffRapido(),
            backoffAutenticacaoRecusada = backoffRapido(),
        )

    @Test
    fun `parear de verdade troca para o repositorio ao vivo e descobre o workspace`() = runBlocking {
        val g = gerenciador()
        assertNull(g.repositorio.value)
        val r = g.parear("""{"v":1}""")
        assertEquals(ResultadoPareamento.Sucesso, r)
        val repo = g.repositorio.value
        assertNotNull(repo)
        assertEquals("PC do Paulo", repo!!.conexao.value?.mandatario?.nome)
        assertEquals("celular-1", cofre.lerDeviceId())
        assertEquals(EstadoPareamento.Ocioso, g.estado.value)
        assertTrue(g.temPareamentoSalvo)
        // O hello saiu sem workspace (o QR não traz) e as chamadas seguintes usam a descoberta.
        assertTrue(nativo.enviados.first().contains("\"bancadas_solicitadas\":[]"))
        assertTrue(nativo.enviados.any { it.contains("\"bancada_id\":\"bancada-1\"") })
    }

    @Test
    fun `PC recusa - erro claro na tela e nada fica salvo`() = runBlocking {
        nativo.erroParear =
            ErroTransporte(CodigoErroTransporte.PAREAMENTO_RECUSADO, "recusado pelo PC")
        val g = gerenciador()
        val r = g.parear("""{"v":1}""")
        assertTrue(r is ResultadoPareamento.Falha)
        assertTrue((r as ResultadoPareamento.Falha).mensagem.contains("pareamento com a Rede Pessoal foi recusado"))
        assertEquals(EstadoPareamento.Erro(r.mensagem), g.estado.value)
        assertNull(g.repositorio.value)
        assertFalse(g.temPareamentoSalvo)
    }

    @Test
    fun `PC inacessivel - mensagem de rede e permanece na previa`() = runBlocking {
        nativo.erroParear = ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "x")
        val g = gerenciador()
        val r = g.parear("""{"v":1}""") as ResultadoPareamento.Falha
        assertTrue(r.mensagem.contains("conectar à Rede Pessoal"))
        assertNull(g.repositorio.value)
    }

    @Test
    fun `pareou mas conexao falhou - modo real continua com erro e reconecta depois`() = runBlocking {
        nativo.erroConectar = ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "x")
        val g = gerenciador()
        val r = g.parear("""{"v":1}""")
        assertTrue(r is ResultadoPareamento.Falha)
        assertNotNull(g.repositorio.value)
        assertTrue(g.temPareamentoSalvo)
        nativo.erroConectar = null
        assertEquals(ResultadoPareamento.Sucesso, g.reconectar())
        assertNotNull(g.repositorio.value!!.conexao.value)
    }

    @Test
    fun `estado salvo reabre em modo real e reconecta sozinho`() = runBlocking {
        val primeiro = gerenciador()
        primeiro.parear("""{"v":1}""")
        primeiro.repositorio.value!!.encerrar()
        nativo.conectado.set(false)
        // O mesmo nativo falso atende as duas sessões; deixa o último poll da escuta antiga acabar.
        delay(100)

        val reaberto = gerenciador()
        assertTrue(reaberto.temPareamentoSalvo)
        assertTrue(reaberto.restaurar())
        assertEquals("PC do Paulo", reaberto.repositorio.value!!.conexao.value?.mandatario?.nome)
    }

    @Test
    fun `restaurar sem pareamento nao faz nada`() = runBlocking {
        val g = gerenciador()
        assertFalse(g.restaurar())
        assertNull(g.repositorio.value)
        assertTrue(nativo.chamadasConectar.isEmpty())
    }

    @Test
    fun `restaurar com chave do Keystore perdida descarta o pareamento`() = runBlocking {
        gerenciador().parear("""{"v":1}""")
        cifra.chave = 0x22
        val g = gerenciador()
        assertFalse(g.restaurar())
        assertFalse(g.temPareamentoSalvo)
        assertTrue(armazem.blobs.isEmpty())
    }

    @Test
    fun `restaurar com PC fora do ar mantem o modo real e mostra o erro`() = runBlocking {
        gerenciador().parear("""{"v":1}""")
        nativo.conectado.set(false)
        nativo.erroConectar = ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "x")
        val g = gerenciador()
        assertTrue(g.restaurar())
        assertNotNull(g.repositorio.value)
        assertNull(g.repositorio.value!!.conexao.value)
        assertTrue(g.estado.value is EstadoPareamento.Erro)
    }

    @Test
    fun `revogacao em cold start avisa e impede novas tentativas automaticas`() = runBlocking {
        cofre.salvarDeviceId("celular-1")
        cofre.salvarEstado("""{"estado":"pareado"}""")
        nativo.erroConectar = ErroTransporte(CodigoErroTransporte.DISPOSITIVO_REVOGADO, "revogado")
        val g = gerenciador(ativarReconexao = true)

        assertTrue(g.restaurar())
        assertEquals(
            EstadoPareamento.Erro("Este celular foi revogado na Rede Pessoal. Despareie e pareie novamente na Rede Pessoal."),
            g.estado.value,
        )
        g.aoEntrarEmPrimeiroPlano()
        g.aoMudarRota(RotaRede.TAILSCALE)
        delay(120)
        assertEquals(1, nativo.chamadasConectar.size)
        assertTrue(g.temPareamentoSalvo)
    }

    @Test
    fun `autenticacao recusada nao trava precisaReparear, avisa apos 3 falhas e recupera sozinho`() = runBlocking {
        val g = gerenciador(ativarReconexao = true)
        assertEquals(ResultadoPareamento.Sucesso, g.parear("""{"v":1}"""))
        val repo = g.repositorio.value!!
        nativo.chamadasConectar.clear()
        nativo.erroConectar = ErroTransporte(CodigoErroTransporte.AUTENTICACAO_RECUSADA, "recusada")
        repo.forcarReconexaoImediata()

        // Na 1ª falha não trava nem exige desparear; após >= 3 falhas consecutivas exibe aviso informativo
        // não-destrutivo e continua tentando reconectar com backoff.
        withTimeout(2_000) {
            while (nativo.chamadasConectar.size < GerenciadorTransporte.LIMITE_AVISO_AUTENTICACAO_RECUSADA ||
                g.estado.value !is EstadoPareamento.Erro
            ) {
                delay(10)
            }
        }
        val erroExibido = (g.estado.value as EstadoPareamento.Erro).mensagem
        assertTrue(erroExibido.contains("recusou a autenticação"))
        assertFalse(erroExibido.contains("Despareie"))
        assertNotNull(repo.conexao.value)
        assertTrue(repo.conexao.value!!.reconectando)
        assertTrue(g.temPareamentoSalvo)

        // Quando a rede/PC volta a aceitar, o loop de reconexão recupera sozinho e limpa o aviso!
        nativo.erroConectar = null
        withTimeout(2_000) {
            while (g.estado.value != EstadoPareamento.Ocioso || repo.conexao.value?.reconectando != false) {
                delay(10)
            }
        }
        assertEquals(EstadoPareamento.Ocioso, g.estado.value)
        assertEquals("PC do Paulo", repo.conexao.value?.mandatario?.nome)
    }

    @Test
    fun `autenticacao recusada em cold start nao exibe erro na primeira falha e recupera`() = runBlocking {
        cofre.salvarDeviceId("celular-1")
        cofre.salvarEstado("""{"estado":"pareado"}""")
        nativo.erroConectar = ErroTransporte(CodigoErroTransporte.AUTENTICACAO_RECUSADA, "recusada")
        val g = gerenciador(ativarReconexao = false)

        // 1ª falha em cold start: não trava precisaReparear nem exibe EstadoPareamento.Erro.
        assertTrue(g.restaurar())
        assertEquals(EstadoPareamento.Reconectando, g.estado.value)
        // 2ª falha: ainda sem aviso.
        assertTrue(g.reconectar() is ResultadoPareamento.Falha)
        assertEquals(EstadoPareamento.Reconectando, g.estado.value)
        // 3ª falha consecutiva: exibe aviso informativo não-destrutivo.
        assertTrue(g.reconectar() is ResultadoPareamento.Falha)
        assertTrue(g.estado.value is EstadoPareamento.Erro)
        // Recupera e limpa o aviso ao reconectar com sucesso.
        nativo.erroConectar = null
        assertEquals(ResultadoPareamento.Sucesso, g.reconectar())
        assertEquals(EstadoPareamento.Ocioso, g.estado.value)
    }

    @Test
    fun `desparear apaga tudo e volta ao modo previa`() = runBlocking {
        val g = gerenciador()
        g.parear("""{"v":1}""")
        g.desparear()
        assertNull(g.repositorio.value)
        assertFalse(g.temPareamentoSalvo)
        assertTrue(armazem.blobs.isEmpty())
        assertTrue(cifra.apagada)
        assertTrue(nativo.desparearChamado)
        assertEquals(EstadoPareamento.Ocioso, g.estado.value)
    }

    @Test
    fun `baixar arquivo usa o descritor P0 do PC e grava os bytes`() = runBlocking {
        nativo.arquivoP0 = byteArrayOf(9, 8, 7)
        val g = gerenciador()
        g.parear("""{"v":1}""")
        val repo = g.repositorio.value!!
        repo.baixar("pasta/a.bin")
        assertEquals(1f, repo.transferencia.value!!.progresso)
        assertTrue(nativo.descritoresP0.single().contains("\"transferencia_id\":\"t-1\""))
        assertEquals("pasta/a.bin", salvos.single().first)
    }

    // ---- ingresso direto por Nome/IP (2 etapas) ----

    @Test
    fun `ingresso direto - bate na porta, mostra o codigo e depois do Aceitar conecta sozinho`() =
        runBlocking {
            val g = gerenciador()
            val r = g.iniciarIngressoDireto("weltall")
            val desafio = (r as ResultadoIngresso.Desafio).desafio
            assertEquals("482917", desafio.sas)
            assertEquals("482 917", desafio.sasAgrupado)
            assertEquals(listOf("weltall"), nativo.hostsIngresso)
            assertEquals(EstadoPareamento.AguardandoAprovacao(desafio), g.estado.value)
            // Etapa 1 não grava nada do pareamento nem abre conexão.
            assertFalse(g.temPareamentoSalvo)
            assertNull(g.repositorio.value)
            assertTrue(nativo.chamadasConectar.isEmpty())

            val fim = g.aguardarAprovacaoIngresso(desafio.sessaoId)
            assertEquals(ResultadoPareamento.Sucesso, fim)
            assertTrue(g.temPareamentoSalvo)
            assertEquals("celular-1", cofre.lerDeviceId())
            assertEquals("PC do Paulo", g.repositorio.value!!.conexao.value?.mandatario?.nome)
            assertEquals(EstadoPareamento.Ocioso, g.estado.value)
            // Conectou em qualquer Par da rede (sem fixar um PC).
            assertEquals(listOf<String?>(null), nativo.paresConectados)
        }

    @Test
    fun `ingresso direto sem Workspace liberado fica conectado e calmo`() = runBlocking {
        nativo.workspaces = emptyList()
        val g = gerenciador()
        val desafio = (g.iniciarIngressoDireto("192.168.1.10") as ResultadoIngresso.Desafio).desafio
        assertEquals(ResultadoPareamento.Sucesso, g.aguardarAprovacaoIngresso(desafio.sessaoId))
        val repo = g.repositorio.value!!
        assertNotNull(repo.conexao.value)
        assertEquals(emptyList<String>(), repo.workspacesAutorizados.value)
        assertNull(repo.workspaceAtivo.value)
        assertEquals(EstadoPareamento.Ocioso, g.estado.value)
        assertFalse(nativo.enviados.any { it.contains("conversa_listar_req") })
    }

    @Test
    fun `ingresso direto cancelado aborta limpo e nao deixa nada salvo`() = runBlocking {
        nativo.aceitarIngressoSozinho = false
        val g = gerenciador()
        val desafio = (g.iniciarIngressoDireto("weltall") as ResultadoIngresso.Desafio).desafio
        val espera = async(Dispatchers.Default) { g.aguardarAprovacaoIngresso(desafio.sessaoId) }
        delay(150)
        g.cancelarIngressoDireto(desafio.sessaoId)
        val r = withTimeout(3_000) { espera.await() }
        assertTrue(r is ResultadoPareamento.Falha)
        assertEquals(listOf("sessao-1"), nativo.ingressosCancelados)
        assertEquals(EstadoPareamento.Ocioso, g.estado.value)
        assertFalse(g.temPareamentoSalvo)
        assertNull(g.repositorio.value)
    }

    @Test
    fun `ingresso direto recusado no PC mostra erro claro`() = runBlocking {
        nativo.aceitarIngressoSozinho = false
        nativo.respostaIngresso.offer("recusar")
        val g = gerenciador()
        val desafio = (g.iniciarIngressoDireto("weltall") as ResultadoIngresso.Desafio).desafio
        val r = g.aguardarAprovacaoIngresso(desafio.sessaoId) as ResultadoPareamento.Falha
        assertTrue(r.mensagem.contains("pareamento com a Rede Pessoal foi recusado"))
        assertEquals(EstadoPareamento.Erro(r.mensagem), g.estado.value)
        assertFalse(g.temPareamentoSalvo)
    }

    @Test
    fun `ingresso direto com host invalido ou vazio falha na etapa 1`() = runBlocking {
        val g = gerenciador()
        assertTrue(g.iniciarIngressoDireto("   ") is ResultadoIngresso.Falha)
        assertTrue(nativo.hostsIngresso.isEmpty())
        nativo.erroIngresso = ErroTransporte(CodigoErroTransporte.ENDERECO_INVALIDO, "x")
        val r = g.iniciarIngressoDireto("???") as ResultadoIngresso.Falha
        assertTrue(r.mensagem.contains("nome ou IP"))
        assertEquals(EstadoPareamento.Erro(r.mensagem), g.estado.value)
    }

    // ---- Multi-PC: conectarPar ----

    private fun par(id: String, nome: String, online: Boolean = true, local: Boolean = false) =
        ParRedeWire(id, nome, listOf("10.0.0.${id.last()}:7478"), online, listOf("bancada-1"), local)

    @Test
    fun `reconexao usa conectarPar em qualquer PC e trocar de PC fixa o escolhido`() = runBlocking {
        nativo.paresRede = listOf(par("pc-1", "Arch", local = true), par("pc-2", "Notebook"))
        val g = gerenciador()
        g.parear("""{"v":1}""")
        val repo = g.repositorio.value!!
        assertEquals(listOf<String?>(null), nativo.paresConectados)
        assertEquals(listOf("pc-1", "pc-2"), repo.paresRede.value.map { it.deviceId })
        assertTrue(repo.paresRede.value.first { it.deviceId == "pc-1" }.atual)

        // O hello do PC novo marca ele como o local.
        nativo.paresRede = listOf(par("pc-1", "Arch"), par("pc-2", "Notebook", local = true))
        g.conectarNoPc("pc-2")
        assertEquals(listOf<String?>(null, "pc-2"), nativo.paresConectados)
        assertEquals("pc-2", repo.conexao.value?.mandatario?.deviceId)
        assertTrue(repo.paresRede.value.first { it.deviceId == "pc-2" }.atual)
        assertFalse(repo.paresRede.value.first { it.deviceId == "pc-1" }.atual)
        assertNull(repo.ultimoErroRpc.value)
    }

    @Test
    fun `trocar para PC fora do ar volta a qualquer outro e avisa`() = runBlocking {
        nativo.paresRede = listOf(par("pc-1", "Arch", local = true), par("pc-2", "Notebook"))
        val g = gerenciador()
        g.parear("""{"v":1}""")
        val repo = g.repositorio.value!!
        nativo.paresForaDoAr += "pc-2"
        g.conectarNoPc("pc-2")
        assertEquals(listOf<String?>(null, "pc-2", null), nativo.paresConectados)
        assertNotNull(repo.conexao.value)
        assertFalse(repo.conexao.value!!.reconectando)
        assertEquals("pc-1", repo.conexao.value!!.mandatario.deviceId)
        assertEquals("trocar_pc_erro", repo.ultimoErroRpc.value?.codigo)
    }

    @Test
    fun `pares da rede do hello vao para o estado guardado no cofre`() = runBlocking {
        nativo.paresRede = listOf(par("pc-1", "Arch", local = true), par("pc-2", "Notebook"))
        val g = gerenciador()
        g.parear("""{"v":1}""")
        withTimeout(3_000) {
            while (!(cofre.lerEstado() ?: "").contains("|pares=")) delay(10)
        }
        val guardados = nativo.paresAtualizados.flatten().associate { it.deviceId to it.enderecos }
        assertEquals(listOf("10.0.0.2:7478"), guardados["pc-2"])
        assertTrue(cofre.lerEstado()!!.contains("pc-2@10.0.0.2:7478"))
    }
}
