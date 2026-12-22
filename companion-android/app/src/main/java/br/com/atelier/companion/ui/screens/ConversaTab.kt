package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@Composable
fun ConversaTab(
    sessao: Sessao,
    conversa: ConversaResumo,
    foco: TipoPendencia?,
    focado: () -> Unit,
    abrir: (String) -> Unit,
) {
    val repo = sessao.repo
    val eventos by repo.eventos.collectAsState()
    val pergunta by repo.pergunta.collectAsState()
    val permissao by repo.permissao.collectAsState()
    val alterados by repo.alterados.collectAsState()
    val turno by repo.emResposta.collectAsState()
    val plano by repo.plano.collectAsState()
    val pensando = turno == conversa.id
    val temMais by repo.temMaisAnteriores.collectAsState()
    val carregandoAnteriores by repo.carregandoAnteriores.collectAsState()
    val erroAnteriores by repo.erroAnteriores.collectAsState()
    val lista = rememberLazyListState()
    // ids únicos: a LazyColumn usa a chave para não recompor centenas de mensagens a cada delta
    val historico = remember(eventos, conversa.id) {
        eventos.filter { it.conversa == conversa.id }.distinctBy { it.evento }
    }
    val temPermissao = conversa.id == permissao.conversa
    // pergunta aberta vinda do fio da conversa (sem cartão de permissão por perto)
    val temPergunta =
        !temPermissao &&
            conversa.id == pergunta.conversa &&
            pergunta.titulo.isNotEmpty() &&
            pergunta.resposta == null
    val temCartoes = temPermissao || temPergunta
    // o rodapé "pensando…" fica DENTRO do card da resposta em andamento (último item do agente);
    // só vira card próprio quando o turno começou e nenhum bloco do agente chegou ainda
    val continuaNoUltimoCard = pensando && historico.lastOrNull()?.dePaulo == false
    val rodapePensando: @Composable () -> Unit = {
        RodapePensando(
            conversa.agente,
            plano.firstOrNull { it.atual && !it.concluido }?.titulo,
            conversa.capacidades.parar,
        ) { sessao.executar { pararTurno(conversa.id) } }
    }
    val ancora = if (temPermissao) permissao.evento else pergunta.evento
    val inicio = if (temCartoes) historico.takeWhile { it.evento < ancora } else emptyList()
    val cartoes = (if (temPermissao) 1 else 0) + (if (temCartoes) 1 else 0)
    // item fixo no topo (indicador / botão de mensagens anteriores) desloca todos os índices
    val topo = if (temMais || carregandoAnteriores) 1 else 0
    var acompanhar by remember { mutableStateOf(false) }
    // Ao abrir a conversa (e quando o histórico inicial chega) vai para o fim: as mensagens
    // recentes, não o evento 0 de dias atrás. Uma vez por conversa.
    var rolouAoAbrir by remember(conversa.id) { mutableStateOf(false) }
    LaunchedEffect(conversa.id, historico.isNotEmpty()) {
        if (!rolouAoAbrir && historico.isNotEmpty()) {
            lista.scrollToItem(historico.lastIndex + cartoes + topo)
            // a última mensagem pode ser maior que a tela: encosta no rodapé dela
            lista.scrollBy(1_000_000f)
            // só depois do scroll inicial: o lazy load nunca dispara antes de chegar ao fim
            rolouAoAbrir = true
        }
    }
    // Lazy load: ao rolar até o topo pede a página anterior (uma de cada vez).
    LaunchedEffect(conversa.id) {
        snapshotFlow {
            rolouAoAbrir && temMais && !carregandoAnteriores && !erroAnteriores && lista.firstVisibleItemIndex <= 1
        }.collect { pronto ->
            if (pronto) sessao.executar { carregarAnteriores(conversa.id) }
        }
    }
    // Preservar a leitura: guarda a mensagem do topo da tela e, quando chegam itens mais antigos,
    // volta a ela (a LazyColumn só segura a posição se o primeiro item visível for uma mensagem).
    val anchor = remember(conversa.id) { AncoraLeitura() }
    LaunchedEffect(conversa.id) {
        snapshotFlow { lista.firstVisibleItemIndex to lista.firstVisibleItemScrollOffset }
            .collect { (indice, offset) ->
                if (anchor.congelada) return@collect
                val visivel =
                    lista.layoutInfo.visibleItemsInfo.firstOrNull {
                        (it.key as? String)?.startsWith("m") == true
                    } ?: return@collect
                anchor.evento = (visivel.key as String).drop(1).toLongOrNull()
                anchor.offset = if (visivel.index == indice) offset else 0
            }
    }
    val primeiroEvento = historico.firstOrNull()?.evento
    LaunchedEffect(primeiroEvento) {
        val anterior = anchor.primeiroEvento
        anchor.primeiroEvento = primeiroEvento
        val ancorado = anchor.evento
        if (rolouAoAbrir && anterior != null && primeiroEvento != null && primeiroEvento < anterior && ancorado != null) {
            val pos = historico.indexOfFirst { it.evento == ancorado }
            if (pos >= 0) {
                val base = if (temMais || carregandoAnteriores) 1 else 0
                lista.scrollToItem(base + pos + if (pos >= inicio.size) cartoes else 0, anchor.offset)
            }
        }
    }
    LaunchedEffect(carregandoAnteriores) {
        if (carregandoAnteriores) {
            anchor.congelada = true
        } else {
            // dá tempo de a página chegar à lista antes de voltar a seguir a rolagem
            withFrameNanos {}
            withFrameNanos {}
            anchor.congelada = false
        }
    }
    LaunchedEffect(foco) {
        if (foco != null && temCartoes) {
            lista.scrollToItem(
                topo + inicio.size + if (foco == TipoPendencia.PERGUNTA && temPermissao) 1 else 0
            )
            focado()
        }
    }
    LaunchedEffect(historico.lastOrNull()) {
        if (acompanhar && historico.isNotEmpty() && !lista.isScrollInProgress) {
            lista.scrollToItem(historico.lastIndex + cartoes + topo)
            if (turno == null) acompanhar = false
        }
    }
    // O card "pensando…" é o último item: ao começar o turno, rola até ele.
    LaunchedEffect(pensando) {
        if (pensando && rolouAoAbrir && !lista.isScrollInProgress) {
            lista.scrollToItem(lista.layoutInfo.totalItemsCount - 1)
            lista.scrollBy(1_000_000f)
        }
    }
    Column(Modifier.fillMaxSize().testTag("aba_conteudo_conversa")) {
        LazyColumn(
            Modifier.weight(1f).fillMaxWidth().testTag("lista_conversa"),
            state = lista,
            contentPadding = PaddingValues(margem, 24.dp),
            verticalArrangement = Arrangement.spacedBy(24.dp),
        ) {
            if (temMais || carregandoAnteriores) {
                item(key = "topo_anteriores") {
                    Box(Modifier.fillMaxWidth().testTag("topo_anteriores"), contentAlignment = Alignment.Center) {
                        if (carregandoAnteriores) {
                            CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                        } else {
                            TextButton(onClick = { sessao.executar { carregarAnteriores(conversa.id) } }) {
                                Text(if (erroAnteriores) "Tentar carregar anteriores" else "Carregar mensagens anteriores")
                            }
                        }
                    }
                }
            }
            items(inicio, key = { "m${it.evento}" }) {
                Mensagem(
                    it,
                    alterados,
                    abrir,
                    conversa.agente,
                    rodapePensando = if (continuaNoUltimoCard && it.evento == historico.last().evento) rodapePensando else null,
                )
            }
            if (temCartoes) {
                if (temPermissao) {
                    item(key = "cartao_permissao") {
                        PermissionCard(
                            permissao,
                            conversa.capacidades.permissao,
                            { assinatura -> sessao.executar { aprovarPermissao(permissao, assinatura) } },
                            { sessao.executar { recusarPermissao(permissao) } },
                        )
                    }
                }
                item(key = "cartao_pergunta") {
                    QuestionCard(pergunta, conversa.capacidades) {
                        sessao.executar { responderPergunta(pergunta.evento, it) }
                    }
                }
            }
            items(historico.drop(inicio.size), key = { "m${it.evento}" }) {
                Mensagem(
                    it,
                    alterados,
                    abrir,
                    conversa.agente,
                    rodapePensando = if (continuaNoUltimoCard && it.evento == historico.last().evento) rodapePensando else null,
                )
            }
            if (pensando && !continuaNoUltimoCard) {
                item(key = "agente_pensando") {
                    AgentePensando(
                        conversa.agente,
                        plano.firstOrNull { it.atual && !it.concluido }?.titulo,
                        conversa.capacidades.parar,
                    ) { sessao.executar { pararTurno(conversa.id) } }
                }
            }
        }
        VoiceComposer(
            conversa.capacidades,
        ) {
            acompanhar = true
            sessao.executar { enviarMensagem(conversa.id, it) }
        }
    }
}

/** Mensagem do topo da tela antes de entrarem itens mais antigos (preserva a posição de leitura). */
private class AncoraLeitura {
    var evento: Long? = null
    var offset: Int = 0
    var primeiroEvento: Long? = null
    @Volatile var congelada: Boolean = false
}
