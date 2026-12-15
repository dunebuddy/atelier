# SESSOES — atelier

> **Arquivo, até a 0.2.50 (2026-12-14).** Não acrescente nada: pendência e ponto de parada ficam nas
> [issues](https://github.com/dunebuddy/atelier/issues). O que aqui aparece como "a conferir" ou "próximo" é da época e não vale como pendência.
> `PENDENCIAS.md` e `ROADMAP.md`, citados abaixo, saíram do repositório; estão no histórico do git (tag `v0.2.50`).

## 2026-10-30 — nascimento (no posto `daily-work`)
- Ideia e decisões na conversa do posto: ver `CONTEXTO.md` e `REQUISITOS.md`.
- Criados só os docs. Sem código, sem git e sem repo no GitHub.

## 2026-10-30 — fatia 1 (primeira sessão na pasta do atelier)
- Conversa com o Paulo: tudo maleável como Notion (tipos e propriedades são dados, item troca de tipo), frente vira
  propriedade, item aponta para pasta no disco, Diário com entradas que viram item, **modelos (templates)** por tipo,
  temas **claro / escuro / Nord** e interface bonita estilo Claude/Notion com menu lateral recolhível. Registrado em
  `CONTEXTO.md` e `REQUISITOS.md`.
- **Estrutura do código:**
  - `core/` — crate `atelier-core` (sem Tauri): `db.rs` (SQLite, migrations por `user_version`, tipos, propriedades,
    modelos, itens, notas) e `api.rs` (axum em `127.0.0.1:7477`). Testes: `cd core; cargo test`.
    Os testes ficam aqui porque binário de teste que linka Tauri não roda no Windows (STATUS_ENTRYPOINT_NOT_FOUND).
  - `src-tauri/` — o app: abre o banco, sobe a API e a janela.
  - `src/` — React + Vite. `api.ts` (cliente), `components/` (Sidebar, Lista, PaginaItem, ConfigTipo, Valor, Editor
    TipTap com markdown, Popover), `styles.css` (os três temas por variáveis CSS).
  - Workspace Cargo na raiz (`Cargo.toml`), `target/` na raiz.
- **Banco:** um por bancada, `<bancada>/atelier.db`. Config em `~/atelier/config.toml` (`core/src/bancada.rs`).
  Para testar sem mexer no real: `ATELIER_HOME=<pasta de teste>`.
- **Rodar em dev:** `bun run tauri dev`.
- **Modelo:** `itens.props` é JSON `{ "<id da propriedade>": valor }`. Opções de seleção moram na propriedade ou,
  quando o tipo tem as suas (status), em `tipo_propriedades.opcoes`. Opção com `historico: true` some da lista ativa.
  Mudança de status/tipo vira nota automática na linha do tempo.
- **Toolchain:** Rust GNU (WinLibs). A lib do app é só `rlib`: `cdylib` estoura "export ordinal too large" no ld.
- **Testado:** 4 testes do core; fumaça da API (tipo e propriedade novos, modelo, troca de tipo com nota, filtro por
  frente, CORS bloqueando origem de fora); interface no navegador (lista, página, status, editor markdown, 3 temas).
- **Bancadas + Configurações** (mesma sessão, a pedido do Paulo): `core/src/bancada.rs`, rotas `/api/bancadas*` e
  `/api/preferencias`; a API troca a conexão quando troca a bancada. Front: `Configuracoes.tsx` (modal), seletor de
  bancada no rodapé do `Sidebar`.
- **Redesenho** para fugir do Notion: `BarraTitulo.tsx` (janela sem moldura, `decorations: false`, permissões de
  janela em `capabilities/default.json`), busca rápida Ctrl+K, ficha à direita na página, fontes Fraunces/Inter via
  `@fontsource-variable`. Ver `REQUISITOS.md` 3c.
- **Testado:** 6 testes do core; bancadas pela interface (criar uma bancada Trabalho, trocar, item dela não aparece na Principal,
  `config.toml` gravado); busca rápida; temas. **Não testado pelo Claude:** arrastar a janela e os botões
  minimizar/maximizar/fechar no app de verdade (só aparecem na janela do Tauri, não no navegador de teste).
- **Fatia 2 (MCP) + Integrações + temas em arquivo + pastas** (mesma sessão):
  - `mcp/` — `atelier-mcp`, JSON-RPC por linha, sem SDK. O `tauri dev`/`build` compila ele antes
    (`beforeDevCommand`). O app procura o executável ao lado de si.
  - `core/src/integracoes.rs` — 18 agentes; caminhos e formatos em `docs/INTEGRACOES.md` (pesquisa de 2026-10-30).
    Teste sem mexer nas configs reais: `ATELIER_AGENTES_HOME=<pasta falsa>`.
  - `core/src/temas.rs` + `core/temas/*.toml` (semeados em `~/atelier/temas` se faltarem; `.toml.off` esconde).
  - `core/src/pastas.rs` — pasta do item; migration 3 (`itens.codigo`, 7 hex).
- **Testado:** 11 testes do core; MCP por JSON-RPC real (criar tipo, criar item por nome com opção nova, trocar
  tipo, criar pasta, ler pelo código `#ABC` em maiúsculas, assinatura Claude/Codex); integrações numa home falsa
  (Codex TOML com comentário preservado, Gemini instalar/remover sem perder chaves, Kiro criado do zero, Zed com
  comentários recusado e intocado, backups `.bak-atelier`); interface com Dracula e Frappé, seção Integrações.
- Commit `46ed776` e repositório privado `dunebuddy/atelier` criado, com push (ok do Paulo).
- **Visões** (pedido do Paulo: "o menu são filtros"): migration 4 (`visoes`: nome, ícone, layout, filtro, config).
  Menu lateral = visões; tipos foram para Configurações → Tipos e modelos. Layouts: tabela, lista, quadro
  (arrastar muda a propriedade), linha do tempo. **Hoje** = linha do tempo do dia + captura rápida, que cria item sem
  tipo, visível na Caixa de entrada. "Diário" virou isso, sem entidade própria. MCP ganhou `linha_do_tempo`
  ("no que trabalhei hoje?"). Front: `Visao.tsx`, `Layouts.tsx`, `LinhaDoTempo.tsx`, `visao.ts` (períodos).
- **Registro de tudo com data e hora** (pedido forte do Paulo): toda mudança vira nota com autor; edições de
  texto seguidas viram uma só. A interface mostra data e hora completas em todo lugar.
- **Lixeira e versões** (migrations 5 e 6): apagar é lógico (`apagado_em`) para itens e notas; esvaziar apaga
  de vez. `versoes` guarda o texto anterior do corpo (por sessão de edição) e das notas editadas. Telas: `Lixeira.tsx`,
  `Historico.tsx`.
- **Qualidade de vida:** ver `docs/QUALIDADE-DE-VIDA.md` (o que entrou e a lista para discutir).
- **Escopo por bancada:** tipos, propriedades, modelos, visões, itens, notas, versões e lixeira são de cada bancada
  (no `atelier.db` dela). Global (`~/atelier`): só preferências, temas e lista de bancadas.
- **Bancada nova escolhe o começo:** "Em branco" (padrão: sem tipos, só Hoje/Caixa/Todos; `db::limpar_sementes`) ou
  "Trabalho" (Task, Dívida...). Exemplo do Paulo: uma bancada de trabalho e outra de uma aventura de RPG.
- **Testado:** 14 testes do core; API e interface (captura, quadro arrastando, lista, linha do tempo, notas
  editadas, histórico, lixeira e restaurar).
- **QoL aprovada (1-7, 10-17)**, ver tabela em `docs/QUALIDADE-DE-VIDA.md`. Peças novas:
  - `core/src/terminal.rs` — PTY (`portable-pty`) + websocket `/api/terminal`; só aceita Origin da janela do atelier e
    só roda o shell ou agentes da lista `AGENTES`. Front: `Terminal.tsx` (xterm.js). No Windows o ConPTY pergunta a
    posição do cursor (`ESC[6n`) e espera resposta: o xterm responde sozinho; cliente cru precisa responder.
  - `core/src/manutencao.rs` — backup (`VACUUM INTO`) e lixeira automática; rodada a cada 10 min em `api::servir`.
    Preferências novas em `bancada::Preferencias` (backup, captura, lixeira, zoom), **tudo desligado por padrão**.
  - `src-tauri/src/lib.rs` — bandeja (`tray-icon`), fechar esconde quando a captura está ligada; atalho global
    registrado pela tela (`Captura.tsx`, plugin global-shortcut).
  - Relações (migration 7), "Vence em breve" (8), grupos de visões (9). `pastas.rs`: copiar e colar arquivos.
- **Erro corrigido na mesma sessão:** inseri a migration 8 antes da 7 e um banco antigo quebrou ("table relacoes
  already exists"). Agora há testes de guarda: `migrations_em_ordem` (numeração 1..N na ordem da lista) e
  `banco_antigo_migra_ate_o_fim`. **Migration nova sempre no fim.**
- **Testado:** 21 testes do core; terminal por websocket (comando, pasta, prompt do Paulo; origem de fora = 403);
  relações e menções; arquivos (copiar sem sobrescrever); prazos; backup; preferências mesclando sem perder campos;
  contagem do menu, relatório, atalhos, painel do terminal abrindo. **Não visto na tela pelo Claude** (painel do
  navegador sem desenhar): a pintura do xterm, arrastar arquivo do sistema (só no app), bandeja e atalho global
  (só no app).
- Commit `d7f4ee1` (visões, lixeira, versões, agente no app e QoL), com push.
- **Explorador de arquivos** (pedido do Paulo): `core/src/explorador.rs` (`/api/explorar`, `/api/arquivo` GET/PUT,
  `/api/arquivo/info`; tudo restrito à bancada por caminho canônico; HTML e SVG servidos com CSP `sandbox`; salvar
  recusa se o arquivo mudou depois de aberto). Front: `Explorador.tsx` (painel à direita, pdf.js, marked num iframe
  isolado, editor de texto com auto-salvar configurável em `preferencias.editor`).
- Commit `28d61c1` (explorador de arquivos), com push. App de teste encerrado.

## PONTO DE PARADA — 2026-10-30 (fim do dia)

**Situação das fatias** (do `REQUISITOS.md`):

| Fatia | Situação |
|---|---|
| 1 Esqueleto, tabela, página, criar/editar | ✅ |
| 1b Diário | ✅ virou a visão **Hoje** (linha do tempo + captura) |
| 2 MCP | ✅ pronto + tela de Integrações; ⚠️ **não instalado/testado no Claude Code real** |
| 3 Controle da tela pelo MCP (`abrir`, `recarregar`, `filtrar`, `destacar` via websocket) | ❌ **não feita** (hoje a tela só relê a cada 15 s) |
| 4 Kanban, links, relações, linha do tempo, busca | 🟡 faltam **links por ferramenta** (URL + rótulo + tipo ADO e chamados/GitHub... com ícone, vários por item) e **busca nas anotações** (hoje: título, corpo e código; sem FTS5) |
| 5 Visões e relatórios | ✅ |
| 6 Migração do posto `daily-work` | ❌ **não feita**: planejar com o Paulo antes (conteúdo da empresa) |

Fora das fatias: **instalador** (`tauri build`; o `atelier-mcp` precisa ir junto, ao lado do executável) não feito.

**Plano para amanhã (combinado com o Paulo), nesta ordem:**
1. **Usar de verdade:** `bun run tauri dev` sem `ATELIER_HOME`/`ATELIER_AGENTES_HOME` → nasce `~/atelier` real.
   Conferir com o Paulo o que o Claude não viu na tela: terminal desenhando (botão **Agente**), arrastar arquivo do
   Explorer para o item, botões da janela (minimizar/maximizar/fechar/arrastar), bandeja e atalho global (ligar em
   Configurações → Automação), explorador de arquivos.
2. **Instalar o MCP no Claude Code real** (Configurações → Integrações) e testar numa sessão nova: criar item, anotar,
   `linha_do_tempo`.
3. **Fatia 3**: controle da tela pelo MCP — o "vai na página disso aqui" que motivou o projeto.
4. **Instalador.**
5. Depois: links por ferramenta, busca nas anotações (FTS5), e planejar a migração do posto.

**Ideias em aberto** (`docs/QUALIDADE-DE-VIDA.md`): aviso do sistema para prazos, página com várias visões, trava de
bancada em pasta sincronizada, configurações com busca no estilo VS Code.

**2026-10-31 — ideias de layout do Paulo** (em [`docs/LAYOUT.md`](LAYOUT.md), ainda não feitas): barra da esquerda
redimensionável com voltar/avançar e histórico de navegação; painel de trabalho dividido em dois; em cada metade, três
modos (abas, tile MonadTall do Qtile, fita do Niri com colunas de 1/1 a 1/4 e itens empilhados); visões que expandem como árvore na barra
da esquerda, com a hierarquia vinda de uma propriedade de relação escolhida na visão e botão de recarregar
(**relações deixam de ser fixas e viram tipo de propriedade "relação"**, criada pelo Paulo — princípio reforçado
por ele: o atelier só conhece **item e propriedades**; pai, filho, bloqueio, atraso não podem estar no código. A
lista fixa `TIPOS_RELACAO` em `core/src/db.rs` hoje viola isso e tem de sair); botão de terminal com escolha do tipo (shells + agentes configurados) e seção Configurações →
Agentes com detectar/testar e os interruptores "terminal ativo" e "Executor"; e em [`docs/AGENTES.md`](AGENTES.md) o
Executor (chamar agente sem terminal) e o `/prompt` no editor. Ele avisou que vem mais.

## PLANO REFEITO — 2026-10-31 (pedido do Paulo: "implementar 100% do que falta mais o que eu pedi")

Juntando o que faltava das fatias com as ideias de hoje ([`LAYOUT.md`](LAYOUT.md), [`AGENTES.md`](AGENTES.md)).
Nenhuma fatia antiga cobria as ideias novas; viram fatias novas, nesta ordem (cada uma depende da anterior):

| Fatia | O quê |
|---|---|
| 7 Relações como propriedade | tipo de propriedade **relação** (lista de itens); migration converte a tabela `relacoes` em propriedades; some a lista fixa `TIPOS_RELACAO`; filtros "contém / vazia / preenchida"; MCP relaciona via `atualizar_item` |
| 8 Barra da esquerda | largura arrastável e guardada; voltar/avançar com histórico (botão direito e drop-down); visões expandem como árvore, hierarquia por uma propriedade de relação escolhida na visão (e sentido); botão recarregar |
| 9 Painel de trabalho | "coisas abertas" genéricas (item, visão, terminal, arquivo, configurações, lixeira); dividir em duas metades; modos **abas**, **tile** (MonadTall) e **fita** (Niri: 1/1, 1/2, 1/3, 1/4, empilhar); arrastar entre metades; estado guardado; atalhos |
| 10 Agentes | Configurações → Agentes (detectar, testar, **terminal ativo**, **Executor**, comando editável); botão de terminal com escolha (shells + agentes); Executor não interativo; `/prompt` no editor |
| 3 Controle da tela pelo MCP | `abrir`, `recarregar`, `filtrar`, `destacar` por websocket, abrindo no painel de trabalho |
| 4 (resto) | links por ferramenta (propriedade **link** com rótulo e ícone); busca nas anotações com FTS5 |
| Instalador | `tauri build` com o `atelier-mcp` junto do executável |
| 11 Exportar (pedido no meio do dia) | item ou visão em Markdown, HTML, PDF, Excel ou CSV, escolhendo os campos (título, código, tipo, link, datas, propriedades, texto, linha do tempo, apontado por, itens ligados) e o arranjo (relatório, tabela, lista) |

Fica com o Paulo (precisa dele): usar o app de verdade e conferir o visual; instalar o MCP no Claude Code real;
planejar a migração do posto `daily-work` (fatia 6).

**Lembretes técnicos:** migration nova **sempre no fim** da lista (há teste de guarda); para testar sem mexer no real,
`ATELIER_HOME=<pasta>` e `ATELIER_AGENTES_HOME=<pasta>`; se o `tauri dev` reclamar de "recurso em uso" no WebView,
sobrou um `msedgewebview2` com `com.paulo.atelier` na linha de comando — encerrar só esse.

## 2026-10-31 — fatias 7 a 11, 3, 4 e instalador (Paulo fora, acompanhando pelo celular)

Tudo do plano refeito foi feito e testado no app de teste (`ATELIER_HOME`), pela API, pelo MCP e na tela:

- **7 Relações como propriedade.** Migration 10: coluna `propriedades.config` (`{inverso, um_so}`); a tabela
  `relacoes` vira valores (lista de códigos) de propriedades da espécie `relacao` (só as que estavam em uso) e some.
  `db::ligar`, `ramo`, `resumos`, `referencias_do_item` (o "Apontado por", lido pelo nome inverso). Rotas
  `/api/itens/{id}/ligar`, `/ramo`, `/api/resumos`. Filtro "preenchida/vazia" para qualquer propriedade (`d.<id>=..`
  ou `vazio`). MCP: `relacionar` agora usa propriedade (`propriedade`, `remover`); `ler_item` mostra
  `itens_apontados` e `apontado_por`. Front: `ValorRelacao` (chips + busca), `Relacoes.tsx` virou "Apontado por",
  cache de títulos em `src/resumos.ts`, `abrir(rota, nova)` em `ui.ts`.
- **9 Painel de trabalho** (`src/painel.ts` puro + `components/Painel.tsx`). Janelas com histórico próprio; uma ou
  duas metades; modos abas / tile / fita. Todas as janelas ficam num lugar só do DOM, posicionadas por conta: mudar
  de modo ou de metade não desmonta (o terminal continua vivo). Terminal e arquivos viraram janelas
  (`TerminalJanela`, `Explorador`). Seletor de modo visível em cada metade; arrastar abas entre metades; estado no
  `localStorage` (`atelier.painel`; terminais não voltam). Página e visão se ajustam à largura da janela
  (`@container janela`).
- **8 Barra da esquerda.** Largura arrastável (`atelier.sidebarLargura`); voltar/avançar e histórico da janela com o
  foco (botão direito ou o ícone de relógio; saíram da barra de título). Visão focada (ícone de árvore ao passar o
  mouse): sobe para o topo, as outras somem, itens em árvore pela `config.arvore {prop, sentido, so_raizes}` da visão
  (`Arvore.tsx`), filhos carregados ao expandir, sem ciclos, botão recarregar.
- **10 Agentes** (`core/src/agentes.rs`). Lista fixa = a das Integrações; só entra em uso com MCP instalado; cada uso
  (Terminal, Executor, Prompt) ligado à mão em `preferencias.agentes` (tudo desligado por padrão). Integrações ganhou
  Detectar todos, Testar (`--version`) e os interruptores; argumentos do modo não interativo editáveis
  (`{prompt}`, ou pela entrada padrão). `/api/agentes`, `/api/agentes/{id}/testar`, `/api/executar` (até 10 min;
  cancelar = cancelar a requisição, o processo morre junto). Botão de terminal com escolha (PowerShell 7, Windows
  PowerShell, CMD, WSL, Git Bash; no Linux os shells do sistema; e os agentes ligados). `/prompt` no editor do item
  (`PromptAgente.tsx`): caixinha, marcador "escrevendo…" que acompanha a edição, texto entra no ponto, nota com o
  agente como autor. Testado de verdade com o Claude Code (`claude -p`, 9 s).
- **3 Controle da tela.** `/api/tela` (abrir item ou visão, ao lado ou não; recarregar; filtrar; destacar) +
  websocket `/api/tela/eventos`; ferramenta `tela` no MCP (fala com o app por HTTP; avisa se o app está fechado).
- **4 (resto).** Busca com FTS5 (migration 11, gatilhos): acha nas anotações, sem acento, cada palavra em qualquer
  lugar do item. Propriedade **links** (vários por item, `{url, rotulo}`), selo da ferramenta pelo endereço (ADO,
  GitHub, Jira, SharePoint... ou o nome do host, como "Intranet"), sem logos de terceiros.
- **11 Exportar** (`Exportar.tsx` + `core/src/exportar.rs`, rota `/api/exportar`). Botão na página do item e na
  visão. PDF pela impressão do WebView ("Salvar como PDF"). Excel com `rust_xlsxwriter`; CSV com `;` e BOM.
- **Instalador:** `scripts/mcp-junto.mjs` compila o `atelier-mcp` e põe em `src-tauri/binaries/` (externalBin); o
  Tauri leva para o lado do `atelier.exe`. NSIS por usuário, em português.
- Testes do core: 29 passando.

## PONTO DE PARADA — 2026-10-31

**Nada commitado ainda** (o Paulo aprova a mensagem antes). Fica com o Paulo:
1. Usar o app de verdade e conferir o que só se vê na janela real: painel (arrastar abas, fita, tile), terminal,
   barra lateral, exportar com a janela de salvar, PDF pela impressão, botões da janela, bandeja.
2. Instalar o MCP no Claude Code real (Integrações) e ligar os usos dos agentes que ele quiser.
3. Planejar a migração do posto `daily-work` (fatia 6).
4. Deep link `atelier://item/<código>` (vai no exportar como texto) ainda não abre o app: falta registrar o protocolo
   (plugin deep-link do Tauri) no instalador.


## 2026-10-31 (noite) — repositório público, CI e atualização

- Commit das fatias (`c32f5bf`) e push. O Paulo pediu CI por tag e aviso de versão nova. Como o app não baixa
  atualização de repositório privado, ele escolheu **tornar o atelier público**, depois de **tirar o que é da empresa**
  dos docs e do código (o original ficou em `privado/`, fora do git). Para não sobrar nada nos commits antigos, o repo
  antigo virou `dunebuddy/atelier-antigo` (privado, backup) e `dunebuddy/atelier` nasceu público com um commit limpo.
- **CI:** `.github/workflows/release.yml`: tag `v*` → testes do core → instaladores de Windows (NSIS) e Linux
  (AppImage, deb) com `tauri-action`, assinados, e a release com o `latest.json`. Confere que a tag bate com a versão
  do app. `scripts/versao.mjs X.Y.Z` muda a versão em todos os arquivos.
- **Atualização:** plugins `updater` e `process`; chave pública no `tauri.conf.json`; a privada em
  `~/.tauri/atelier.key` (só na máquina do Paulo; **fazer backup**). Aviso "tem versão nova, quer instalar?" ao
  abrir (`preferencias.atualizacao.avisar`, ligado porque o Paulo pediu o aviso; desliga em Configurações →
  Automação, onde também tem "Procurar versão nova agora"). Só instala quando ele manda; o app reinicia sozinho.
- **Falta (Paulo):** pôr a chave privada no segredo `TAURI_SIGNING_PRIVATE_KEY` do repositório (o Claude foi barrado
  de gravar segredo) e subir a primeira tag para testar o CI.

## 2026-10-31 (noite) — workspaces, barra de status e tipos de propriedade

- **Workspaces** (`src/workspaces.ts`, `components/Workspaces.tsx`). Todo item tem o seu (vazio até ser usado; começa
  com o próprio item aberto), além do "Geral". Botão **Workspace** na página do item; seletor na barra de título
  (trocar, fechar = parar os terminais, esquecer); Ctrl+Alt+PgUp/PgDn. Os abertos na sessão ficam montados por
  trás (agente continua trabalhando). Guardados por bancada no `localStorage` (`workspaces:<caminho>`): ao reabrir o
  app, as janelas voltam e os terminais aparecem **parados**, com "Reabrir".
  Decisão do Paulo: **contexto mãe/filhas** (história com tasks) fica para quando a necessidade aparecer no uso.
- **Barra de status** (`core/src/sistema.rs`, `/api/sistema`, crate `sysinfo`): memória (principal, com barra) e CPU
  do app e de todos os processos filhos; clique mostra por workspace (cada terminal/agente pelo número da sessão,
  que a tela manda no websocket), a interface (WebView, uma só para todos) e o núcleo.
- **Tipos de propriedade** (no estilo do Notion): número inteiro, decimal (casas), percentual, moeda; data com hora;
  e-mail; telefone; "criado em" e "atualizado em" automáticas; **listas** (`config.lista`) de textos, números,
  datas, e-mails, telefones e URLs; item único (relação `um_so`) e lista de itens. Valores conferidos e ajeitados no
  banco (`normalizar_valor`); o menu de criar mostra cada molde; o menu da propriedade muda a config. MCP aceita a
  config em `criar_propriedade`. Fórmula e rollup ficam para depois.
- **Visão geral dos workspaces** (como o overview do Niri/Hyprland): Ctrl+Shift+O ou "Ver todos" no seletor. Um
  cartão por workspace (abertos primeiro): nome e ícone do item, esboço das metades e janelas (modo de cada metade,
  janela ativa, memória de cada terminal), memória e CPU dos terminais, aberto/guardado. Setas, Enter, Esc; digitar
  filtra; fechar workspace pelo cartão.
- **Atalhos configuráveis** (`src/atalhos.ts`): todos num registro (id, nome, grupo, padrão), comparados pela tecla
  física (`e.code`, sem confusão com AltGr/ABNT2). Mudanças em `preferencias.atalhos` (config.toml). Configurações →
  Atalhos: clique e aperte a combinação; recusa conflito e tecla sem modificador; voltar ao padrão por atalho ou
  todos. A lista do Ctrl+/ vem do registro. Os de dentro do texto (/, #código, Ctrl+clique, Ctrl+Z) não mudam.
- **Atualização testada de ponta a ponta (2026-10-31):** instalada a v0.1.1 da release; publicada a v0.1.2 pelo CI;
  a 0.1.1 aberta com `ATELIER_ATUALIZAR_SOZINHO=1` (e `ATELIER_HOME` de teste) achou a 0.1.2, baixou, instalou em
  modo silencioso e reabriu já na 0.1.2 (log em `%TEMP%\atelier-atualizacao.log`, `/api/saude` responde a versão).
  O app ficou instalado em `%LOCALAPPDATA%\atelier` (0.1.2). Instalador mantido (como VS Code, Discord, Obsidian):
  atualização sem clique, sem admin, e caminho fixo do `atelier-mcp` para os agentes.

## PONTO DE PARADA — 2026-10-31 (fim do dia)

Versão publicada e instalada na máquina do Paulo: **v0.1.2** (repo público `dunebuddy/atelier`, CI por tag,
atualização automática testada). O Paulo achou "bem utilizável". Para a próxima:
1. O Paulo usar de verdade (app instalado, dados reais em `~/atelier`) e trazer o que incomodar.
2. Instalar o MCP no Claude Code real (Integrações) e ligar os usos dos agentes.
3. Conferir na janela real o que só foi visto no navegador de teste: aviso de versão nova, seletor e visão geral dos
   workspaces, arrastar abas, exportar com a janela de salvar e o PDF.
4. Em aberto: deep link `atelier://item/<código>`; fórmula e rollup nas propriedades; contexto mãe/filhas (só se a
   necessidade aparecer); migração do posto `daily-work` (planejar com o Paulo; conteúdo da empresa fica em
   `privado/`).
5. Publicar versão: `node scripts/versao.mjs X.Y.Z`, commit, `git tag vX.Y.Z`, push da tag.

## 2026-11-01 — startup lento, bancada limpa, workspace da bancada

- **Startup de 12–15 s não é o atelier: é o Avast.** O Defender está desligado; o Avast segura executável sem
  assinatura fora das pastas que ele confia (a build em `C:\projetos\...\target` abre em 0,4 s; o mesmo exe em
  `%LOCALAPPDATA%\atelier` não chega nem ao `main` em 40 s). Medido com marcações de tempo no `run()` (já tiradas).
  Saída: exceção no Avast para `%LOCALAPPDATA%\atelier\*` (o Paulo faz); definitiva: assinar o executável.
- **Bancada nasce limpa** (migration 12 + `db::abrir`): só a visão fixa "Todos os itens" (`visoes.fixa`: não se
  apaga, ignora filtro, mostra até o histórico; muda só o layout) e a propriedade Status. Bancada antiga sem itens
  perde as sementes de trabalho ao abrir. Sumiu a opção "Trabalho" da bancada nova.
- Um só "Novo" (o da barra de cima; ficou o "+ Novo" no fim da tabela e nas colunas do kanban). Configurações só no
  rodapé da barra lateral.
- Workspace "Geral" virou **"Bancada"**: terminal e agente abertos nele nascem na raiz da bancada; no workspace de um
  item, na pasta do item (criada na hora, se ainda não tem).
- Configurações separadas: as do **app** na engrenagem da barra de título; as da **bancada** (nome, pasta, tipos e
  modelos, botão do workspace da bancada) no botão do rodapé da barra lateral. Um só "Novo" (o de cima).
- Painel: dividir cria a metade vazia; juntar não repete janela; fechar a última aba não fecha a metade; a alça entre
  as metades voltou a funcionar (um `.divisor` de outra tela a deixava com 1 px); terminal em cada metade, com
  "Explorador em árvore" (janela `pastas`) e "No explorador do sistema".
- **Ícone:** carimbo hanko em A (moldura gelo, A branco, fundo grafite), fonte em `src-tauri/icons/icone.svg`; a marca
  do app (`Marca.tsx`) segue o tema pelas variáveis `--marca-*`. Galerias das rodadas em `docs/icones-*.html`.
- Botão Novo piscava ao abrir: usava a classe `destaque` (a do item destacado pelo agente). Virou `bt-novo`.
- **Comando para o agente** (botão ✨ na barra de título, Ctrl+J): caixa flutuante editável, ↑ volta o último pedido,
  Win+H para ditar. Cada pedido chama o agente ligado como "Comando" (novo uso em Integrações; Claude com
  `--allowedTools mcp__atelier`), na pasta do atelier, com as instruções (`COMANDO_INSTRUCOES`), o estado da tela e as
  últimas 6 trocas da conversa (guardada no app; "Nova conversa" zera). Testado com o Claude real (MCP de teste via
  `--mcp-config`): trocou de bancada, criou item com pasta, abriu à esquerda e a pasta à direita em 18 s.
- MCP/tela ampliados: `bancadas`, `trocar_bancada`, `visoes`, `criar_visao`, `atualizar_visao`, `apagar_visao`,
  `apagar_item`, `restaurar_item`, `nao_consigo`; `tela` com `ACOES_TELA` (abrir item/visão/tipo/pasta/arquivo/lixeira,
  lado esquerda|direita, workspace, fechar_workspace, visao_geral, dividir, juntar, modo, fechar, focar, terminal,
  explorador_sistema, barra_lateral, tema, zoom, configuracoes, busca, estado...). A tela manda o que está mostrando
  para `/api/tela/estado`. O que o agente não sabe fazer vai para `~/atelier/pedidos-ao-atelier.md` e aparece um aviso.

- **Ditado local** (inspirado no Handy): catálogo em `modelos-ditado.json` (raiz do repo; o app lê do GitHub junto com
  a procura de versão e avisa modelo novo). Parakeet V3 (parakeet.js, IndexedDB) e Whisper tiny/base/small/large-v3-turbo
  (transformers.js, Cache Storage), num Worker (`src/ditado.worker.ts`), na CPU via WASM (ONNX Runtime da CDN, versão
  fixa; as cópias empacotadas são cortadas da build no `vite.config.ts`). Configurações → Ditado: baixar, escolher,
  apagar, nenhum; descarrega da memória depois de N minutos sem uso (padrão 5; o Worker é encerrado); a barra de status
  mostra enquanto está carregado. Microfone no Comando e na captura. Testado com voz sintética: Parakeet acertou a frase
  (36 s para baixar, 4 s para transcrever); Whisper Tiny erra nomes próprios.
- **Documentos no app**: PDF, HTML, Markdown, texto e imagem já abriam; entraram Excel (xlsx/xls/ods, CSV/TSV como
  tabela) e Word (.docx, via mammoth). .doc/.odt/.rtf mostram aviso e "abrir fora".
- Pedidos anotados: botão no Comando abre `pedidos-ao-atelier.md` (o explorador libera só esse arquivo fora da bancada).

### Na fila
- **Instalar o MCP no Claude Code real** (Integrações → Claude Code → Instalar) e marcar "Comando"; testar o botão ✨.
- Microfone na janela real (WebView2 pode pedir permissão na primeira vez): ainda não testado fora do navegador.
- Ler `~/atelier/pedidos-ao-atelier.md` de tempos em tempos e virar recurso.
- **Recursos (levantamento + o que era seguro):** a barra de status somava working set (páginas compartilhadas dos
  6 processos do WebView2 contadas várias vezes): agora soma memória privada no Windows (~500 MB viraram ~125–190 MB
  reais, quase tudo é o piso do WebView2). sysinfo mede só os processos do app. Terminal: sem órfão quando a abertura
  falha, PTY fechado antes do kill, `wait` no filho, sessão só é esquecida se for do mesmo pid. `/api/arquivo` em fluxo.
  Front: worker do pdf.js destruído ao fechar o PDF (vazava um por documento); janelas e workspaces escondidos não
  fazem polling nem ouvem focus (`src/visivel.ts`), o que também corrigiu soltar arquivo copiar para todos os itens
  montados e o filtro do agente valer para todas as visões; barra de status e contagem da lateral param com o app
  escondido; visão não redesenha sem mudança; ditado troca de modelo com Worker novo; lazy load do editor, xterm,
  Configurações, Exportar e marked (chunk principal 1,27 MB → 0,42 MB).

### Para conversar (recursos)
- Desmontar janelas que não são terminal em workspaces escondidos e abas inativas (ganho alto; perde rolagem e estado
  local ao voltar).
- PDF: desenhar só as páginas à vista (hoje até 300 canvases).
- WebView2 em modo de pouca memória quando vai para a bandeja (`SetMemoryUsageTargetLevel`); flags como `--disable-gpu`
  (o processo de GPU tem ~74 MB, mas o desenho piora).
- Terminal: matar a árvore inteira (Job Object), para agentes netos morrerem junto com o shell e com o app.
- Podar o histórico dos workspaces guardados (hoje até 50 passos por janela, para sempre).

## 2026-11-01 (tarde) — 0.1.4, roadmap e 0.1.5

- **0.1.4** saiu (correção expressa: tela segue o MCP, arrastar abas entre metades, histórico, tabela em uma linha,
  aviso de versão).
- **Roadmap:** `docs/ROADMAP.md` agrupa as pendências em pacotes (0.1.5 a 0.2.0) e ordena por segurança, quebrado,
  ganho no dia a dia e acabamento. Pedido novo entra em `PENDENCIAS.md` e, na triagem, ganha lugar num pacote.
- **0.1.5** (tabela de verdade + blindagem): guarda de `Host`/`Origin` na API, colunas reordenáveis e redimensionáveis
  guardadas na visão, comparador único (`src/ordem.ts`), MCP com `ordenar`/`colunas`/`larguras`, ícone grande da janela
  e permissões do WebView2 sem caixa (`ajustar_janela` em `src-tauri/src/lib.rs`), moldura da janela ativa por cima do
  conteúdo.
- **Lição:** o teste com `bun run tauri dev` obriga a fechar o atelier do Paulo (porta 7477 e instância única). Ele
  estava trabalhando. Até existir o teste sem janela (pendência), **perguntar antes de fechar o app dele**.

### Ponto de parada
- Próximo pacote: **0.1.6 · Relações viram visões** (filtro por relação no núcleo, "Apontado por" com contagem e grupo
  clicável, buscas prontas, "pode andar agora").

## 2026-11-01 (noite) — 0.1.6

- **Teste sem janela** (pedido do Paulo, depois de eu fechar o app dele no meio do trabalho): `bun run teste` sobe a
  API de teste na 7488 e a tela na 1430, com dados em `%TEMP%/atelier-teste`; abrir `http://localhost:1430` no
  navegador interno. O app instalado continua aberto. O navegador interno escondido não tira print: testar lendo o
  DOM (`javascript_tool`). Mudou o núcleo? Reiniciar o teste (o servidor é compilado ao subir).
- **Ícone da barra de tarefas:** era o cache de ícones do Windows pelo caminho do exe; `SHChangeNotify` resolveu na
  hora, e o app passou a mandar esse aviso ao abrir.
- **0.1.6:** "Apontado por" com contagem e lista ao lado (rota `consulta`), filtro "Tudo concluído" (`livres`) no
  núcleo, na tela e no MCP, lista de abas, barras de rolagem sempre à vista na tabela, arrastar coluna sem selecionar
  texto.

### Ponto de parada
- Próximo pacote: **0.1.7 · Workspaces e navegação** (Abrir workspace em toda lista, clareza do workspace, arrastar na
  barra lateral, espaço em disco, modo fita: completar a descrição com o Paulo).

## 2026-11-01 (noite, depois) — 0.1.7

- Pacote 0.1.7 feito e testado sem janela (`bun run teste`): MCP renomeado pelo instalador, ordem gravada na visão,
  "Abrir workspace" nas listas, menu com a pasta do workspace, arrastar na barra lateral, espaço em disco, fita como
  o Niri. Detalhes em `PENDENCIAS.md` → Feito.
- No navegador interno escondido o `requestAnimationFrame` não roda: o painel não liga a classe `animar` e as
  transições não aparecem. A animação da fita foi conferida pelo CSS aplicado; ver de verdade só no app.
- Gravação feita pela própria API de teste não muda o `data_version` (mesma conexão): a tela de teste não recarrega
  sozinha; recarregar a página.

### Ponto de parada
- 0.1.7 commitada, **sem tag**: gerar a versão com o ok do Paulo.
- Próximo pacote: **0.1.8 · Esquema completo pelo MCP + propriedades**.

## 2026-11-01 (noite) — 0.1.8

- O Paulo liberou executar o roadmap inteiro sozinho (versão, push, CI, próxima), com a 0.2.2 (item vira documento)
  no fim. Pendências triadas: tudo tem lugar no roadmap; ideias antigas em "Ideias, sem data".
- 0.1.8 testada sem janela, com o MCP apontado para o teste (`ATELIER_HOME=%TEMP%/atelier-teste`, `ATELIER_PORTA=7488`).

## 2026-11-01 (noite) — 0.1.9

- **Lição:** o TypeScript não pega gancho do React depois de um `return` antecipado; quebrou a página do item no
  teste (tela em branco). Sempre abrir uma página de item, uma visão e as Configurações no teste sem janela antes de
  soltar a versão, e olhar o console (`read_console_messages`).
- A ficha só fica à direita com a janela larga (> 860 px de container); o navegador interno é estreito, então ali
  ela aparece empilhada, como manda a regra.

## 2026-11-01 (noite) — 0.2.0

- Ditado testado sem janela: Whisper Tiny (baixar 7 s, transcrever 5 s) e Parakeet v3 (baixar 20 s sem carregar,
  carregar e transcrever 7 s). A economia de memória não dá para medir no teste (a "interface" medida lá é o
  servidor de teste); conferir no app pelo indicador. A opção da placa de vídeo só aparece habilitada na máquina com
  placa dedicada (a desta máquina é a Intel UHD 770): o caminho WebGPU não foi testado aqui.

## 2026-11-01 (noite) — 0.2.1

- O navegador interno escondido não roda `requestAnimationFrame` nem IntersectionObserver, e o pdf.js precisa de
  quadro de animação para desenhar: o PDF não dá para testar desenhando ali. Conferido: os lugares das páginas e o
  observador; o desenho, só no app.

## 2026-11-01 (noite) — 0.2.1, fim do roadmap

- Item vira documento só no que se lê. A primeira tentativa (um tokenizador que trocava em literais) se perdeu e
  mexeu em código (classes CSS, a chave `item:` dos workspaces, variáveis e tipos): desfeita. A que ficou troca linha
  por linha, só em frases e texto de JSX, com exceções para SQL, seletores CSS, "Work item" e a pasta `itens/`, e
  cada linha foi revisada. As migrações antigas não foram reescritas: a 13 renomeia a visão fixa.
- Fim do roadmap liberado pelo Paulo: 0.1.7 a 0.2.1 no mesmo dia, cada uma com o CI conferido antes da próxima
  (a 0.2.0 levou junto a parte de memória, que ficou pronta enquanto o CI da 0.1.9 rodava).

### Ponto de parada
- Roadmap concluído. Sobram as "Ideias, sem data" do ROADMAP.md e o que for chegando em PENDENCIAS.md.
- A conferir no uso (não dá no teste sem janela): ícone e permissões na janela de verdade, a economia de memória do
  ditado, a placa de vídeo no ditado (só na máquina com RTX), o PDF desenhando ao rolar e a ficha fixa com a janela
  larga.

## 2026-11-02 — 0.2.2, abrir com

- Pedido do Paulo: abrir os agentes com janela própria na pasta do workspace, do jeito do "No explorador do sistema".
  Pesquisa: o Claude registra no Explorer `claude.exe --os-entry=folder_verb <pasta>`; o app do ChatGPT (que engoliu
  o Codex em jul/2026, instalado pela Store) aceita `chatgpt-desktop.exe --open-project <pasta>` (conferido no
  `app.asar`); o DeepSeek Harness oficial não tem argumento de pasta (só `dsh://open`), então abre e copia o caminho.
- Novo `core/src/apps.rs`; rota `/api/apps`; `abrir-pasta` com `com: "app:<id>"`; MCP `tela` ganhou `app`.
- Explicado ao Paulo: o Claude Code do app desktop e o do terminal são o mesmo agente; o desktop dá mais ferramentas
  (navegador, lista de tarefas, sessões) e mais instruções.

### Ponto de parada
- A conferir no uso: abrir de verdade cada app (no teste sem janela só se viu o menu e a lista).

## 2026-11-02 (tarde) — pendências, segunda rodada do roadmap e 0.2.3

- Fase de polimento: o Paulo foi usando e pedindo; quase tudo só anotado em PENDENCIAS (ele pediu "vai juntando").
  Feito no master: Ctrl+Alt+setas da fita dentro do terminal.
- Revisão crítica dos pedidos dos agentes (`~/atelier/pedidos-ao-atelier.md`, esvaziado depois) e segunda rodada
  do ROADMAP (0.2.4 a 0.2.9), **ainda a aprovar**: ele vai rever a ordem.
- 0.2.3 sozinha com o crítico: a lista avulsa desfazia filtro e ordem a cada clique fora (`Visao.tsx`, efeito que
  comparava a visão pelo objeto). Reproduzido sem a correção e conferido com ela no teste sem janela.
- Combinado: quando o Paulo diz "isso tem que ir na primeira atualização", é para **planejar como prioridade**, não
  corrigir na hora (desta vez já estava feito e ele mandou fechar a versão só com isso).

### Ponto de parada
- Fechar com o Paulo a ordem da segunda rodada (ROADMAP.md) e começar pela 0.2.4.

## 2026-11-02 (tarde) — segunda rodada liberada; 0.2.4

- O Paulo liberou executar a segunda rodada como ontem (versão por versão, CI verde antes da próxima), sem
  atrapalhar o app dele (tudo no teste sem janela).
- 0.2.4: editor com tabela/imagem/código/Mermaid e ida e volta conferida (achou e corrigiu três perdas: a barra da
  célula, a imagem grudada e a lista de tarefas solta); `editar_trecho` e `em_lote` no MCP; `tela` com estado
  numerado e ids (testado: ler estado → fechar pelo id → abrir no painel 0); menus com segundo clique.
- Dica do teste sem janela: com o painel do navegador escondido, a página demora a carregar e o teclado não
  funciona; usar `javascript_tool` (ex.: `import('/src/ui.ts')` para abrir) e `cargo test --lib` (o
  `servidor.exe` do teste fica travado enquanto roda).
- 0.2.5: atalhos do VS Code (motor com extras e palavras escondidas; `dispararAtalho` executa uma ação apertando o
  atalho de mentira, é o que a lista de ações usa), barra de título, maximizar/Zen, terminal com Shift+Enter.
  Testado por script no teste sem janela (lista de ações, maximizar, Ctrl+B fora e dentro do editor, Zen e
  Esc Esc, ir ao terminal, busca nos atalhos). A tela cheia do Zen pede `core:window:allow-set-fullscreen`.
- 0.2.6: ficha em cima/recolhível, "mostrar do outro lado", lista dinâmica (espécie "lista", `db::lista_dinamica`,
  `config_de_lista` traduz nomes), bloco `atelier-lista` no texto (`POST /api/lista`), MCP com listas; migrações 14
  (`ligacoes`, gatilhos) e 15 (`mencoes`, `indexar_mencoes` em todo lugar que grava texto ou nota). Medido com
  `cargo test --release --lib volume -- --ignored --nocapture` (o rtk engole o println: usar `rtk proxy`).
- 0.2.7: notificações (`notificacoes.ts`, `components/Avisos.tsx`: pilha, sininho, seção, hooks, carinha),
  status dos agentes (`agentes.ts`, `core/src/hooks.rs`, `POST /api/agente/evento`, `atelier-mcp hook`). Testado
  com o hook de verdade (`ATELIER_SESSAO=<sessão> atelier-mcp hook esperando`) contra o teste sem janela: carinha,
  toast e sininho. Os hooks não foram instalados no Claude Code do Paulo (mexeria no settings.json real): conferir
  no uso, em Integrações. O Codex dele já tem um `notify`; o atelier não troca.
- 0.2.8: bancada por pedido (`api.rs`: `BANCADA_DO_PEDIDO` task-local, `escolher_bancada`, `com` abre a conexão
  da bancada pedida; CORS libera `x-atelier-bancada`), janela por bancada (`abrir_janela_bancada`, rótulo
  `bancada-<hash>`, capacidade `bancada-*`), `src/janela.ts` (marca todo fetch), confirmação de troca, agente preso
  (`ATELIER_BANCADA`), `atelier://` (tauri-plugin-deep-link + single-instance com deep-link). Testado sem janela:
  segunda aba com `?bancada=`, agente preso gravando na bancada dele, pergunta só na janela certa.
  Atenção: o `target/debug/atelier-mcp.exe` pode ficar velho; recompilar antes de testar pelo `mcp_teste.py`.
- 0.2.9: `core/src/consultas.rs` (CTE `documentos`, `rodar` só leitura com prazo, consultas salvas: migração 16),
  `core/src/formulas.rs` (avaliador pequeno; `calcular` em `ler_item` e `listar_itens`), visão com `filtro.sql`,
  tela `components/Consultas.tsx` (rota `{ v: "sql" }`), MCP `consultar`/`consultas`.

### Ponto de parada (fim da segunda rodada)
- Roadmap da segunda rodada concluído: 0.2.3 a 0.2.9 no mesmo dia, cada uma com o CI conferido antes da próxima.
- A conferir no uso (não dá no teste sem janela): janelas de bancada e `atelier://` no app de verdade; hooks
  instalados no Claude Code do Paulo; Zen em tela cheia; Shift+Enter no Claude Code dentro do terminal.
- Próximo: o que chegar em PENDENCIAS.md; ideias sem data no ROADMAP.md.
- 0.2.10: `tela` abrir com `lista` (lista temporária pelo MCP, sem salvar; rota `consulta` ganhou `layout` e `config`);
  terminal com `@xterm/addon-unicode11` (largura dos símbolos dos agentes), nova medida da fonte depois de carregar e
  redesenho a cada ajuste; Ctrl+V cola só pelo navegador (antes colava duas vezes).
- 0.2.11 (2026-11-03): todas as pendências numa versão. Novos: `src/nemotron.ts` (motor de streaming; teste fora
  do app com Bun + onnxruntime-web e um .wav), `components/Quebrou.tsx` (error boundaries + `/api/log`),
  `RamoPasta` exportado do Explorador (árvore da ficha), `W.renomear`/`W.seguirDocumento` em `workspaces.ts`.
  `explorador::sem_prefixo` tira o `\\?\` dos caminhos canônicos.
- 0.2.12 (2026-11-03, noite): favorito (migração 17; `components/Estrela.tsx`), seções na visão (`SecaoVisao` /
  `SECOES_PADRAO` em `api.ts`, `passaRecorte` e `SecaoDaVisao` em `Visao.tsx`; `criar_tipo` já cria com elas),
  `src/emojis.ts` + `components/SeletorIcone.tsx`, sininho com ícones e limpar por assunto.

### Ponto de parada (2026-11-03)
- Pendências zeradas. A conferir no uso: o Nemotron no microfone de verdade; favoritos e seções no dia a dia.
- 0.2.13 (2026-11-04, noite): `painel.ts` (`Metade.escondida`, `Janela.fixada`, `EstadoPainel.expandida` + `EXPANDIR`,
  `focar`, `irOuNova`, `abrirNoOutro`, `alternarExpandida`, `alternarFixada`; `maximizada` ficou só para o Zen),
  `Painel.tsx` (abas estilo VS Code, `cliqueNoOutro`), `components/VerImagem.tsx`, `src/moldura.ts`, comandos de
  barra e autocomplete de caminho em `Editor.tsx` (`trazerArquivos` agora devolve os caminhos relativos).

### Ponto de parada (2026-11-04)
- Fica nas pendências: atalhos em dois tempos com Ctrl+K. A conferir no uso: imagem colada/arrastada no app instalado
  (o soltar do Tauri), o repasse de teclas das molduras no WebView2, as abas novas nos temas claros.
- 0.2.14 (2026-11-04, noite): relatório com layout (`src/relatorio.ts`, `Exportar.tsx` com prévia, texto por agente,
  ajuste final, agente e modelo escolhíveis; backend `/api/redigir` + `agentes::para_texto`/`flag_modelo`/
  `modelos_sugeridos`); botão Agente do documento como popover (`EscolherAgente` em `Terminal.tsx`, com `ancora`).

### Ponto de parada (2026-11-04, fim)
- Pendências: atalhos em dois tempos com Ctrl+K. Do relatório ficou: modelo salvo com nome e `gerar_relatorio` no MCP.
- 0.2.15 (2026-11-09): pedidos do dia numa versão. `agentes.ts` ganhou a fila (`filaDeEspera`, `atender`, `desde`;
  o mesmo estado de novo recoloca na fila quem já foi atendido); `workspaces.ts` ganhou `arquivado` no
  `InfoWorkspace`, `arquivar`/`desarquivar`/`autoArquivar`, `workspaceDaSessao` e `irAoAgente` (abre o workspace e
  ativa a janela do terminal). Barra de status: botão só com o ícone + `FilaAgentes` (pílulas por workspace aberto).
  Notificação de agente: `de` = nome do workspace e `agente` = sessão; o clique dispara `atelier:ir-agente`.
  Auto-arquivar: cartão em Automação (`DiasAutoArquivar`, chave `workspaces.autoArquivar`, desligado por padrão).
  CSS: `.painel` com raio 12 e folga embaixo; `.rel-lista`/`.rel-chip` encolhem dentro da ficha.

### Ponto de parada (2026-11-09)
- 0.2.15 feita e testada sem janela (fila, clique na pílula e no toast, arquivar, auto-arquivar, destaque, pílula
  de relação). Versão e tag com o ok do Paulo. A conferir no uso: a fila com agentes de verdade
  (hooks), os cantos arredondados nos temas claros.
- 0.2.16 (2026-11-10): toasts. `atelier-mcp hook esperando` lê só o `notification_type` da entrada e ignora
  `idle_prompt`; `agentes.ts` ganhou `deveAvisar` (último estado avisado por sessão; `atender` e a troca de estado
  limpam). `Avisos.tsx`: `duracao(n)` (só `desfazer` segura com `acaoFica`) e `.toast-tempo` (barra de 3 px, CSS).

### Ponto de parada (2026-11-10)
- Pendência nova respondida sem código: arquivados de workspace ficam no seletor ("Arquivados (n)", no fim).
  A conferir no uso: um aviso só por espera com agente de verdade (o hook novo vai com o `atelier-mcp` da versão).
- 0.2.17 (2026-11-11): pílula de status nas listas da ficha. Backend: `resumos` e `mencionado_em` levam `props`
  (as `referencias` e as listas dinâmicas já levavam). `ChipItem` ganhou `comStatus` (primeira propriedade de status
  do tipo que está preenchida, opções do tipo via `opcoesDe`); ligado em `ListaCurta` e em `ValorRelacao` fora da
  tabela (`!linhaUnica`).

### Ponto de parada (2026-11-12)
- 0.2.18: checklist nativo. Formato e lógica pura em `src/checklist.ts` (`lerChecklist`, `secoes`, `alvoDe`,
  `donoDaPasta`); tela em `components/Checklist.tsx` + `checklist.css`, ligada no `Explorador` por `ehChecklist`
  (a `Previa` ganhou "Ver como checklist"). A tela grava pelo `PUT /api/arquivo` com o `modificado`; se o arquivo
  mudou fora, relê, reaplica a mesma mudança e grava de novo. `ui.abrir` ganhou `outro` (abre na outra metade:
  `P.abrirNoOutro`). Núcleo: `core/src/checklist.rs` (`FORMATO`, `achar`, `resumo`, `marcar`, com teste); MCP:
  ferramenta `checklist` e `checklists` no `ler_documento`. Testado sem janela: marcar, recarga após mudança
  externa, links (documento e arquivo na outra metade), "Virar documento", agrupar, MCP `ler`/`marcar`.
- Conversor do HTML antigo ficou fora do repo (era um caso só). O HTML antigo continua na pasta da demanda.
- Primeira rodada de ajustes do Paulo na tela (mesmo dia): formato v2 (`tags` no lugar de `props`; `lerChecklist`
  converte o antigo e passa `estado.links` para `passo.links`). Funções de edição puras em `checklist.ts` (`blocos`,
  `criarPasso`, `apagarPasso`, `moverPasso`, `moverParaSecao`, `moverSecao`, `renomearSecao`, `dependeDe`,
  `chaveDeCampo`, `relativo`). Seção = sequência de passos seguidos com o mesmo `grupo` (sem lista de seções à parte).
  O desfazer guarda o checklist inteiro. Gravações em fila (`fila`/`pendentes`), e a releitura do disco espera a fila.
- Rodadas seguintes, com o Paulo olhando no navegador embutido: comentários (`comentarios`, presos ao passo
  seguinte por `antes_de`; a `descricao` antiga vira o primeiro), divisória "+ Seção / + Comentário" também no topo,
  edição do card inteiro (lápis que vira Pronto no canto de cima), dados dentro do corpo, confirmação de apagar num
  `Popover` (o `window.confirm` não aparece no navegador embutido; nada mais no checklist usa caixa do sistema),
  `Editor` com `barra` (botões de formatação, link e arquivo) e `autoFoco`, usado no texto do card e nos comentários.
  O texto passa pelo tiptap-markdown: tabela e blocos voltam iguais; endereço solto vira link.
- 0.2.18 fechada com o ok do Paulo. A conferir no uso: o checklist no app instalado (o teste foi sem janela), colar
  imagem no editor do card, e o agente usando `checklist` (formato/ler/marcar) de verdade.
- 0.2.19: `workspaces.ts` — `fechar` do atual vai para `GERAL` (e não desliga o `GERAL` atual), `desligado()`, e
  `arquivar`/`esquecer` só agem em desligado. Seletor e visão geral seguem a regra; `ApagarWs` confirma na linha.
  Visão geral: `verArquivados` (lembrado em `workspaces.geral.arquivados`), `nav` = ativos + arquivados à vista.
  Lembrete: recarregar a tela religa só o workspace atual (de propósito; os terminais morrem no recarregamento).

## 2026-11-13 — toasts
- Toast com Desfazer não contava nem sumia: `duracao()` devolvia null com `acaoFica` (padrão true). `acaoFica` saiu
  (config e tela); Desfazer = +5 s, erro = +3 s. `onContextMenu` fecha o toast (e os cartões de `Atualizacao.tsx`).
  Testado com `bun run teste`. Sem versão: esperando o Paulo juntar mais coisas.
- Toasts empilhados: `.pilha-toasts` dentro da pilha (os cartões de versão ficam fora dela). Junta = grid com todos
  na mesma célula, `--k` (quantos na frente) dá recuo e escala, os de trás com a altura do da frente
  (`--altura-frente`, medida no `useLayoutEffect`). Aberta (hover) = lista, o mais novo perto do canto. O hover agora é
  da pilha toda: para e recomeça os timers de todos.
- Pilha em horizonte: `camada(k)` dá `--y` (soma de 9·0,72^j), `--s` e `--o`; acima de `CAMADAS` (5) some (`.longe`).
  Ordem por `falta()` (o que some primeiro por último no DOM = frente). Pausa guarda o que falta (`fim`/`resta`) e a
  barrinha usa `animation-delay` negativo + `animation-play-state: paused`. Cuidado: `.cartao-aviso.toast` tem
  `z-index: 100`; na pilha junta ele é zerado, senão os de trás cobrem o da frente.
- Pílula: `sessaoEmFoco()` (agentes.ts) = terminal com o foco (`.pt-term[data-sessao]`); `onFocus` do terminal chama
  `atender`; o `onBell` com o foco nele também. Cores fixas (#d92d20) para valer em todos os temas.
- Código único: `bancada::codigo_em_uso` abre os outros bancos só para ler (sem `db::abrir`, que migra e cria pasta).
- 0.2.20 fechada com o ok do Paulo ("pode resolver isso tudo e subir uma versão nova"). Ficaram na caixa de entrada:
  janelinha destacada e links `atelier://` (colar na busca, link de arquivo, Copiar link, bug do `atelier://item/`).
- 0.2.21 (com o ok do Paulo): contraste feito/pendente em `checklist.css` (verde #3fb950 fixo); `copiarRico`
  (ClipboardItem com text/html e text/plain), `htmlParaColar` e `tabelaEmMarkdown` no `Checklist.tsx`; o card só fica
  `draggable` com a alça pressionada (`pega`). Anotados para depois: cofre de segredos (decidido: arquivo separado e
  todo criptografado, permissão ao agente por 5 min, valor de checklist como segredo), valor como referência com
  histórico, janelinha destacada e links `atelier://`.

## 2026-11-13 — 0.2.22 ("uma versão com 100% de tudo")
- O Paulo pediu a caixa de entrada inteira numa versão. Os antigos já estavam feitos (0.2.4 a 0.2.8); sobrou o
  Ctrl+K. Feito: cofre, referência com histórico, janelinha, links, Ctrl+K, workspace da bancada.
- **Cofre:** `core/src/cofre.rs` (SQLite3 Multiple Ciphers por `vendor/libsqlite3-sys`, copiado do torii; chave por
  bancada no `keyring`, conta = caminho normalizado; `ATELIER_COFRE_CHAVE=arquivo` no `bun run teste`; nos testes
  uma chave fixa). API `/api/cofre*`: o valor só sai com Origin da tela (`so_da_tela`); `/api/cofre/pedir` segura o
  pedido do MCP num `oneshot` e manda `cofre-pedido` à tela (`PedidoDoAgente`), que responde em `/api/cofre/resposta`;
  permissões por tempo em memória (`liberados`). `db::codigos_descendentes` dá a cadeia. É corrimão, não muralha:
  um programa com o mesmo usuário consegue, com esforço, o que o usuário consegue.
- **Checklist:** `{{chave}}` vira marca U+E000/U+E001 antes do markdown e etiqueta depois (`limpar`); dentro de
  código, o valor puro. `trocarValor`/`valorParaOCofre`/`idNoCofre` em `checklist.ts`; `EntradaValor` registra no
  `historico` ao sair do campo. No Rust, `checklist::valor` (MCP ação "valor").
- **Janelinha:** `?solta=<rota>` → `JanelaSolta` (main.tsx), comando `abrir_janela_solta` (rótulo `solta-<n>`,
  capability `solta-*` + `allow-set-always-on-top`).
- **Links:** `src/links.ts` (`seguirLink` vai pelo núcleo; no teste, `atelier:link-local`); `tratar_link` aceita
  caminho, `item/` e `?bancada=`. **Ctrl+K:** `instalarDoisTempos` (captura, só tecla de verdade), `dois` em cada
  atalho, `SeloDoisTempos`.
- A conferir no app de verdade: Credential Manager, MCP real pedindo segredo, sempre por cima, Ctrl+K no WebView2.

## 2026-11-16 — 0.2.23 (cofre do jeito do Paulo)
- O Paulo usou o cofre e pediu mudanças "de imediato", com versão só com isso. Tudo em `src/components/Cofre.tsx`:
  `FormSegredo` virou a janelinha `JanelaSegredo` (montada no `App` e na `JanelaSolta`), aberta por `novoSegredo({
  documento | inicial })` (evento `atelier:form-segredo`). Valor: `textarea` + classe `mascarado`
  (`-webkit-text-security`), abas Texto / Chave-valor (`objetoJson`, `paraPares`, `paraTexto`; valor não-texto
  volta a ser JSON ao salvar). Documento: `ChipItem` + `EscolherItem` + "Workspace atual" (`W.itemDa(ws.ativo)`).
  Exibição: `copiarSecreto` (limpa em 30 s) e `copiarAberto` (a chave); menu de copiar; clique copia.
- Botão **Segredo** em `PaginaItem` (barra `meta-acoes`).
- A conferir no app de verdade: o `-webkit-text-security` no WebView2 (no Chromium do teste funciona).

## 2026-11-16 — cofre, ajustes do uso (sem versão ainda)
- "Segredos sem valor" (registrado pelo agente em `~/atelier/pedidos-ao-atelier.md`): os valores estavam no cofre;
  o editar abria com o campo vazio e parecia não ter valor. Agora o `FormSegredo` busca o valor ao abrir
  (`original`) e só manda `valor` se mudou.
- Menu de copiar só com "Copiar segredo" / "Copiar chave"; a linha mostra o título do documento (`useResumos`).
- Ficha do documento: `ItemDaFicha` (nome e descrição); o clique abre `{ v: "cofre", segredo }`, e a `TelaCofre`
  rola até ele e destaca (`foco`).
- Na fila: no checklist, campo `cofre:N` sem olhinho para ver o valor.

## 2026-11-16 (fim do dia) — 0.2.24
- O Paulo pediu: se achar o bug do toast, corrigir e fechar a versão com tudo do dia. Reproduzido no teste
  (fechar o último toast pelo X com o mouse em cima → os próximos nascem com a pilha `aberta parada`).
- `Avisos.tsx`: `sobre` (mouse, por `pointermove`) e `fora` (blur / visibilitychange) decidem a pausa
  (`decidir`); a pilha que esvazia solta o `sobre`.
- Checklist: `rotuloRepetido` e `gruposDeParametros` em `checklist.ts`; `preencher` no título; `EntradaValor` com
  `cofre:N` só tem "Abrir no Cofre".
- Tela do agente: o MCP põe `sessao` (`ATELIER_SESSAO`) no `/api/tela`; a API repassa; o `pedidoDaTela` acha o
  workspace do terminal e usa `mudarDe(k)` (sem trocar o ativo); `P.janelaCom` evita abrir de novo e o evento
  `atelier:recarregar-arquivo` relê no `Explorador`. Testado com a API: o workspace à vista não muda.
- Ficou na caixa: HTML com recursos relativos, nome repetido pelo agente, `terminal` no workspace do agente,
  `CLAUDE.md` da pasta e manual do agente.

## 2026-11-17 — 0.2.25: destacar, site no atelier, barra lateral, toast
- O Paulo com a 0.2.24: destacar abria janela branca e travava o atelier todo (nem minimizar). Causa: comando Tauri
  síncrono criando `WebviewWindow` (deadlock do WebView2). `abrir_janela_solta`, `abrir_janela_bancada` (o link
  usa `abrir_bancada_em_janela`) e `seguir_link` agora são `async`. Não dá para ver no teste sem janela: conferir
  no app instalado.
- Arrastar para fora: no `pegar` do `Painel.tsx`, ponteiro fora de `innerWidth/innerHeight` marca `fora`; soltar
  chama `destacar(j, screenX/Y)` (`abrir_janela_solta` ganhou `x`, `y`). Destacar fecha a aba de origem.
- Aba `site` (`Site.tsx`, rota `{ v: "site", url }`, `fixa`); `/api/tela` abrir com `url` (só http/https).
- Sidebar: `.sb-fixos` (Cofre, Lixeira) fora da `.sb-rolagem`. Barra de título 49 px, botões da janela 46 px.
- O Paulo mudou o jeito do dia: corrigir aos poucos enquanto conversa; versão no fim do dia, quando ele achar que
  tem coisa suficiente.
- Toast: o tempo para só com o mouse em cima ou o app escondido (`document.hidden`); sem foco, corre.
- Ficou: HTML com recursos relativos e o resto da caixa.

## 2026-11-17 — 0.2.26: janela destacada com cara de atelier, devolver por aba
- O Paulo testou a 0.2.25: destacar e arrastar para fora funcionam. Pediu: barra de título do atelier (não a do
  Windows), um jeito de voltar a aba, e só "Destacar" no menu. A janela vazia que ele viu era a destacada de onde
  ele arrastou a aba para fora de novo.
- `abrir_janela_solta`: `decorations(false)`, `ajustar_janela`, e `origem` (rótulo da janela que destacou) na URL.
  `JanelaSolta`: barra com `data-tauri-drag-region`, `bt-janela`; devolver faz `emitTo(origem, "atelier:devolver",
  rota)` e o `App` abre como aba nova; janela sem abas fecha. No `Painel`, `ROTA_SOLTA` desliga o destacar.
- Não testado no app de verdade (o teste sem janela não tem Tauri): arrastar a barra, maximizar e o devolver.
- Devolver por aba: o `Painel` destacando manda o `Lugar` (`ws` = workspace do painel, `mi`, `antes` = a aba
  seguinte) no `?de=`; `devolverAba` manda `{ rota, de }` em `atelier:devolver`; o `App` (`receberDevolvida`) abre o
  workspace e usa `P.devolverNa`. Para o Paulo, "aba" quer dizer o painel (esquerda/direita).

## 2026-11-17 — 0.2.27: comentários em arquivos e o resto da caixa
- Comentários: `core/src/comentarios.rs` (arquivo `.comentarios.json`, teste do ciclo), rotas `/api/comentarios`
  (GET/POST) em `explorador.rs`, script `core/src/comentar.js` (seleção → botão; grifos por trecho + contexto antes/
  depois; mensagens `comentar`, `comentario-clicado`, `grifos`, `ir`). O script vai **embutido** (na moldura do
  markdown/texto com o nonce, via `scriptDaMoldura`; no HTML o `/api/ver` injeta com `?comentar=1`): por endereço,
  o navegador de teste barrava (ERR_BLOCKED_BY_CLIENT). Tela: `Comentarios.tsx` (margem, `useComentarios` vigia a
  cada 2,5 s). Texto simples passou a abrir em modo leitura (`<pre>` na moldura).
- `/api/ver/<bancada em hex>/<caminho>`: HTML pelo caminho (relativos funcionam); o `info` devolve `ver`.
- `checklist::resumo` avisa nome repetido (`atencao`); `tela` terminal do agente usa `rotaTerminal` no workspace dele;
  MCP `como_funciona` (manual); CLAUDE.md das pastas atualizado.
- Testado no navegador de teste: comentário criado pela API aparece na margem e grifado; script na página HTML
  (seleção → mensagem, grifo). Selecionar com o mouse dentro da moldura não deu para simular aqui: conferir no app.

## 2026-11-18 — 0.2.28: terminal, comentários, checklist, expandido e Workspaces
- Terminal comendo palavra / quebrando no lugar errado (regressão, com print do Paulo): medido no terminal do teste
  (`[Console]::CursorLeft` depois de escrever cada caractere) que o ConPTY conta U+2000–U+2BFF sempre como 1 coluna
  (✅ ✨ ⚡ ❌ ⭐), e só emojis astrais (🤖 📁) como 2. `usarLargurasDoConpty` em `TerminalXterm.tsx` registra a versão
  "conpty" (Unicode 11 com essa faixa em 1; o provedor do 11 vem de ativar o addon num objeto falso, porque
  `term.unicode` é um objeto novo a cada acesso). Conferido: linha com ✅ fecha na coluna 120 de 120. Também
  `windowsPty` e resize só quando muda (120 ms).
- Quadrado branco entre os painéis: `::-webkit-scrollbar-corner` transparente.
- Workspaces: `mexeu` (o mouse só seleciona depois de andar 6 px desde a abertura). Sinal de aberto: protótipo em
  `privado/prototipos/workspaces-aberto.html`; o Paulo escolheu o C: `.ws-cartao-pe.vivo` (rodapé verde, 30%).
- Expandido como modo: `seguirFoco` em `painel.ts` (ativar, focar, abrirNova, fechar, dividir passam o expandido para
  a janela com foco); `alternarExpandida` ligado sempre desliga. Testado com um script Bun nas funções do painel.
- Comentários: `.cm-cartao.recolhido` (uma linha) e `irPara` alterna o aberto.
- Checklist: `.ck-progresso` com `position: sticky` no topo (só a barra).
- Comentários (o Paulo gostou do que tinha; pediu para mexer pouco): `comentar.js` agora abre a caixinha no próprio
  texto ao selecionar (trecho em azul enquanto escreve; Enter salva, Shift+Enter quebra, Esc cancela), o grifo mostra
  o comentário ao passar o mouse e prende ao clicar, e o "ir" da lista marca o grifo (`ativo`) e abre o cartão. A
  margem não abre mais sozinha (só pelo botão); o compor na margem saiu. Testado no navegador de teste.
- Checklist: `.ck-cab-tags` saiu do `.ck-cab` e virou uma linha embaixo (só com etiqueta: `temEtiqueta`); o título
  ocupa o resto da primeira linha. O Paulo achou o cartão dos Workspaces grande no meu teste: era o workspace de teste
  com 10 janelas; o cartão não mudou além do rodapé.
- Visão geral: `arquivar`, `desarquivar` e `esquecer` passados pelo App; botões `.ws-some` no cabeçalho do cartão
  fechado; o Enter da tela não age quando o foco está num botão (o "Sim" do apagar). Testado no teste.
- Toast com pontas escuras: a sombra cortada pela lista aberta (`overflow-y: auto`); `.pilha-toasts.aberta > .toast`
  sem sombra.
- `tela` abrir `arquivo`: confere com `explorador::dentro` na bancada (`explorador::raiz` virou pub) e recusa com o
  motivo. Fechada a **0.2.28** a pedido do Paulo (tag e push sem perguntar; depois desligar a máquina).
- A conferir no app instalado: o terminal com agentes (✅ na linha), o expandido seguindo o foco, a caixinha de
  comentar com o mouse de verdade.

## 2026-11-19 — 0.2.29: terminal com o ConPTY novo, colar imagem, Ctrl+Enter, busca pelo código e cold storage
- O Paulo mostrou o terminal ainda embaralhando com emoji. A medição de 18/11 estava errada (sem
  `[Console]::OutputEncoding` UTF-8 o .NET troca emoji por "?"), e a 0.2.28 piorou. Medido de novo, pesquisado (VS
  Code, wezterm, microsoft/terminal) e montada uma bateria (`scripts/terminal/`). Solução, já no código: ConPTY novo
  da Microsoft (`src-tauri/conpty/`, NuGet 1.25.261109001, baixado com ok do Paulo) ao lado do exe pelo
  `tauri.windows.conf.json`, `/api/terminal/conpty` e `src/larguras.ts` (graphemes; tabela do ConPTY do sistema se os
  arquivos faltarem). `bun run teste` copia os dois arquivos para o servidor de teste. 0 linhas erradas na bateria.
- Colar imagem: `paste` do terminal manda Alt+V (Windows) / Ctrl+V quando só há imagem. Busca: código por pedaço.
- Testado: 46 testes do core, tsc, `cargo build -p atelier` (os arquivos vão para `target/debug/`), terminal da tela
  de teste. **Não visto:** instalador NSIS de verdade, Claude Code real no app, colar imagem com imagem de verdade.
- Ctrl+Enter quebra a linha (escolha do Paulo). Cold storage: arquivar à mão o workspace de um documento compacta a
  pasta em `<bancada>/aposentados/` (caixa com os arquivos > 5 MB: os marcados vão para a Lixeira), reabrir
  descompacta, `buscar_aposentados` no MCP. Testado na tela de teste (arquivar, zip, busca, reabrir) e no core.
- Fechada a **0.2.29** a pedido do Paulo ("fecha a versão, manda pro CI... confere que o CI está rodando e desliga o
  computador, não me pergunta"). Ficou na caixa de entrada: busca por valores de propriedade.

## 2026-11-20 — Ctrl+V na caixinha de comentar
- O Paulo não conseguia colar (Ctrl+V, e o Rend cola o ditado assim) na caixinha de comentar. Causa: o repasse de
  teclas da moldura (`repasseDaMoldura`, `src/moldura.ts`) dava `preventDefault` em todo Ctrl+tecla menos A/C.
  Agora Ctrl+V/X/Z/Y seguem para o campo quando o foco está num textarea/input/contenteditable (não repassa ao app).
  Testado: tsc e simulação do script (textarea passa, fora do campo segue repassando). **Não visto** no app instalado.
- Fechada a **0.2.30** só com essa correção (escolha do Paulo); a busca por valores de propriedade segue na caixa.

## 2026-11-21 — Instalar no Linux por script
- O Paulo foi instalar no Fedora. O CI já gera AppImage e .deb; sem .rpm (não vale: o AppImage se atualiza sozinho).
- Novo `install.sh` (raiz; README tem a linha `curl … | sh`): baixa o AppImage da última release (versão lida do
  `latest.json`), põe em `~/.local/share/atelier/`, link em `~/.local/bin/atelier`, `.desktop` com ícone e o
  esquema `atelier://`, avisa se faltar libfuse2 e se houver cópia do Gear Lever; `--desinstalar`. Fora de versão.
- Testado no WSL (dash): instalar, rodar de novo (pula o download), desinstalar. **Não visto:** abrir o app pelo
  menu num Linux com interface, nem a atualização automática no caminho novo.
- Cuidado ao testar no WSL: `wsl -- sh -c '...'` passa pelo shell padrão da distro, que expande `$HOME` antes. Um
  `rm -rf $HOME` de teste apagou a home do Ubuntu-24.04 (estava vazia, segundo o Paulo). Usar caminho literal.

## 2026-11-21 — Atalhos em dois tempos configuráveis
- `src/atalhos.ts`: `segunda(id)` lê `preferencias.atalhos["dois:<id>"]` (vazio = de fábrica, `-` = sem) e o Ctrl+K,
  o selo (`DoisTempos.tsx`) e a lista (`Atalhos.tsx`) usam ela. `ConfigAtalhos.tsx`: botão do Ctrl K em cada linha,
  grava a tecla, Backspace tira, conflito avisa, "Voltar todos ao padrão" limpa os dois. Sem mudança no Rust (o
  mapa já aceita qualquer chave).
- Testado no `bun run teste`: mudar Maximizar para M, recusa de Z (é do Zen), dar N ao Novo documento e Ctrl K N
  abrindo o menu Criar. tsc ok. **Não visto** no app instalado.

## 2026-11-21 — Cofre: levar a chave e guardar pelo texto; acento no Linux
- `core/src/cofre.rs`: `exportar_chave`/`importar_chave` (arquivo = SQLite criptografado com a senha, `PRAGMA key`,
  `kdf_iter` 256000; dentro, a chave em hex), `guardar_chave` (keyring, ou o arquivo como em `chave()`), `abrir_com`.
  API `/api/cofre/chave/exportar|importar`, só pela tela. Tela: `ChaveDoCofre` em `Cofre.tsx` (classe `cofre-levar`;
  `cofre-chave` já era a etiqueta da chave do segredo). Teste novo no core.
- Editor: `MenuDaSelecao` (botão direito com seleção) e `guardarNoCofre`; `novoSegredo({ valorInicial, aoCriar })`;
  Link do tiptap com `protocols: ["atelier"]`; `abrirLink` segue `atelier://` por dentro; `atelier://cofre/<id>` em
  `links.ts` e no `seguir` do App.
- Testado no `bun run teste`: exportar, senha errada, senha curta, importar; selecionar, Guardar no cofre, o link
  depois de recarregar, Ctrl+clique abrindo o Cofre. **Não visto:** o diálogo de salvar/abrir do Tauri, o keyring
  de verdade e a importação numa máquina sem a chave (o Fedora).
- Acento no terminal do Linux (print do Paulo): não reproduz no Windows. `scripts/terminal/acentos.html` registra os
  eventos; esperando o Paulo rodar no Fedora.
- Ideia nova na caixa: documento padrão da bancada.
- Medição de memória/CPU no Linux somava cada thread como processo (sysinfo: `ProcessRefreshKind::nothing()` vem
  com `tasks: true`). Agora `without_tasks()` e pula `thread_kind()`. Teste do core ok no Windows; Linux não visto.

## 2026-11-21 — VMs de teste do Linux (Hyper-V)
- O Paulo: nada de WSL, VMzinhas com Fedora, Ubuntu e Arch, uma ligada por vez. `scripts/vm/` (LEIAME, `seed.ps1`:
  ISO cloud-init pelo IMAPI2 do Windows; `criar.ps1`: VHDX dinâmico 25 GB, até 4 GB de RAM, Default Switch;
  `preparar-fedora.sh`: GNOME mínimo com IBus e chaveiro, deps do Tauri, Rust, Bun). Tudo em `C:\VMs\` fora do git.
- Fedora Cloud 45 Azure baixada e conferida (SHA256 do CHECKSUM oficial), descompactada em `imagem.vhd`; seed pronto.
- **Parada:** o Paulo entrou no grupo Administradores do Hyper-V e vai reiniciar. Próximo: `criar.ps1`, SSH,
  `preparar-fedora.sh`, compilar o atelier e testar acento (`scripts/terminal/acentos.html`) e memória.
- VM do Fedora no ar (`atelier-fedora`, IP pelo MAC/ARP; a imagem do Azure ignora o NoCloud, usar a Generic qcow2 com
  `qcow2-para-vhd.py`; `tela.ps1` fotografa o console, `digitar.ps1` digita tecla por tecla, sem Shift). GNOME com
  ABNT2 e sem bloqueio de tela (`/etc/dconf/db/local.d`). WebKitGTK precisa de `WEBKIT_DISABLE_DMABUF_RENDERER=1`
  lá (sem GPU).
- Acento: o Fedora do Paulo é KDE sem IBus; na VM (GNOME/IBus e GTK simple) não reproduz. KDE sendo instalado na VM.
- Ambiente do AppImage vazando para o terminal e outros programas: corrigido (`sistema::ajustes_de_ambiente`).
- Acento no KDE: reproduzido na VM ligando o `plasma-keyboard` (o notebook do Paulo tem; sem ele não reproduz).
  O WebKitGTK do AppImage (Ubuntu 22.04) manda `compositionend` sem `compositionstart`; o xterm 5.5 reenvia a
  caixinha inteira. Correção em `TerminalXterm.tsx` (segura esse compositionend na captura). O GNOME Web do Fedora
  (WebKit novo) não tem o bug. Página de diagnóstico abre no atelier se estiver dentro da bancada (API `/api/tela`).
- KDE na VM: entrar pela sessão Plasma (AccountsService `Session=plasma`), bloqueio desligado em
  `kscreenlockerrc`. O Paulo ofereceu a pasta compartilhada do Remmina para testar AppImage na máquina dele.
- Caixa de entrada zerada para a 0.2.31: busca nos valores de texto das propriedades (`json_tree`), documento do tipo
  Bancada na bancada nova (`api::documento_da_bancada`), e o "em branco sem GPU" não acontece no atelier (era o
  monitor da VM apagando; `scripts/vm/abrir-atelier.ps1` acorda a tela antes da foto). 52 testes do core ok.
- **0.2.31 publicada** (CI ok). O Paulo testou no Fedora dele (KDE, notebook): acento ok. VM `atelier-fedora`
  desligada com o disco guardado (Fedora 45 com GNOME e KDE+plasma-keyboard, atelier pelo install.sh); religar com
  `Start-VM atelier-fedora`. Ubuntu e Arch ainda não criados.
- Salto do "á" no Claude Code, medido no Fedora do Paulo com o leitor de bytes: depois de um ESPAÇO, o próximo
  acento faz o xterm reenviar a caixinha escondida inteira (só os acentos e espaços que passaram pelo teclado do
  KWin). Correção 2 em `TerminalXterm.tsx`: limpar `term.textarea` depois de cada onData (fora de composição).
  A VM não reproduz (o teclado virtual do Hyper-V não faz o mesmo que o teclado de verdade).
- **0.2.32 publicada** (CI ok). Ponto de parada: o Paulo confirma no próximo uso, no Fedora dele, que o salto do
  "á" sumiu. Leitor de bytes para medir na máquina dele:
  `python3 -c 'import os,tty;tty.setraw(0);[os.write(1,(" ".join(f"{x:02x}" for x in b)+"  "+repr(b.decode("utf-8","replace"))+"\r\n").encode()) for b in iter(lambda:os.read(0,256),b"q")]'`
  VM `atelier-fedora` ligada; desligar com `Stop-VM atelier-fedora`.

## 2026-11-24 — 0.2.33: workspaces por uso, busca no seletor, RAM da máquina
- Pedidos do Paulo, anotados e fechados no mesmo dia: workspaces fechados pela ordem do último uso (`porUso` em
  `src/workspaces.ts`; `fechar` e `salvar` atualizam `usado`), busca no seletor (lupa ou digitar direto; `casaBusca`,
  sem acento) e a barrinha de RAM com o resto da máquina (`ram_livre`, que o núcleo já mandava). Só tela, sem mexer
  no núcleo. Testado em `bun run teste` no navegador interno.
- Ponto de parada: 0.2.33 enviada ao CI e máquina desligada a pedido dele. Confirmar no uso: a ordem dos fechados e a
  barrinha laranja quando a RAM aperta. Segue em aberto o salto do "á" no Fedora (confirmar a 0.2.32).

## 2026-11-25 — worktree da próxima versão (título e Zen)
- Novo jeito de trabalhar, pedido do Paulo: os problemas que ele relata vão sendo corrigidos na worktree
  `.claude/worktrees/proxima-versao` (branch `proxima-versao`, saída do master em 931074b); "fecha a versão" junta
  no master e gera.
- Título do documento: altura recalculada por `ResizeObserver` (largura do próprio título) no lugar do `resize` da
  janela, em `PaginaItem.tsx`; antes, ao alargar a janela do painel, ficava a altura do tempo em que estava estreito.
- Zen: `.app.zen .corpo-app { padding-top: 8px }`, a borda e os cantos do bloco dos painéis aparecem em cima.
- Testado em `bun run teste` (título estreito 661 px → largo 49 px; Zen com o painel a 8 px do topo). Sem commit:
  as mudanças estão na worktree, esperando o "fecha a versão".
- Copiar caminho: `copiarCaminho` em `src/links.ts`; botão (ícone Copy) no `.ex-cabeca` do `Explorador` (arquivo
  aberto ou pasta atual) e da `ArvoreArquivos`; o nome do arquivo na trilha copia ao clicar (`.ex-copiavel`). Testado
  em `bun run teste` com a área de transferência trocada (o navegador interno nega a escrita; no app ela funciona,
  como o "Copiar link").
- Visão geral dos workspaces: `CarinhaAgente` no cabeçalho do cartão (entre ícone e título, redesenha no
  `atelier:agentes`); `.ws-cartao` com `height: 200px` e `.ws-metade` rolando (`overflow-y: auto`), sem o corte em 6.
  Testado com 7 terminais e um evento `POST /api/agente/evento` "trabalhando" no `bun run teste`.
- Visão geral dos workspaces: botão X (Fechar, Esc) no canto direito do topo (`.ws-geral-topo`).
- Cofre por família: `db::raiz_da_familia` (sobe pelas relações `um_so`, para em ciclo ou pai apagado) +
  `familia=` em `cofre_listar`; na tela, `definirWorkspaceDoCofre` (o App informa o workspace ativo) e o botão "Só
  desta família" / "Todos", ligado por padrão. Testado com raiz → filho → neto + um de fora, pela API e na tela.
- **0.2.34 publicada** (tag `v0.2.34`, CI `release` rodando ao fechar). Worktree `proxima-versao` juntada no master e
  removida; a próxima rodada de pedidos abre uma worktree nova do mesmo jeito. Ponto de parada: o Paulo confere no
  uso o cofre por família, o copiar caminho e o título; segue em aberto o salto do "á" no Fedora (confirmar a 0.2.32).

## 2026-11-26/27 — 0.2.35

- Pedidos do dia na worktree `proxima-versao` (recriada do master): botão do meio fecha a aba do painel (o autoscroll
  do WebView2 engolia o `auxclick`); botão direito na pílula do agente dispensa o alerta; terminal com as Nerd Fonts
  atrás da Cascadia Code (ícones do oh-my-posh) e seção Configurações → Terminal (fonte, tamanho, prévia, perguntar
  antes de abrir link); Ctrl+clique em link do terminal pergunta pelo atelier, com "não perguntar mais".
- **0.2.35 publicada** (tag `v0.2.35`). Worktree juntada no master e removida. Ponto de parada: o Paulo confere na
  janela de verdade o botão do meio, a pílula e o Ctrl+clique num link do Claude Code (no teste não deu para gerar
  um link OSC 8 pelo PowerShell); segue em aberto o salto do "á" no Fedora.

## 2026-11-27 — 0.2.36

- Pedidos do dia na worktree `proxima-versao`: zoom no PDF e na imagem (`Zoom.tsx`, botões e Ctrl+roda); checklist
  lembra o "Esconder feitos" por arquivo; código só com dígitos (#5585351) acha o documento vindo como número
  (`db::id_por_numero`).
- Conversa sobre sair do WebView (GPUI x Rune): GPUI é o mais sério (Zed, Discord), Rune é pré-lançamento; migrar é
  reescrever ~19 mil linhas de interface (o editor TipTap é o pedaço mais difícil). Ficou só na conversa.
- Medição de memória no app do Paulo: ~185 MB são o motor WebView2, o JS do atelier fica em 60 a 80 MB, o ditado põe
  680 a 900 MB. Cortes: ditado sai 1 min depois (ou "logo depois"), workspace escondido há 5 min dorme (menos
  terminal e arquivo com edição pendente), TipTap sob demanda.
- O app caiu às 16:33 (e em 20/11): a máquina ficou sem memória virtual (aviso do Windows 2 s antes) e o núcleo
  abortou (0xc0000409). Agora o `erros.log` guarda o motivo (`core/src/queda.rs`). O Paulo vai migrar a máquina para
  Linux.
- **0.2.36 publicada** (tag `v0.2.36`). Ponto de parada: medir a memória no app dele com a 0.2.36 e comparar com hoje
  (~590 MB de WebView2 com 4 workspaces); conferir o ditado "logo depois" ditando de verdade.

## 2026-12-13 — 0.2.37 (primeira rodada no Linux do Paulo)

- O Paulo migrou para o Linux: esta máquina é Fedora 45 KDE; a do trabalho também é Linux (`/home/ter02048`). Faltavam
  bun e node aqui: o bun foi instalado em `~/.bun/bin` (pôr no PATH). O build do app (`cargo check -p atelier`) pede o
  `atelier-mcp` compilado em `src-tauri/binaries/atelier-mcp-x86_64-unknown-linux-gnu` (copiar de `target/debug`).
- Lista de 16 itens (13 trazidos de um MD da máquina do trabalho + 3 ditos na conversa); feitos na worktree
  `proxima-versao`, sem commit, esperando o "fecha a versão" (ver a "Próxima versão" em PENDENCIAS.md).
- Teste da tela no Linux sem Chrome: `bun run teste <pasta>` e o Firefox do sistema dirigido pelo `puppeteer-core`
  (`browser: "firefox", executablePath: "/usr/bin/firefox"`), instalado num scratchpad fora do repo. Testados: mermaid
  no .md e no .mmd, SVG relativo, comentar no PDF, zoom na barra, `tela estado`; pelo MCP de verdade: `trazer_arquivos`,
  `esquema` e a recusa de status inventado.
- Não testado na janela de verdade: o AppImage (tirar o MCP da imagem, o fontconfig sem COLRv1), os hooks do Antigravity
  num `agy` de verdade (se o hook herda o ATELIER_SESSAO do terminal não está documentado), o robozinho no Windows.
- "Fecha a versão" no mesmo dia: commit, versão 0.2.37, tag `v0.2.37`, push e CI. Worktree juntada no master e removida.
  Ponto de parada: o Paulo confere no uso o AppImage (MCP no caminho fixo, emoji), os hooks do Antigravity e o robozinho no Windows.

## 2026-12-13 — painel flexível (worktree `painel-flexivel`, sem versão)
- Pedido do Paulo: arrastar a aba para qualquer lado. Na borda direita ou esquerda do painel vira uma coluna nova; na
  borda de baixo ou de cima, uma linha inteira; na borda de um painel aberto, divide aquele painel (em cima, embaixo,
  ao lado); no meio dele, vira aba dele. E o Ctrl+B deixa só os ícones da barra lateral (trilho de 52 px), em vez de
  esconder tudo.
- **Modelo** (`src/painel.ts`): `metades` continua sendo a lista dos grupos (os "painéis" 0, 1, 2... do agente), agora
  com `id`, e o novo `arranjo` é a árvore `{ g } | { d: "h"|"v", f, t }`. `normalizar` deixa as metades na ordem de
  leitura da árvore (o número do painel segue o que se vê) e limpa a árvore (sem divisão de um filho, sem divisão
  dentro de outra na mesma direção). O estado antigo (duas metades e `divisao`) vira árvore em `restaurar`.
  `geometria` calcula os retângulos e as alças; `soltar(e, id, destino)` faz o arrastar; grupo que fica vazio pelo
  arrastar some (`fecharGrupo` também pelo menu da aba e pelo painel vazio). Ctrl+\ com vários painéis esconde
  todos menos o 0. `juntar` junta todos num.
- **Tela** (`Painel.tsx`): o destino sai da posição do ponteiro (faixas de 14 px na borda do painel; 28% da borda de
  um grupo divide; meio vira aba; faixa de abas como antes), com uma prévia de onde cai; o destino é recalculado no
  soltar (arrasto rápido). Alças entre todos os irmãos, em pé e deitadas.
- MCP `tela`: descrição fala em painéis 0, 1, 2...; `estado` diz onde fica cada painel (esquerda/direita, em
  cima/embaixo, com porcentagens); `painel` com número que não existe cria um à direita.
- Visão geral dos workspaces desenha o arranjo. Teste: script em bun com os casos do modelo e arrastar de verdade no
  Firefox sem janela (coluna, divisão embaixo, linha inteira, alça, Ctrl+B).
- Não foi testado com terminal de verdade dentro de um painel dividido em linha, nem o painel padrão com um agente
  de verdade (o teste sem janela não tem agente ligado).
- **Painel padrão** (mesmo dia, pedido do Paulo: "quando eu começo, eu sempre gosto que venha o documento e um
  agente"). Workspace novo nasce de um modelo (`src/painelPadrao.ts`): grupos com abas-"peça" (documento do
  workspace, visão pelo nome, documento pelo código, pasta do workspace em lista ou árvore, terminal com agente ou
  shell, e o resto como rota: Início, Cofre, Favoritos, Lixeira, site) e o arranjo. Guardado na preferência
  `painel_padrao` (JSON em texto no `config.toml`, vale para todas as bancadas). Ctrl+Shift+P → "Usar este painel
  como o padrão" (ação sem tecla: `dispararAtalho` sem combinação manda `atelier:acao`), com desfazer no aviso.
  Configurações → Painel padrão monta e edita (abas, ordem, a que fica à frente, modo, dividir, tirar painel, foco).
  O `W.abrir` marca o estado como `novo`; o App monta o modelo se o painel continua intocado (só a aba com que
  nasceu). Workspace aberto pelo agente que já abriu outra coisa nele fica como está.
- **0.2.38 publicada** (tag `v0.2.38`), a pedido do Paulo, direto da branch (sem ele testar antes). Ponto de parada:
  ver no uso o arrastar com terminais e o painel padrão com o agente dele.

## 2026-12-14 — erros do grep e do flatpak no AppImage
- Paulo viu, abrindo a 0.2.38 noutra máquina, 3 erros do grep (`libpcre2-8.so.0: no version information`) e 1 do
  flatpak (`libaccountsservice.so.1: undefined symbol: g_once_init_leave_pointer`). É a assinatura de um `bash -l`
  (o `/etc/profile.d` do Fedora roda `colorgrep`, `colorxzgrep`, `colorzgrep` e `flatpak.sh`) com o
  `LD_LIBRARY_PATH` do AppImage (a imagem leva a libpcre2 e a GLib 2.72 do Ubuntu 22.04). Reproduzido com
  `LD_LIBRARY_PATH=<imagem>/usr/lib bash -lc true`.
- Causas: o terminal já limpava o ambiente (0.2.31), mas só tirava a montagem *atual*. Depois de atualizar, o
  `app.restart()`/`relaunch()` abre a versão nova com o ambiente da antiga; se a montagem antiga continua de pé, o
  terminal novo carregava as bibliotecas dela. E o `register_all` do plugin de deep link rodava `xdg-mime` e
  `update-desktop-database` com o ambiente da imagem, a cada abertura, com a saída no terminal de onde o app abriu.
- Correção: `sistema::da_imagem` (qualquer `.mount_*`/`appimage_extracted_*` sai), `sistema::reabrir_appimage` +
  comando `reiniciar_app` (a tela de atualização e o atualizador sozinho usam), `sistema::registrar_links_linux`
  (no Linux, no lugar do `register_all`; só roda quando a entrada muda; saída descartada). Teste novo no core.
- Não testado: a atualização de verdade (só dá para ver na próxima versão publicada).

## 2026-12-14 — barra lateral recolhida no jeito do VS Code
- Pedido do Paulo: os botões do Ctrl+B "ficaram pequenos, esquisitos"; quer algo como a barra de atividades do VS
  Code. E sem consulta (ou sem visão) sobrava um separador vazio.
- Trilho de 48 px; cada botão ocupa a largura toda (44 px de altura), ícone sem caixa (emoji 20 px, ícone 22 px),
  apagado (opacidade .55) quando não está aberto, aceso ao passar o mouse; o aberto ganha uma barrinha de 2 px na
  cor de acento na borda esquerda. Separadores entre seções recuados. Recolhida, seção vazia não aparece (nem o
  separador); aberta continua (o + de criar está nela). Só CSS em `.sidebar.trilho` e duas condições no `Sidebar.tsx`.
- Testado no Firefox sem janela (`bun run teste` + puppeteer), sem consulta e com consulta + 5 visões.
- As duas correções (AppImage e barra) vão juntas, a pedido do Paulo.
- **0.2.39 publicada** (tag `v0.2.39`), a pedido do Paulo. Ponto de parada: ver a barra recolhida no uso e, no
  Linux, se os erros do grep/flatpak somem (a reabertura limpa só vale a partir da atualização seguinte à 0.2.39).

## 2026-12-14 — conversa com os agentes (worktree `conversa`, só planejamento e protótipo)
- Pedido do Paulo: chat único no atelier falando com Claude Code, Codex e Antigravity pelo ACP, troca de agente
  levando a conversa inteira, conversas no workspace consultáveis pela árvore, YOLO por padrão, lista de tarefas do
  jeito do Antigravity, medidor de contexto, ditado, componentes de interface para os agentes; tudo de uma vez.
  Só entra na `master` quando ele disser.
- Três pesquisas (ACP e adaptadores, funcionalidades das outras interfaces, UI generativa) em
  `docs/conversa/pesquisa-*.md`; o plano em `docs/conversa/PLANO.md`.
- Protótipo ao vivo (`prototipo.html`, `src/prototipo/`), ajustado com ele: sem aviso de "leva a conversa"; três
  colunas (conversas escondíveis, chat sem limite de largura, direita com tarefas e arquivos), alças de largura,
  modo compacto/expandido/automático (expandido a partir de 2/3 da janela).
- Diffs recolhidos por padrão, abrem no próprio fio; "Arquivos mudados" (direita) leva até a edição e abre ali.
- Ícones oficiais dos agentes (`src/assets/agentes/`, do @lobehub/icons, MIT; o Codex usa o logo da OpenAI, em texto
  com currentColor, porque o do Codex "parece do PowerShell"). Bloco por agente com fundo tingido e barrinha de 2 px.
- **Ponto de parada:** o Paulo seguir ajustando o protótipo e aprovar o plano; depois, o passo 2 do plano (prova dos
  três agentes pelo ACP, sobretudo o Antigravity).

## 2026-12-14 — conversa com os agentes: integração (worktree `conversa`)
- O Paulo aprovou o protótipo ("pode integrar, tome seu tempo") e pediu **importar sessões** dos agentes, e usar o
  **pacote do OpenUI** em vez de componentes nossos. Autorizou rodar os três agentes soltos para testar.
- Prova real dos três pelo ACP (sonda em scratchpad): ver `PLANO.md` §3. MCP da conversa = `atelier-conversa`.
- **Núcleo** (`core/src/conversa/`): `acp.rs` (cliente JSON-RPC por stdio), `agentes.rs` (lançar, YOLO, baixar os
  adaptadores para `<dados locais>/atelier/acp`, `ATELIER_ACP` muda a pasta), `banco.rs` (migração 18: `conversas`,
  `conversa_eventos`), `mod.rs` (um ator por conversa aberta: processo do agente, eventos normalizados, fila, troca
  de agente com a transcrição, importação por `session/load`, ferramentas, WebSocket `/api/conversas/{id}/ws`).
- **MCP** (`mcp/src/conversa.rs`, `atelier-mcp conversa <id>`): plano, como_mostrar, mostrar, atualizar, perguntar,
  conversas, ler_conversa, buscar_conversas.
- **Tela** (`src/components/conversa/`): `Conversa.tsx` (rota `{ v: "conversa", id }`), `Botao.tsx` (ao lado do
  terminal, na barra do painel), `OpenUI.tsx`/`openuiLib.ts`/`openuiTema.ts`, `diff.ts`, `conversa.css`.
- Testado no app de teste (`ATELIER_ACP=... bun scripts/teste.mjs <home>` + puppeteer/Firefox): conversa nova com o
  Claude pela tela (tarefas, arquivo, pergunta respondida por clique), diffs abrindo pela lista da direita, gráfico
  OpenUI, troca entre os três, importação do Codex pela tela.
- O Paulo mandou juntar na `master` e publicar: **0.2.40**. O protótipo saiu da árvore (fica no histórico da branch,
  `cc033e1`). Ponto de parada: o Paulo testar a conversa no app instalado.

## 2026-12-14 — atalho do ditado (depois da 0.2.40)
- Pedido do Paulo: atalho de teclado para ditar, sem clicar no microfone. `ditar` em `atalhos.ts` (F9, a pedido dele; primeiro foi Ctrl+M); em
  `Ditado.tsx` um registro de microfones escolhe o que está gravando, senão o da área com o foco (`data-ditado` ou o
  bloco em volta do botão), senão o primeiro visível. Toque alterna; segurar (>0,5 s) grava até soltar. Combinação com
  Ctrl não dispara dentro do terminal. Testado no app de teste (Ctrl+M na caixa da conversa chega ao microfone dela).

## 2026-12-14 — pendências passam para issues do GitHub
- Ideia do Paulo: anotar nos dois computadores levava a pedaços soltos (havia uma pendência não commitada só nesta
  máquina). Agora tudo vira issue em `dunebuddy/atelier`; etiquetas em inglês: `bug`, `enhancement`, `feat`, `investigate` (sem as
  repetidas; `melhoria` virou `enhancement`).
- Criadas: #1 (foco ao voltar ao workspace, `bug`), #2 a #5 (conversa: `@`, editar no lugar, voltar/ramificar,
  conversas na página do documento). O resto das pendências antigas o Paulo deu como resolvido.
- `PENDENCIAS.md` ficou só com o histórico (Feito); regra nova no `CLAUDE.md`.

## 2026-12-14 — Chat no menu do terminal e agente padrão (#6)
- Menu da setinha do terminal ganhou **Chat** no topo (conversa nova do workspace com o agente padrão).
- Configurações → **Conversa**: agente padrão (`preferencias.conversa_agente`, padrão "claude"; o PATCH de
  `/api/preferencias` só aceita as chaves da lista em `mudar_preferencias`, e a nova entrou nela) com a situação de
  cada agente e o Baixar agora. A conversa nova não usa mais o "último escolhido" do localStorage.
- #5 fechada pelo Paulo: a lista de conversas da própria tela já cobre.

## 2026-12-14 — subagentes (#7) e foco ao voltar ao workspace (#1) → 0.2.43
- Gravado o que cada agente manda num caso real (`grava.mjs` na scratchpad): **Claude Code** = ferramenta `Agent`
  (rawInput description/prompt/subagent_type; fim em `_meta.claudeCode.toolResponse` com o texto, tempo, tokens e
  passos), passos de dentro com `_meta.claudeCode.parentToolUseId`, sem texto do subagente em pedaços.
  **Antigravity** (`/boost`, "Boost multi-agent orchestrator") = `invoke_subagent` (Role, TypeName, Prompt), que
  termina no lançamento; nada de passos nem resultado. **Codex** (`multi_agent`) = "Start subagent X" /
  "Complete subagent X" (`rawInput.activityKind`, `agentThreadId`) e ferramentas "wait".
- Núcleo: `subagente()` em `core/src/conversa/mod.rs` normaliza em `sub` (+ `pai` nos passos, `oculta` no que é
  bastidor); fim do turno fecha o que o agente não fecha. Testes `testes_subagentes`.
- Tela: cartão `Subagente`, grupo "N agentes em paralelo", seção Agentes na lateral, faixa no compacto.
- Foco: a conversa só pega o teclado ao aparecer se for a janela ativa (era ela que roubava); `PainelTrabalho`
  guarda o último campo focado (focusin) e devolve ao voltar o workspace, ativando a janela dele. Provado no
  Firefox sem janela: com o código antigo o foco ia para o body; com o novo, volta à caixa do 2º painel.
- Achado: o Claude Code só usa o AskUserQuestion se o cliente declarar `elicitation.form` (não declaramos); o
  ExitPlanMode chega como permissão "Ready to code?" (o YOLO aprova). Viraram issues.

## 2026-12-14 — todas as issues da conversa (#2, #3, #4, #8 a #14) → 0.2.44
- Pedido do Paulo: "pega todas, uma por uma, só para quando tiver feito tudo". O padrão é YOLO + fazer; Planejar
  é opcional.
- #11 desfazer: `core/src/conversa/desfazer.rs` (de trás para frente; trecho ou arquivo inteiro; o que mudou por
  fora fica; diff `incerto` não se desfaz). Eventos ganham `desfeitos`; o agente recebe uma nota na próxima mensagem.
- #9 Planejar: `estado.planejar`, aplicado na próxima mensagem (`aplicar_planejar`: modo `plan`/`…#plan` ou opção
  com valor `plan`, como o `collaboration_mode` do Codex e o `mode` do OpenCode). O pedido de sair do plano
  (ExitPlanMode do Claude, "implement_plan" do Codex) vira cartão "Aprovar o plano" mesmo no YOLO.
- #12: o núcleo avisa a tela (`acao: agente`, sessão `-id`) e a tela reaproveita a carinha/fila dos terminais
  (`agentesDe` em workspaces.ts); bolinha no ícone da aba.
- #13: `outrasOpcoes`; escolhas em `estado.escolhas[agente]`, reaplicadas na sessão nova.
- #14: imagens em `<bancada>/conversas/<id>/imagem-<hash>.<ext>`; evento `imagem` ou `imagens` na ferramenta.
- #10: `elicitation: { form, url }` no initialize; `elicitation/create` vira evento `formulario`
  (`Formulario.tsx`). Os três agentes usam: Claude (AskUserQuestion, campos `question_N` + `_custom`), Codex
  (`request_user_input`, notas `role: user_note`), Antigravity (`ask_question`, `qN` + `_other`).
- #3/#4: `cortar()` tira os eventos (tela e banco) e fecha a sessão; a próxima mensagem abre outra com a
  transcrição. Ramo: `POST /api/conversas/{id}/ramo`.
- #2: `GET /api/conversas/{id}/mencoes?q=`.
- #8: agentes novos em `agentes.rs` (tabela `cli_e_ajuda`, `dica_login`, `pasta_node` com o `node` = Bun).
- Ponto de parada: saiu na **0.2.44**.

## 2026-12-14 (depois da 0.2.44)

- #15: a lista de conversas não tem mais barra de rolagem horizontal (a alça de largura passava da borda).
- #16: ditado no Linux. O WebKitGTK vem com a captura de mídia desligada e nega o microfone; `src-tauri/src/lib.rs`
  (`microfone_linux`) liga e aprova só para a tela do app. Conferido num WebKitGTK 2.54 com página mínima (antes
  NotAllowedError, depois áudio a 16 kHz); falta o Paulo conferir no app instalado.
- #17: Integrações mostram, em cada agente, se está pronto para a conversa, com instalar/atualizar o adaptador ACP.
  O adaptador do Claude passa a gravar `VERSAO`; o baixado antes disso aparece como "antigo" uma vez.
- #18: o "/" cortava nos 8 primeiros (as skills vinham antes dos comandos do Claude Code). Agora todos, com rolagem.
  Voltaram do protótipo os botões @ e / e o rodapé com MCP e pasta. Do protótipo ficaram de fora, por não existirem
  no ACP: gráfico e cartões de números no fio.
- Parada: saiu na **0.2.45**.

## 2026-12-14 (depois da 0.2.45)

- #16 de novo: na 0.2.45 a permissão passou, mas o pedido falhava com "Invalid constraint" (o WebKitGTK do AppImage
  recusa algum ajuste). `src/ditado.ts`: `abrirMicrofone` tenta do mais ajustado ao `audio: true`; sem AudioContext
  a 16 kHz, grava na taxa do sistema e `reamostrar` converte. Não reproduzido aqui (o app desta máquina é o 0.2.30
  e o Paulo usa outra); conferir com ele.
- #19: blocos separados. O núcleo marca `novo_bloco` no primeiro evento do agente depois de uma resposta escondida
  (pergunta/formulário) e no primeiro fora de um turno (subagente em segundo plano). Não testado com um subagente
  em segundo plano de verdade.
- #20: ícone de origem no "/". O núcleo classifica pelos nomes de pasta com SKILL.md (`nomes_de_skills`); as skills
  que vêm dentro do Claude Code (code-review, dataviz...) aparecem como dele. A lista guardada só ganha a origem
  quando o agente liga de novo.
- Parada: saiu na **0.2.46**.

## 2026-12-14 (depois da 0.2.46) — microfone no AppImage
- A causa de verdade do #16: o AppImage não levava plugin nenhum do GStreamer, e o GStreamer empacotado (do Ubuntu
  22.04) procura os do sistema no caminho do Debian. Sem plugin, o WebKit não acha microfone ("Invalid constraint").
  Correção: `bundle.linux.appimage.bundleMediaFramework` e, no CI, `gstreamer1.0-plugins-base/-good/-alsa`.
- Como conferir sem o Paulo: montar o AppImage num contêiner Ubuntu 22.04 (podman; o build vai em `~/.cache`, a
  pasta temporária enche) e rodar com `ATELIER_TESTE_MICROFONE=1` (o resultado sai no `~/atelier/erros.log`). No
  contêiner precisa `dbus-run-session` e `WEBKIT_DISABLE_COMPOSITING_MODE=1`, senão o WebKit trava ao subir.
  Passou em Ubuntu 24.04, Fedora 43 e Arch.
- Parada: saiu na **0.2.47**.

## 2026-12-14 (depois da 0.2.47) — retorno do ditado (#21, #22, #23)
- #21: enquanto grava, um aviso meio transparente no meio da parte de baixo da tela mostra o espectro da voz
  (`AnalyserNode` em `gravar`, `niveis(n)`; `AvisoGravando` em `Ditado.tsx`, num portal).
- #22: `useCampoDitado` + `aoParcial`: o campo fica só de leitura durante o ditado e mostra o texto do streaming
  enquanto sai; no fim entra o texto final. Vale para a conversa, o Comando e a Captura.
- #23: a caixa da conversa cresce até N linhas (Configurações → Conversa, padrão 20; `atelier.conversa.linhas` no
  localStorage), sem passar de 60% da altura da conversa.
- Conferido no Firefox com microfone falso (`media.navigator.streams.fake`). O parcial do streaming não foi
  testado com o modelo de verdade (790 MB).
- Parada: saiu na **0.2.48**.

## 2026-12-14 (depois da 0.2.48) — Nemotron no Linux (#24) e enviar ditando (#25)
- #24: o WebKitGTK 2.54 não tem `navigator.storage` (nem OPFS), nem WebGPU, nem `SharedArrayBuffer`. Sem OPFS, o
  streaming guarda no IndexedDB em pedaços de 32 MB (`armazemIdb` no worker); baixou e carregou no WebKitGTK. Mas no
  processador, numa thread só, leva 6 a 7 s para cada 0,5 s de áudio: sem WebGPU o download fica bloqueado, com o
  motivo na lista de modelos. Rodar o Nemotron fora do WebView (nativo, no núcleo) seria outra conversa.
- #25: Enter ou o botão de enviar no meio do ditado param, transcrevem e mandam (`controle`/`aoEnviar` no
  `BotaoDitado`); vale na conversa, no Comando e na Captura.
- Parada: saiu na **0.2.49**.

## 2026-12-14 (depois da 0.2.49) — Nemotron nativo no núcleo (#26)
- O Nemotron roda no núcleo do app quando a tela não tem WebGPU (o Linux): `core/src/ditado.rs`, porte do
  `src/nemotron.ts` para Rust com o crate `ort` em `load-dynamic`: o onnxruntime oficial da Microsoft (1.32, glibc
  2.28) é baixado junto com o modelo para `<...>/ditado/onnxruntime/<versão>/` e carregado na hora. O pré-compilado do
  crate (`download-binaries`) pedia glibc 2.38 e não ligava no Ubuntu 22.04 do CI. Threads: metade das lógicas, de 2 a 8 (`ATELIER_DITADO_THREADS` muda). O decoder só roda quando sai letra
  nova (o TS rodava a cada quadro).
- API: `/api/ditado/nativo` (situação, DELETE apaga), `/baixar` (curl em thread, progresso pelo tamanho do
  `.parcial`), `/inicio`, `/audio` (f32 LE cru), `/fim`, `/descarregar`. Arquivos em `<dados locais>/atelier/ditado/`
  (`ATELIER_DITADO` muda). A tela (`src/ditado.ts`) escolhe pelo `streamingNativo()` (= sem `navigator.gpu`).
- Medido: nesta máquina, 200–330 ms por pedaço de 560 ms (8 threads), ~230 ms com 4, até 500 ms com 2. A voz do
  espeak-ng não é reconhecida (nem pelo TS): testar com gravação de verdade (`Narsil/asr_dummy` 1.flac). De ponta a
  ponta no WebKitGTK 2.54: baixou pela API (o onnxruntime junto), carregou em 2 s, o parcial saiu enquanto o
  áudio chegava (250–390 ms por pedaço, servidor de teste em debug).
- Exemplo para medir: `cargo run --release -p atelier-core --example nemotron -- <pasta> <audio.f32>`.
- Parada: saiu na **0.2.50** (gerada com o ok do Paulo antes de ele dormir; o computador foi desligado com o CI rodando).

### Para explicar ao Paulo (ele vai perguntar "por quê" no dia seguinte)
Em palavras simples, a história do Nemotron no Linux (2026-12-14, à noite):
1. **O erro do download** ("navigator.storage.getDirectory"): o Nemotron guardava o modelo num "disco privado do
   navegador" (OPFS). A tela do app no Linux é o WebKitGTK, o navegador do GNOME, que não tem isso. O Parakeet
   guarda em outro lugar (IndexedDB), que o WebKitGTK tem; por isso o Parakeet baixava e o Nemotron não. A 0.2.49
   passou o Nemotron a guardar no IndexedDB quando o OPFS não existe.
2. **Por que mesmo baixado não dava para usar**: o Nemotron foi feito para rodar na placa de vídeo (WebGPU), e o
   WebKitGTK também não tem WebGPU nem deixa usar mais de um núcleo do processador. Medido aqui: 6 a 7 s para cada
   meio segundo de fala (13 vezes mais lento que falar). O aviso "WebGPU não suportado" que o Paulo viu era isso: a
   placa falhava e ele caía para o processador. Por isso a 0.2.49 bloqueou o download no Linux, com o motivo.
3. **A solução (0.2.50, #26)**: rodar o Nemotron fora da tela, no núcleo do app (Rust), com o onnxruntime de
   verdade, usando vários núcleos. A tela só manda o áudio e recebe o texto. Medido: 200 a 400 ms por meio segundo de
   fala (rápido o bastante; com 2 núcleos fica no limite). Testado de ponta a ponta no mesmo WebKitGTK do app, com
   uma gravação de voz real (em inglês: a voz sintética do espeak não é reconhecida nem pelo código antigo).
4. **O tropeço no caminho**: a primeira versão colava o onnxruntime dentro do app, mas o pré-compilado do crate só
   funciona em Linux novo (glibc 2.38); o app é montado num Ubuntu 22.04 (para rodar em qualquer distro) e não
   compilou lá. Troquei para o onnxruntime oficial da Microsoft (feito para Linux antigo, glibc 2.28), que o app
   baixa junto com o modelo (~35 MB a mais no download) e carrega na hora. Conferido: compila no Windows e no
   Ubuntu 22.04.
5. **O que o Paulo faz**: atualizar para a 0.2.50, Configurações → Ditado → Baixar o Nemotron (agora o núcleo baixa,
   ~825 MB com o onnxruntime), escolher e ditar. O texto aparece no campo enquanto fala.
6. **O que não foi testado**: português falado de verdade (só a gravação em inglês) e o AppImage da 0.2.50 em
   si (o CI monta; o teste foi com o servidor de teste no mesmo WebKitGTK). No Windows nada muda (lá tem WebGPU).
