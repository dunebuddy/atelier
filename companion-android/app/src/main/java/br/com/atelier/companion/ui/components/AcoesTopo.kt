package br.com.atelier.companion.ui.components

import androidx.compose.runtime.*
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.rotuloWorkspace

/** Leitores avulsos mantêm a mesma identificação e a folha rápida da bancada. */
@Composable
fun AcoesTopo(
    repo: CompanionRepository,
    titulo: String,
    voltar: () -> Unit,
    atencao: () -> Unit,
    acoes: List<Pair<String, () -> Unit>>,
) {
    val estado by repo.conexao.collectAsState()
    val ids by repo.workspacesAutorizados.collectAsState()
    val detalhes by repo.escoposDetalhe.collectAsState()
    val ativo by repo.workspaceAtivo.collectAsState()
    val pendencias by repo.pendencias.collectAsState()
    AtelierTopBar(
        titulo, rotuloWorkspace(ativo, ids, detalhes), estado?.mandatario?.nome ?: "PC",
        estado?.reconectando == false, pendencias.size, true, voltar, atencao, acoes,
    )
}
