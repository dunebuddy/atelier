package br.com.atelier.companion.data

import br.com.atelier.companion.model.*

internal object Cenario {
    const val painel = "a3f9c21"
    const val canal = "arquitetura"
    val workspaces = listOf("c0ffee01-demo-a", "c0ffee02-demo-b")
    val pares =
        listOf(
            ParRede("arch", "Arch", listOf("192.168.1.10:7478"), online = true, escopos = workspaces, atual = true),
            ParRede("notebook", "Notebook", listOf("192.168.1.22:7478"), online = true, escopos = workspaces),
            ParRede("mesa", "Mesa", emptyList(), online = false, escopos = emptyList()),
        )
    const val comando = "psql -d custos -v ON_ERROR_STOP=1 -f artefatos/custos.sql"
    val conversas =
        listOf(
            ConversaResumo(
                painel,
                "Painel de custos",
                "arch",
                CapacidadesConversa(enviar = true, permissao = true),
                emAndamento = true,
                temPastaTrabalho = true,
                temPlano = true,
                agente = "antigravity",
            ),
            ConversaResumo("b57aa21", "Rotina de ingestão", "arch", CapacidadesConversa(), true, agente = "claude-code"),
            ConversaResumo("cec2107", "Revisão mensal", "arch", CapacidadesConversa(enviar = true), agente = "codex"),
            // as duas últimas já foram fechadas no PC: aparecem em "Recentes"
            ConversaResumo("d9324fa", "Catálogo de métricas", "arch", CapacidadesConversa(), aberta = false, agente = "opencode"),
            ConversaResumo("e998106", "Caderno de decisões", "arch", CapacidadesConversa(), aberta = false, agente = "pi"),
        )
    val eventos =
        listOf(
            EventoConversa(
                1,
                painel,
                "Separa os custos por equipe e me mostra o que mudou em novembro.",
                true,
            ),
            EventoConversa(
                2,
                painel,
                "Agrupei as despesas por equipe e retirei os estornos. Em novembro, o gasto caiu 12%.\n\nA consulta está pronta para validar no Arch.",
                acoes =
                    listOf(
                        "Leu novembro.csv",
                        "Leu custos.sql",
                        "Leu notas.txt",
                        "Leu relatorio.md",
                        "Executou git status",
                        "Executou git diff",
                    ),
                arquivo = "artefatos/custos.sql",
                agente = "antigravity",
                arquivos = listOf("artefatos/custos.sql"),
            ),
            EventoConversa(
                1,
                "b57aa21",
                "A importação está em curso. Ainda faltam dois lotes de novembro.",
                agente = "claude-code",
            ),
            EventoConversa(
                1,
                "cec2107",
                "Fechei a revisão de outubro. O próximo passo é conferir os lançamentos de novembro.",
                agente = "codex",
            ),
            EventoConversa(
                1,
                "d9324fa",
                "O catálogo já inclui as definições de custo líquido e custo por equipe.",
            ),
            EventoConversa(1, "e998106", "Registrei a decisão de manter o histórico mensal."),
        )
    val plano =
        listOf(
            PlanoItem("Conferir os lançamentos", concluido = true),
            PlanoItem("Agrupar custos por equipe", concluido = true),
            PlanoItem("Validar a consulta", atual = true),
            PlanoItem("Atualizar o painel"),
            PlanoItem("Entregar o relatório"),
        )
    val tarefas =
        listOf(
            TarefaOrquestrador(
                "Revisar critérios de rateio", "Analista",
                agente = "claude-code", agora = "cargo test --lib rateio", esforco = "medium",
            ),
            TarefaOrquestrador(
                "Importar último lote", "Ingestão", esperaExterna = true,
                agente = "codex", estado = "esperando", agora = "Pede permissão: gravar no banco",
            ),
            TarefaOrquestrador("Conferir totais", "Analista", concluida = true, agente = "claude-code"),
            TarefaOrquestrador("Ajustar consulta", "Dados", concluida = true, agente = "codex"),
        )
    val canais =
        listOf(
            CanalSwarm(canal, "#arquitetura", false, 2, 3),
            CanalSwarm("dados", "#dados", false, 1, 2),
            CanalSwarm("lina", "Lina", true, 1, 1),
        )
    val mensagens =
        listOf(
            MensagemSwarm(
                canal,
                "Lina",
                "Orquestradora",
                "@casa/12",
                "Temos duas formas de manter o histórico do painel.",
            ),
            MensagemSwarm(
                canal,
                "Caio",
                "Dados",
                "@arch/04",
                "Guardamos o consolidado mensal ou os lançamentos diários?",
                true,
            ),
            MensagemSwarm(
                "dados",
                "Caio",
                "Dados",
                "@arch/04",
                "Fechei a conferência dos estornos de novembro.",
            ),
            MensagemSwarm(
                "lina",
                "Lina",
                "Orquestradora",
                "@casa/12",
                "O resumo está em relatorio.md. Posso continuar assim que a consulta for aprovada.",
            ),
        )
}
