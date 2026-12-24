package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@Composable
fun QuestionCard(
    cartao: CartaoPergunta,
    capacidades: CapacidadesConversa,
    responder: (String) -> Unit,
) {
    var livre by rememberSaveable(cartao.conversa, cartao.evento) { mutableStateOf("") }
    Column(
        Modifier.fillMaxWidth()
            .testTag("cartao_pergunta")
            .background(cores.surfaceRaised, formas.medium)
            .border(1.dp, cores.outlineStrong, formas.medium)
            .padding(16.dp)
    ) {
        Text("PERGUNTA", color = cores.link, style = tipos.labelMedium)
        Spacer(Modifier.height(8.dp))
        Text(cartao.titulo, style = tipos.titleMedium)
        cartao.detalhe?.let { Text(it, style = tipos.bodyMedium, color = cores.textSecondary) }
        Spacer(Modifier.height(8.dp))
        if (cartao.resposta != null) Text(cartao.resposta, color = cores.sobreSucesso)
        else if (capacidades.responder) {
            cartao.opcoes.forEach {
                HorizontalDivider()
                Linha(Icons.Outlined.RadioButtonUnchecked, it, maxLinhas = Int.MAX_VALUE) {
                    responder(it)
                }
            }
            if (cartao.textoLivre && capacidades.enviar) {
                Spacer(Modifier.height(10.dp))
                OutlinedTextField(
                    livre,
                    { livre = it },
                    Modifier.fillMaxWidth(),
                    shape = formas.small,
                    placeholder = { Text("Outra resposta") },
                    trailingIcon = {
                        IconButton({ responder(livre) }, enabled = livre.isNotBlank()) {
                            Icon(Icons.Outlined.ArrowUpward, "Enviar resposta")
                        }
                    },
                )
            }
        }
    }
}
