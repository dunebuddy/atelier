package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun MensagemCanal(mensagem: MensagemSwarm, podeResponder: Boolean, responder: (String) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.Center,
        ) {
            Text(mensagem.autor, style = tipos.titleMedium)
            Text(mensagem.papel, style = tipos.labelMedium, color = cores.textSecondary)
        }
        Text(mensagem.endereco, style = tipos.labelSmall, color = cores.link)
        Text(mensagem.texto, style = tipos.bodyLarge)
        if (mensagem.ajuda) {
            Column(
                Modifier.fillMaxWidth()
                    .testTag("cartao_ajuda_swarm")
                    .background(cores.atencao, formas.medium)
                    .padding(16.dp)
            ) {
                Text(
                    "A troca está parada até você responder",
                    style = tipos.titleMedium,
                    color = cores.sobreAtencao,
                )
                TextButton(enabled = podeResponder, onClick = { responder("Guardem o consolidado mensal.") }) {
                    Text("Consolidado mensal", color = cores.sobreAtencao)
                }
                TextButton(enabled = podeResponder, onClick = { responder("Mantenham os lançamentos diários.") }) {
                    Text("Lançamentos diários", color = cores.sobreAtencao)
                }
            }
        }
    }
}
