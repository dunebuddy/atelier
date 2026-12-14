# atelier — sistema pessoal de gestão do Paulo (com MCP para o Claude)

Este diretório é o **projeto do atelier**: um app desktop pessoal, tipo um "Notion" sob medida, para o Paulo gerenciar
frentes de trabalho, dívidas, pendências, desejos, notas e links, com **gerenciamento visual** para ele e **controle
total para o Claude via MCP**. Ele nasceu numa conversa de 2026-10-30, no posto de trabalho (`daily-work`).

**Leia antes de qualquer coisa:**
1. [`docs/CONTEXTO.md`](docs/CONTEXTO.md) (a versão completa, com o que é da empresa, está em `privado/`, só nesta
   máquina e fora do git; o repositório é público) — de onde veio, as dores, os pedidos do Paulo **nas palavras dele** e as
   decisões já tomadas.
2. [`docs/REQUISITOS.md`](docs/REQUISITOS.md) — o MVP: modelo, telas, MCP/API, controle da tela, empacotamento,
   e o que fica para depois.

## Como trabalhar aqui

- **Modo vibe-code**, pedido do Paulo: ele **não** quer acompanhar a engenharia passo a passo. Ele diz o que
  precisa e o Claude constrói, decide os detalhes técnicos com bom senso e mostra o resultado funcionando. Perguntar
  só o que muda o produto (o que ele vê ou usa), não detalhe de implementação.
- **Entregar em fatias que rodam.** Cada fatia termina com o app abrindo e a funcionalidade nova usável. Melhor uma
  coisa pequena funcionando do que muita coisa pela metade.
- O Paulo vai **moldando o sistema com o uso**. O modelo de dados tem de aceitar mudança (campos novos, tipos novos)
  sem dor: migrations versionadas desde o primeiro dia.
- **Idioma:** português (interface, mensagens, docs, commits). Identificadores de código podem ser em inglês.
- **Vocabulário (desde a 0.2.1):** a entidade central se chama **documento** em tudo o que o usuário lê (tela,
  mensagens, MCP). No código, no banco (tabela `itens`, rota `{ v: "item" }`, `/api/itens`) e na pasta do disco
  (`<bancada>/itens/`) continua **item**, de propósito: renomear isso não muda nada para o Paulo e quebraria dados.
  As ferramentas do MCP se chamam `*_documento`; os nomes antigos (`ler_item`...) ainda são aceitos.
- **Máquinas:** desde dez/2026 o Paulo usa **Linux** (Fedora 45 KDE em casa; a do trabalho também é Linux), com bash.
  O app ainda roda no Windows 11 (instalador), que continua alvo. No Fedora: Rust/Cargo, git e o Bun em `~/.bun/bin`;
  sem Node. O `gh` está instalado e autenticado (conta `dunebuddy`) desde 2026-12-13.

## Regras duras (valem aqui como no resto da máquina)

- **Commits:** o autor é **sempre e só o Paulo**. **Nunca** acrescentar `Co-Authored-By`, `Generated-by` ou qualquer
  menção ao Claude na mensagem, nem em descrição de PR. A mensagem descreve só a mudança, objetiva. Mostrar a
  mensagem ao Paulo antes de commitar.
- **Repositório:** `dunebuddy/atelier` é **público** desde 2026-10-31 (para as releases e a atualização automática).
  Nada da empresa entra nele: contexto de trabalho vai para `privado/` (fora do git). Antes era privado, com o ok
  dele antes de criar. Nesta máquina o git não tem credencial do GitHub: para push, usar
  `git -c credential.helper= -c "credential.helper=!gh auth git-credential" push`, ou pedir ao Paulo para rodar
  `gh auth setup-git` uma vez.
- **Dado do Paulo não vai para o Git.** O banco (`*.db`), anexos e exports ficam fora do repo (`.gitignore` desde o
  primeiro commit). O conteúdo de trabalho tem dados da empresa onde ele trabalha: nomes de
  pessoas, hosts internos, IDs de conta. O código é público para ele; o dado não.
- **Segredos:** nada de token ou senha no código. Se o app precisar de credencial, ela vai num arquivo fora do repo.

## Estado

- 2026-10-30: pasta criada com o contexto e os requisitos. **Nenhum código ainda.** Próximo passo: o primeiro Claude
  aberto aqui monta o esqueleto (Tauri + SQLite + servidor HTTP/MCP embutido) e a primeira fatia (item + tabela +
  página com markdown + MCP de leitura e escrita).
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
  GitHub não entende; ele fecha a issue ao entrar na `master`). O
  [`docs/PENDENCIAS.md`](docs/PENDENCIAS.md) guarda o histórico do que saiu em cada versão (seção Feito); as
  pendências abertas antigas ainda estão lá até passarem para issues. Commit e push sem tag, à vontade; tag
  (versão) só com o ok dele.
- Mantenha um registro curto em `docs/SESSOES.md` (o que foi feito, o que ficou, ponto de parada), para o próximo
  Claude retomar.
