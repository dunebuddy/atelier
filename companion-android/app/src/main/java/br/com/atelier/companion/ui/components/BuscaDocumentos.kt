package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BuscaDocumentos(lista: List<ConversaResumo>, fechar: () -> Unit, abrir: (String) -> Unit) {
    var busca by rememberSaveable { mutableStateOf("") }
    ModalBottomSheet(onDismissRequest = fechar, containerColor = cores.surfaceRaised) {
        LazyColumn(Modifier.fillMaxWidth().padding(horizontal = margem)) {
            item {
                Text("Outros documentos", style = tipos.headlineSmall)
                OutlinedTextField(
                    busca,
                    { busca = it },
                    Modifier.fillMaxWidth().padding(vertical = 14.dp),
                    singleLine = true,
                    placeholder = { Text("Título ou código") },
                )
            }
            val resultado =
                lista.filter { it.titulo.contains(busca, true) || it.id.contains(busca, true) }
            if (resultado.isEmpty()) item { Text("Nenhum documento encontrado.") }
            items(resultado) { c ->
                Linha(Icons.Outlined.Description, c.titulo, "#${c.id}") { abrir(c.id) }
            }
        }
    }
}
