# Conversa com os agentes — plano

Branch/worktree `conversa` (`.claude/worktrees/conversa`). Só entra na `master` quando o Paulo disser "é isso que eu
quero". Pesquisa que embasa o plano, com as fontes: [`pesquisa-acp.md`](pesquisa-acp.md) (protocolo e adaptadores),
[`pesquisa-funcionalidades.md`](pesquisa-funcionalidades.md) (o que as outras interfaces têm) e
[`pesquisa-ui-generativa.md`](pesquisa-ui-generativa.md) (componentes que os agentes mostram). Protótipo da tela:
`prototipo.html` + `src/prototipo/` (ver "Protótipo" no fim).

## 1. O que o Paulo pediu (2026-12-14, nas palavras dele, resumidas)

- Uma **interface única** de conversa no atelier, falando com os agentes pelo **ACP** (Agent Client Protocol), em vez
  de abrir o CLI de cada um no terminal. O terminal continua existindo.
- **Trocar de agente no meio** sem fechar e pedir para ler contexto: "começo no Claude, acabou o Claude, viro pro
  Antigravity e continuo". A troca **passa a conversa inteira** e o agente novo monta o contexto dele. Não é comum,
  mas tem de ter. É o único jeito: não precisa avisar na tela que "leva a conversa".
- Agentes: **Claude Code, Antigravity e Codex** (os importantes).
  Desde 2026-12-14 também **Gemini CLI** (`gemini --acp`), **OpenCode** (`opencode acp`), **Kiro** (`kiro-cli acp`),
  **GitHub Copilot** (`copilot --acp --stdio`) e **pi** (adaptador `pi-acp`, baixado pelo atelier). O YOLO deles é
  genérico: um modo sem licença que o agente anuncie (`yolo`, `bypassPermissions`...) ou a opção de permissão
  "on" (o Allow All do Copilot), e de todo jeito o atelier aprova os pedidos de licença. Provados de verdade:
  OpenCode (modelos grátis, MCP do atelier, Planejar pela opção `mode`, importação). Gemini, Copilot e pi
  respondem ao `initialize` e pedem login; o Kiro não foi instalado aqui.
- **YOLO por padrão.**
- A conversa **mora no workspace** (o documento). Os agentes sabem que podem consultar as conversas **da árvore
  inteira**: pai, filhos, irmãos, e acima e abaixo ("comecei com o pai e desci para a demanda filha").
- A **lista de tarefas do Antigravity** ("primeiro isso, depois isso") em todos os agentes.
- **Ver o contexto**, para saber a hora de compactar.
- **Ditado**, importantíssimo ("hoje eu não escrevo mais nada").
- **Componentes de interface** para os agentes (o "Open UI"): gráfico, pergunta, exibir coisas. "Completinho e
  bonitinho".
- Levantamento da maior quantidade de funcionalidade possível; **tudo de uma vez**, não em fatias.
- Tela: vive num **painel** (normalmente **metade da tela**). Com espaço: **conversas à esquerda, papo no meio,
  coisas opcionais à direita** (tarefas e o que vier). Apertado: a direita some e vai para dentro do meio (as
  tarefas em cima da caixa). Botão de modo **compacto / expandido / automático** (automático: expandido a partir de
  2/3 da janela). A lista de conversas **se esconde sempre que quiser**, como a barra lateral. Colunas
  **redimensionáveis**. Sem limite de largura no chat: da esquerda até a direita.

## 2. Como funciona por baixo

```
tela (React) ──WebSocket──► núcleo (core, Rust) ──stdio JSON-RPC (ACP v1)──► adaptador do agente ──► CLI do agente
     ▲                          │  grava eventos no banco da bancada                │
     └──── eventos ─────────────┘                                                    └─► MCP do atelier (injetado)
```

- **Núcleo (`core/src/conversa/`)**: um gerenciador de sessões ACP. Cada conversa aberta tem um processo do adaptador
  do agente, falando ACP v1 pelo crate Rust `agent-client-protocol` (versão fixa; a API muda entre versões maiores).
  O núcleo é o **cliente** ACP:
  - `initialize` anunciando o que o atelier sabe fazer (fs, terminal, elicitation quando o formulário estiver pronto);
  - `session/new` com `cwd` = pasta do workspace, `additionalDirectories` (pastas da árvore, quando o agente aceitar),
    `mcpServers` = o `atelier-mcp` (stdio, com `ATELIER_BANCADA` e `ATELIER_CONVERSA`) e `systemPrompt` (append) com as
    regras do atelier (seção 4);
  - `session/prompt` com texto, imagens e anexos (`resource_link`); `session/cancel` no Parar;
  - recebe `session/update` (mensagem, pensamento, ferramenta, plano, uso, comandos, modo, compactação) e transforma
    em **eventos normalizados** do atelier;
  - responde `session/request_permission` sozinho em YOLO ("permitir sempre"), e mostra o cartão quando o Paulo
    desligar o YOLO numa conversa;
  - fs e terminal do lado do cliente: ler/gravar arquivo pelo próprio atelier, e terminal pelo PTY que já existe.
- **Eventos normalizados** são a fonte da verdade da conversa (não o histórico de cada agente): é o que permite trocar
  de agente, buscar, citar de outra conversa, mostrar na árvore e reabrir depois de fechar o app.
- **Banco** (migration nova, na bancada): `conversas` (id, item = workspace, título, agente, modelo, modo, id da
  sessão ACP do agente, criada/atualizada, arquivada) e `conversa_eventos` (conversa, seq, tipo, JSON, hora). Anexos
  grandes vão para a pasta do workspace, não para o banco.
- **Tela**: rota nova `{ v: "conversa", id }`, que abre como aba de painel (como o terminal), dentro do workspace do
  documento. Um WebSocket por conversa aberta recebe os eventos ao vivo; ao abrir, carrega os eventos gravados.
- **Processos**: o adaptador fica vivo enquanto a conversa está aberta em alguma aba (e trabalhando, mesmo
  escondida). Conversa fechada e parada: processo encerrado; ao reabrir, `session/resume` (ou `load`) se o agente
  tiver, senão sessão nova com a conversa inteira (o mesmo caminho da troca).

## 3. Os três agentes

| | Claude Code | Codex | Antigravity |
|---|---|---|---|
| Adaptador | `claude-agent-acp` (executável pronto do release, sem Node) | `codex-acp` (TypeScript, só npm; o repositório compila com `bun build --compile`) | nativo: `agy acp` |
| Usa o CLI instalado | `CLAUDE_CODE_EXECUTABLE` | `CODEX_PATH` | é o próprio `agy` |
| Login | o do Claude Code (assinatura do Paulo) | o do Codex | o do Antigravity |
| YOLO | modo `bypassPermissions` | modo `agent-full-access` | `--dangerously-skip-permissions` (ou modo `auto`) |
| Lista de tarefas | TodoWrite → `plan_update`, **mas** nos modelos novos só com `CLAUDE_CODE_ENABLE_TODO_TOOLS=1` | `update_plan` → `plan_update` | `task.md` próprio; **não achamos sinal de que vá pelo ACP** → ferramenta do atelier (seção 4) |
| Contexto | `usage_update` | `usage_update` | `usage_update` |
| Compactar | `/compact` (comando anunciado) | `/compact` | comando dele (a testar) |
| Sessão | list/load/resume/fork | list/load/resume/fork | list/load/resume/fork |
| `systemPrompt` | append e override | só append | a testar |

**Instalação dos adaptadores**: em Configurações → Integrações (onde os agentes já aparecem), um botão "Preparar
para a conversa" baixa o adaptador para `~/.local/share/atelier/acp/` (Windows: `%LOCALAPPDATA%`), conferindo a
assinatura/soma. O do Claude vem do release dele; o do Codex nós compilamos no CI do atelier (com Bun) e publicamos
junto das releases do atelier, porque o Paulo não tem Node. O Antigravity não precisa de nada.

**Prova real (2026-12-14):**
- **Antigravity** (`agy acp --dangerously-skip-permissions`, 1.5.30): conversa, `usage_update` (janela de 1M),
  título automático (`session_info_update`), `/compact` anunciado, `session/list` com as sessões dele. **Ignora o
  `systemPrompt` padrão**; as instruções vão em `_meta: { antigravity: { systemPrompt: { append: "texto" } } }` (testado:
  obedeceu). **Aceita MCP stdio do cliente** (chama por `call_mcp_tool`), mas um servidor com o mesmo nome de um que
  já está na config global dele perde para o global: por isso as ferramentas da conversa recebem o código da
  conversa como parâmetro (vem nas instruções), em vez de depender só de variável de ambiente.
- **Claude Code** (`claude-agent-acp` 0.117.1, executável do release; o `claude` que vem junto é apagado quando o
  Paulo já tem o dele, apontado por `CLAUDE_CODE_EXECUTABLE`): `systemPrompt` append obedecido, `plan_update` (com
  `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`), `usage_update` com custo, `session/list` com todas as sessões. Um MCP injetado
  com o mesmo nome de um global ("atelier") some: o da conversa se chama **`atelier-conversa`**.
- **Codex** (`@agentclientprotocol/codex-acp` 2.14.1 rodando pelo Bun, `--omit optional` = 18 MB; 418 MB sem isso):
  `systemPrompt` obedecido, `usage_update` (janela de 475 mil), mas o `update_plan` não apareceu: usa a ferramenta
  `plano` do atelier.
- Prova completa pelo app de teste: Antigravity fez plano + arquivo + gráfico OpenUI; troca para o Claude (sabia do
  trabalho anterior) e para o Codex (mexeu no mesmo arquivo); importação de sessão do Claude e do Codex continuando
  na mesma sessão; pergunta com opções respondida por clique.

**Ainda a testar:** os adaptadores no Windows (e o Bun lá, que o Codex exige).

## 4. O que o atelier ensina aos agentes (systemPrompt append + MCP)

Toda conversa começa com um texto curto do atelier (append, não substitui o do agente):
- quem é o Paulo, que esta é uma conversa do workspace `#código Título` e onde fica a pasta;
- **trabalhar com lista de tarefas**: antes de mexer, montar o plano com a ferramenta `plano`, marcar cada item ao
  começar e ao terminar, e fechar com um resumo do que foi feito (o "walkthrough");
- que dá para **consultar as conversas da árvore** (ferramentas abaixo) e um índice curto do que existe (título,
  agente, quando, de que documento);
- os componentes que ele pode mostrar (`mostrar`, `perguntar`);
- na troca de agente: "você está continuando esta conversa, que veio do Claude Code; a conversa inteira vai abaixo".

**Ferramentas novas no MCP do atelier** (o servidor já é injetado em toda sessão):
- `plano` (definir lista, marcar item: pendente/fazendo/feito/cancelado, ler). Uma só lista para os três agentes: a
  tela desenha sempre a mesma. Quando o agente também manda o plano nativo (Claude, Codex), o atelier usa o que vier
  mais recente e não mostra dois. Se o agente parar com item pendente, a tela oferece "continuar do item X".
- `conversas` (listar as da árvore inteira do workspace: ancestrais, descendentes, irmãos; com filtro) e
  `ler_conversa` (inteira ou só as mensagens, com paginação). Também `buscar_conversas` (texto).
- `mostrar` (um componente do catálogo, com id para atualizar depois), `atualizar` e `perguntar` (desenha a pergunta
  e **retorna na hora**; a resposta do Paulo chega como a próxima mensagem, porque as ferramentas têm limite de ~60 s
  e não dá para ficar esperando).
- `anotar` e o resto que já existe continuam (o documento segue sendo a memória longa).

## 5. Troca de agente (passar a conversa inteira)

1. O Paulo escolhe outro agente no cabeçalho.
2. O atelier encerra (ou deixa quieta) a sessão atual e abre a do agente novo no mesmo `cwd`, com o `systemPrompt` de
   continuação.
3. O primeiro prompt leva **a conversa inteira** em markdown (mensagens, o que cada ferramenta fez em uma linha, diffs
   resumidos, o plano atual), como um anexo `resource` quando o agente aceitar, senão no próprio texto.
4. O agente novo monta o contexto dele; no fio aparece só a faixa "Continuou no Codex".
5. Se a conversa for maior que a janela do agente novo, o atelier corta pelo começo e avisa no próprio texto que as
   partes antigas estão em `ler_conversa` (o agente busca se precisar).

O mesmo mecanismo serve para "nova conversa a partir desta", para reabrir uma conversa de agente que não tem
`resume`, e para o "voltar até aqui" quando o agente não sabe voltar.

## 5b. Importar sessões dos agentes (pedido do Paulo, 2026-12-14)

"Seria legal se eu conseguisse carregar as sessões dos outros agentes... importar para o atelier, aí ela vem como uma
conversa do atelier e eu posso continuar dela." Na lista de conversas, **Importar de um agente**: escolhe o agente,
o atelier pede `session/list` (todas as sessões dele, com título, pasta e data; filtro por pasta e busca), o Paulo
escolhe uma e o atelier faz `session/load`: o agente **reproduz a conversa inteira** como `session/update`, que o
atelier grava como eventos de uma conversa nova do workspace (marcada "importada do Claude Code, sessão X"). A
conversa continua com a mesma sessão do agente (sem perder nada) ou, se trocar de agente, pelo caminho da seção 5.
Limitação conhecida: no Antigravity, conversas criadas no app ou no IDE dele não aparecem no `session/list`.

## 6. A tela

- **Onde**: aba de painel no workspace do documento (rota `conversa`). O botão de workspace ganha "Nova conversa"
  (escolhendo o agente), e o painel padrão pode nascer com uma conversa no lugar do terminal com agente.
- **Três colunas**, pensadas para **metade da tela**:
  - esquerda: **conversas** do workspace e da árvore (este workspace, pai, irmãos, filhos), busca, nova conversa;
    escondível a qualquer hora (botão e atalho), largura arrastável;
  - meio: **o papo**, da borda esquerda à direita, sem limite de largura;
  - direita: **coisas opcionais** (tarefas, arquivos mudados, e o que entrar depois), largura arrastável.
  - as alças de largura usam as mesmas do resto do app (cursor de redimensionar e `body.redimensionando`), para o
    mouse ser igual em todo lugar.
- **Modo de layout**, num botão do cabeçalho: **Compacto** (a direita some e tudo vai para dentro do chat: as tarefas
  em cima da caixa de escrever), **Expandido** (a barra da direita) e **Automático**, o padrão: expandido quando o
  painel tem 2/3 da janela ou mais, compacto abaixo disso (metade da tela, o uso normal do Paulo, fica compacto).
- **Cabeçalho**: título (editável; gerado sozinho), caminho na árvore, seletor de agente e modelo, medidor de
  contexto, menu (compactar, nova a partir desta, exportar, arquivar, modo YOLO liga/desliga).
- **O fio**: suas mensagens em balão (editar e reenviar, copiar, voltar até aqui); respostas em markdown com código
  e mermaid; "pensou por N s" recolhido; ferramentas em linhas compactas com ícone e estado (ler, editar com +/− e o
  diff, rodar com a saída, buscar, MCP), agrupadas em "N passos" quando são muitas; faixa de troca de agente;
  compactação marcada no fio; componentes do agente (seção 7); "trabalhando…" com Parar.
- **Tarefas**: a lista no jeito do Antigravity: barra de progresso, "2 de 5", item atual girando, feitos riscados;
  cada item abre e mostra o que foi feito nele (as ferramentas que rodaram enquanto ele estava ativo); ao terminar
  tudo, vira o cartão "Plano concluído" no fio, seguido do resumo final.
- **Contexto**: anel com a porcentagem no cabeçalho, cores pelas faixas recomendadas pelo ACP (normal até 75%,
  amarelo até 90, laranja até 95, vermelho acima); clique mostra os tokens, o custo quando vier, e os botões
  Compactar e "Nova a partir desta"; acima de 90% a caixa de escrever ganha a borda de alerta.
- **Caixa de escrever**: Enter envia, Shift+Enter quebra; **ditado** (o do atelier, com a onda na caixa e a palavra
  "enviar" para mandar); `@` documentos, arquivos e **conversas**; `/` os comandos que o agente anuncia mais os do
  atelier; colar ou arrastar imagem e arquivo (chips removíveis); selo YOLO; rascunho guardado por conversa;
  **fila**: escrever enquanto o agente trabalha põe na fila, com "enviar agora".
- **Diffs escondidos por padrão** (pedido do Paulo: "o meu padrão, eu não quero ver os diff"): no fio a edição é
  só uma linha "Editou arquivo +2 −1", para saber que aconteceu; clicar abre a mudança ali mesmo, na largura toda.
  Na direita, **Arquivos mudados** lista tudo o que a conversa mexeu, com +/−; clicar num arquivo rola o fio até a
  última edição dele, abre a mudança e pisca o contorno (na barra lateral ficaria pequeno demais para ler).
- **Ícones e cores dos agentes** (SVG do @lobehub/icons, MIT): Claude, a estrela da Anthropic; Codex, o logo da
  OpenAI, de uma cor só, na cor do texto do tema; Antigravity, o arco colorido. Em todo lugar que mostra o agente:
  lista de conversas, cabeçalho, blocos, troca, tarefa em andamento, aba.
- **Bloco do agente**: tudo o que um agente faz entre duas mensagens do Paulo (ou uma troca) vira um bloco só, com o
  nome em cima, o fundo levemente tingido com a cor dele e uma barrinha de 2 px descendo do ícone até o fim do bloco.
  Cores: Claude, o laranja dele; Codex, o degradê azul-roxo do Codex; Antigravity, um degradê com as cores do Google
  na barrinha (azul, verde, amarelo, vermelho) e o azul no fundo.
- **Avisos**: notificação do sistema e ponto colorido na aba quando o agente termina ou precisa do Paulo (o mesmo
  esquema de avisos que o terminal já tem).
- **Atalhos** (configuráveis, como os outros): nova conversa, mostrar/esconder conversas, mostrar/esconder a direita,
  Parar (Esc), ditado, trocar agente, compactar.

## 7. Componentes que o agente mostra ("Open UI")

**Decisão (2026-12-14, a pedido do Paulo: "vai ser estúpido a gente não utilizar o pacote"): o pacote do OpenUI
da Thesys** (`@openuidev/react-ui` 0.20.4 + `react-lang` 1.3.0, MIT, roda 100% local, sem conta). O protótipo tinha
componentes inventados por nós; a tela de verdade usa os do pacote. O agente escreve OpenUI Lang na ferramenta
`mostrar` (o manual vem de `como_mostrar`, gerado do próprio pacote por `scripts/openui-manual.mjs` para
`mcp/src/openui.md`); a tela desenha com o `Renderer`, carregado só quando aparece. Tema pelo `ThemeProvider` com as
variáveis `--openui-*` apontando para as do atelier (`openuiTema.ts`): segue claro, escuro, Nord e os de arquivo.
Fora da biblioteca (`openuiLib.ts`): imagens, carrossel, radar/radial, tabela editável. Botão do componente vira
mensagem ao agente; link abre no atelier; componente respondido fica travado.

**Desde a 0.2.53, tudo o que o agente mostra sai pelo pacote** (#58): o texto (`MarkDownRenderer`), as perguntas da
ferramenta `perguntar` (`OptionCards`, `Input`) e os botões de copiar ficam em `RespostaOpenUI.tsx`. Componente novo para
a conversa: primeiro ver se o pacote já tem. Continuam nossos a lista de tarefas, as mudanças de arquivo e a permissão.
Um tema só serve a todas as mensagens (`openuiComTema.tsx`). Os textos fixos em inglês do pacote viram português na
geração (`vite.openui.ts`), que falha dizendo qual texto mudou quando o pacote é atualizado. Quando usar cada componente:
`REGRAS` em `openuiLib.ts` (vai para o manual) e as instruções da conversa em `core/src/conversa/mod.rs`.

O texto abaixo foi o plano antes da decisão, mantido para histórico:

Catálogo (★ entra já; o resto também entra nesta leva, como o Paulo pediu "tudo de uma vez"):
★ pergunta (única, múltipla, texto, confirmar) · ★ formulário · ★ botões de ação · ★ gráfico (linha, barra, área,
pizza, dispersão) · ★ tabela · ★ números (cartões com variação) · ★ alerta · ★ tarefas · ★ documento do atelier
(cartão clicável `#código`) · ★ código · ★ diff · progresso · linha do tempo · comparação lado a lado · diagrama
(mermaid) · árvore de arquivos · imagem/galeria · cartão com markdown · calendário. Fora: HTML livre (para isso o
agente gera o arquivo e manda abrir no atelier, como hoje) e mapa (sem uso à vista).

Bibliotecas: gráficos com **Recharts** (ou Chart.js se o peso pesar), tabela com TanStack Table, formulário com
react-hook-form; o resto feito à mão no estilo do atelier; cada componente carregado só quando aparece.

## 8. Funcionalidades: o que entra e o que fica

Entra nesta leva (do levantamento): lista de tarefas ao vivo com passo expansível · medidor de contexto com cores ·
compactar e "nova a partir desta" · troca de agente com a conversa inteira · conversas no workspace e consulta à
árvore (`@conversa` e MCP) · resumo final (walkthrough) · arquivos mudados com contador · editar e reenviar · voltar
até aqui (com cópia dos arquivos tocados) · fila de mensagens com enviar agora · ditado com palavra de envio · avisos
e ponto na aba · ferramentas recolhidas e agrupadas · pensamento recolhido · streaming em markdown com mermaid ·
imagens · busca na conversa e nas conversas da árvore · título automático e renomear · arquivar e apagar · retomar
depois de fechar o app · comandos `/` · `@` documentos, arquivos e conversas · colar imagem · rascunho guardado ·
seletor de modelo e de esforço (o que o agente anunciar) · YOLO liga/desliga por conversa · exportar em markdown ·
componentes do agente (seção 7) · cartão de permissão (quando o YOLO estiver desligado) · subagentes como passos
recolhidos.

O que ficou para depois está na [issue #31](https://github.com/dunebuddy/atelier/issues/31).

## 9. Ordem de construção (tudo sai junto, mas é construído nesta ordem)

1. **Protótipo da tela** ajustado com o Paulo, ao vivo, até ele gostar (está rodando; seção 10).
2. **Prova dos três agentes**: um cliente ACP mínimo no núcleo que abre cada adaptador, manda um "oi", recebe a
   resposta, liga o YOLO, injeta o MCP e o `systemPrompt`. Responde as dúvidas da seção 3 (sobretudo o Antigravity).
3. Banco (migration), eventos normalizados, gerenciador de sessões, WebSocket.
4. Tela de verdade: a do protótipo, ligada nos eventos.
5. MCP: `plano`, `conversas`, `ler_conversa`, `buscar_conversas`, `mostrar`, `atualizar`, `perguntar`.
6. Troca de agente, retomar, compactar, nova a partir desta, voltar até aqui.
7. Componentes do catálogo.
8. Ditado na caixa, fila, avisos, atalhos, Configurações → Integrações (preparar adaptadores).
9. Testes: núcleo (eventos, troca, árvore), cliente ACP com um agente falso (para o CI, sem login), e o teste na tela
   sem janela; depois o Paulo no uso, ainda na worktree.

## 10. Protótipo

Página separada, só tela, com dados de mentira, usando o CSS e os temas de verdade do atelier:
`prototipo.html` e `src/prototipo/` (Conversa.tsx, conversa.css). Rodar: `ATELIER_VITE_PORTA=1440 bun x vite` na
worktree e abrir `http://localhost:1440/prototipo.html` (no atelier, como site, ao lado). O Vite recarrega sozinho a
cada ajuste. A barra de cima do protótipo troca o tema e simula o painel com metade, 2/3 ou a tela inteira. O protótipo não
vai para a `master`: quando a tela de verdade existir, ele sai.

## 11. Riscos e perguntas em aberto

- **Antigravity** é o menos documentado: plano pelo ACP, `systemPrompt` e MCP do cliente a confirmar no passo 2. Se
  ele não aceitar MCP do cliente, o atelier configura o MCP dele pelo arquivo de configuração do Antigravity (como já
  faz com os hooks).
- **Claude Code nos modelos novos** não manda a lista sem `CLAUDE_CODE_ENABLE_TODO_TOOLS=1` (o atelier liga), e a
  lista do atelier (`plano`) cobre de qualquer jeito.
- **Termos de uso**: usar o login de assinatura dos agentes num app próprio, pessoal, pelos adaptadores oficiais do
  ACP. É o mesmo que o Zed e o JetBrains fazem; fica registrado.
- **Peso**: os adaptadores são baixados à parte (não engordam o instalador).
- **Windows** continua alvo: adaptadores e caminhos testados lá também.

## 12. Orquestrador (0.2.61, #70)

Modo da conversa (Fazer, Planejar, Orquestrar): o agente divide o pedido e passa cada tarefa a outro modelo pelas ferramentas
`modelos`, `despachar`, `tarefas` e `parar_tarefa` do MCP da conversa (e `esperando`, para o que ele aguarda de fora:
`esperas.rs`). Código em `core/src/conversa/orquestra.rs`; os modelos,
com a diretiva de fábrica e o que cada provedor consegue fazer, em `catalogo.json`; quanto resta de cada conta em `cota.rs`
(perguntado ao agente instalado, sem ler credencial).

- Cada tarefa é uma conversa com `pai_id`: não aparece na lista nem na busca, e sai junto com a de cima.
- Só o orquestrador fala com a equipe. O relato volta como mensagem dele (evento `retorno`), e ele confere.
- Até 3 ao mesmo tempo por conversa; na mesma pasta, só uma que escreve por vez (uma worktree por tarefa fica para depois).
- Conta com menos de 10% é poupada se outra liberada tem folga. Sem resposta, a cota é "desconhecida", nunca cheia nem vazia.
- O app fechou no meio: as tarefas ficam "interrompidas", e o orquestrador sabe disso na próxima mensagem.
- Arquivos mudados: os da equipe entram na mesma lista, com o selo de quem mudou (lidos da conversa da tarefa por
  `GET /api/conversas/{id}/tarefas/{tarefa}`). O que muda por comando de terminal é medido em `mudou.rs`, pelo estado do git antes
  e depois de cada comando: só dentro de um repositório, e sem desfazer (pode ter mudança do Paulo no meio). Quem só lê não é
  medido, nem o orquestrador enquanto a equipe trabalha.
