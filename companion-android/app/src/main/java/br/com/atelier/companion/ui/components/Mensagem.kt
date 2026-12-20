package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@Composable
fun Mensagem(evento: EventoConversa, alterados: List<ArquivoAlterado>, abrir: (String) -> Unit) {
    if (evento.dePaulo) {
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            Text(
                evento.texto,
                Modifier.align(Alignment.CenterEnd)
                    .widthIn(max = maxWidth * 0.85f)
                    .background(cores.surfaceRaised, formas.medium)
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                style = tipos.bodyLarge,
            )
        }
        return
    }
    Column {
        Row(verticalAlignment = Alignment.CenterVertically) {
            AtelierMark(26.dp)
            Text("Atelier", Modifier.padding(start = 8.dp), style = tipos.titleLarge)
        }
        if (evento.acoes.isNotEmpty()) {
            var aberto by rememberSaveable { mutableStateOf(false) }
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable { aberto = !aberto },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                val leituras = evento.acoes.count { it.startsWith("Leu ") }
                val comandos = evento.acoes.count { it.startsWith("Executou ") }
                val resumo =
                    buildList {
                        if (leituras > 0)
                            add("Leu $leituras ${if (leituras == 1) "arquivo" else "arquivos"}")
                        if (comandos > 0)
                            add(
                                "Executou $comandos ${if (comandos == 1) "comando" else "comandos"}"
                            )
                    }
                        .joinToString(" · ")
                        .ifEmpty { "${evento.acoes.size} ações" }
                Text(
                    resumo,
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
        } else Spacer(Modifier.height(10.dp))
        Text(evento.texto.ifEmpty { "…" }, style = tipos.bodyLarge)
        alterados
            .find { it.caminho == evento.arquivo }
            ?.let { arquivo ->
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
