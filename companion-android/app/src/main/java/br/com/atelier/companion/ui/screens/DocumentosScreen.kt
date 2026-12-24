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
fun DocumentosScreen(
    repo: CompanionRepository, atualizar: Int, paginas: PaginacaoCatalogo<CatalogoDocumentos>,
    abrir: (DocumentoResumo) -> Unit,
) {
    val lista = rememberLazyListState()
    val capacidades by repo.capacidades.collectAsState()
    if (capacidades?.contains("documento_listar") == false) {
        Text("Atualize o Atelier no PC para listar documentos", Modifier.padding(margem))
        return
    }
    var busca by rememberSaveable { mutableStateOf("") }
    var favoritos by rememberSaveable { mutableStateOf(false) }
    var visao by rememberSaveable { mutableStateOf<String?>(null) }
    paginas.Consultar(busca, favoritos, visao, atualizar, capacidades,
        buscar = { repo.listarDocumentos(busca.trim().ifEmpty { null }, visao, favoritos, it) },
        proximo = { it.proximoDeslocamento },
        anexar = CatalogoDocumentos::anexar,
    )
    val catalogo = paginas.resultado
    val visoes = catalogo?.visoes.orEmpty()
    Column(Modifier.fillMaxSize().padding(horizontal = margem).testTag("catalogo_documentos")) {
        Spacer(Modifier.height(12.dp))
        BuscaCatalogo(busca, "Título ou #código") { busca = it }
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            FilterChip(!favoritos && visao == null, { favoritos = false; visao = null }, { Text("Todos") })
            FilterChip(favoritos, { favoritos = !favoritos; visao = null }, { Text("Favoritos") },
                leadingIcon = { Icon(Icons.Outlined.Star, null, Modifier.size(16.dp)) })
            visoes.forEach { v ->
                FilterChip(visao == v.id, { favoritos = false; visao = v.id },
                    { Text("${v.nome} · ${v.contagem}") })
            }
        }
        if (paginas.carregandoInicio || paginas.falhouInicio) {
            paginas.Rodape("Catálogo indisponível")
            return@Column
        }
        val documentos = catalogo?.documentos.orEmpty()
        LazyColumn(Modifier.fillMaxSize(), state = lista) {
            items(documentos) { doc ->
                Linha(if (doc.favorito) Icons.Outlined.Star else Icons.Outlined.Description,
                    doc.titulo, if (doc.codigo.isBlank()) doc.tipoDoc else "#${doc.codigo} · ${doc.tipoDoc}",
                    destaque = doc.favorito,
                    fim = { if (doc.temMesaAberta) Icon(Icons.Outlined.Dashboard, "Bancada aberta") }
                ) { abrir(doc) }
            }
            if (documentos.isEmpty()) item { Text("Nenhum documento encontrado.") }
            item { paginas.Rodape("Catálogo indisponível") }
        }
    }
}
