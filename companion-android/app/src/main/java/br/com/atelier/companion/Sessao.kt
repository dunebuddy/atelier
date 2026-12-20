package br.com.atelier.companion

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import br.com.atelier.companion.data.*
import br.com.atelier.companion.model.Tema
import kotlinx.coroutines.launch

class Sessao(app: Application) : AndroidViewModel(app) {
    private val preferencias = app.getSharedPreferences("aparencia", 0)
    val repo: CompanionRepository =
        PreviewCompanionRepository(
                Tema.entries.find { it.name == preferencias.getString("tema", null) }
                    ?: Tema.ESCURO,
                app.assets.open("despesas.png").use { it.readBytes().toList() },
            )
            .also { previa -> viewModelScope.launch { previa.observarValidade() } }

    // Transferências e respostas continuam ao trocar de aba ou girar o aparelho.
    fun executar(acao: suspend CompanionRepository.() -> Unit) {
        viewModelScope.launch { repo.acao() }
    }

    fun escolherTema(tema: Tema) {
        preferencias.edit().putString("tema", tema.name).apply()
        executar { mudarTema(tema) }
    }
}
