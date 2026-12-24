package br.com.atelier.companion.data

import br.com.atelier.companion.model.*

internal object Cenario {
    const val painel = "a3f9c21"
    const val canal = "arquitetura"
    val workspaces = listOf("c0ffee01-demo-a", "c0ffee02-demo-b")
    val nomes = listOf(EscopoDetalhe(workspaces[0], "Atelier"), EscopoDetalhe(workspaces[1], "Trabalho"))
    val pares =
        listOf(
            ParRede("arch", "Arch", listOf("192.168.1.10:7478"), online = true, escopos = workspaces, atual = true),
            ParRede("notebook", "Notebook", listOf("192.168.1.22:7478"), online = true, escopos = workspaces),
            ParRede("mesa", "Mesa", emptyList(), online = false, escopos = emptyList()),
        )
    const val comando = "psql -d custos -v ON_ERROR_STOP=1 -f artefatos/custos.sql"
    const val mesaCustos = "item:42"
    const val docCustosCodigo = "4bbbee3"
    const val terminalDemoId = "term-demo-1"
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
                mesaChave = mesaCustos,
                documentoCodigo = docCustosCodigo,
                documentoTitulo = "Painel de custos",
            ),
            ConversaResumo(
                "b57aa21",
                "Rotina de ingestão",
                "arch",
                CapacidadesConversa(),
                true,
                agente = "claude-code",
                mesaChave = "geral",
            ),
            ConversaResumo(
                "cec2107",
                "Revisão mensal",
                "arch",
                CapacidadesConversa(enviar = true),
                agente = "codex",
                mesaChave = mesaCustos,
                documentoCodigo = docCustosCodigo,
                documentoTitulo = "Painel de custos",
            ),
            // Só aparecem no histórico.
            ConversaResumo(
                "d9324fa",
                "Catálogo de métricas",
                "arch",
                CapacidadesConversa(),
                aberta = false,
                agente = "opencode",
                mesaChave = "geral",
            ),
            ConversaResumo(
                "e998106",
                "Caderno de decisões",
                "arch",
                CapacidadesConversa(enviar = true),
                aberta = false,
                agente = "pi",
                mesaChave = "geral",
            ),
        )
    val mesas =
        listOf(
            MesaResumo(
                chave = mesaCustos,
                titulo = "Painel de custos",
                documentoCodigo = docCustosCodigo,
                documentoTipo = "Horizonte",
                aberta = true,
                ativa = true,
                conversasAtivas = 2,
                totalConversas = 2,
                pendencias = 2,
                terminaisAtivos = 1,
                abasFonte = "ao_vivo",
                terminais = listOf(terminalDemoId),
                conversasLigadas = listOf(painel, "cec2107"),
                abas =
                    listOf(
                        AbaMesa("documento", "Painel de custos", docCustosCodigo, ativa = false),
                        AbaMesa("conversa", "Painel de custos", painel, ativa = true),
                        AbaMesa("conversa", "Revisão mensal", "cec2107", ativa = false),
                        AbaMesa("terminal", "bash · custos", terminalId = terminalDemoId),
                        AbaMesa("visao", "Despesas", abaId = "visao-custos"),
                    ),
            ),
            MesaResumo(
                chave = "geral",
                titulo = "Geral",
                aberta = true,
                ativa = false,
                conversasAtivas = 1,
                totalConversas = 3,
                pendencias = 0,
                terminaisAtivos = 0,
                abas =
                    listOf(
                        AbaMesa("documento", "Notas da semana", docCodigo = "a111"),
                        AbaMesa("conversa", "Rotina de ingestão", "b57aa21", ativa = true),
                    ),
            ),
            MesaResumo(
                "item:73", "Planejamento", "b222", abasFonte = "ultima_foto",
                abasEm = "2026-12-22T17:30:00Z",
                abas = listOf(AbaMesa("documento", "Planejamento", docCodigo = "b222")),
            ),
            MesaResumo("item:98", "Pesquisa", "c333", abasFonte = "indisponivel"),
        )
    val documentoCustos =
        DocumentoDetalhe(
            codigo = docCustosCodigo,
            titulo = "Painel de custos",
            tipoDoc = "Horizonte",
            propriedades =
                listOf(
                    PropriedadeDoc("Status", "Em andamento"),
                    PropriedadeDoc("Prioridade", "Alta"),
                    PropriedadeDoc("Área", "Finanças"),
                ),
            corpo =
                """
                # Painel de custos por equipe

                Consolidado mensal dos gastos de infraestrutura e processamento em lote, removendo estornos internos.

                ## Destaques de novembro
                - Queda geral de **12%** em relação a outubro
                - Maior economia veio da migração do pipeline em lote
                - Consulta SQL pronta em `artefatos/custos.sql`

                ```sql
                SELECT equipe, SUM(valor_liquido) AS total
                FROM custos_mensais
                WHERE competencia = '2026-11'
                GROUP BY equipe;
                ```
                """
                    .trimIndent(),
            atualizadoEm = "2026-12-23 11:40",
            notas =
                listOf(
                    NotaDoc(
                        autor = "Paulo",
                        criadoEm = "Hoje · 11:25",
                        texto = "Validar estornos de novembro antes de fechar a visão executiva.",
                    ),
                    NotaDoc(
                        autor = "Antigravity",
                        criadoEm = "Ontem · 18:10",
                        texto = "Consulta ajustada para ignorar lançamentos duplicados do lote 4.",
                    ),
                ),
        )
    val documentos = listOf(
        documentoCustos,
        DocumentoDetalhe("a111", "Notas da semana", "Nota", corpo = "## Sexta-feira\n\nRevisar a importação dos dois últimos lotes e conferir o fechamento."),
        DocumentoDetalhe("b222", "Planejamento", "Horizonte", corpo = "Preparar a revisão do primeiro trimestre."),
        DocumentoDetalhe("c333", "Pesquisa", "Nota", corpo = "Comparar três alternativas de armazenamento."),
        DocumentoDetalhe("d444", "Ata da reunião", "Nota", corpo = "A equipe decidiu manter o histórico mensal."),
    )
    val terminais =
        listOf(
            TerminalResumo(
                terminalId = terminalDemoId,
                mesaChave = mesaCustos,
                titulo = "bash · custos",
                cwdRelativo = "itens/$docCustosCodigo",
                ativo = true,
            )
        )
    const val saidaTerminalInicial =
        "$ pwd\n~/atelier/workspaces/principal/itens/4bbbee3\n$ git status -sb\n## main\n M artefatos/custos.sql\n$ "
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
