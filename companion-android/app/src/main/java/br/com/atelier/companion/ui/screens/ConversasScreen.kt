package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@Composable
fun ConversasScreen(
    repo: CompanionRepository, atualizar: Int, paginas: PaginacaoCatalogo<PaginaConversas>,
    abrir: (ConversaResumo) -> Unit,
) {
    val listaConversas = rememberLazyListState()
    var busca by rememberSaveable { mutableStateOf("") }
    val mesas by repo.mesas.collectAsState()
    val vivas by repo.conversas.collectAsState()
    val pendencias by repo.pendencias.collectAsState()
    paginas.Consultar(busca, atualizar,
        buscar = { repo.listarHistorico(busca.trim().ifEmpty { null }, it) },
        proximo = { it.proximoDeslocamento },
        anexar = { anterior, nova -> nova.copy(conversas = (anterior.conversas + nova.conversas).distinctBy { it.id }) },
    )
    val resultado = paginas.resultado?.conversas?.takeUnless { paginas.falhouInicio }
    Column(Modifier.fillMaxSize().padding(horizontal = margem).testTag("catalogo_conversas")) {
        Spacer(Modifier.height(12.dp))
        BuscaCatalogo(busca, "Buscar conversas") { busca = it }
        if (paginas.carregandoInicio) {
            LinearProgressIndicator(Modifier.fillMaxWidth())
            return@Column
        }
        val (aoVivo, historico) = (resultado ?: vivas)
            .filter { it.titulo.contains(busca.trim(), true) }
            .partition { it.aoVivo }
        LazyColumn(state = listaConversas) {
            listOf("Ao vivo" to aoVivo, "Histórico" to historico).forEach { (secao, lista) ->
                item { Secao(secao, lista.size) }
                if (lista.isEmpty()) item {
                    Text(if (resultado == null && secao == "Histórico") "Histórico indisponível neste PC."
                        else "Nenhuma conversa.", color = cores.textSecondary)
                }
                items(lista) { c ->
                    val mesa = mesas.mesaDaConversa(c)
                    Linha(Icons.Outlined.ChatBubbleOutline, c.titulo,
                        listOfNotNull(mesa?.titulo ?: c.mesaTitulo, c.atualizadaEm?.let { dataCurta(it) },
                            detalheDaConversa(c, pendencias.any { it.destino == c.id }).ifBlank { null }).joinToString(" · ").ifBlank { null },
                        destaque = c.emAndamento,
                        marca = c.agente?.let { { IconeAgente(it, tamanho = 20.dp) } },
                    ) { abrir(c) }
                }
            }
            item { paginas.Rodape("Histórico indisponível") }
        }
    }
}
