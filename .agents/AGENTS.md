# Diretrizes para agentes de IA — atelier

> Fonte da verdade deste repositório para qualquer agente de IA (Claude, Codex,
> OpenCode, Gemini, Pi…). Todo arquivo por agente na raiz do repo — `AGENTS.md`,
> `CLAUDE.md`, `GEMINI.md` — é apenas um ponteiro para cá.

## Regra de ouro (a pasta `.agents/` prevalece)

A pasta `.agents/` é a fonte da verdade. Se o código existente conflitar com o
que está documentado aqui, prevalece o padrão documentado — avise o usuário
antes de divergir.

## Authoring rule — como estender isto (todo agente DEVE seguir)

Esta pasta `.agents/` é a **fonte única da verdade para qualquer agente de IA** —
não uma cópia de referência. Ao adicionar ou mudar instruções de agente, mantenha
a verdade aqui:

- **Nova diretriz / convenção / regra** → adicione **neste arquivo**
  (`.agents/AGENTS.md`). **Não** coloque em `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`
  nem em outro arquivo específico de agente — eles são ponteiros, não conteúdo.
- **Nova skill / comando** → escreva a lógica real e agnóstica de agente em
  **`.agents/skills/<nome>/SKILL.md`** (executáveis compartilhados vão em
  `.agents/skills/scripts/`). Depois crie um **stub fino** no entrypoint nativo
  de cada agente que apenas redireciona para cá.
- **Nunca** duplique instruções reais ou lógica de skill num ponteiro ou stub.
  Se um arquivo de agente começar a segurar regra de verdade, mova para cá e
  deixe só o ponteiro.
- Arquivos commitados seguem o idioma do repositório (**português — pt-BR**),
  mesmo ao conversar em outro idioma.

### Onde cada agente realmente procura

Os agentes descobrem instruções **pelo nome do arquivo**, não pela pasta — nenhum
deles lê `.agents/AGENTS.md` sozinho. É por isso que existem os ponteiros na raiz.
Mantenha esta tabela atualizada ao ligar um agente novo:

| Agente | Ponteiro de instruções (raiz) | Stub de skill / comando |
|---|---|---|
| Pi | `AGENTS.md` | `.agents/skills/<nome>/SKILL.md` (descoberta direta) |
| Codex CLI | `AGENTS.md` | `.codex/skills/<nome>/SKILL.md` |
| OpenCode | `AGENTS.md` | `.opencode/skills/<nome>/SKILL.md` |
| Claude Code | `CLAUDE.md` | `.claude/commands/<nome>.md` (manter o frontmatter — `description`, `argument-hint`, `allowed-tools` — para registrar o slash command) |
| Gemini CLI | `GEMINI.md` | — |
| Cursor | `.cursor/rules/agents.mdc` (`alwaysApply: true`) | — |
| GitHub Copilot | `.github/copilot-instructions.md` | — |

Pi, Codex e OpenCode descobrem `AGENTS.md` na raiz; a busca do OpenCode olha
**apenas** esse nome, então um `CLAUDE.md` sozinho deixa Pi, Codex e OpenCode sem
contexto nenhum do projeto.

---

# atelier — sistema pessoal de gestão do Paulo (com MCP para agentes)

Este diretório é o **projeto do atelier**: um app desktop pessoal, tipo um "Notion" sob medida, para o Paulo gerenciar
frentes de trabalho, dívidas, pendências, desejos, notas e links, com **gerenciamento visual** para ele e **controle
total para agentes via MCP**. Ele nasceu numa conversa de 2026-10-30, no posto de trabalho (`daily-work`).

**Leia antes de qualquer coisa:**
1. [`docs/CONTEXTO.md`](../docs/CONTEXTO.md) (a versão completa, com o que é da empresa, está em `privado/`, fora
   do git e só no computador em que foi escrita; o repositório é público) — de onde veio, as dores, os pedidos do
   Paulo **nas palavras dele** e as decisões já tomadas.
2. [`docs/REQUISITOS.md`](../docs/REQUISITOS.md) — o MVP: modelo, telas, MCP/API, controle da tela, empacotamento,
   e o que fica para depois.

## Como trabalhar aqui

- **Modo vibe-code**, pedido do Paulo: ele **não** quer acompanhar a engenharia passo a passo. Ele diz o que
  precisa e o agente constrói, decide os detalhes técnicos com bom senso e mostra o resultado funcionando. Perguntar
  só o que muda o produto (o que ele vê ou usa), não detalhe de implementação.
- **Entregar em fatias que rodam.** Cada fatia termina com o app abrindo e a funcionalidade nova usável. Melhor uma
  coisa pequena funcionando do que muita coisa pela metade.
- O Paulo vai **moldando o sistema com o uso**. O modelo de dados tem de aceitar mudança (campos novos, tipos novos)
  sem dor: migrations versionadas desde o primeiro dia.
- **Idioma:** português (interface, mensagens, docs, commits). Identificadores de código podem ser em inglês.
- **Vocabulário (desde a 0.2.1):** a entidade central se chama **documento** em tudo o que o usuário lê (tela,
  mensagens, MCP). No código, no banco (tabela `itens`, rota `{ v: "item" }`, `/api/itens`) e na pasta do disco
  (`<workspace>/itens/`) continua **item**, de propósito: renomear isso não muda nada para o Paulo e quebraria dados.
  As ferramentas do MCP se chamam `*_documento`; os nomes antigos (`ler_item`...) ainda são aceitos.
- **Máquinas:** o Paulo trabalha no atelier em **três computadores**, no que estiver à mão. Não suponha sistema,
  distribuição, shell, usuário nem caminho: confira. O app tem de funcionar no Linux e no Windows 11. Precisa de git, `gh` autenticado (conta `dunebuddy`), Rust e Bun.

## Padrão de nomes

| O quê | Padrão | Exemplo |
|---|---|---|
| Componente React (`.tsx` cuja exportação principal é um componente) | PascalCase | `VistaDiff.tsx` |
| Demais módulos `.ts`/`.tsx` (funções, hooks, tipos, estado) | camelCase | `diff.ts`, `useTema.ts`, `menuContexto.tsx` |
| CSS | camelCase | `editorMarkdown.css` |
| Pastas em `src/` | minúsculas, sem hífen nem sublinhado | `desempenho/` |
| Rust | snake_case | `mcp_login.rs` |
| `scripts/` | kebab-case | `teste-nomes.mjs` |

Nomes em português, como já é no projeto. **Regra principal:** dois arquivos nunca podem ter o mesmo nome a menos da
maiúscula, nem com extensões diferentes (`Diff.tsx` com `diff.ts` quebrou o build no Windows duas vezes).

A conferência automática roda em `node scripts/conferir-nomes.mjs` e no gancho `.githooks/pre-push` (instalado via
`bun install` pelo script `prepare`), além do workflow de testes no CI.

### Vocabulário (v0.8.0, issue #138): Workspace fora, Bancada dentro

Na v0.8.0 os dois nomes se inverteram em relação à v0.7.x. **Em tudo o que o Paulo lê** (tela, mensagens, MCP, docs) e no
código novo vale:

- **Workspace** = o contêiner de fora: a pasta com o banco, o cofre e os documentos (antes "bancada"). Ferramentas MCP
  `workspaces`, `trocar_workspace`, `criar_workspace`; link `atelier://workspace/<nome>`; variável `ATELIER_WORKSPACE`;
  novos nascem em `~/atelier/workspaces/`.
- **Bancada** = a mesa interna de abas de um documento ou do workspace (antes "workspace"). `tela` com `acao: "bancada"`,
  `fechar_bancada`, `renomear_bancada`.
- **Pasta de trabalho** = a pasta de arquivos de um documento ou conversa (`insumos/`, `artefatos/`, `rascunho/`). É um
  terceiro sentido, que **não** é nem workspace nem bancada: no Companion, `tem_workspace`/`listar_workspace` do fio e
  `temPastaTrabalho`/`EntradaPastaTrabalho` no Kotlin falam disso. Na tela: "Pasta de trabalho" ou "Arquivos".
- Os nomes antigos continuam **aceitos na entrada** (`ATELIER_BANCADA`, `?bancada=`, `x-atelier-bancada`,
  `atelier://bancada/<nome>`, a chave `bancada` no `config.toml`, `tela` com `acao: "workspace"` / `"fechar_workspace"` /
  `"renomear_workspace"`, que seguem como alias da mesa interna) e devem avisar o novo nome; nunca são gerados por padrão.
- **Exceção, as ferramentas MCP de contêiner:** `bancadas`, `trocar_bancada` e `criar_bancada` **não** são mais executadas nem
  publicadas no `tools/list`. Chamadas a elas devolvem um erro instrutivo (`isError: true`) que aponta `workspaces` /
  `trocar_workspace` / `criar_workspace` (contêiner) e `tela` com `acao: "bancada"` (mesa de abas): na troca de significado,
  executar em silêncio o nome antigo abriria ou criaria a coisa errada. O mesmo vale para `acao: "terminal"` com
  `bancada: true` (agora `raiz: true`).
- Texto histórico (`docs/SESSOES.md`, citações do Paulo) não se reescreve: nota curta de vocabulário no topo.

### Vocabulário congelado (o que continua com o nome da v0.7.5)

O que já está no fio entre máquinas, no disco (`config.toml`, `sync_meta`, caminhos `@bancada/...`) e no chaveiro do
sistema mantém os nomes da v0.7.5: PCs e celulares antigos precisam continuar se entendendo. Neles, "bancada" significa
**Workspace**. Regras:

- Lista do fio v1 (não renomear): escopo `bancada:<uuid>`, `K_bancada`, `bancada_id`, `bancadas_solicitadas`,
  `bancadas_autorizadas`, `tem_workspace`, `listar_workspace`, erro `bancada_nao_autorizada`, `companion_hello`, blobs
  `identidade.bin` e `estado_pareado.bin` (o nome entra como AAD), rótulos `atelier_transporte_wrap_v1`,
  `atelier_permissao_p256_v1`, `atelier-permissao-v2\0`, e as `SharedPreferences` do Companion (`aparencia`,
  `plataforma`, `alertas_cursor`). O Librarian valida os prefixos `bancada:`, `cofre:` e `canal:` e não muda.
- Literal de formato/fio/chaveiro mora só em `contratos_v1.rs` (`rede-protocolo/src/rede/` e `core/src/`); o resto
  do código usa a constante. Mudar um valor exige migração explícita. No Kotlin do Companion, as chaves JSON ficam em
  `QuadrosRpc.kt` com comentário de "contrato v1 congelado".
- Todo campo ou variante serde com `bancada`/`workspace` no nome, nos arquivos de contrato, leva
  `#[serde(rename = "...")]` explícito, e o valor tem de ser um nome de fio que já existia na v0.7.5 (tabela
  `NOMES_FIO_V075` em `scripts/conferir-vocabulario.mjs`, gerada com `--gerar-v075` a partir da tag; não vale string
  qualquer). Campo `#[serde(skip)]` não vai para o fio e fica de fora. `#[cfg(test)]` é ignorado só no bloco dele. No `config.toml` a gravação usa sempre a chave antiga e a leitura aceita as
  duas (`alias`).
- `node scripts/conferir-vocabulario.mjs` (pre-push e CI) confere as duas regras; `core/tests/kat_compat_v075.rs`
  guarda os bytes da v0.7.5 como literais (gerados pela tag v0.7.5, nunca pelo código atual).
- Workspaces novos nascem em `~/atelier/workspaces/`; os de `~/atelier/bancadas/` ficam onde estão e abrem pelo
  caminho do `config.toml`. Pasta nova passa por `workspace::proximo_caminho_livre_em`, que confere as duas raízes.

## Trabalhar de qualquer computador

Nada do que o próximo computador precisa pode ficar só neste. O workspace do atelier é local (a sincronização é a
issue #27): serve para abrir o agente e conversar, não para guardar.

- **Ao começar:** `git fetch`, `git status` e `git pull --ff-only` (com mudança local ou branch divergente, pare e
  mostre ao Paulo), depois `gh issue list -R dunebuddy/atelier`. Se a issue já está em andamento, leia os comentários.
- **Pendência, bug, ideia, plano:** issue. Nunca em arquivo do repositório, documento da bancada ou memória do agente.
- **Decisão ou regra que vale para sempre:** neste arquivo ou em `docs/`.
- **Ao parar no meio:** commit numa branch `issue-N-assunto`, push (com o ok dele) e um comentário na issue com o que
  foi feito, o que falta, como testar e o nome da branch. Trabalho sem push é trabalho preso na máquina: avise.
- **Pedidos anotados pelo `nao_consigo`** ficam em `~/atelier/pedidos-ao-atelier.md` de cada máquina. O Paulo manda cada
  um como issue pela própria tela (clique no aviso, ou no botão de pedidos do Comando), depois de conferir o texto. Não
  mande por ele.

## Regras duras (valem aqui como no resto da máquina)

- **Commits:** o autor é **sempre e só o Paulo**. **Nunca** acrescentar `Co-Authored-By`, `Generated-by` ou qualquer
  menção a agente na mensagem, nem em descrição de PR. A mensagem descreve só a mudança, objetiva. Mostrar a
  mensagem ao Paulo antes de commitar.
- **Ganchos do Git:** **nunca usar `--no-verify`**. O gancho `.githooks/pre-push` confere nomes e tipos antes do push;
  se falhar, corrija a causa em vez de pular a verificação.
- **Repositório:** `dunebuddy/atelier` é **público** desde 2026-10-31 (para as releases e a atualização automática).
  Nada da empresa entra nele: contexto de trabalho vai para `privado/` (fora do git). Antes era privado, com o ok
  dele antes de criar. Se o push pedir senha, rodar `gh auth setup-git` uma vez naquele computador.
- **Dado do Paulo não vai para o Git.** O banco (`*.db`), anexos e exports ficam fora do repo (`.gitignore` desde o
  primeiro commit). O conteúdo de trabalho tem dados da empresa onde ele trabalha: nomes de
  pessoas, hosts internos, IDs de conta. O código é público para ele; o dado não.
- **Segredos:** nada de token ou senha no código. Se o app precisar de credencial, ela vai num arquivo fora do repo.

## Estado

- **Desde a 0.1.3 o Paulo usa o atelier no dia a dia.** Desde 2026-12-14, todo pedido, bug ou ideia vira uma
  **issue no GitHub** (`gh issue create -R dunebuddy/atelier`), qualquer que seja a máquina de onde ele falou: a
  lista fica num lugar só. Etiquetas em inglês: `bug` (não funciona como deveria), `enhancement`
  (melhora uma funcionalidade que já existe), `feat` (funcionalidade nova) e `investigate` (olhar de perto antes de
  decidir: confirmar se ainda acontece, achar a causa); as outras padrão do GitHub (`documentation`, `question`,
  `wontfix`...) valem como sempre.
  Título curto do que muda; no corpo, o que acontece, o que deve acontecer (com as palavras dele quando ajudar) e
  uma pista de onde mexer. **O repositório é público: issue sem nada da empresa** (nomes, hosts, contas); o detalhe
  sensível fica em `privado/`. Antes de criar, `gh issue list` para não repetir. Cada versão é montada escolhendo
  issues com ele; o commit que resolve termina com `Closes #N` (tem de ser a palavra em inglês: "Fecha" o
  GitHub não entende; ele fecha a issue ao entrar na `master`). O que saiu em
  cada versão está nas issues fechadas, nas releases e no git. Push e tag (versão) só com o
  ok dele. A ordem da versão é: atualizar Rust, Bun e Node (se mudou, rodar os testes e o `tsc` antes do commit), commit, push da `master`, esperar o workflow "testes" daquele commit passar
  (`gh run watch`) e só então criar e subir a tag; se falhar, consertar em novo commit, sem tag.
- **Número da versão:** o projeto segue o versionamento semântico.
  - **Minor (0.3.0, 0.4.0...):** uma capacidade nova grande, que muda como o Paulo usa o atelier (ex.: o Chat, o
    orquestrador, o ditado no app). A revisão volta a zero.
  - **Revisão (0.3.1, 0.3.2...):** correções e ajustes pequenos.
  - **1.0:** quando o Paulo passar uma semana usando sem achar nada que precise arrumar na hora. Hoje, a edição de
    arquivos (Markdown à mão) ainda impede.
- [`docs/SESSOES.md`](../docs/SESSOES.md) é arquivo: o diário técnico até a 0.2.50, bom para procurar o porquê de uma
  solução. Não acrescente nada lá; o registro do trabalho agora fica na issue e no commit.
