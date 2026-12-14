# UI generativa no chat do atelier: o que é o "Open UI" e como fazer

Pesquisa feita em 2026-12-14. Só pesquisa, nada implementado. Tamanhos de pacote medidos no bundlephobia nesse dia.

## Resumo

- O "Open UI" de que o Paulo ouviu falar é, quase com certeza, o **OpenUI da Thesys** ([openui.com](https://www.openui.com/docs),
  [github.com/thesysdev/openui](https://github.com/thesysdev/openui)). Ele se apresenta como "The Open Standard for Generative UI",
  é MIT e esteve no trending semanal do GitHub no começo de dezembro/2026 (cerca de 18,7 mil estrelas em 6/12 e 23,5 mil em 14/12).
  Os outros nomes da mesma onda são: **A2UI** do Google (1.0 estável desde 11/11/2026), **MCP Apps** (extensão oficial do MCP,
  HTML em iframe), **json-render** da Vercel, **AG-UI** da CopilotKit (é transporte, não catálogo) e **Open-JSON-UI**.
- Nenhum deles resolve o caso do atelier sem adaptação. Claude Code, Codex e Antigravity são **agentes**, ou seja, clientes MCP
  em modo texto. Quem desenha é o atelier, e o atelier, na posição de cliente ACP, não é host de MCP Apps. Segundo a
  [matriz oficial](https://modelcontextprotocol.io/extensions/client-matrix), o **Claude Code não suporta MCP Apps**, e Codex e
  Antigravity nem aparecem nela.
- **Recomendação:** uma ferramenta MCP do próprio atelier (`mostrar`, `perguntar`), com catálogo fechado de componentes descritos
  em JSON e desenhados em React pelo próprio app. O servidor MCP do atelier **recebe a chamada diretamente**, então não depende de o
  adaptador ACP repassar `rawInput`/`rawOutput` direito. Isso funciona igual com os três agentes. Como complemento: blocos
  cercados no markdown (` ```mermaid `, ` ```grafico `) e a **elicitation do ACP** (formulário nativo) para o `AskUserQuestion`
  do Claude.

---

## 1. Os candidatos

| Nome | Quem mantém | O que é / formato | Maturidade (dez/2026) | Licença | Adoção |
|---|---|---|---|---|---|
| **OpenUI** (Thesys) | Thesys (startup) | Linguagem compacta própria, a **OpenUI Lang**, escrita pelo modelo linha a linha (`root = Stack([chart])`). Um parser com streaming monta uma árvore de **componentes React registrados por você** (nome, props em Zod, descrição, renderer), e o sistema gera o prompt a partir dessa biblioteca. Antecessor: o **C1**, em JSON, API paga da Thesys. | Código aberto desde 11/03/2026. `lang-core` 1.0 em 12/10/2026, 1.2.1 em 04/12. Lançamentos rápidos (APIs já depreciadas). | MIT (os pesos do modelo OUI-1 têm outra licença, a da Gemma) | ~23,5 mil estrelas. Adotantes declarados: Productboard, Standard Metrics, Oodle, Entelligence.AI. Integra com LangGraph, Vercel AI SDK, Mastra, ADK, AG-UI e A2UI (pacote `@openuidev/a2ui`). |
| **A2UI** (Agent-to-User Interface) | Google | **JSON declarativo**: mensagens `createSurface`, `updateComponents`, `updateDataModel`, `deleteSurface`. Lista plana de componentes com id, ligação de dados por JSON Pointer (`{"@path": "/pedido/qtd"}`) e ações `event` que voltam ao agente. | v0.9 em 17/04/2026; **v1.0 estável em 11/11/2026**. O README do repositório ainda fala em RC. | Apache-2.0 | ~19,8 mil estrelas. Usado no Gemini, Gemini Enterprise, Atlassian (Jira), Alation, Bloomberg e ByteDance (Lynx). Renderers: React, Angular, Lit, Flutter, SwiftUI. Roda dentro de MCP Apps. |
| **MCP Apps** (SEP-1865) | Projeto MCP (oficial; nasceu do MCP-UI + Apps SDK da OpenAI) | **HTML em iframe isolado**. A ferramenta aponta um recurso `ui://` em `_meta.ui.resourceUri`, o host baixa o HTML e o mostra num iframe, e os dois conversam por JSON-RPC via postMessage (a UI também chama outras ferramentas). | Extensão oficial `io.modelcontextprotocol/ui`, spec estável de 2026-01-26. SDK `@modelcontextprotocol/ext-apps` 2.x. | Apache-2.0 | Hosts: Claude (web/desktop), ChatGPT, VS Code Copilot, Cursor, Goose, M365 Copilot, Postman, MCPJam; Kiro e Cherry Studio parcialmente. **Claude Code: não.** Codex/Antigravity: fora da matriz. |
| **MCP-UI** | Comunidade (Ido Salomon, Liad Yosef) | SDK que hoje implementa o MCP Apps; o formato antigo `UIResource` virou legado. | `@mcp-ui/client` 7.0 | Apache-2.0 | Incorporado ao MCP Apps. |
| **json-render** | Vercel Labs | **JSON** `{root, elements:{id:{type, props, children}}}` restrito a um catálogo, com streaming em JSONL/JSON Patch ("SpecStream"). Traz 36 componentes shadcn prontos. Renderers para React, Vue, Svelte, Solid, RN, terminal (Ink), PDF, e-mail etc. Tem `@json-render/mcp` para gerar MCP Apps. | Experimental segundo o CEO da Vercel; v0.24. | Apache-2.0 | ~20 mil estrelas. Integrado ao Chat SDK e à documentação do LangChain. |
| **AG-UI** | CopilotKit | **Protocolo de eventos** (streaming) entre agente e front-end. Não é catálogo de componentes: carrega A2UI, Open-JSON-UI ou MCP Apps. | Estável, várias integrações (LangGraph, AWS Bedrock AgentCore, Oracle Agent Spec). | MIT | Grande no ecossistema de frameworks de agente, irrelevante para agentes de código via ACP. |
| **Open-JSON-UI** | CopilotKit (abertura do esquema interno de UI declarativa da OpenAI) | JSON de "cartões" | Pouco documentado; a "adoção" vem só do material da CopilotKit. | — | Baixa fora da CopilotKit. |
| **wandb/openui** (openui.fly.dev) | Weights & Biases | Ferramenta tipo v0: descreve-se a tela em texto e ela gera HTML/React. Não é protocolo para agente. | Projeto de 2024, parado. | Apache-2.0 | Não é isso. |
| **Open UI (W3C)** | W3C Community Group ([open-ui.org](https://open-ui.org)) | Padronização de controles HTML nativos (select customizável, popover). Não tem relação com IA. | — | — | Só a colisão de nome. |

**Qual casa com "Open UI":** o **OpenUI da Thesys**, pelo nome exato, pelo slogan "open standard", pelo momento (trending
na primeira quinzena de dezembro/2026) e pela descrição do Paulo ("componentes que os agentes usam para mostrar gráfico, fazer pergunta").
O que mais se parece com o pedido **na arquitetura** é o par **A2UI/json-render** (catálogo fechado + JSON). O **MCP Apps** é o
que os chats grandes (Claude, ChatGPT) suportam de verdade.

**Por que não adotar nenhum por inteiro:**
- OpenUI: o modelo precisa aprender a OpenUI Lang por um system prompt grande (cerca de 2,5 mil caracteres só para 3 componentes),
  e não controlamos o system prompt do Claude Code, do Codex nem do Antigravity. A instrução teria de ir na descrição da ferramenta MCP.
  A biblioteca pronta `@openuidev/react-ui` pesa ~553 KB gz. Há telemetria na instalação (desligar com
  `OPENUI_TELEMETRY_DISABLED=1`), e o CLI empurra a nuvem da Thesys. Dá para usar só o `@openuidev/react-lang` (42 KB gz) com
  componentes nossos, mas aí o ganho em relação a JSON puro fica pequeno.
- A2UI/json-render: o formato de árvore genérica (Row/Column/Card...) faz o agente **montar layout**, o que gasta tokens e produz
  telas diferentes a cada vez. Para um chat pessoal, componentes de alto nível ("grafico", "tabela", "pergunta") funcionam melhor.
  O A2UI vale como referência de ideias: ligação de dados, ações `event` que voltam ao agente, `surfaceId` para atualizar.
- MCP Apps: cada componente vira uma mini-página HTML em iframe, mais pesada e com outro visual. E os três agentes não são hosts.

Fontes: [README OpenUI](https://raw.githubusercontent.com/thesysdev/openui/HEAD/README.md) ·
[revisão independente do OpenUI (andrew.ooo, 6/12/2026)](https://andrew.ooo/posts/openui-review-open-standard-generative-ui-lang/) ·
[OpenUI Lang](https://www.openui.com/docs/openui-lang) ·
[A2UI 1.0 (Google Developers Blog)](https://developers.googleblog.com/en/a2ui-1-0-generative-ui) ·
[spec A2UI v1.0](https://a2ui.org/specification/v1.0-a2ui/) · [google/A2UI](https://github.com/google/A2UI) ·
[A2UI + MCP Apps](https://developers.googleblog.com/en/a2ui-and-mcp-apps/) ·
[SEP-1865](https://modelcontextprotocol.io/seps/1865-mcp-apps-interactive-user-interfaces-for-mcp) ·
[ext-apps](https://github.com/modelcontextprotocol/ext-apps) · [blog MCP Apps](https://blog.modelcontextprotocol.io/posts/2026-01-26-mcp-apps/) ·
[matriz de extensões MCP](https://modelcontextprotocol.io/extensions/client-matrix) (fonte em
[client-matrix.mdx](https://raw.githubusercontent.com/modelcontextprotocol/modelcontextprotocol/main/docs/extensions/client-matrix.mdx)) ·
[bug: MCP App não aparece no Claude Desktop](https://github.com/modelcontextprotocol/ext-apps/issues/671) ·
[MCP-UI](https://github.com/MCP-UI-Org/mcp-ui) · [json-render](https://github.com/vercel-labs/json-render) ·
[InfoQ json-render](https://www.infoq.com/news/2026/03/vercel-json-render) · [The New Stack](https://thenewstack.io/vercels-json-render-a-step-toward-generative-ui/) ·
[CopilotKit: specs de UI generativa](https://docs.copilotkit.ai/whats-new/generative-ui-spec-support) ·
[CopilotKit generative-ui](https://github.com/CopilotKit/generative-ui) · [wandb/openui](https://github.com/wandb/openui)

---

## 2. Como um agente ACP emite componentes no chat do atelier

Contexto do ACP: no `session/new` o cliente (o atelier) passa `mcpServers`, e o agente se conecta a eles. As ferramentas do atelier já
chegam assim (`mcp__atelier__*`). O agente informa as chamadas de ferramenta por `session/update` (`tool_call` / `tool_call_update`,
com `content`, `rawInput`, `rawOutput`, `kind`). Desde jul/2026 o ACP tem **elicitation** (`elicitation/create`, modos
`form` e `url`). [Tool calls ACP](https://agentclientprotocol.com/protocol/tool-calls) ·
[elicitation estabilizada](https://agentclientprotocol.com/announcements/elicitation-stabilized) ·
[RFD elicitation](https://agentclientprotocol.com/rfds/elicitation)

### (a) Ferramenta MCP do próprio atelier: `mostrar` / `perguntar`. **Recomendada**

O agente chama `mostrar({componente: "grafico", dados: {...}})`. A chamada chega **no servidor MCP do atelier**, que valida o
JSON contra o esquema do componente e o empurra para o chat da sessão certa. Para saber qual sessão, o atelier injeta o servidor
MCP por sessão com um token na URL ou no header (entrada http em `mcpServers`). O app desenha o componente no lugar do cartão
da tool call (ou logo abaixo dele).

- **Prós:** funciona com **qualquer** agente que fale MCP, porque não depende do adaptador ACP repassar argumentos ou resultados.
  E há bugs reais nisso: no ACP do Cursor, tool calls de MCP chegam sem título e com `rawInput` vazio, e o resultado se perde
  ([1](https://forum.cursor.com/t/acp-tool-call-events-for-mcp-tools-contain-no-tool-identity-title-rawinput-empty/155896/6),
  [2](https://forum.cursor.com/t/acp-mcp-tool-call-updates-omit-the-tools-result-and-report-errors-as-completed/179314/5)).
  O esquema JSON da ferramenta orienta o modelo e permite validação estrita, com erro claro de volta ("componente desconhecido; os
  válidos são..."). A descrição da ferramenta é o "manual" do catálogo, e o `como_funciona` existente pode trazer o detalhe. Também
  dá para **atualizar** um componente já mostrado (`id` + `mostrar` de novo, como o `surfaceId` do A2UI): progresso, tabela que
  cresce. É o mesmo padrão que o atelier já usa com `tela`.
- **Contras:** só aparece quando o agente decide chamar a ferramenta, então é preciso instruir isso na descrição da ferramenta. A
  chamada aparece também como tool call: o chat deve esconder o cartão genérico quando a ferramenta for `mostrar`, e para isso ainda
  precisa reconhecer o nome da ferramenta no `tool_call`. Se isso falhar, o servidor MCP já tem o dado e pode mostrar mesmo assim.
- **Perguntas (respostas do usuário):** há dois jeitos.
  1. *Bloqueante:* `perguntar` só retorna quando o Paulo responde, e o resultado da ferramenta é a resposta. É o mais natural para o
     modelo, mas esbarra em **timeout de ferramenta**: no Codex o `tool_timeout_sec` padrão é **60 s**
     ([docs Codex MCP](https://developers.openai.com/codex/mcp)). No Claude Code o limite é o `MCP_TOOL_TIMEOUT`, com relatos de
     ~60 s efetivos ([issue](https://github.com/anthropics/claude-code/issues/20335)). Pela entrada `mcpServers` do ACP não dá para
     mudar esse timeout.
  2. *Não bloqueante (recomendado como padrão):* `perguntar` desenha o componente e retorna na hora ("pergunta mostrada; a resposta
     virá na próxima mensagem do usuário"). Quando o Paulo responde, o atelier manda um `session/prompt` com a resposta formatada
     ("Resposta à pergunta X: opção B"). Não tem timeout, sobrevive a reinício e o registro fica no histórico. Dá para oferecer
     `esperar: true` (bloqueante, até ~50 s) para confirmações rápidas.

### (b) MCP Apps / recursos `ui://` em iframe

- **Prós:** é o padrão oficial, o mesmo servidor mostraria UI no Claude Desktop, no ChatGPT e no VS Code, e a liberdade visual é
  total (HTML qualquer). O SDK `@modelcontextprotocol/ext-apps/app-bridge` (9 KB gz) faz o lado host.
- **Contras:** o host de MCP Apps precisa ser o **cliente MCP**, e no ACP o cliente MCP é o agente (Claude Code/Codex/Antigravity),
  não o atelier. Nenhum dos três é host de MCP Apps (o Claude Code está explicitamente sem marcação na matriz oficial). O atelier
  só conseguiria se reconhecesse no `tool_call` um `_meta.ui.resourceUri` que o adaptador ACP raramente repassa, e lesse o recurso
  por conta própria. Para servidores do próprio atelier isso é desnecessário, já que ele mesmo serve o HTML. Também é mais pesado
  (iframe por componente, CSP, sandbox), com visual diferente do resto do app e suporte irregular mesmo nos hosts oficiais
  ([bug Claude Desktop](https://github.com/modelcontextprotocol/ext-apps/issues/671)).
- **Quando vale:** mais tarde, para **servidores MCP de terceiros** que já tragam MCP Apps prontos (se e quando os adaptadores ACP
  repassarem o `_meta`). Para HTML livre gerado pelo agente, o atelier já tem um caminho: gerar arquivo e `tela abrir`.

### (c) Blocos especiais no markdown (` ```grafico ` ... ` ``` `)

- **Prós:** custo zero de protocolo, funciona com qualquer agente, inclusive sem MCP, e fica no texto da conversa (histórico,
  cópia, exportação). O ` ```mermaid ` já é convenção que todo modelo conhece, e o atelier já tem `mermaid` instalado.
- **Contras:** JSON dentro de markdown em streaming chega pela metade: só dá para desenhar quando o bloco fecha. Não há validação
  nem mensagem de erro de volta ao agente: se o JSON vier errado, o agente nunca fica sabendo. O agente só usa se for instruído
  (via CLAUDE.md/AGENTS.md ou descrição de ferramenta). Não serve para pergunta interativa com retorno estruturado.
- **Uso recomendado:** como complemento, para os formatos que os modelos já escrevem espontaneamente: `mermaid`, `diff`, código
  com linguagem e, talvez, ` ```grafico ` com o mesmo JSON do componente, mas como atalho e sem ser o caminho principal.

### (d) `_meta` do ACP

- O `_meta` é campo de extensão **entre o adaptador e o cliente**. O **modelo não controla** o conteúdo dele: nenhum dos três
  agentes põe no `_meta` algo que o modelo escreveu. Serviria só para quem escreve o adaptador. Fica **descartado** como canal do
  agente, embora possa ser útil se um dia o atelier tiver um adaptador próprio.

### (e) Extra: elicitation do ACP (nativa)

- O `claude-agent-acp` converte o `AskUserQuestion` do Claude Code num **formulário de elicitation** do ACP quando o cliente
  anuncia `clientCapabilities.elicitation.form`, e os adaptadores de Codex e Zed também implementaram a v1. Basta o atelier anunciar
  a capacidade e desenhar o formulário (esquema JSON simples: string/enum/boolean/number) **com o mesmo componente "pergunta"** do
  catálogo. Assim as perguntas que o Claude já faz sozinho aparecem bonitas no chat.
- Cuidado: há relato de bug no Zed com o 0.64.0 (o painel fecha sem mostrar as opções)
  ([issue](https://claudeissues.com/issue/82850-askuserquestion-tool-closes-the-panel-screen-when-used-via-claude-agent-acp-in-z)),
  e uma fonte ainda chama a funcionalidade de instável. Sem esse suporte o `AskUserQuestion` falha ou some, então anunciar a
  capacidade só depois de implementá-la direito.
  ([elicitation v1](https://agentclientprotocol.com/protocol/v1/elicitation.md))

### Confiabilidade hoje, por agente

| Caminho | Claude Code (claude-agent-acp) | Codex (codex-acp) | Antigravity (`agy acp`) |
|---|---|---|---|
| (a) ferramenta MCP do atelier | Sim (aceita `mcpServers`) | Sim (cuidado: timeout de 60 s) | Provável: fala ACP v1, mas a doc não detalha o `mcpServers` do `session/new`; **testar** ([docs](https://antigravity.google/docs/cli/acp/)) |
| (b) MCP Apps | Não é host | Não é host | Não é host |
| (c) markdown | Sim | Sim | Sim |
| (d) `_meta` | Não (o modelo não controla) | Não | Não |
| (e) elicitation | Sim, via `AskUserQuestion` | Adaptador implementa a v1 | Não documentado |

**Conclusão:** (a) como base, (e) para as perguntas nativas do Claude, (c) para mermaid/diff/código e (b) só no futuro, para MCP
de terceiros.

---

## 3. Catálogo proposto (★ = essencial na primeira fatia)

Princípios: componentes **de alto nível** (o agente não monta layout), dados em JSON plano, todos com `id?` (para atualizar),
`titulo?` e `nota?`. Toda resposta do usuário volta como mensagem estruturada `{pergunta_id, valores}`. Os nomes ficam em
português, como na interface.

| Componente | Para quê | Dados (resumo) |
|---|---|---|
| ★ `pergunta` | Escolha única, múltipla, texto livre ou confirmação | `{pergunta, modo: "unica"\|"multipla"\|"texto"\|"confirmar", opcoes?: [{valor, rotulo, descricao?}], permitir_outro?: bool, padrao?}` |
| ★ `formulario` | Vários campos de uma vez (também desenha a elicitation do ACP) | `{campos: [{nome, rotulo, tipo: "texto"\|"numero"\|"data"\|"escolha"\|"multipla"\|"booleano"\|"longo", opcoes?, obrigatorio?, padrao?}], enviar?: "Enviar"}`. Esquema próximo do JSON Schema "achatado" da elicitation do MCP/ACP. |
| ★ `confirmacao` / `botoes` | Ações rápidas ("Aplicar", "Descartar", "Abrir PR") | `{botoes: [{rotulo, valor, estilo?: "primario"\|"perigo"}]}`. O clique vira resposta. |
| ★ `grafico` | Linhas, barras, área, pizza/rosca, dispersão | `{tipo: "linha"\|"barra"\|"area"\|"pizza"\|"dispersao", x: "campo", series: [{campo, rotulo?}], dados: [{...}], empilhado?, unidade?}` |
| ★ `tabela` | Dados tabulares, ordenáveis | `{colunas: [{campo, rotulo, tipo?: "texto"\|"numero"\|"data"\|"moeda"\|"link"\|"doc"}], linhas: [{...}], ordenar_por?}` |
| ★ `estatisticas` (cartões) | Números-chave (KPI) com variação | `{itens: [{rotulo, valor, delta?, tendencia?: "sobe"\|"desce", ajuda?}]}` |
| ★ `alerta` | Aviso, erro, sucesso, informação | `{nivel: "info"\|"sucesso"\|"aviso"\|"erro", texto, detalhe?}` |
| ★ `tarefas` | Lista de tarefas/plano com estado (atualizável) | `{itens: [{texto, estado: "pendente"\|"andando"\|"feito"\|"falhou", detalhe?}]}`. O ACP já tem `plan` em `session/update`, e os dois podem usar o mesmo componente. |
| ★ `documento` (link) | Cartão de documento do atelier, clicável | `{codigo: "#a3f9c21"}`. O app busca título, tipo e estado. Também `{visao}`/`{arquivo}`. |
| ★ `codigo` | Trecho com realce e botão copiar | `{linguagem, codigo, arquivo?, linhas?}` (já vem pelo markdown, e ganha cabeçalho de arquivo) |
| ★ `diff` | Mudança em arquivo(s) | `{arquivos: [{caminho, antes?, depois?}]}` ou `{patch: "unified diff"}`. O ACP já manda `diff` em tool calls: mesmo componente. |
| `progresso` | Barra ou etapas de algo longo | `{valor?: 0..1, etapas?: [{rotulo, estado}], texto?}` |
| `linha_do_tempo` | Eventos em ordem | `{eventos: [{quando, titulo, texto?, tipo?}]}` |
| `comparacao` | Lado a lado (opções, antes/depois) | `{colunas: [{titulo, itens: [{rotulo, valor}], destaque?}], criterios?}` |
| `diagrama` | Mermaid | `{mermaid: "graph TD..."}` (também vem pelo markdown) |
| `arvore` | Árvore de arquivos/pastas | `{raiz, itens: [{caminho, tipo?: "pasta"\|"arquivo", nota?, estado?: "novo"\|"mudou"\|"apagado"}]}`. Clique abre no atelier. |
| `imagem` / `galeria` | Capturas, imagens geradas | `{imagens: [{src: caminho\|url\|data:, legenda?}]}` |
| `markdown_rico`/`cartao` | Bloco destacado com título, corpo markdown e ações | `{titulo, corpo_md, acoes?: [...]}` |
| `calendario` | Datas/agenda (dívidas, prazos) | `{eventos: [{data, titulo, doc?}]}` |
| `mapa` (opcional, baixa prioridade) | Pontos geográficos | `{pontos: [{lat, lon, rotulo}]}`. Pouco uso esperado. |
| `html` (escape) | Algo fora do catálogo | Melhor **não** ter: para isso o agente gera arquivo e chama `tela abrir`, como hoje. |

Ferramentas MCP sugeridas: `mostrar({componente, dados, id?})`, `perguntar({...pergunta|formulario, esperar?})`,
`atualizar({id, dados})`. Opcionalmente, `componentes()` devolve o catálogo com esquemas, ou isso fica no `como_funciona`.
Validar com o esquema e devolver erro claro.

---

## 4. Bibliotecas React (tamanho medido no bundlephobia em 2026-12-14; min / min+gzip)

O projeto já tem `mermaid` (instalado 11.4; a 12.4 pesa 661/159 KB), `lowlight`, `marked`, `lucide-react` e `xlsx`. Não usa
Tailwind, então shadcn/Tremor/`@json-render/shadcn` exigiriam trazer o Tailwind ou adaptar os componentes.

**Gráficos**
| Lib | Versão | Peso | Observação |
|---|---|---|---|
| **Recharts** | 3.11 | 645 / **173 KB** | Declarativo em React, base dos charts do shadcn e do Tremor, bonito com pouco esforço. **Opção padrão.** |
| **Chart.js** (+ react-chartjs-2) | 4.6 | 212 / **72 KB** | Canvas, leve, bom visual, tree-shakeable. **Melhor custo/benefício.** |
| uPlot | 1.6 | 50 / 21 KB | Muito leve e rápido para séries temporais. Visual mais cru, sem pizza. |
| ECharts | 6.1 | 1089 / 359 KB | O mais completo (mapas, gantt, sankey). Pesado; com import modular cai bastante. |
| Nivo (`@nivo/line`) | 0.99 | 279 / 94 KB por tipo | Muito bonito, mas soma rápido. |
| Observable Plot | 0.6 | 373 / 124 KB | Ótimo para gráfico "rápido de escrever". |
| visx (`@visx/shape`) | 4.0 | 35 / 10 KB por módulo | Primitivas: bonito, mas dá trabalho. |
| vega-embed | 7.5 | 64 / 22 KB + vega/vega-lite (bem mais pesados) | O agente poderia mandar spec Vega-Lite direto, um formato que os modelos conhecem bem. Alternativa ao nosso esquema de `grafico`. |

**Demais componentes**
| Uso | Lib | Peso (min / gz) |
|---|---|---|
| Tabela | `@tanstack/react-table` 9.3 (headless) | 118 / 31 KB |
| Formulário | `react-hook-form` 7.93 | 49 / 16 KB |
| Validação de esquema | `zod` 4.6 | 377 / 87 KB (talvez já desnecessária se a validação ficar no Rust) |
| Formulário por JSON Schema | `@rjsf/core` 6.11 | 156 / 52 KB (mais tema) |
| Diff | `react-diff-view` 3.3 / `diff2html` 3.8 | 69 / 23 KB · 61 / 16 KB |
| Realce de código | `lowlight` (já instalado) ou `shiki` 4.6 | shiki 227 / 71 KB + gramáticas e wasm sob demanda |
| Árvore de arquivos | `react-arborist` 5.3 | 67 / 21 KB (ou fazer à mão: é simples) |
| Galeria/lightbox | `yet-another-react-lightbox` 3.33 | 32 / 12 KB |
| Linha do tempo | `react-chrono` 3.3 (10 KB gz) ou CSS próprio | — |
| Gantt (se surgir) | `frappe-gantt` 1.3 | 47 / 13 KB |
| Mapa | `leaflet` 1.9 / `maplibre-gl` 6.22 | 145 / 42 KB · 1101 / 299 KB |
| Diagrama | `mermaid` (já instalado) | carregar sob demanda |

**Pacotes dos "padrões", para referência:** `@openuidev/react-lang` 1.3 = 122 / 42 KB; `@openuidev/react-ui` 0.20 = 1838 / 553 KB;
`@json-render/react` 0.24 = 168 / 50 KB (+ core 28 KB gz); `@a2ui/react` 0.17 = 226 / 58 KB;
`@modelcontextprotocol/ext-apps` 2.0 = 34 / 9 KB.

**Sugestão de pilha:** Recharts (ou Chart.js, se o peso importar) + TanStack Table + react-hook-form, com diff, árvore, linha do
tempo, estatísticas, alerta e pergunta feitos à mão no estilo do app, e mermaid/lowlight reaproveitados. Tudo com `lazy()`
por componente, para não pesar a abertura do app. Total da primeira fatia: ~200–250 KB gz carregados sob demanda.

---

## Fontes adicionais
- ACP: [tool calls](https://agentclientprotocol.com/protocol/tool-calls) · [elicitation v1](https://agentclientprotocol.com/protocol/v1/elicitation.md) ·
  [anúncio da elicitation](https://agentclientprotocol.com/announcements/elicitation-stabilized) · [Zed ACP](https://zed.dev/acp)
- Claude Agent ACP / AskUserQuestion: [docs claude-agent-acp](https://docsearch.algolia.com/mcp/docs/repo/agentclientprotocol/claude-agent-acp) ·
  [bug no Zed](https://claudeissues.com/issue/82850-askuserquestion-tool-closes-the-panel-screen-when-used-via-claude-agent-acp-in-z)
- Antigravity ACP: [docs CLI ACP](https://antigravity.google/docs/cli/acp/) · [registro Zed](https://zed.dev/acp/agent/antigravity-acp)
- Timeouts: [Codex MCP](https://developers.openai.com/codex/mcp) · [Claude Code issue 20335](https://github.com/anthropics/claude-code/issues/20335)
- Tamanhos: [bundlephobia](https://bundlephobia.com) (API `/api/size`, consultada em 2026-12-14)
