package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

/**
 * A mensagem do Paulo (balão à direita) ou UM turno inteiro do agente em um único card, igual ao
 * desktop: cabeçalho com o agente real, passos técnicos recolhíveis, corpo em Markdown e os
 * arquivos alterados no rodapé.
 */
@Composable
fun Mensagem(
    evento: EventoConversa,
    alterados: List<ArquivoAlterado>,
    abrir: (String) -> Unit,
    agenteDaConversa: String? = null,
) {
    if (evento.dePaulo) {
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            Text(
                evento.texto,
                Modifier.align(Alignment.CenterEnd)
                    .widthIn(max = maxWidth * 0.85f)
                    .background(cores.surfaceInset, formas.medium)
                    .border(1.dp, cores.primary.copy(alpha = 0.45f), formas.medium)
                    .padding(horizontal = 16.dp, vertical = 12.dp)
                    .testTag("balao_paulo"),
                style = tipos.bodyLarge,
            )
        }
        return
    }
    val agente = evento.agente ?: agenteDaConversa
    Column(
        Modifier.fillMaxWidth()
            .background(cores.surfaceRaised, formas.medium)
            .border(1.dp, cores.outline, formas.medium)
            .padding(14.dp)
            .testTag("card_agente"),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            SeloAgente(agente)
            Text(
                NomeAgente.formatar(agente),
                Modifier.padding(start = 10.dp).testTag("nome_agente"),
                style = tipos.titleMedium,
            )
        }
        if (evento.acoes.isNotEmpty()) {
            var aberto by rememberSaveable { mutableStateOf(false) }
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable { aberto = !aberto },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    resumoDasAcoes(evento.acoes),
                    Modifier.weight(1f),
                    style = tipos.labelMedium,
                    color = cores.textSecondary,
                )
                Icon(
                    if (aberto) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                    "Ações técnicas",
                    tint = cores.textSecondary,
                )
            }
            if (aberto)
                Column(
                    Modifier.fillMaxWidth().background(cores.code, formas.small).padding(12.dp)
                ) {
                    evento.acoes.forEach { Text(it, style = tipos.bodySmall) }
                }
        }
        if (evento.texto.isNotBlank() || evento.acoes.isEmpty()) {
            Spacer(Modifier.height(8.dp))
            TextoMarkdown(evento.texto.ifBlank { "…" })
        }
        val arquivos = evento.arquivos.ifEmpty { listOfNotNull(evento.arquivo) }
        arquivos.mapNotNull { caminho -> alterados.find { it.caminho == caminho } }.forEach { arquivo ->
            Spacer(Modifier.height(10.dp))
            Linha(
                Icons.Outlined.Code,
                arquivo.caminho.substringAfterLast('/'),
                destaque = true,
                fim = { ContagemDiff(arquivo) },
            ) {
                abrir(arquivo.caminho)
            }
        }
    }
}

/** “Leu 3 arquivos · Executou 2 comandos”; sem leitura/comando, só a contagem de ações. */
internal fun resumoDasAcoes(acoes: List<String>): String {
    val leituras = acoes.count { it.startsWith("Leu ") }
    val comandos = acoes.count { it.startsWith("Executou ") }
    val edicoes = acoes.count { it.startsWith("Editou ") }
    return buildList {
            if (leituras > 0) add("Leu $leituras ${if (leituras == 1) "arquivo" else "arquivos"}")
            if (comandos > 0) add("Executou $comandos ${if (comandos == 1) "comando" else "comandos"}")
            if (edicoes > 0) add("Editou $edicoes ${if (edicoes == 1) "arquivo" else "arquivos"}")
        }
        .joinToString(" · ")
        .ifEmpty { "${acoes.size} ações" }
}

/** Selo discreto do agente: círculo colorido com a inicial. */
@Composable
private fun SeloAgente(agente: String?) {
    Box(
        Modifier.size(26.dp).clip(CircleShape).background(corDoAgente(agente)),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            NomeAgente.inicial(agente),
            color = Color.White,
            style = tipos.labelLarge,
        )
    }
}

@Composable
private fun corDoAgente(agente: String?): Color =
    when (agente?.trim()?.lowercase()) {
        "antigravity", "agy" -> Color(0xFF3F6FE0)
        "claude-code", "claude" -> Color(0xFFC4623A)
        "codex" -> Color(0xFF0E8A6C)
        "opencode" -> Color(0xFF6B5CD6)
        "pi" -> Color(0xFFA24F9F)
        "gemini", "gemini-cli" -> Color(0xFF2F7DD1)
        else -> cores.primary
    }
