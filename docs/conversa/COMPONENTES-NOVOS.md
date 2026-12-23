# Componentes novos para a conversa do atelier

Pesquisa feita em **17/12/2026**. Base: os 26 itens de `componentes/docs/conversa/COMPONENTES.md` e o manual `mcp/src/componentes.md`.

**Utilidade:** 1 (quase nunca) a 5 (toda semana ou mais). **Esforço:** P (até ~1 dia), M (alguns dias), G (semanas).
Utilidade, esforço e risco são **estimativa minha**, não medida.

## 1. Para onde o mercado foi

- **Catálogo pronto** (o agente escolhe peças nossas): é o nosso modelo, e o de [OpenUI](https://github.com/thesysdev/openui/releases), [A2UI do Google](https://a2ui.org/specification/v1.0-basic-catalog-implementation-guide/) e [AI SDK da Vercel](https://ai-sdk.dev/docs/ai-sdk-ui/generative-user-interfaces).
- **Desenho livre** (o agente escreve HTML/SVG na hora): o [Claude](https://claude.com/resources/articles/claude-builds-visuals) faz desde 12/03/2026, o [ChatGPT com "Intelligent UI"](https://help.openai.com/en/articles/6825453-chatgpt-release-notes) desde 07/10/2026 e o [Gemini com "dynamic view"](https://research.google/blog/generative-ui-a-rich-custom-visual-interactive-user-experience-for-any-prompt/) desde 18/11/2025.
- **Interface que vem da ferramenta** (um servidor MCP traz a própria tela, isolada num iframe): [MCP Apps](https://blog.modelcontextprotocol.io/posts/2026-01-26-mcp-apps/), oficial desde 26/01/2026. O anúncio cita ChatGPT, Claude, Goose e VS Code como clientes.

O exemplo do Paulo (o ChatGPT desenhando gráfico próprio em SVG) é o segundo caminho.

## 2. O que o atelier já tem por perto

Conferido no código do worktree `componentes` (só leitura):

- **Mermaid já está no app** (`mermaid` no `package.json`, `src/mermaid.ts`), no editor de documento e no leitor de Markdown. **Na conversa não**: `componentes/Texto.tsx` mostra o bloco `mermaid` como código.
- **Sem fórmulas** (nenhum KaTeX nem remark-math).
- **Já há moldura isolada** para HTML e Markdown (`src/moldura.ts`, `Explorador.tsx`). Isso barateia o SVG/HTML livre.
- Já existem: fontes no rodapé do cartão, abrir documento e arquivo, imagens do workspace, linha do tempo, progresso e diferença de arquivo nas ferramentas do agente.

## 3. Tabela resumo (só o que não temos como componente da conversa)

| # | Componente | Quem usa | Quando o agente usaria | Útil | Esforço | Risco |
|---|---|---|---|:-:|:-:|---|
| A | Diagrama (Mermaid) | Claude, ChatGPT, [Copilot no Visual Studio](https://learn.microsoft.com/en-us/visualstudio/releases/2026/release-notes) | explicar fluxo, arquitetura, dependência entre tarefas, árvore | 5 | P | baixo (`securityLevel: "strict"` já usado) |
| B | SVG livre em moldura isolada | Claude, ChatGPT | planta, esquema, desenho que nenhuma peça faz | 4 | P/M | médio |
| C | Comparação de texto ou código (antes e depois) | ChatGPT (canvas, blocos), editores de código | "proponho mudar este parágrafo/função assim" | 4 | P | baixo |
| D | Rascunho editável (e-mail, mensagem, texto) | [ChatGPT writing blocks](https://help.openai.com/en/articles/20001246-writing-blocks) | redigir resposta; o Paulo ajusta, copia ou salva como documento | 5 | M | baixo |
| E | HTML interativo em moldura (calculadora, simulador) | Claude, ChatGPT, Gemini, MCP Apps, [AI Elements (Sandbox, Web Preview)](https://elements.ai-sdk.dev/llms.txt) | simular parcelas, testar um protótipo de tela | 4 | M | **alto** se mal isolado |
| F | Comparação lado a lado com destaque | [Claude](https://support.claude.com/en/articles/13979539-custom-visuals-in-chat-and-cowork), ChatGPT | 2 a 4 opções com prós, contras e a recomendada | 3 | P | baixo |
| G | Ordenar por prioridade (arrastar) | [Claude, nas perguntas](https://support.claude.com/en/articles/13641943-visual-and-interactive-content) | "ponha estas 5 pendências em ordem" | 4 | P | baixo |
| H | Fórmula (KaTeX) | ChatGPT ([módulos de matemática](https://help.openai.com/en/articles/6825453-chatgpt-release-notes), 10/03/2026) e outros | juros, amortização, estatística | 2 | P | baixo |
| I | Mapa de calor | [Perplexity Finance](https://www.perplexity.ai/changelog/what-we-shipped---february-6th-2026) (02/2026), OpenUI | gasto por dia, atividade por semana | 2 | P/M | baixo |
| J | Calendário / agenda (só mostrar) | cards do Gemini e apps conectados | vencimentos e compromissos da semana | 4 | M | baixo |
| K | Gantt | via Mermaid | cronograma de um projeto | 3 | P (vem com A) | baixo |
| L | Kanban | apps de terceiros (Apps SDK, MCP Apps) | tarefas por situação | 2 | M | baixo |
| M | Planilha editável | OpenUI (`EditableTable`), ChatGPT | corrigir valores de um orçamento e devolver | 3 | M/G | baixo |
| N | Áudio e vídeo na conversa | [A2UI](https://a2ui.org/specification/v1.0-basic-catalog-implementation-guide/) (`Video`, `AudioPlayer`), AI Elements | ouvir gravação, ver captura de tela em vídeo | 2 | P | baixo (só do workspace) |
| O | Cartão de link com prévia | ChatGPT, Perplexity, Copilot | indicar uma página | 2 | M | médio: buscar a prévia avisa o site |
| P | Prévia do arquivo dentro do cartão | [MCP Apps](https://blog.modelcontextprotocol.io/posts/2026-01-26-mcp-apps/) (PDF com trechos marcados) | "olhe a cláusula da página 3" | 3 | M | baixo |
| Q | Organograma / árvore de arquivos | AI Elements (`File Tree`) | mostrar estrutura de pastas | 2 | P | baixo |
| R | Medidor / termômetro | painéis em geral | meta ou orçamento consumido | 1 | P | nenhum |
| S | Mapa | [Perplexity](https://www.testingcatalog.com/icymi-perplexity-rolls-out-live-local-search-maps-powered-by-mapbox/) (20/02/2024), ChatGPT, [Apps SDK](https://developers.openai.com/plugins/concepts/ui-guidelines.md) | lugares perto, rota | 1 | M/G | médio: serviço externo, manda localização |
| T | Cards de clima, ações, esporte, receita | [Claude](https://support.claude.com/en/articles/13641943-visual-and-interactive-content), [Copilot](https://learn.microsoft.com/en-us/microsoft-365/copilot/release-notes), Perplexity, ChatGPT | consulta do dia a dia | 1 | G (dados) | médio |
| U | Carrossel de vitrine com fotos da web | Apps SDK (3 a 8 itens), Gemini visual layout | comparar produtos, lugares | 1 | M | médio: imagem remota |
| V | Ser hospedeiro de MCP Apps | ChatGPT, Claude, VS Code, Goose | usar a tela pronta de um servidor MCP | 2 | G | alto: código de terceiros |

## 4. Recomendação (7, nesta ordem)

1. **Diagrama Mermaid na conversa (A, leva o K junto).** Melhor relação entre ganho e custo: a biblioteca e a função `desenharMermaid` já existem. Ligar no `Texto.tsx` cobre fluxograma, sequência, Gantt, linha do tempo e mapa mental.
2. **SVG livre em moldura isolada (B).** É o que o Paulo pediu como exemplo e resolve o "caso que ninguém previu".
3. **Rascunho editável (D).** Num app de documentos e conversas, "me ajude a responder isto" é uso diário. Botões: copiar, "pedir ajuste", "salvar como documento".
4. **Antes e depois (C).** O app já tem `diff.ts` e o desenho da diferença; falta o agente poder pedir. Serve para texto e código.
5. **Ordenar por prioridade (G).** Barato, encaixa no `perguntar` e nas tarefas. Precisa funcionar também pelo teclado.
6. **Agenda da semana (J).** Para tarefas e vencimentos. Só mostrar e abrir o documento no clique; sem editar no começo.
7. **HTML interativo (E), por último e reaproveitando o B.** Dá calculadoras e simuladores, mas é o de maior risco. Vale fazer só depois de o B estar de pé e testado.

Se quiser parar em 5: A, B, D, C, G.

### Cuidados de segurança para B e E

- SVG também roda script: nunca colar o SVG do agente direto na página. O app está com `"csp": null` no `tauri.conf.json`.
- Moldura `sandbox` **sem** `allow-same-origin`; no B, sem `allow-scripts` também.
- Política interna `default-src 'none'`, só com estilo embutido e imagem `data:`. **Não copiar a política atual de `moldura.ts`**, que permite `img-src *`: um endereço de imagem pode levar dados para fora.
- No E, liberar script embutido, sem rede, sem pop-up e sem formulário; e nenhum clique vira mensagem sozinho (o Paulo confirma).
- Cores do tema passadas para dentro da moldura, altura com limite e "ver o código".

**Achado lateral (não testei no app):** pela leitura do código, `componentes/Texto.tsx` aceita `![](https://...)` no texto do agente e carregaria imagem da internet. É o mesmo tipo de vazamento. Vale conferir.

## 5. O que não vale agora

- **Mapa, clima, ações, esporte, receita (S, T):** exigem fornecedor de dados, chave e manutenção; pouco ligados a trabalho pessoal. Se aparecer a necessidade, o agente responde em texto, tabela ou gráfico.
- **Carrossel com fotos da web e cartão de link (U, O):** é vitrine de loja e rede externa. A lista para clicar e as fontes já bastam.
- **Ser hospedeiro de MCP Apps (V):** grande e só compensa quando houver um servidor específico que o Paulo queira usar.
- **Kanban e planilha editável (L, M):** o lugar deles é a tela de documentos e visões (o app já abre xlsx e CSV), não um balão de conversa. A tabela editável também já estava fora na decisão anterior.
- **Medidor, árvore, mapa de calor, fórmula (R, Q, I, H):** `Progress`, Mermaid e os gráficos cobrem quase tudo. KaTeX é barato: entra quando aparecer fórmula de verdade.
- **Áudio, vídeo e prévia de arquivo (N, P):** o atelier já abre esses arquivos com um clique (`Refs`).
- **Peças de agente do AI Elements** (raciocínio, tarefas, confirmação, terminal): o app já tem as suas.

## 6. Fontes e limites

| Fonte | Data |
|---|---|
| [Notas de versão do ChatGPT](https://help.openai.com/en/articles/6825453-chatgpt-release-notes): Intelligent UI (07/10/2026), gráficos interativos (08/06/2026), matemática (10/03/2026), widgets de mapa e clima na voz (25/11/2025); canvas saiu do GPT-5.5 (28/05/2026) | lida em 17/12/2026 |
| [ChatGPT: writing blocks e code blocks](https://help.openai.com/en/articles/20001246-writing-blocks) | "atualizado há 16 dias" |
| [Apps SDK: diretrizes de interface](https://developers.openai.com/plugins/concepts/ui-guidelines.md) | sem data |
| [Claude: visuais na conversa](https://claude.com/resources/articles/claude-builds-visuals) | 12/03/2026 |
| [Claude: visuais sob medida](https://support.claude.com/en/articles/13979539-custom-visuals-in-chat-and-cowork) e [conteúdo visual](https://support.claude.com/en/articles/13641943-visual-and-interactive-content) | lidas em 17/12/2026 |
| [Gemini 3 no app](https://blog.google/products/gemini/gemini-3-gemini-app/) e [Generative UI](https://research.google/blog/generative-ui-a-rich-custom-visual-interactive-user-experience-for-any-prompt/) | 18/11/2025 |
| [Gemini no I/O 2026](https://blog.google/innovation-and-ai/products/gemini-app/next-evolution-gemini-app/): linhas do tempo interativas, gráficos dinâmicos, vídeos narrados | 19/05/2026 |
| [Microsoft 365 Copilot: notas](https://learn.microsoft.com/en-us/microsoft-365/copilot/release-notes) (cards de clima e ações) | 2026 |
| [MCP Apps](https://blog.modelcontextprotocol.io/posts/2026-01-26-mcp-apps/) · [MCP-UI](https://mcpui.dev/guide/introduction) | 26/01/2026 |
| [AI Elements](https://elements.ai-sdk.dev/llms.txt) · [AI SDK: generative UI](https://ai-sdk.dev/docs/ai-sdk-ui/generative-user-interfaces) · [v0](https://v0.app/docs) | lidas em 17/12/2026 |
| [OpenUI: versões](https://github.com/thesysdev/openui/releases) · [A2UI: catálogo básico](https://a2ui.org/specification/v1.0-basic-catalog-implementation-guide/) | lidas em 17/12/2026 |

**Mais fracas:** o changelog da Perplexity recusou a leitura (erro 403); o que cito dele veio do resumo de um buscador. O mapa da Perplexity é de um site de terceiros, de 2024. "Quem usa" nas linhas C, J, K, L, M, O e R é conhecimento geral meu, não conferido nas fontes. Não testei nenhum desses produtos.
