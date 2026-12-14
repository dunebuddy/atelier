# Chat de agentes no atelier: levantamento de funcionalidades

Pesquisa feita em 2026-12-14 para o chat único do atelier (Claude Code, Codex e Antigravity via Agent Client Protocol).
As fontes são docs oficiais, changelogs, posts e fóruns de 2025–2026; os links estão em cada seção e no fim.

## Como ler

Cada linha das tabelas traz a funcionalidade, o que ela faz, quem tem e a viabilidade sobre ACP. A coluna **ACP** usa três etiquetas:

- **ACP**: o protocolo entrega o dado ou a ação. O atelier só desenha a tela.
- **ACP parcial**: o protocolo entrega parte do que é preciso, ou só alguns agentes mandam o dado. O atelier completa o resto.
- **App**: o protocolo não ajuda. O atelier faz sozinho (banco, UI, arquivos, git, SO).

O que o ACP entrega hoje (spec v1 estável, com a v2 em *Preview* desde 2026-11-20; ver [atualizações do ACP](https://agentclientprotocol.com/updates)):

- mensagens em streaming, com `messageId` desde jun/2026, e pensamento (*thought chunks*);
- chamadas de ferramenta (com título, tipo, status, conteúdo em diff ou terminal, locais de arquivo e, desde set/2026, nome programático);
- plano (`plan`) com entradas `content`, `priority` (high/medium/low) e `status` (pending/in_progress/completed). Desde nov/2026 há várias listas por sessão (`plan_update`/`plan_removed`), cada uma com `planId` e no formato checklist ou markdown ([RFD](https://agentclientprotocol.com/rfds/plan-operations));
- comandos de barra anunciados (`available_commands_update`);
- modos (`session/set_mode`) e *config options* para modelo, modo, nível de raciocínio, velocidade e opções liga/desliga ([fev, jun, jul e nov/2026](https://agentclientprotocol.com/updates));
- pedidos de permissão e *elicitation*, que são formulários estruturados e URLs (jul/2026);
- uso da sessão: `usage_update` com `used`, `size` e `cost` opcional, estável desde 2026-06-05 ([RFD session usage](https://agentclientprotocol.com/rfds/session-usage));
- sessões: `session/list`, `session/resume`, `session/close`, `session/delete`, `session/set_title` (2026-12-09) e `session_info_update`;
- compactação na linha do tempo (out/2026), `notice` (por exemplo, "servidor MCP indisponível"), subagentes como sessões filhas (nov/2026), `systemPrompt` fornecido pelo cliente em modo *append* (nov/2026), `additionalDirectories` (raízes extras de workspace, jun/2026), cancelamento e imagens no prompt.

Três avisos valem para tudo o que segue:

1. **Nem todo agente manda tudo.** O Zed avisa que restaurar o histórico, os checkpoints e a exibição de tokens "dependem da integração do agente". Ele também não consegue *steering* com agentes externos, porque não detecta o fim do turno ([Zed Agent Panel](https://zed.dev/docs/ai/agent-panel.html)).
2. **A lista de tarefas do Claude Code pode vir vazia.** Pela doc oficial, as ferramentas de to-do só vêm ligadas por padrão até Opus 4.7, Sonnet 4.6 e Haiku 4.5. Nos modelos novos a lista fica vazia, a menos que se defina `CLAUDE_CODE_ENABLE_TODO_TOOLS=1` ([interactive mode, "Task list"](https://code.claude.com/docs/en/interactive-mode.md)). Para o atelier, isso quer dizer que o agente Claude deve ser lançado com essa variável, ou o `plan` do ACP não chega.
3. **O Cursor agora aparece como "Grok Build".** As docs do Cursor redirecionam para `docs.grok.com`, e o changelog leva o título "Cursor is now Grok Build". Neste relatório ele continua sendo chamado de Cursor.

---

## 1. Composição de mensagem

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Enter envia, Shift+Enter quebra linha | É o padrão de todos | Todos | App |
| Editor expansível | Aumenta a caixa para prompts longos (Shift+Alt+Esc no Zed) ou abre num editor externo (Ctrl+G no Claude Code CLI) | Zed, Claude Code | App |
| `@` menções | Arquivo, pasta, símbolo, linhas (`@app.ts#5-10`), terminal (`@terminal:nome`), diagnósticos, diff da branch, URL, conversas anteriores, regras e skills | Zed, Claude Code, Antigravity, Cursor, Copilot (`#`), Windsurf | ACP parcial: o prompt aceita `resource_link`/`resource`, mas a busca e o menu são do app |
| `@conversa` | Cita outra conversa: vai o título e o id, ou um resumo | Antigravity (`@conversation:`), Zed (threads anteriores), Windsurf (resumo, checkpoints ou trechos), Cursor (side chat) | App, e é a base para "consultar a árvore de workspaces" |
| `@regras` manual | Anexa o texto inteiro de uma regra | Antigravity (`@rules:`) | App |
| Citar trecho | Seleciona texto da resposta, de um arquivo, diff, artefato ou terminal, clica em **Quote** (Ctrl+L) e o trecho vira um chip acima da caixa | Antigravity, Zed (`cmd->` adiciona a seleção) | App |
| Seleção automática | Manda o arquivo aberto e a seleção do editor, mostra "N linhas selecionadas" e tem um X para tirar | Claude Code VS Code, Copilot | App |
| Comandos `/` | Menu com os comandos que o agente anuncia mais os do app | Todos | ACP (`available_commands_update`), mais os comandos locais do app |
| `!comando` | Roda um comando de shell direto, sem passar pelo agente, e a saída entra no contexto | Claude Code, Copilot (`!`), Warp (detecta sozinho se é comando ou prompt) | App, com a saída mandada como contexto |
| Sugestão de prompt | Texto cinza na caixa vazia, aceito com Tab | Claude Code desktop, Codex ("Composer Predictions") | App |
| Prompts salvos e presets | Prompts reutilizáveis, presets de agente+modelo+modo | JetBrains Air, Warp, Copilot (prompt files) | App |
| Seletor de modelo e esforço | Modelo, esforço (low…max), thinking liga/desliga e favoritos; no Zed vale só para esta thread com Cmd+Enter | Zed, Claude Code, Cursor, Codex | ACP (`configOptions` do tipo model, thought level e speed) |
| Seletor de modo de permissão | Manual, Accept edits, Plan, Auto e Bypass; no Antigravity, Auto e Turbo | Claude Code, Antigravity, Cursor | ACP (`session/set_mode` e config options) |
| Fila de mensagens | Enviar enquanto o agente trabalha põe na fila. Dá para reordenar arrastando, editar, apagar ou usar **Send now** | Zed, Claude Code (cinza até ser lido, Up retira da fila), Cursor, Copilot, Windsurf | App (a fila é do cliente), e o envio segue o ACP normal |
| Steering | Mensagem que entra no meio do turno. O Copilot tem um botão com três opções: "Add to Queue", "Steer with Message" e "Stop and Send" | Copilot, Cursor (Enter duas vezes), Zed (só o agente dele), Claude Code (a fila entra entre ferramentas) | ACP parcial: sem turno aberto, só dá `cancel` e reenviar. Claude Code via ACP aceita prompt no meio do turno conforme o adaptador |
| Rascunho preservado | Guarda o rascunho por conversa e recupera o texto apagado | Claude Code ("bring back a cleared draft") | App |
| Pergunta lateral `/btw` | Pergunta sem poluir a conversa, num painel lateral, e pode virar conversa nova | Claude Code, Antigravity, Cursor (`/side`) | ACP parcial: precisa de sessão paralela (fork) ou de um prompt efêmero |

## 2. Streaming e leitura

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Streaming de texto em markdown | Texto progressivo, código com destaque e botão de copiar | Todos | ACP |
| Pensamento recolhível | Bloco "Thinking" cinza, recolhido por padrão | Zed, Claude Code, Cursor, Copilot | ACP (`agent_thought_chunk`) |
| Modos de visão | Compacto, Normal ou Verbose; o "Focus view" recolhe ferramentas e pensamento; o Copilot junta "Completed N steps" | Claude Code (Normal/Thinking/Verbose), Copilot (Compact/Verbose/Conversation) | App |
| Indicador de progresso persistente | Animação contínua até o fim e rodapé "Working · 12s · 1.1k tokens" | Copilot | App, com os tokens vindos do `usage_update` |
| Diagramas Mermaid renderizados | Fluxogramas desenhados em vez de código | Claude Code VS Code (New Look), Antigravity | App |
| HTML ou visual interativo | O agente gera um widget que abre no painel lateral | Antigravity (`/generative_ui`), Copilot (visual responses) | App, e o atelier já abre HTML |
| Imagens e vídeo na resposta | Carrossel de mídia e salvar imagem | Copilot, Antigravity, Cursor | ACP (conteúdo de imagem) e App |
| Busca na conversa | Ctrl+F que também acha dentro de blocos recolhidos | Copilot, Claude Code, Cursor | App |
| Navegação por prompts | Pula entre os seus prompts, prompt fixo no topo ao rolar, trilho de navegação | Zed (Ctrl+Alt+PgUp/PgDn), Copilot (sticky prompts), Antigravity (navigator rail) | App |
| Copiar, favoritar e exportar | Copiar a resposta, marcar com bookmark, exportar a conversa em markdown | Claude Code (`/copy`, `/bookmarks`, `/export`), Zed (abrir thread como markdown) | App |
| Resumo ao voltar | Uma linha de "o que aconteceu enquanto você saiu" | Claude Code (session recap) | App: dá para gerar com um prompt efêmero ou um modelo local |
| Avisos fora da conversa | "MCP indisponível" e afins numa faixa | ACP `notice` | ACP |

## 3. Ferramentas e diffs

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Cartão de ferramenta | Ícone por tipo (ler, editar, buscar, executar, web), título, status (pendente, rodando, ok, erro) e corpo recolhível | Todos | ACP (`tool_call` e `tool_call_update`, com `kind` e `status`) |
| Diff inline no chat | Bloco +/− com o nome do arquivo, abre o diff completo | Zed, Claude Code, Codex, Antigravity | ACP (conteúdo `diff` com oldText e newText) |
| Terminal embutido no cartão | Saída ao vivo do comando, que continua depois do turno | Zed, Claude Code | ACP (`terminal/*`, o cliente hospeda o terminal), e o atelier já tem terminal |
| Mandar para segundo plano | Botão "Run in background" num comando ou subagente demorado | Claude Code VS Code | ACP parcial (depende do agente) |
| Seguir o agente | Mira que faz o editor pular para cada arquivo tocado | Zed | ACP (`locations` na tool call) |
| Pedido de permissão | Cartão com Permitir uma vez, Sempre, Negar e "Negar com comentário"; o diff abre ao lado | Todos | ACP (`session/request_permission` com opções) |
| Formulário do agente | Perguntas estruturadas (múltipla escolha, campos, URL de login) | Claude Code (AskUserQuestion), Air ("Agent questions"), ACP elicitation | ACP (elicitation) |
| Contador de mudanças | "3 files changed +38 −0", com botão **Review** | Antigravity, Zed, Claude Code desktop | App: soma os diffs das tool calls ou roda `git diff` |
| Lista de arquivos editados | Acordeão com os arquivos e Keep/Undo por arquivo ou tudo | Zed, Copilot (working set), Cursor | App |
| Aceitar ou rejeitar por trecho | Keep/Reject por hunk num multi-buffer | Zed, Claude Code (até 100 mudanças), Cursor | App (git e diff locais). Em modo YOLO é revisão depois do fato |
| Indicador "sem ferramentas" | Aviso quando o modelo não suporta tools ou MCP | Zed | App |
| Browser do agente | O agente navega, clica, tira screenshot, grava vídeo e mostra um "halo azul" enquanto controla | Antigravity, Cursor, Claude Code (`@browser`, painel Browser) | App: o atelier já abre sites, e o controle viria por MCP |

## 4. Plano e tarefas (o ponto forte do Antigravity)

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Lista de tarefas ao vivo | O agente quebra o pedido em passos e vai marcando pendente, em andamento e feito | Antigravity (`task.md` e a aba Task), Claude Code (Ctrl+T), Cursor (to-dos), Copilot, Windsurf, Warp, Zed (plano ACP) | **ACP** (`plan`, ou `plan_update` com vários planos) |
| Contagem de progresso | "4 de 6 concluídas" | Warp, Antigravity (conta os itens finalizados), Zed (contagem por status) | App (derivado do plano) |
| Passo expansível | Clicar no passo mostra as tool calls e diffs feitos naquele passo | Antigravity 2.34+ (live checklist), Antigravity IDE (task groups com "progress updates" recolhidos) | App: associa as tool calls ao item `in_progress` no momento em que chegam |
| Passos paralelos | Vários itens "rodando" ao mesmo tempo | Antigravity (live checklist) | ACP (vários `in_progress`) |
| Cancelado ou pulado | Estado ■ cancelado, mais o resumo final explicando o que ficou de fora | Warp | App (pelo resumo do agente); o ACP v1 não tem status "cancelado" |
| Marcador de passo concluído | Uma linha discreta no fluxo da conversa a cada item fechado | Warp | App |
| Editar a lista | Pedir em linguagem natural para acrescentar ou trocar passos; no Cursor, editar direto o markdown do plano | Copilot, Windsurf, Cursor | ACP parcial: edição direta não volta pelo protocolo, então o app manda um prompt "atualize o plano: …" |
| Plano de implementação | Documento markdown (objetivo, mudanças propostas, diff) com botão **Proceed** azul antes de mexer em código | Antigravity, Claude Code (`/plan` abre o markdown), Cursor (Shift+Tab, "Build") | ACP (modo plan, com o plano em markdown via `plan_update`) e App (o botão Proceed troca o modo e manda "pode seguir") |
| Comentários no plano | Seleciona um trecho, comenta, e vira um chip "2 Comments" na próxima mensagem | Antigravity, Claude Code VS Code (comentários inline no plano), Codex (anotações) | App (o atelier já tem comentários em arquivos) |
| Walkthrough | Markdown final com resumo, mudanças por arquivo com links, o que foi testado, comandos e saídas, screenshots. Não bloqueia | Antigravity | App: pedir no system prompt, abrir como arquivo e cartão |
| Vários planos | Estratégia geral mais um checklist detalhado, em painéis empilhados ou num seletor | ACP plan operations, Zed (mostra o mais recente não vazio) | ACP |
| Plano concluído recolhido | Mantém como registro, recolhido, em vez de sumir | Recomendação do RFD do ACP | App |
| Seção "pendente de você" | As aprovações pendentes juntas no fim do grupo de tarefas | Antigravity (task groups) | App |
| Metas longas | `/goal` para objetivos longos com loop | Antigravity, Cursor | ACP (comando anunciado) |

## 5. Contexto e custo

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Medidor de contexto | Anel ou percentual de uso da janela | Claude Code (VS Code aparece só acima de 50%; desktop tem o cartão "Context"), Cursor (anel ou pizza perto do modelo), Copilot 1.113+, Windsurf (no rodapé), JetBrains AI, Zed (perto do seletor de perfil), Codex (`/status`; o indicador visível vai e volta) | **ACP** (`usage_update.used/size`) |
| Detalhe por categoria | Ao passar o mouse, total e divisão em sistema, ferramentas, MCP, regras, mensagens; `/context` mostra uma grade | Copilot (hover), Claude Code (`/context`), Antigravity CLI (grade "Context Usage") | ACP parcial: o ACP só dá o total, mas o `/context` do agente pode ser chamado como comando |
| Cores por faixa | Normal abaixo de 75%, amarelo em 75–90%, laranja em 90–95% sugerindo resumir ou abrir nova, vermelho acima de 95% avisando que o próximo prompt pode falhar | Recomendação oficial do RFD do ACP | App |
| Compactar | `/compact`, e `/compact <foco>` para escolher o que manter | Claude Code, Zed, Antigravity, Codex, Cursor (`/summarize`) | ACP (comando anunciado) |
| Compactação visível | Marcador "Context Compacted" / "Summarized conversation" que abre o resumo | Zed, Claude Code, ACP (out/2026) | ACP |
| Resumir um trecho | Resumir daqui em diante, ou daqui para trás | Claude Code (`/rewind`) | ACP parcial (depende do agente) |
| Nova conversa a partir de resumo | Abre conversa nova semeada com o resumo da atual | Zed ("New From Summary"), Antigravity (`/btw`, "Continue as New") | App: é o mesmo mecanismo da troca de agente |
| Banner de limite | Perto do limite, sugere abrir nova | Zed (modelos menores que 80k) | App |
| Cache do prompt | Relógio mostrando quando o cache expira (depois disso fica mais caro) | Claude Code VS Code | App (estimado pelo tempo desde o último turno) |
| Custo e uso do plano | Custo da sessão, barras de limite do plano, créditos | Claude Code (`/usage`), Air (créditos), ACP `cost` | ACP (`cost` opcional) e comando `/usage` |
| Memórias automáticas | O agente salva fatos do projeto | Windsurf, Claude Code (auto memory) | App, e no atelier as notas e documentos já fazem esse papel |

## 6. Sessão, histórico e branching

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Lista de conversas por projeto | Barra lateral agrupada por projeto ou workspace, com status (Precisa de você, Trabalhando, Concluída) e filtros | Claude Code (VS Code e desktop), Zed (Threads Sidebar), Codex, Antigravity (agrupa por status), Air | ACP (`session/list` e `session_info_update`) e App (para o vínculo ao workspace) |
| Título automático e renomear | Título gerado e editável, com opção de regenerar | Zed, Claude Code, ACP (`session/set_title`, dez/2026) | ACP |
| Arquivar e apagar | Arquiva sozinho depois de 14 dias; apagar pede confirmação | Claude Code VS Code, Zed | ACP (`session/delete`) e App |
| Grupos de conversas | Grupos manuais criados com o botão direito | Claude Code VS Code | App |
| Retomar depois de reiniciar | Volta a conversa e até continua o passo interrompido | Claude Code VS Code | ACP (`session/resume` / `load`) |
| Busca no histórico | Ctrl+K busca por título, projeto e texto completo | Antigravity, Cursor | App (indexar a transcrição local) |
| Editar e reenviar | Clica numa mensagem enviada, edita e reenvia | Zed, Copilot, ChatGPT, Claude.ai (com setas ‹1/2› entre versões) | App: rewind e reenvio. Sem rewind no agente, vira fork |
| Fork | `/fork` ou o botão de ramo no turno; bifurca na pasta atual ou num worktree novo; faixa "Forked from" abre o original lado a lado | Antigravity, Claude Code (`/branch`, "Fork session from here"), ChatGPT ("Branch in new chat", jul–set/2025), Copilot (`/fork`), Cursor | ACP parcial: o v1 não tem fork padrão (a lista de atualizações não traz). Dá para usar o comando do agente ou reconstruir via handoff |
| Rewind | Volta a conversa, o código ou os dois | Claude Code, Copilot (Restore Checkpoint), Antigravity (revert mantendo arquivos) | ACP parcial (comando do agente) e App (checkpoint de arquivos via git) |
| Retry e regenerar | Gera de novo a última resposta, às vezes com outro modelo | ChatGPT, T3 Chat, Claude.ai | App |
| Exportar ou compartilhar | Markdown, link público | Zed, Claude Code (`/export`); o Windsurf removeu os links | App |
| Conversa fora de projeto | Chat rápido numa pasta de rascunho | Antigravity | App |

## 7. Vários agentes e troca

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Escolher o agente por conversa | "New Thread…", escolhendo entre agente nativo, externo ou terminal | Zed, JetBrains AI e Air (Claude Agent, Codex, Junie, e o registry ACP) | ACP (o registry do ACP, mar/2026) |
| Conversas paralelas | Várias rodando, cada uma com o próprio contexto | Todos os modernos | App |
| Isolamento por worktree | Cada conversa num git worktree, com merge de volta | Zed, Codex, Claude Code desktop (padrão), Cursor, Windsurf, Antigravity | App |
| Best-of-N | O mesmo prompt para N agentes ou modelos, compara e escolhe | Cursor 2.0 (até 8 em paralelo) | App |
| Subagentes visíveis | Painel ou mapa com os subagentes e tarefas de fundo; clicar abre a conversa do subagente, e dá para falar direto com ele | Claude Code (`/tasks`), Antigravity (seção Subagents), ACP (subagent sessions, nov/2026) | ACP (v2, sessões filhas) |
| Handoff entre agentes | Passar a conversa para outro agente | VS Code (handoffs entre custom agents, "delegate" para o cloud agent), Zed (só "New From Summary") | **App**. Nenhum produto faz entre Claude, Codex e Antigravity. O atelier serializa a transcrição e manda como `resource` ou `systemPrompt` (append) na sessão nova |
| Orquestrador | Um modelo planejador mais um executor rápido | Antigravity | Não se aplica (cada agente faz o seu) |
| Presets por agente | Agente, modelo e modo salvos | JetBrains Air | App |
| Registro e instalação de agentes | Descobrir e instalar agentes ACP | Air, Zed, ACP Registry | ACP |

## 8. Arquivos, anexos e menções

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Colar ou arrastar imagem | Screenshot direto na caixa | Todos | ACP (prompt `image`, se o agente anuncia) |
| Anexar arquivo com + | PDF, docs, outros arquivos | Claude Code, Antigravity, Codex | ACP (`resource`/`resource_link`) |
| Chips de contexto | Cada anexo ou menção vira um chip removível, com nome e linhas | Antigravity, Zed, Warp | App |
| Diretórios extras | Dar ao agente acesso a outras pastas além do `cwd` | ACP `additionalDirectories` (jun/2026), Antigravity (projetos multipasta) | ACP. É o que permite "ver" pai, filhos e irmãos na árvore |
| Painel lateral de saídas | Abas para artefatos, arquivos, diffs, terminais, subagentes, links, PRs, uploads; seções com "See all" | Antigravity (Overview panel e side panel), Claude Code desktop (painéis arrastáveis) | App |
| Preview de arquivo citado | Clicar num caminho HTML, PDF ou vídeo abre no painel | Claude Code desktop, Antigravity | App (o atelier já faz) |
| Contexto do IDE | O agente lê os últimos comandos do terminal e as abas abertas | Claude Code VS Code | App, via MCP (o atelier já tem MCP próprio) |

## 9. Revisão e checkpoints

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Checkpoint por prompt | Snapshot dos arquivos a cada prompt e "Restore checkpoint" ao passar o mouse | Cursor, Copilot, Claude Code, Windsurf (checkpoints com nome) | App: commit ou stash num ref oculto do git, ou cópia de arquivos tocados pelas tool calls |
| Prévia do checkpoint | Ver os arquivos naquele ponto antes de restaurar | Cursor | App |
| Revisão da sessão | Aba com todas as mudanças da conversa | Claude Code (Review Session Changes), Antigravity (pane Review com stage, commit e push) | App |
| Comentar linha do diff | Comentários em linhas mandados de uma vez com Ctrl+Enter, e o agente corrige | Claude Code desktop, Codex, Antigravity, Air (code notes) | App: compõe o prompt com arquivo:linha mais o comentário |
| Cartão de code review | Achados por arquivo, com "Fix this one" e "Apply fixes" | Claude Code desktop | App |
| Commit, PR e status de CI | Commit e PR pelo chat, PR com status ao vivo | Claude Code, Codex, Antigravity | App |

## 10. Voz

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Ditado | Microfone na caixa, transcreve para texto | Claude Code, Windsurf, Cursor (com palavra-chave para enviar), Warp, Copilot, Codex, Antigravity | App (o atelier já tem ditado local) |
| Palavra de envio | Dizer "enviar" manda a mensagem | Cursor 2.0 | App |
| Modo voz ao vivo | Conversa falada: barra de chamada, mudo, velocidade de 0,75 a 2x, transcrição salva, responde permissões por voz (destrutivas só por clique) | Antigravity (Gemini Live), Copilot (experimental) | App (exigiria TTS; fora do escopo inicial) |
| Atualizações faladas | O agente narra o progresso de tempos em tempos | Antigravity | App |

## 11. Notificações e trabalho em segundo plano

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Notificação do SO | Quando termina ou quando precisa de você, só se a janela não estiver em foco | Zed, Copilot, Claude Code desktop, Antigravity (push), Codex | App (pelo fim do `prompt` e pelo `request_permission`) |
| Som ao terminar | Toca um som | Zed | App |
| Ponto colorido na aba | Azul quando espera permissão, laranja quando terminou escondida | Claude Code VS Code | App |
| Status na lista | Precisa de você, Trabalhando, Concluída, Não lida | Claude Code, Antigravity (Inbox) | App |
| Impedir suspensão | Não deixa o PC dormir durante a geração | Zed | App |
| Tarefas de fundo | Lista de comandos longos e subagentes, com cancelar | Claude Code, Antigravity | ACP parcial (v2, background work) |
| Agendamento | Conversas por timer ou cron | Antigravity (Automations, `/schedule`), Codex, Claude Code | App |
| Limite de chamadas e continuar | Pausa depois de N ferramentas e oferece "Continue" ou auto-continue | Windsurf (40) | Não se aplica |

## 12. Aparência e layout

| Funcionalidade | O que faz | Quem tem | ACP |
|---|---|---|---|
| Chat como aba ou barra lateral | O chat vive num editor-aba ou no painel lateral | Claude Code VS Code, Zed | App (o atelier tem metades esquerda e direita e workspaces) |
| Dividir conversas | Ctrl+D para dividir à direita, Ctrl+Shift+D para baixo | Antigravity | App |
| Maximizar painel com compositor flutuante | Painel por cima do chat e uma pílula flutuante com o status e a caixa de follow-up | Antigravity | App |
| Painéis arrastáveis | Chat, diff, browser, terminal, arquivos e plano lado a lado | Claude Code desktop | App |
| Tela vazia acolhedora | Sugestões de tarefas em cartões ("Start session") | Claude Code desktop | App |
| Fonte e densidade | Fonte do chat configurável, modo compacto | Claude Code, Copilot | App |
| Feedback | Joinha para cima ou para baixo | Zed | Não se aplica |

## 13. Atalhos (referência)

| Ação | Referência de mercado |
|---|---|
| Nova conversa | Ctrl+N (Zed, Claude desktop) |
| Lista de conversas | Ctrl+Alt+J (Zed) |
| Alternar entre conversas recentes | Ctrl+Tab (Zed) |
| Trocar modo (plan, auto…) | Shift+Tab (Claude CLI, Cursor) |
| Trocar modelo | Ctrl+Alt+/ (Zed) |
| Mostrar ou ocultar tarefas | Ctrl+T (Claude Code CLI) |
| Rewind | Esc Esc (Claude CLI) |
| Parar | Esc |
| Enviar já (furar a fila) | Ctrl+Enter (Claude Code, Cursor) |
| Aprovar plano (Proceed) | Ctrl+Enter (Antigravity) |
| Citar a seleção | Ctrl+L (Antigravity), Alt+K para referência de linhas (Claude VS Code) |
| Revisar mudanças | Ctrl+Shift+R (Zed) |
| Painel lateral | Ctrl+Shift+B (Antigravity) |
| Pergunta lateral | Ctrl+; (Claude desktop) |
| Busca global | Ctrl+K (Antigravity, Cursor) |
| Lista de atalhos | Ctrl+/ (Claude desktop) |

---

## Top 15: o que mais encanta

1. **Lista de tarefas ao vivo, com cada passo expansível (Antigravity).** É o pedido número um do Paulo. Ela transforma a espera em acompanhamento: ele vê o plano antes, o agente marca os passos e dá para abrir um passo e ver o que foi feito ali. O ACP entrega o `plan` pronto.
2. **Medidor de contexto com cores (anel, % e tokens).** Responde "quando compactar" sem pensar. O ACP entrega `used` e `size`, e o RFD já sugere as faixas de cor.
3. **Botão "Compactar" e "Nova conversa a partir do resumo" ao lado do medidor.** A ação aparece no mesmo lugar onde surge a necessidade. É o mesmo motor da troca de agente.
4. **Troca de agente no meio, passando a conversa.** Nenhum concorrente faz entre fornecedores diferentes. Seria um diferencial real do atelier.
5. **Conversas que moram no workspace, com `@conversa` e acesso aos vizinhos da árvore.** O Antigravity (`@conversation`) e o Zed (`@thread`) provam o valor. Com a árvore pai, filhos e irmãos, ninguém tem.
6. **Plano de implementação com Proceed e comentários inline.** Dá revisão leve mesmo em YOLO: comentar um trecho custa menos que escrever um prompt de correção. O atelier já tem comentários em arquivos.
7. **Walkthrough final (Antigravity).** Um "o que eu fiz e como testei" legível, com links para os arquivos. Encerra o trabalho com confiança.
8. **Contador "N arquivos +38 −0" com Review e Keep/Undo.** Em modo YOLO é a rede de segurança visível.
9. **Checkpoint por mensagem e "Voltar até aqui".** Coragem para deixar o agente solto, porque desfazer é um clique.
10. **Fila de mensagens com "Enviar agora" e "Steer".** Não espera o agente terminar para pensar alto. Reordenar e editar a fila é um toque fino.
11. **Ditado na caixa com palavra de envio.** O ditado local já existe no atelier; falta o "enviar" falado e a integração visual (forma de onda no lugar do texto).
12. **Notificação e ponto colorido ("precisa de você" ou "terminou").** Libera o Paulo para fazer outra coisa enquanto o agente trabalha.
13. **Cartões de ferramenta bonitos e recolhidos (com "Completed N steps").** A conversa fica legível. O detalhe está a um clique, nunca na cara.
14. **Fork e editar-e-reenviar com setas ‹1/2›.** Explorar alternativas sem perder a original. ChatGPT e Claude.ai educaram o usuário para isso.
15. **Painel Overview da conversa (Antigravity).** Uma coluna com artefatos, arquivos mudados, terminais, subagentes e links produzidos. A conversa vira um "documento de trabalho", o que casa perfeitamente com o modelo de documentos do atelier.

---

## Referências visuais de design

### A. Lista de tarefas do Antigravity

O que está documentado e o que vem de relatos:

- **Onde fica.** No app atual, na aba **Task** do painel auxiliar (lateral direita), desde a 2.34.0, igual no editor e no Agent Manager ([AlphaSignal](https://alphasignal.ai/news/google-antigravity-now-shows-live-agent-progress-as-code-writes-itself)). No fluxo da conversa aparecem cartões ("Implementation Plan" com o botão **Proceed** azul, "Walkthrough" e a linha "3 files changed +38 −0 · Review") ([docs: implementation plan](https://www.antigravity.google/docs/ide/implementation-plan)). No painel **Overview**, no canto superior direito de cada conversa, ficam Review (+24 −0), Files e Terminal, e seções Subagents, Background Tasks, Goals, Artifacts (Implementation Plan, Walkthrough) e Links. As seções vazias somem. Cada seção mostra até 4 itens e um "See all". Itens rodando sempre aparecem, e os concluídos ficam atrás do "See all" ([docs: side panel](https://antigravity.google/docs/side-panel/)).
- **Formato de origem.** Um artefato `task.md` com checkboxes markdown: `- [ ]` pendente, `- [/]` em andamento, `- [x]` feito. É criado no começo de trabalho complexo e reescrito pelo agente a cada avanço ([handbook](https://github.com/hamodywe/antigravity-mastery-handbook)).
- **Estados visíveis.** Passo ativo, passos paralelos marcados como rodando, passos concluídos e uma contagem de feitos. Cada passo **expande** e mostra as tool calls, diffs e resultados daquele passo (AlphaSignal).
- **Task groups (IDE, modo planning).** No topo, o objetivo da unidade e um resumo das mudanças, com chips dos arquivos editados. Abaixo, subtarefas como seções de "progress update", **recolhidas por padrão**, com um toggle para ver os passos exatos. No fim do grupo, uma seção dedicada às aprovações pendentes (comando de terminal, setup de browser) ([docs: task groups](https://www.antigravity.google/docs/tools/)).
- **Cores e ícones.** As fontes não descrevem a paleta. Pelo visual conhecido do produto (tema escuro, acento azul do Google em botões e halo), dá para seguir esta linha, que é inferência e não está documentada:
  - pendente: círculo vazio cinza;
  - em andamento: círculo com spinner ou meio preenchido no azul do acento, com o texto em peso normal e uma linha de status cinza em itálico abaixo ("Editing auth.ts…");
  - feito: check verde ou no acento, com o texto ficando cinza;
  - cancelado: quadrado cinza, como no Warp.
- **Referência paralela bem documentada (Warp).** Um chip no canto inferior direito da conversa abre um popup com a lista e "4 of 6 tasks completed". Os ícones são ● atual, ✔︎ concluída, ○ não iniciada e ■ cancelada. A cada passo fechado entra um marcador discreto no fluxo, e no fim um resumo explica o que foi pulado ([Warp task lists](https://docs.warp.dev/agents/capabilities/task-lists.md)). O Zed, que exibe o `plan` do ACP, tem ícones `todo_pending`, `todo_progress` e `todo_complete`, contagem por status e "limpar concluídas" ([commit Zed #34816](https://git.secluded.site/zed/commit/405244d422e3e2baf3660749e21e4cb5fcc5e82d)).

**Proposta para o atelier**, juntando as três referências:

- uma faixa fixa logo acima da caixa de mensagem, "▸ 3/7 · Editando auth.ts", com uma barra fina de progresso;
- ao clicar, a faixa expande para a lista completa (ou a lista fica fixa no painel direito, como a aba Task);
- cada item `in_progress` acumula as tool calls que chegaram enquanto ele estava ativo, e expande para mostrá-las;
- quando tudo fecha, a lista recolhe, vira o cartão "Plano concluído (7/7)" no fluxo e é seguida do walkthrough.

### B. Medidor de contexto (Claude Code e Cursor)

- **Claude Code, extensão VS Code.** Fica dentro da caixa de prompt, na linha de controles (+, /, modelo, modo, enviar). Aparece **só quando passa de 50%** da janela. Ao lado, um ícone de **relógio** marca quando o cache do prompt expira, porque depois disso a próxima resposta fica mais lenta e mais cara. A compactação é automática perto do limite, ou manual com `/compact` ([vs-code-guide](https://code.claude.com/docs/en/vs-code-guide.md)).
- **Claude Code desktop.** No layout atual, um cartão **Context** no trilho da sessão (à direita, junto de Environment e Changes) mostra o percentual no cabeçalho. No layout anterior, um **anel de uso ao lado do seletor de modelo** ([desktop](https://code.claude.com/docs/en/desktop.md)).
- **Claude Code CLI.** `/context` desenha uma grade de quadradinhos coloridos por categoria (sistema, ferramentas, MCP, memória, mensagens, espaço livre e reserva de autocompact) com sugestões ([context-window](https://code.claude.com/docs/en/context-window.md)). O aviso "Context left until auto-compact: N%" no canto inferior direito, em amarelo e depois vermelho, é observação de uso e não está na doc.
- **Cursor.** Um **anel pequeno (pizza)** na área do composer, perto do modelo, que preenche conforme o uso. Ao passar o mouse aparece o percentual exato, "X% of 272k". Ele só aparece depois que a conversa tem histórico. Na 3.11 o percentual sempre visível saiu da barra de status, e há reclamações pedindo a volta ([fórum 1](https://forum.cursor.com/t/context-window-usage/139957), [fórum 2](https://forum.cursor.com/t/color-grade-session-indicator/178865)). A sumarização automática aparece como "Chat context summarized" no fluxo, e o comando manual é `/summarize`.
- **Copilot (VS Code 1.113+).** Indicador na caixa de entrada. Ao passar o mouse mostra o total de tokens e a divisão por categoria ([context management](https://docs.github.com/en/copilot/concepts/prompting-and-context/context-management)).
- **Faixas recomendadas pelo ACP.** Abaixo de 75%, normal. De 75 a 90%, amarelo com "contexto enchendo". De 90 a 95%, laranja, sugerindo resumir ou abrir nova. Acima de 95%, vermelho com "o próximo prompt pode falhar". Mostrar o % junto do absoluto ("31,4K de 200K"), o custo só quando vier, e atualizar a cada `usage_update`, sem polling ([RFD](https://agentclientprotocol.com/rfds/session-usage)).

**Proposta para o atelier:**

- um anel de 14–16 px na linha de controles da caixa de mensagem, à direita do seletor de modelo e antes do botão enviar;
- sempre visível (o Paulo pediu para "saber a hora"), em cinza abaixo de 50%, com o texto "62%" ao lado a partir de 50%;
- cor seguindo as faixas do ACP;
- clique abre um popover com "123K de 200K tokens · US$ 0,84", o botão **Compactar**, o botão **Nova conversa com resumo** e "Trocar de agente levando a conversa";
- acima de 90%, a borda da caixa de mensagem ganha a cor do alerta e aparece uma faixa discreta sugerindo compactar.

---

## Notas específicas para o atelier

- **YOLO por padrão.** Usar o modo "bypass" ou "auto" de cada agente (Claude: `bypassPermissions`; Antigravity: Turbo ou Always Proceed; Codex: `full-access`). A revisão passa a ser **depois do fato**: contador de mudanças, Keep/Undo, checkpoints. Mesmo em YOLO, o Antigravity mantém o pedido de revisão do plano quando se usa `/plan`, e as ações destrutivas por voz pedem clique.
- **Conversa no workspace e árvore.** Guardar a transcrição normalizada no atelier (eventos ACP serializados) e não depender do histórico de cada agente. Expor por MCP, para os agentes consultarem, `conversas(workspace, escopo: pai|filhos|irmaos)` e `ler_conversa(id, resumo|completa)`. Também injetar no `systemPrompt` (append) da sessão um índice curto do que existe na árvore.
- **Handoff.** Ao trocar de agente: (1) opcionalmente pedir ao agente atual um resumo de handoff (com `/compact <foco>` ou prompt efêmero); (2) abrir a sessão do novo agente com `systemPrompt` append ("você está continuando uma conversa…") e a transcrição como `resource` anexado; (3) marcar no fluxo uma faixa "Continuado com Codex a partir daqui". O plano ativo e os arquivos mudados vão junto.
- **Fork, rewind e editar-e-reenviar** são consistentes no atelier com checkpoints próprios (git) mais o handoff para a mesma sessão nova. Não dá para depender do suporte de cada agente.

---

## Fontes

**Agent Client Protocol**
- [Atualizações do ACP](https://agentclientprotocol.com/updates)
- [Session usage](https://agentclientprotocol.com/rfds/session-usage)
- [Plan operations](https://agentclientprotocol.com/rfds/plan-operations)
- [Agent plan](https://agentclientprotocol.com/protocol/v1/agent-plan.md)
- [Slash commands](https://agentclientprotocol.com/protocol/slash-commands.md)

**Google Antigravity**
- [Artifacts](https://www.antigravity.google/docs/artifacts)
- [Implementation plan](https://www.antigravity.google/docs/ide/implementation-plan)
- [Walkthrough](https://www.antigravity.google/docs/walkthrough)
- [Task groups](https://www.antigravity.google/docs/tools/)
- [Side panel e Overview](https://antigravity.google/docs/side-panel/)
- [Fork](https://www.antigravity.google/docs/fork/)
- [Mentions e quoting](https://www.antigravity.google/docs/at-mentions/)
- [Voice mode](https://www.antigravity.google/docs/voice-mode/)
- [Contexto e tokens](https://www.antigravity.google/docs/learn/context-and-tokens/)
- [Features](https://www.antigravity.google/docs/features/)
- [Índice da documentação](https://www.antigravity.google/docs/home)
- [Live checklist (AlphaSignal)](https://alphasignal.ai/news/google-antigravity-now-shows-live-agent-progress-as-code-writes-itself)
- [Handbook](https://github.com/hamodywe/antigravity-mastery-handbook)
- [Primeiro contato (dev.to)](https://dev.to/ranand12/stop-coding-start-managing-a-first-look-at-googles-antigravity-ide-3j9h)
- [Blog do Google](https://developers.googleblog.com/en/build-with-google-antigravity-our-new-agentic-development-platform/)

**Zed**
- [Agent Panel](https://zed.dev/docs/ai/agent-panel.html)
- [Commit "Display ACP plans"](https://git.secluded.site/zed/commit/405244d422e3e2baf3660749e21e4cb5fcc5e82d)

**Claude Code**
- [Extensão VS Code](https://code.claude.com/docs/en/vs-code.md)
- [Guia da extensão VS Code](https://code.claude.com/docs/en/vs-code-guide.md)
- [Checkpointing](https://code.claude.com/docs/en/checkpointing)
- [Janela de contexto](https://code.claude.com/docs/en/context-window.md)
- [Interactive mode](https://code.claude.com/docs/en/interactive-mode.md)
- [Desktop](https://code.claude.com/docs/en/desktop.md)
- [Redesign do desktop](https://claude.com/blog/claude-code-desktop-redesign)

**Cursor (agora Grok Build)**
- [Overview do agente](https://docs.grok.com/build/agents-window/agent/overview)
- [Plan mode](https://docs.grok.com/build/agents-window/agent/plan-mode)
- [Changelog 2.0](https://cursor.com/en-US/changelog/2-0)
- [Fórum: context window usage](https://forum.cursor.com/t/context-window-usage/139957)
- [Fórum: indicador de sessão em cores](https://forum.cursor.com/t/color-grade-session-indicator/178865)
- [Fórum: interrupções do "Chat context summarized"](https://forum.cursor.com/t/how-to-disable-defer-chat-context-summarized-interruptions/135943)

**OpenAI Codex**
- [Introducing the Codex app](https://openai.com/index/introducing-the-codex-app/)
- [Features](https://learn.chatgpt.com/docs/features.md)
- [Fórum: tamanho do contexto](https://community.openai.com/t/why-doesnt-the-dialogue-show-the-context-size-anymore/1381853)

**VS Code Copilot**
- [Chat e agent mode](https://code.visualstudio.com/docs/copilot/chat/chat-agent-mode)
- [Cheat sheet de recursos](https://code.visualstudio.com/docs/copilot/reference/copilot-vscode-features)
- [Context management](https://docs.github.com/en/copilot/concepts/prompting-and-context/context-management)
- [Checkpoints (The Register)](https://www.theregister.com/2025/08/12/vs_code_previews_chat_checkpoints/)

**Windsurf e Devin**
- [Cascade](https://docs.devin.ai/desktop/cascade/cascade)
- [Changelog](https://windsurf.com/changelog)

**JetBrains**
- [Air](https://www.jetbrains.com/help/air-ides/air.html)
- [Junie no AI Assistant](https://www.jetbrains.com/help/ai-assistant/junie-agent.html)
- [Bring your own agent](https://blog.jetbrains.com/ai/2025/12/bring-your-own-ai-agent-to-jetbrains-ides/)

**Warp**
- [Task lists](https://docs.warp.dev/agents/capabilities/task-lists.md)
- [Modos de terminal e agente](https://docs.warp.dev/agents/local-agents/interacting-with-agents/terminal-and-agent-modes/)

**Chats gerais**
- [ChatGPT: branch in new chat (TechRadar)](https://www.techradar.com/ai-platforms-assistants/chatgpt/chatgpt-has-added-a-great-new-feature-and-its-one-i-know-ill-be-using-a-lot)
- [T3 Chat (G2)](https://www.g2.com/products/t3-chat/reviews)
