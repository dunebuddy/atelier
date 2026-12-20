package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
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
    val lista = rememberLazyListState()
    val historico = eventos.filter { it.conversa == conversa.id }
    val inicio = historico.takeWhile { it.evento < permissao.evento }
    val temCartoes = conversa.id == permissao.conversa
    var acompanhar by remember { mutableStateOf(false) }
    LaunchedEffect(foco) {
        if (foco != null && temCartoes) {
            lista.scrollToItem(inicio.size + if (foco == TipoPendencia.PERGUNTA) 1 else 0)
            focado()
        }
    }
    LaunchedEffect(historico.lastOrNull()) {
        if (acompanhar && !lista.isScrollInProgress) {
            lista.scrollToItem(historico.lastIndex + if (temCartoes) 2 else 0)
            if (turno == null) acompanhar = false
        }
    }
    Column(Modifier.fillMaxSize().testTag("aba_conteudo_conversa")) {
        LazyColumn(
            Modifier.weight(1f).fillMaxWidth().testTag("lista_conversa"),
            state = lista,
            contentPadding = PaddingValues(margem, 24.dp),
            verticalArrangement = Arrangement.spacedBy(24.dp),
        ) {
            items(inicio) { Mensagem(it, alterados, abrir) }
            if (temCartoes) {
                item {
                    PermissionCard(
                        permissao,
                        conversa.capacidades.permissao,
                        { assinatura -> sessao.executar { aprovarPermissao(permissao, assinatura) } },
                        { sessao.executar { recusarPermissao(permissao) } },
                    )
                }
                item {
                    QuestionCard(pergunta, conversa.capacidades) {
                        sessao.executar { responderPergunta(pergunta.evento, it) }
                    }
                }
            }
            items(historico.drop(inicio.size)) { Mensagem(it, alterados, abrir) }
        }
        VoiceComposer(
            conversa.capacidades,
            turno == conversa.id,
            turno == null,
            { sessao.executar { pararTurno(conversa.id) } },
        ) {
            acompanhar = true
            sessao.executar { enviarMensagem(conversa.id, it) }
        }
    }
}
