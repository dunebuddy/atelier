# Componentes da conversa: trocar o OpenUI pelos nossos (issue #100)

**Situação:** feito. Os componentes aprovados pelo Paulo estão no app, em `src/components/conversa/componentes/`, e os
pacotes `@openuidev/*` saíram. As seções 1, 2 e 4 ficam como registro de como era e do destino de cada componente; a 7
diz como ficou. O catálogo da aprovação fica em `src/prototipo/` (fora do git, só no computador em que foi feito):
`bash src/prototipo/servir.sh <porta>`. Cada componente tem um número, o mesmo das tabelas daqui (o 26 não é
componente: é a tela de escolha das cores, em Configurações).

## 1. Onde o OpenUI aparecia

| Onde | O que desenhava | Hoje |
|---|---|---|
| Ferramenta `mostrar` (e `atualizar`) | A biblioteca de componentes: 68, tabelas abaixo | `componentes/Programa.tsx` |
| Ferramenta `perguntar` | Uma pergunta por cartão | `Formulario.tsx` com `componentes/Perguntas.tsx` |
| Texto de todo agente (conversa, plano, subagente, canais do chat) | Markdown, tabela e botões de copiar | `Markdown.tsx` com `componentes/Texto.tsx` |

Já eram nossos, e não mudaram: a lista de tarefas, as mudanças de arquivo, o pedido de permissão e a aprovação de
plano. As **perguntas nativas** dos agentes (AskUserQuestion, request_user_input, ask_user) usam o mesmo passo a passo
do `perguntar`.

## 2. Como o agente escreve

`mostrar` recebe um programa **OpenUI Lang** no argumento `openui` (mantido na troca):

```
root = Card([cab, tab, bts])
cab = CardHeader("Três caminhos")
tab = Table([Col("Caminho", ["Nuvem", "Git"]), Col("Dias", [2, 5], "number")])
bts = Buttons([Button("Seguir com a nuvem", @ToAssistant("Seguir com a nuvem"), "primary")])
```

- Um comando por linha, `nome = Componente(...)`; `root` é a entrada. Pode usar um nome antes de defini-lo.
- Os argumentos são **por posição**, não por nome. Os opcionais saem do fim.
- Valores: texto entre aspas, número, `true`, `false`, `null`, lista `[...]`, objeto `{...}`.
- Ações de clique: `@ToAssistant("texto")`, `@OpenUrl("...")` e `Action([...])` com as duas.
- O agente aprende isso em `como_mostrar` (`mcp/src/componentes.md`, escrito à mão).

**O que volta para o agente** num clique: o texto da ação e, num formulário, uma linha `- Rótulo: valor` por campo
preenchido.

## 3. O que as conversas antigas precisam que continue funcionando

- Evento `componente`: `{ cid, spec: { tipo: "openui", codigo, titulo }, usado }`. O `codigo` é o programa em OpenUI
  Lang: **o app precisa continuar lendo essa linguagem**, com a mesma ordem de argumentos de cada componente, mesmo
  dos nomes que saírem do manual.
- `usado: true`: o componente já respondido fica travado. `atualizar` troca o conteúdo pelo `cid`.
- Evento `pergunta`: `{ spec: { pergunta, opcoes, multipla, livre, detalhe }, resposta }`.
- Evento `formulario` (nativas): `{ esquema, resposta: { acao, conteudo } }`. Não depende do OpenUI.
- No texto: `#código` e `atelier://` clicáveis, caminho de arquivo que abre no atelier, `<br>` em célula de tabela,
  copiar a resposta, o código e a tabela.
- Programa que não der para desenhar mostra o erro e o código, sem derrubar a conversa.

A linguagem aceita mais do que o manual antigo ensinava (`$variáveis`, contas, condições, funções `@...`). O nosso
leitor (`componentes/linguagem.ts`) aceita a escrita, lê o valor de partida das variáveis, o `+` e o acesso a campos, e
ignora condições, contas e as outras funções.

## 4. Levantamento e equivalência

Destinos: **fica** (um para um, com o nosso visual) · **muda** (ganha ou perde função) · **junta** (vira um componente
só com outros; o nome antigo continua desenhando) · **sai** (deixa o manual do agente; conversa antiga ainda desenha,
pelo componente indicado). Todos os desta seção só aparecem em `mostrar`/`atualizar`. `?` = argumento opcional.

**Resumo dos 68:** 17 ficam, 5 mudam, 42 juntam, 4 saem. Mais 4 novos (22 a 25).

### Conteúdo e caixas

| OpenUI (argumentos na ordem) | Faz | Destino | Nosso |
|---|---|---|---|
| `Card(children, sources?)` | Caixa de tudo, com as fontes no fim | fica | 3 Cartão |
| `CardHeader(title?, subtitle?)` | Título da caixa | junta | 3 Cartão |
| `Separator(orientation?, decorative?)` | Linha divisória | junta | 3 Cartão |
| `TextContent(text, size?)` | Texto com markdown | junta | 2 Texto |
| `MarkDownRenderer(textMarkdown, variant?)` | Markdown | junta | 2 Texto |
| `InlineHeader(heading, description?)` | Subtítulo | junta | 2 Texto |
| `Label(text)` | Texto solto | **sai** (é o `TextContent`) | 2 Texto |
| `CodeBlock(language, codeString)` | Código com cores e copiar | fica | 18 Código |
| `TextCallout(variant?, title?, description?)` | Aviso | junta | 4 Aviso |
| `Callout(variant, title, description, visible?)` | Aviso que pode sumir sozinho | **sai** (repetido; o sumir não faz falta) | 4 Aviso |

### Dados

| OpenUI | Faz | Destino | Nosso |
|---|---|---|---|
| `Table(columns)` | Tabela em páginas de 10 | **muda**: ordena e copia; mostra 6 e "mais" | 5 Tabela |
| `Col(label, data, type?)` | Coluna (a célula pode ser botão ou etiqueta) | **muda** (junto da tabela) | 5 Tabela |
| `OverviewCardBlock(items, layout?, responsive?, action?, gap?)` | Grade de números | junta | 6 Indicadores |
| `OverviewCardItem(id?, top, bottom?)` | Um número | junta | 6 Indicadores |
| `SnippetCardBlock(items, layout?, responsive?, action?, gap?)` | Grade de rótulo e valor | junta | 6 Indicadores (curto) |
| `SnippetCardItem(id?, lhs, rhs?)` | Um rótulo e valor | junta | 6 Indicadores |
| `MetricIndicatorInline(value, subtext?, trend?)` | Número com variação | junta | 6 Indicadores |
| `IconText(icon, iconVariant?, iconSize?, title, subtitle?, bold?, layout?)` | Ícone com título | junta | 6 Indicadores |
| `Text(variant?, value, subtext?, subtextVariant?, size?)` | Linha de texto num cartão | junta | 6 Indicadores |
| `BoldText(…os mesmos)` | Idem, em negrito | junta | 6 Indicadores |
| `EntityList(rows?, size?, header?, footer?)` | Lista de duas colunas | fica | 7 Nome e valor |
| `TagBlock(tags, size?)` | Várias etiquetas | junta | 8 Etiquetas |
| `Tag(text, icon?, size?, variant?)` | Uma etiqueta | junta | 8 Etiquetas |

### Gráficos

| OpenUI | Faz | Destino | Nosso |
|---|---|---|---|
| `BarChart(labels, series, variant?, xLabel?, yLabel?, height?)` | Barras em pé | junta | 9 Barras |
| `HorizontalBarChart(labels, series, variant?, xLabel?, yLabel?)` | Barras deitadas | junta | 9 Barras |
| `Series(category, values)` | Uma série (`null` = falta) | fica | 9 e 10 |
| `LineChart(labels, series, variant?, xLabel?, yLabel?, height?)` | Linhas | junta | 10 Linhas e área |
| `AreaChart(…os mesmos)` | Área | junta | 10 Linhas e área |
| `PieChart(labels, values, variant?, appearance?)` | Pizza ou rosca (inteira ou meia) | junta (a meia-lua não foi refeita) | 11 Partes de um todo |
| `SingleStackedBarChart(labels, values)` | Uma barra dividida | junta | 11 Partes de um todo |
| `Slice(category, value)` | Uma fatia | junta | 11 Partes de um todo |
| `ScatterChart(datasets, xLabel?, yLabel?)` | Pontos X e Y | fica | 12 Dispersão |
| `ScatterSeries(name, points)` | Um conjunto de pontos | fica | 12 Dispersão |
| `Point(x, y, z?)` | Um ponto (o `z`, tamanho, não foi refeito) | fica | 12 Dispersão |

### Passos, listas, botões e organização

| OpenUI | Faz | Destino | Nosso |
|---|---|---|---|
| `Steps(items)` | Guia numerado | **muda**: pode marcar feito e onde está | 13 Guia |
| `StepsItem(title, details)` | Um passo (ganha `estado?` no fim) | **muda** | 13 Guia |
| `ListBlock(items, variant?, size?)` | Lista clicável (a variante com imagem não foi refeita) | junta | 14 Lista para clicar |
| `ListItem(title, subtitle?, image?, actionLabel?, action?)` | Um item | junta | 14 Lista para clicar |
| `FollowUpBlock(items)` | Próximos passos | junta | 14 (formato curto) |
| `FollowUpItem(text)` | Uma sugestão | junta | 14 (formato curto) |
| `Button(label, action?, variant?, type?, size?)` | Botão (sem ação, manda o rótulo) | fica | 15 Botões |
| `Buttons(buttons, direction?)` | Grupo em linha ou coluna | fica | 15 Botões |
| `IconButton(name, icon, action?, variant?, size?, shape?)` | Botão só com ícone | junta | 15 Botões |
| `Icon(name, category?)` | Ícone do Lucide pelo nome | fica (ajudante) | 6, 15, 21 |
| `Tabs(items)` | Abas | fica | 16 Abas |
| `TabItem(value, trigger, content)` | Uma aba | fica | 16 Abas |
| `Accordion(items)` | Seções que abrem | junta | 17 Seções |
| `AccordionItem(value, trigger, content)` | Uma seção | junta | 17 Seções |
| `SectionBlock(sections, isFoldable?)` | O mesmo, ou títulos sem dobrar | **sai** (repetido) | 17 Seções |
| `SectionItem(value, trigger, content)` | Uma seção | **sai** | 17 Seções |

### Formulários

| OpenUI | Faz | Destino | Nosso |
|---|---|---|---|
| `Form(name, buttons, fields?)` | Formulário | **muda**: depois de enviar mostra o que foi respondido; manda `Rótulo: valor` | 19 Formulário |
| `FormControl(label, input, hint?)` | Rótulo, campo e dica | fica | 19 Formulário |
| `Input(name, placeholder?, type?, rules?, value?)` | Uma linha | junta | 20 Escrever e ajustar |
| `TextArea(name, placeholder?, rows?, rules?, value?)` | Várias linhas | junta | 20 |
| `Select(name, items, placeholder?, rules?, value?, size?)` | Lista suspensa | fica | 20 |
| `SelectItem(value, label)` | Uma opção | fica | 20 |
| `DatePicker(name, mode?, rules?, value?)` | Data ou período | fica | 20 |
| `Slider(name, variant, min, max, step?, defaultValue?, label?, rules?, value?)` | Deslizante | fica (o de duas pontas não foi refeito) | 20 |
| `RadioGroup(name, items, defaultValue?, rules?, value?)` · `RadioItem(label, description, value)` | Uma só | junta | 21 Marcar |
| `CheckBoxGroup(name, items, rules?, value?)` · `CheckBoxItem(label, description, name, defaultChecked?)` | Várias | junta | 21 |
| `SwitchGroup(name, items, variant?, value?)` · `SwitchItem(label?, description?, name, defaultChecked?)` | Chaves | junta | 21 |
| `Chips(name, type?, items?, rules?, defaultValue?)` · `ChipItem(value, label, icon?, disabled?)` | Pílulas | junta | 21 |
| `OptionCards(name, type?, items?, rules?, defaultValue?)` · `OptionCard(value, title, subtitle?, topContent?, disabled?)` | Cartões de escolha | junta | 21 |

`rules` (obrigatório, e-mail, endereço, número, mínimo, máximo, tamanho, padrão) continua valendo. O protótipo mostra
obrigatório, e-mail, número, mínimo e máximo.

### Perguntas (fora da biblioteca)

| Hoje | Destino | Nosso |
|---|---|---|
| `perguntar`: uma pergunta por chamada, e o turno acaba nela | **muda**: aceita várias de uma vez e vira um passo a passo (ver 7) | 1 |
| Perguntas nativas (`Formulario.tsx`): uma embaixo da outra | **muda**: passo a passo quando forem mais de uma | 1 |

### O que o OpenUI tem e o atelier não oferece (continua de fora)

`Image`, `ImageBlock`, `ImageGallery`, `ImageText`, `ImageTextLarge`, `Carousel`, `VisualCardBlock`, `VisualCardItem`,
`CompositeCardBlock`, `CompositeCardItem`, `ContextCardBlock`, `ContextCardItem` (imagens da internet e cartões de
vitrine), `RadarChart`, `RadialChart`, `MetricIndicatorWithStrikethrough` (preço riscado), `EditableTable` (tabela
editável), e da biblioteca geral `Modal` e `Stack`. Nenhum está no manual do agente. As imagens (25) são as do
computador, de qualquer pasta (`GET /api/imagem`: só imagem, até 30 MB); o explorador continua preso ao workspace.

## 5. O que falta no OpenUI e valeria ter

| Nº | Componente | Para quê | Nome proposto na linguagem |
|---|---|---|---|
| 22 | Progresso | Trabalho demorado, atualizado no mesmo cartão | `Progress(title, done, total, note?, state?)` |
| 23 | Documento e arquivo do atelier | Abrir com um clique | `Refs([DocRef(code), FileRef(path)])` |
| 24 | Linha do tempo | Histórico de um problema ou de um dia | `Timeline([TimelineItem(when, title, text?, color?)])` |
| 25 | Imagens do computador | Capturas e imagens geradas | `ImageGallery([Image(path, caption?)])` |

Também melhoram o que já existe: passo com andamento (13), variação boa ou ruim em vez de só "subiu ou desceu" (6:
`trend` ganha `good?`), ordenar tabela (5) e "ver os números" em todo gráfico.

## 6. Decisões do Paulo sobre o catálogo (17/12/2026)

- **Destaque dos componentes** (botões, opção marcada, bolinha atual): continua seguindo o **tema**. A cor do agente
  fica só no bloco (fundo, barrinha e ícone).
- **Passo a passo:** nada obrigatório falta e ele voltou para ajustar uma pergunta: além de Anterior e Próxima
  aparece **"Ir ao resumo"**. Na última pergunta não aparece, porque a Próxima já leva ao resumo.
- **Copiar:** não ocupa espaço. Fica por cima, no canto superior direito, e só aparece com o mouse em cima, com o
  foco do teclado dentro ou, no toque, depois de tocar no bloco. Vale para todo componente que copia (resposta,
  código e tabelas).
- **Seções que abrem:** animação curta ao abrir e fechar, desligada com "reduzir movimento". Várias abertas é o
  padrão; `unica` faz o acordeão.
- **Entrada sempre em cartão:** todo componente cuja função principal é o Paulo responder (perguntas, formulário,
  campos, botões de escolha, lista para clicar) fica num cartão com o visual do de pergunta, com "<agente> pede
  para preencher" ou "pede para escolher". As sugestões de "Para continuar" ficam fora: são atalhos, não pergunta.
- **Data:** calendário flutuante sobre o conteúdo (não empurra nada), abre para cima quando não cabe embaixo,
  escolhe mês e ano, marca hoje, tem Hoje, Amanhã e Limpar, período e teclado (setas, Home/End, PageUp/PageDown,
  com Shift anda o ano, Enter, Esc).
- **Cores dos gráficos:** opção em Configurações → Aparência (simulada no item 26), com duas escolhas separadas:
  **categorias** (séries e fatias) e **escala contínua** (do menor ao maior: azul do atelier, Viridis, Cividis).
  O padrão é o "Padrão do atelier". A tela mostra **só o nome e as amostras** de cada esquema: nenhum selo ou texto
  sobre visão; a pessoa olha e escolhe. Nas categorias, a ordem é: Padrão do atelier, Cores do tema, Okabe-Ito, Paul Tol
  (apagadas e vivas), IBM e Alto contraste.

### Cores medidas

Simulação de Machado, Oliveira e Fernandes (2009), severidade total. O número é a **menor** diferença entre
**quaisquer duas** das seis cores (OKLab ×100; 8 ou mais é o alvo, abaixo de 3 é praticamente a mesma cor).

| Esquema | Protanopia | Deuteranopia | Tritanopia | Observação |
|---|---:|---:|---:|---|
| Padrão do atelier, claro | 10,4 | 10,1 | 11,8 | contraste 3:1 ou mais no fundo de todos os temas |
| Padrão do atelier, escuro | 10,9 | 9,7 | 11,3 | idem |
| Cores do tema | 0,3 a 3,8 | 0,5 a 5,7 | 2,1 a 5,5 | varia com o tema |
| Okabe-Ito (sem amarelo e preto) | 9,6 | 7,6 | 8,5 | fraca em alguns fundos claros |
| Paul Tol, apagadas | 9,5 | 9,0 | 16,0 | índigo e vinho quase somem no escuro |
| Paul Tol, vivas | 8,9 | 8,3 | 3,3 | |
| IBM (5 cores e um cinza) | 10,7 | 8,4 | 5,2 | medidas as cinco cores |
| Alto contraste, claro | 12,2 | 11,0 | 10,8 | contraste 4,5:1 ou mais; linhas de 3 px |
| Alto contraste, escuro | 9,4 | 9,0 | 9,4 | idem |
| Padrão anterior do protótipo, claro | 7,5 | 0,9 | 2,8 | substituído |
| Padrão anterior do protótipo, escuro | 2,2 | 1,6 | 3,1 | substituído |

- O padrão do atelier: claro `#dc6b10 #004da4 #9b74f1 #9b0511 #a35872 #3880b0`; escuro
  `#d56435 #61e6ff #5b81e3 #fcbe7b #fc83b2 #aaacf8`. A série tem a mesma família de tom nos dois.
- No escuro a claridade das cores varia mais do que a faixa que o validador de gráficos recomenda (é o único item
  dele que não passa): é essa variação que aumenta a separação na simulação. No claro passa em tudo.
- A simulação não substitui o teste com uma pessoa daltônica. A cor nunca é a única pista: há legenda, o valor no
  mouse e "ver os números".

## 7. Como ficou no app

- `componentes/linguagem.ts` lê o programa; `componentes/Programa.tsx` liga cada nome ao componente nosso, inclusive
  os que saíram do manual. Componente novo: o desenho na pasta, o caso no `Programa.tsx` e a linha no
  `mcp/src/componentes.md`.
- Conversa antiga: o `spec` é o mesmo (`tipo: "openui"`). O que o Paulo respondeu de agora em diante fica gravado no
  evento (`valores`), e o componente reaparece preenchido.
- O que vier solto para clicar ou preencher é envolvido num cartão de entrada, sem o agente pedir.
- `perguntar` aceita `perguntas` (várias); a forma de uma só continua valendo.
- Cores dos gráficos: preferência `graficos` (`categorias`, `escala`; vazio é o padrão), aplicada em `src/tema.ts`.
- Não refeitos: a meia-lua do `PieChart`, o tamanho do ponto na dispersão e o deslizante de duas pontas.

## 8. Os 11 componentes novos (27 a 37)

`Diagram`, `Drawing`, `Simulator`, `Draft`, `BeforeAfter`, `Compare`, `Priority`, `Agenda`, `HeatMap`, `Audio` e
`Video`; o que o agente lê sobre cada um está em `mcp/src/componentes.md`.

- **Antes e depois** usa o mesmo diff das edições de arquivo (`Diff.tsx`), com quebra de linha quando é texto.
- **Mermaid** carrega só quando aparece um diagrama, com as cores do tema.
- **Áudio e vídeo** vêm de `/api/midia`: qualquer pasta, extensão e começo do arquivo conferidos, até 2 GB, em
  pedaços (`Range`), endereço de rede recusado. A forma de onda só é calculada até 20 MB.
- **Desenho e simulador** rodam em `moldura.ts`: duas molduras, `sandbox` sem same-origin, popups ou formulários, CSP
  sem nada de fora, `frame-src` e `form-action` `'none'`, links interceptados (no desenho, sem script, removidos).

### WebRTC

Um script dentro da moldura consegue mandar dados para fora por WebRTC, que a CSP não segura.

- **Linux:** o WebKitGTK não liga o WebRTC. Nada a fazer.
- **Windows (WebView2):** não há argumento que resolva. Testado no Chromium 159, com servidores STUN (UDP) e TURN
  (TCP) de teste: `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` não faz nada (nome errado);
  `--webrtc-ip-handling-policy=disable_non_proxied_udp` barra o UDP e **deixa sair o TURN por TCP**;
  `--disable-blink-features=RTCPeerConnection` não faz nada; a CSP `webrtc 'block'` é ignorada. Ficou um script de
  início em todos os quadros (`src-tauri/src/sem_webrtc.js`), que apaga `RTCPeerConnection` nos quadros `about:`
  (as molduras; os sites abertos no atelier continuam com o deles).
- **Conferência:** antes de rodar o primeiro simulador, a tela olha se há WebRTC dentro de uma moldura igual
  (`semWebRTC`). Se houver, ou se não houver resposta, **o simulador não roda** e aparece o aviso. É o que protege o
  Windows enquanto o script de início não for conferido lá.
