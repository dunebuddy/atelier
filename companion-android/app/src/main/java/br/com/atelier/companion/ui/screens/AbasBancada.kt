package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.ui.semantics.Role

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FaixaAbas(mesa: MesaResumo, ativa: AbaMesa?, selecionar: (AbaMesa) -> Unit, adicionar: () -> Unit) {
    var todas by rememberSaveable(mesa.chave) { mutableStateOf(false) }
    val lista = rememberLazyListState()
    LaunchedEffect(ativa, mesa.abas) {
        val indice = mesa.abas.indexOf(ativa)
        val area = lista.layoutInfo
        val visivel = area.visibleItemsInfo.any {
            it.index == indice && it.offset >= area.viewportStartOffset && it.offset + it.size <= area.viewportEndOffset
        }
        if (indice >= 0 && !visivel) lista.scrollToItem(indice)
    }
    Row(Modifier.fillMaxWidth().background(cores.frame).testTag("faixa_abas"),
        verticalAlignment = Alignment.CenterVertically) {
        LazyRow(Modifier.weight(1f), state = lista, contentPadding = PaddingValues(4.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            itemsIndexed(mesa.abas) { indice, aba ->
                val atual = aba === ativa
                val cor = if (atual) cores.link else cores.textSecondary
                Row(Modifier.height(48.dp).widthIn(max = 160.dp)
                    .background(if (atual) cores.primary.copy(alpha = .14f) else cores.frame, formas.small)
                    .selectable(atual, role = Role.Tab) { selecionar(aba) }
                    .testTag("aba_bancada_$indice").padding(horizontal = 10.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Icon(iconeDaAba(aba.tipo), rotuloTipoAba(aba.tipo), Modifier.size(18.dp), tint = cor)
                    Text(aba.titulo.ifBlank { rotuloTipoAba(aba.tipo) }, Modifier.weight(1f, false),
                        style = tipos.labelLarge, color = if (atual) cores.textPrimary else cor,
                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (aba.pendencias > 0) Badge(containerColor = cores.atencao, contentColor = cores.sobreAtencao) {
                        Text(aba.pendencias.toString())
                    } else if (aba.emAndamento) PontoConexao(true)
                }
            }
        }
        IconButton(adicionar, Modifier.testTag("btn_abrir_aba")) { Icon(Icons.Outlined.Add, "Abrir na bancada") }
        if (mesa.abas.size > 4) TextButton({ todas = true }, Modifier.testTag("btn_abas_bancada"),
            contentPadding = PaddingValues(horizontal = 8.dp)) {
            Text("▣ ${mesa.abas.size}")
        }
    }
    HorizontalDivider(color = cores.outline)
    if (todas) ModalBottomSheet(onDismissRequest = { todas = false }, containerColor = cores.surfaceRaised) {
        LazyColumn(Modifier.testTag("folha_abas_bancada"), contentPadding = PaddingValues(margem)) {
            item { Text("Abas de ${mesa.titulo}", style = tipos.titleLarge) }
            items(mesa.abas) { aba ->
                Linha(iconeDaAba(aba.tipo), aba.titulo.ifBlank { rotuloTipoAba(aba.tipo) },
                    rotuloTipoAba(aba.tipo), destaque = aba === ativa,
                    fim = { if (aba === ativa) Icon(Icons.Outlined.Check, "Selecionada") }) {
                    todas = false
                    selecionar(aba)
                }
            }
        }
    }
}

@Composable
fun AvisoFoto(mesa: MesaResumo) {
    if (mesa.abasFonte != "ultima_foto") return
    val hora = mesa.abasEm?.let { dataCurta(it, foto = true) }
    Text("Última foto${hora?.let { " de $it" }.orEmpty()} (PC em outro workspace)",
        Modifier.fillMaxWidth().background(cores.surfaceInset).padding(horizontal = margem, vertical = 6.dp),
        style = tipos.labelMedium, color = cores.textSecondary)
}

@Composable
fun AvisoBancada(titulo: String, descricao: String, botao: String, acao: () -> Unit) {
    Box(Modifier.fillMaxSize().padding(margem), contentAlignment = Alignment.Center) {
        Surface(shape = formas.large, color = cores.surfaceRaised) {
            Column(Modifier.padding(22.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(titulo, style = tipos.titleLarge)
                Text(descricao, color = cores.textSecondary)
                Button(acao) { Text(botao) }
            }
        }
    }
}
