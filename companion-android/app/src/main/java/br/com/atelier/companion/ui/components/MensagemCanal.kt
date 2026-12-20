package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@Composable
fun MensagemCanal(mensagem: MensagemSwarm, responder: (String) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(mensagem.autor, style = tipos.titleMedium)
            Text(mensagem.papel, style = tipos.labelMedium, color = cores.textSecondary)
        }
        Text(mensagem.endereco, style = tipos.labelSmall, color = cores.link)
        Text(mensagem.texto, style = tipos.bodyLarge)
        if (mensagem.ajuda) {
            Column(
                Modifier.fillMaxWidth().background(cores.atencao, formas.medium).padding(16.dp)
            ) {
                Text(
                    "A troca está parada até você responder",
                    style = tipos.titleMedium,
                    color = cores.sobreAtencao,
                )
                TextButton({ responder("Guardem o consolidado mensal.") }) {
                    Text("Consolidado mensal", color = cores.sobreAtencao)
                }
                TextButton({ responder("Mantenham os lançamentos diários.") }) {
                    Text("Lançamentos diários", color = cores.sobreAtencao)
                }
            }
        }
    }
}
