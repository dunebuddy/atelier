package br.com.atelier.companion.data

import br.com.atelier.companion.model.*
import java.security.MessageDigest
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update

class PreviewCompanionRepository(
    temaInicial: Tema = Tema.ESCURO,
    temaDesktopInicial: Tema? = null,
    imagem: List<Byte>? = null,
    private val agora: () -> Long = { System.currentTimeMillis() / 1000 },
) : CompanionRepository {
    private val pastaTrabalho = PastaTrabalhoDemo(imagem)
    override val tema = MutableStateFlow(temaInicial)
    override val temaDesktop = MutableStateFlow(temaDesktopInicial)
    override val conexao = MutableStateFlow<EstadoConexao?>(null)
    override val conversas = MutableStateFlow(Cenario.conversas)
    override val eventos = MutableStateFlow(Cenario.eventos)
    override val emResposta = MutableStateFlow<String?>(null)
    override val fila = MutableStateFlow<List<ItemFila>>(emptyList())
    override val alterados = MutableStateFlow(pastaTrabalho.alterados)
    override val transferencia = MutableStateFlow<TransferenciaP0?>(null)
    override val plano = MutableStateFlow(Cenario.plano)
    override val tarefas = MutableStateFlow(Cenario.tarefas)
    override val canais = MutableStateFlow(Cenario.canais)
    override val mensagens = MutableStateFlow(Cenario.mensagens)
    override val workspacesAutorizados = MutableStateFlow(Cenario.workspaces)
    override val workspaceAtivo = MutableStateFlow<String?>(Cenario.workspaces.first())
    override val somenteLeitura = MutableStateFlow(false)
    override val paresRede = MutableStateFlow(Cenario.pares)
    override val pergunta =
        MutableStateFlow(
            CartaoPergunta(
                4,
                Cenario.painel,
                "Qual período devo comparar?",
                listOf("Mês anterior", "Mesmo mês do ano passado", "Últimos 3 meses"),
                true,
            )
        )
    override val permissao = MutableStateFlow(novaPermissao())
    override val pendencias =
        MutableStateFlow(
            listOf(
                PendenciaAtencao(TipoPendencia.PERMISSAO, Cenario.painel, "Validar consulta SQL"),
                PendenciaAtencao(TipoPendencia.PERGUNTA, Cenario.painel, "Escolher período"),
                PendenciaAtencao(TipoPendencia.AJUDA, Cenario.canal, "Decidir nível de detalhe"),
            )
        )

    private fun novaPermissao(): CartaoPermissao {
        val hash =
            MessageDigest.getInstance("SHA-256").digest(Cenario.comando.toByteArray()).joinToString(
                ""
            ) {
                "%02x".format(it)
            }
        return CartaoPermissao(3, Cenario.painel, Cenario.comando, hash, agora() + 300)
    }

    override suspend fun parearDemo() {
        if (conexao.value != null) return
        permissao.value = novaPermissao()
        conexao.value =
            EstadoConexao(MandatarioInfo("arch", "Arch", "LAN", agora(), agora() + 90 * 86400))
    }

    // O prazo continua correndo com outra conversa aberta ou a gaveta visível.
    suspend fun observarValidade() {
        conexao.first { it != null }
        permissao.collectLatest { cartao ->
            if (cartao.opcao == null) {
                while (agora() < cartao.expiraEm) {
                    delay((cartao.expiraEm - agora()).coerceAtLeast(1) * 1000)
                }
                decidir(cartao, "expirada")
            }
        }
    }

    override suspend fun selecionarWorkspace(workspaceId: String) {
        if (workspaceId in workspacesAutorizados.value) workspaceAtivo.value = workspaceId
    }

    override suspend fun conectarNoPc(deviceId: String) {
        val alvo = paresRede.value.find { it.deviceId == deviceId && it.online } ?: return
        paresRede.update { l -> l.map { it.copy(atual = it.deviceId == deviceId) } }
        conexao.update { c ->
            c?.copy(mandatario = c.mandatario.copy(deviceId = alvo.deviceId, nome = alvo.nome, ultimoContato = agora()))
        }
    }

    override suspend fun reconectar() {
        val atual = conexao.value ?: return
        if (atual.reconectando) return
        conexao.value = atual.copy(reconectando = true)
        delay(1100)
        val rota = if (atual.mandatario.rota == "LAN") "Tailscale" else "LAN"
        conexao.value = EstadoConexao(atual.mandatario.copy(rota = rota, ultimoContato = agora()))
    }

    override suspend fun mudarTema(tema: Tema) {
        this.tema.value = tema
    }

    private fun resolver(tipo: TipoPendencia) {
        pendencias.update { lista -> lista.filterNot { it.tipo == tipo } }
    }

    private fun capacidades(id: String) = conversas.value.find { it.id == id }?.capacidades

    override suspend fun responderPergunta(evento: Long, valor: String) {
        val atual = pergunta.value
        val cap = capacidades(atual.conversa) ?: return
        if (!cap.responder || atual.resposta != null || evento != atual.evento || valor.isBlank())
            return
        if (valor !in atual.opcoes && !(atual.textoLivre && cap.enviar)) return
        pergunta.value = atual.copy(resposta = valor.trim())
        resolver(TipoPendencia.PERGUNTA)
        adicionar(atual.conversa, "Vou usar “${valor.trim()}” como referência no relatório.")
    }

    override suspend fun aprovarPermissao(cartao: CartaoPermissao, assinatura: ByteArray?) =
        decidir(cartao, "allow_once")

    override suspend fun recusarPermissao(cartao: CartaoPermissao) = decidir(cartao, "reject_once")

    private fun decidir(cartao: CartaoPermissao, opcao: String) {
        if (cartao.opcao != null || capacidades(cartao.conversa)?.permissao != true) return
        val resultado = if (cartao.expiraEm <= agora()) "expirada" else opcao
        if (!permissao.compareAndSet(cartao, cartao.copy(opcao = resultado))) return
        resolver(TipoPendencia.PERMISSAO)
        if (resultado == "allow_once") {
            plano.update { itens ->
                itens.mapIndexed { i, p -> p.copy(concluido = i < 3, atual = i == 3) }
            }
            adicionar(cartao.conversa, "Consulta validada na prévia. Vou atualizar o painel.")
        }
    }

    private var sequencia = 4L
    private var turno = 0L

    private fun adicionar(id: String, texto: String, dePaulo: Boolean = false): Long {
        val agente = if (dePaulo) null else Cenario.conversas.find { it.id == id }?.agente
        val evento = EventoConversa(++sequencia, id, texto, dePaulo, agente = agente)
        eventos.update { it + evento }
        return evento.evento
    }

    override suspend fun enviarMensagem(conversa: String, texto: String) {
        if (texto.isBlank() || capacidades(conversa)?.enviar != true) return
        if (!emResposta.compareAndSet(null, conversa)) return
        val numero = ++turno
        adicionar(conversa, texto.trim(), true)
        val id = adicionar(conversa, "")
        val resposta =
            when {
                conversa != Cenario.painel ->
                    "Anotei o pedido na revisão mensal. Vou conferir os dados do fechamento."
                texto.contains("resumo", true) ->
                    "O gasto caiu 12% em novembro. O processamento em lote trouxe a maior economia."
                else ->
                    "Anotei o pedido. Vou conferir os totais por equipe e destacar os maiores desvios no relatório de novembro."
            }
        try {
            for (parte in resposta.chunked(4)) {
                delay(105)
                if (numero != turno) return
                eventos.update { lista ->
                    lista.map { if (it.evento == id) it.copy(texto = it.texto + parte) else it }
                }
            }
        } finally {
            if (numero == turno) emResposta.value = null
        }
    }

    override suspend fun tirarDaFila(conversa: String, id: Long) {
        fila.update { l -> l.filterNot { it.id == id } }
    }

    override suspend fun pararTurno(conversa: String) {
        if (emResposta.value != conversa || capacidades(conversa)?.parar != true) return
        turno++
        emResposta.value = null
        eventos.update { lista ->
            lista.map {
                if (it.conversa == conversa && !it.dePaulo && it.texto.isEmpty())
                    it.copy(texto = "Resposta interrompida.")
                else it
            }
        }
        if (eventos.value.lastOrNull()?.texto != "Resposta interrompida.")
            adicionar(conversa, "Resposta interrompida.")
    }

    override suspend fun listarPasta(caminho: String) = pastaTrabalho.listar(caminho)

    override suspend fun abrirArquivo(caminho: String) = pastaTrabalho.abrir(caminho)

    override suspend fun abrirDiff(caminho: String) =
        pastaTrabalho.diff.takeIf { it.caminho == caminho }

    private var carga = 0L

    override suspend fun baixar(caminho: String) {
        val anterior = transferencia.value
        if (
            caminho != "relatorio.pdf" ||
                (anterior != null && !anterior.cancelada && anterior.progresso < 1f)
        )
            return
        val numero = ++carga
        transferencia.value = TransferenciaP0(caminho, 0f)
        for (passo in 1..100) {
            delay(140)
            if (numero != carga) return
            transferencia.value = TransferenciaP0(caminho, passo / 100f)
        }
    }

    override suspend fun cancelarTransferencia() {
        carga++
        transferencia.update { it?.copy(cancelada = true) }
    }

    override suspend fun marcarLido(canal: String) {
        canais.update { lista -> lista.map { if (it.id == canal) it.copy(novas = 0) else it } }
    }

    override suspend fun responderAjudaSwarm(canal: String, texto: String) {
        if (texto.isBlank() || canais.value.none { it.id == canal }) return
        mensagens.update { lista ->
            lista.map { if (it.canal == canal) it.copy(ajuda = false) else it } +
                MensagemSwarm(canal, "Paulo", "Você", "@celular/01", texto.trim())
        }
        if (canal == Cenario.canal) resolver(TipoPendencia.AJUDA)
    }
}
