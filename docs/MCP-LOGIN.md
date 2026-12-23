# Login (OAuth) dos MCP de terceiros pelo atelier

Estudo da [issue #105](https://github.com/dunebuddy/atelier/issues/105), feito em 2026-12-17. **Nada foi
implementado.** Agentes mudam isso com frequência: antes de construir, conferir de novo.

Marcas usadas: **[testado]** rodado nesta máquina Linux contra um MCP de mentira com OAuth, em pastas isoladas, sem
conta nem token de verdade; **[código]** lido no código-fonte; **[doc]** documentação oficial; **[não confirmado]**.
No Windows nada foi testado.

Versões testadas: Claude Code 2.1.351 com `claude-agent-acp` 0.117.1, Codex 0.174.0 com `codex-acp` 2.14.1 (as versões
de adaptador que o atelier fixa) e OpenCode 1.18.18. No teste o Codex guardou em arquivo (`file`), não no chaveiro, e
nenhum navegador abriu de verdade.

## Resumo

- **Metade já existe.** Os adaptadores do Claude Code e do Codex que o atelier usa pedem o login de um MCP pelo ACP
  (um endereço para abrir no navegador), e o atelier já declara que aceita isso e já mostra o cartão. Falta acabamento
  e um lugar para ver o estado e clicar em "Entrar".
- **Recomendação:** em duas fatias de tela em cima do login **do próprio agente** (rápido, sem o atelier tocar em
  token) e, se o Paulo quiser o token no cofre e um login só para todos os agentes, uma terceira em que o **atelier é
  dono do login** e entrega o MCP aos agentes como uma **ponte local** (não como cabeçalho).
- **Limite da primeira parte:** o token fica onde cada agente guarda, não no cofre do atelier. No Linux e no Windows,
  vários guardam em arquivo de texto protegido só pela permissão do usuário.

## 1. O que cada agente faz

| Agente | Onde fica o token do MCP | Renova sozinho | Aceita token de fora | Login pelo atelier hoje |
|---|---|---|---|---|
| Claude Code | macOS: Keychain. Linux e Windows: `~/.claude/.credentials.json` (ou `CLAUDE_CONFIG_DIR`) | Sim **[testado]** | `headers`, `headersHelper`; cabeçalho pelo ACP **[testado]** | **Sim, pelo ACP** **[testado]** |
| Codex | Chaveiro do sistema; reserva em `~/.codex/.credentials.json`. No Windows, arquivo cifrado com a chave no Credential Manager | Sim **[testado]** | `bearer_token_env_var`, `http_headers`, `env_http_headers`, `http_headers_helper`; cabeçalho pelo ACP **[testado]** | **Sim, com `/mcp reconnect`** **[testado]** |
| OpenCode | `~/.local/share/opencode/mcp-auth.json` (0600) | Sim **[doc]** | `headers`, `oauth: false`; cabeçalho pelo ACP **[código]** | Não; só pela linha de comando |
| Gemini CLI | `~/.gemini/mcp-oauth-tokens.json` (0600); chaveiro ou arquivo cifrado só com `GEMINI_FORCE_ENCRYPTED_FILE_STORAGE=true` | Sim **[código]** | `headers`; cabeçalho pelo ACP **[código]** | Não; só no terminal (`/mcp auth <nome>`) |
| Antigravity | `~/.gemini/antigravity/mcp_oauth_tokens.json` **[doc]** | Sim **[doc]** | `headers`; MCP do cliente em http e stdio | Nada documentado no ACP **[não confirmado]**; só no terminal (`/mcp`) |
| Kiro | Não documentado **[não confirmado]** | Parece que sim **[doc, indireto]** | `headers` | O ACP avisa com um método próprio, que o atelier ignora |
| GitHub Copilot | Chaveiro do sistema; reserva em `~/.copilot/mcp-oauth-config/` | Sim, depois de correção recente no modo ACP | `headers` | O próprio CLI abre o navegador **[não confirmado aqui]** |
| pi | `~/.pi/agent/mcp-auth.json` (0600), só no pi novo | Sim **[doc]** | `headers` | Não; o `pi-acp` ignora os MCP passados |

### Claude Code

- Guarda na chave `mcpOAuth` do arquivo de credenciais, com `accessToken`, `refreshToken`, `expiresAt`, `clientId`,
  `issuer` e `serverUrl`, identificado por nome + resumo da configuração **[testado]**. Arquivo 0600 no Linux; no
  Windows herda a permissão da pasta do usuário ([autenticação](https://code.claude.com/docs/en/authentication),
  [MCP](https://code.claude.com/docs/en/mcp)).
- **Pelo ACP:** para cada MCP que o atelier passa e que responde "precisa entrar", o adaptador manda
  `elicitation/create` no modo `url`; o Claude Code abre o retorno em `localhost`; ao concluir, manda
  `elicitation/complete` e o MCP conecta na mesma sessão
  ([`mcp-oauth.ts` na 0.117.1](https://github.com/agentclientprotocol/claude-agent-acp/blob/v0.117.1/src/mcp-oauth.ts))
  **[testado]**.
- Para MCP **configurado no próprio Claude Code**, o pedido não sai na abertura: sai depois de `/mcp reconnect <nome>`
  na conversa **[testado]**.
- O login feito no `claude` do terminal vale para a conversa do atelier: é o mesmo executável e a mesma pasta. O teste
  confirmou o sentido inverso (login pela conversa apareceu conectado no `claude mcp list`).
- Por fora da conversa: `claude mcp list` (estado), `claude mcp login <nome>` e `logout`. O `login` **exige um
  terminal** (sem ele sai com erro); dentro de um pseudoterminal funcionou **[testado]**.

### Codex

- Modo `mcp_oauth_credentials_store`: `auto` (padrão: chaveiro, com o arquivo de reserva), `keyring`, `file` ou
  `disabled` ("credenciais fornecidas pelo hospedeiro")
  ([`types.rs`](https://github.com/openai/codex/blob/cca07d7/codex-rs/config/src/types.rs),
  [`oauth.rs`](https://github.com/openai/codex/blob/cca07d7/codex-rs/rmcp-client/src/oauth.rs),
  [doc](https://learn.chatgpt.com/docs/extend/mcp)).
- **Pelo ACP (codex-acp 2.14.1):** o pedido por `url` sai sozinho só quando um token que já existia **precisa ser
  refeito**. No **primeiro** login o MCP falha com "not logged in"; `/mcp reconnect` na conversa é o que abre o
  pedido ([`McpSessionStartup.ts`](https://github.com/agentclientprotocol/codex-acp/blob/v2.14.1/src/mcp/McpSessionStartup.ts),
  [`McpServerSignIn.ts`](https://github.com/agentclientprotocol/codex-acp/blob/v2.14.1/src/mcp/McpServerSignIn.ts))
  **[código; o primeiro login, testado]**. Essa falha só chega ao cliente para os servidores que **ele** passa em
  `mcpServers`; dos que estão na configuração do Codex, a conversa não fica sabendo. Por isso o atelier consulta o
  `codex mcp list --json` ao abrir a sessão.
- Por fora: `codex mcp list --json` traz `auth_status` (`not_logged_in`, `o_auth`...), e `codex mcp login <nome>`
  funciona **sem terminal** **[testado]**. Cuidado: `codex mcp add` de um servidor com OAuth já começa o login e fica
  esperando.

### OpenCode

- [`mcp/auth.ts` na 1.18.18](https://github.com/sst/opencode/blob/v1.18.18/packages/opencode/src/mcp/auth.ts);
  [doc](https://opencode.ai/docs/mcp-servers/).
- `opencode mcp list` mostra "needs authentication" e `opencode mcp auth <nome>` funciona sem terminal
  **[testado]**.
- No ACP, os MCP do cliente são registrados com os cabeçalhos, mas não há pedido de login
  ([`acp/service.ts`](https://github.com/sst/opencode/blob/v1.18.18/packages/opencode/src/acp/service.ts))
  **[código]**.

### Gemini CLI

- [`oauth-token-storage.ts`](https://github.com/google-gemini/gemini-cli/blob/34a994f/packages/core/src/mcp/oauth-token-storage.ts),
  [`storage.ts`](https://github.com/google-gemini/gemini-cli/blob/34a994f/packages/core/src/config/storage.ts).
- No ACP não existe `/mcp`; os MCP do cliente entram com os cabeçalhos
  ([`acpSessionManager.ts`](https://github.com/google-gemini/gemini-cli/blob/34a994f/packages/cli/src/acp/acpSessionManager.ts)).
- Risco: com `oauth.enabled` na config, o login automático pergunta "continuar?" pela entrada/saída padrão quando não
  há terminal ([`authConsent.ts`](https://github.com/google-gemini/gemini-cli/blob/34a994f/packages/core/src/utils/authConsent.ts)),
  que no ACP é o canal do protocolo. **[não testado]**
- Contas gratuitas e Google AI migraram para o Antigravity em 2026; vale pouco investir aqui.

### Antigravity

- [Doc de MCP](https://antigravity.google/docs/mcp): token em arquivo, renovação automática, login por `/mcp` colando o
  código. `agy mcp` não tem subcomando de login (conferido na 1.5.32).
- A [doc do `agy acp`](https://antigravity.google/docs/cli/acp) não fala de login de MCP; o programa é fechado.
  Falta testar se ele usa na conversa o token obtido no terminal e se pede login por `url`.

### Kiro, Copilot e pi

- **Kiro:** no ACP atual manda `_kiro.dev/mcp/oauth_request` com o endereço
  ([doc](https://kiro.dev/docs/cli/acp/)). Na V3 isso vira `_kiro/mcp/status`, `_kiro/mcp/resetServer` e
  `_kiro/openExternalUrl` ([migração](https://kiro.dev/docs/cli/v3/acp-migration/)).
- **Copilot:** [pasta de configuração](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-config-dir-reference).
  Houve defeitos no modo ACP, já fechados
  ([#4994](https://github.com/github/copilot-cli/issues/4994), [#5229](https://github.com/github/copilot-cli/issues/5229)).
- **pi:** o [`pi-acp`](https://github.com/svkozak/pi-acp/blob/47dacdf/README.md) aceita e **ignora** `mcpServers`. A
  0.84.2 (a desta máquina) não tem MCP; a 1.x tem [MCP próprio](https://pi.dev/docs/latest/mcp), com
  `pi mcp login <nome>`.

### O que o ACP prevê

- `authenticate` é só para o login **do agente**. Não há método de login de MCP.
- O que serve é a [elicitation por `url`](https://agentclientprotocol.com/protocol/v1/elicitation): o agente manda o
  endereço, o cliente mostra o endereço inteiro, pede consentimento, abre; `accept` só quer dizer "abri", e
  `elicitation/complete` avisa que terminou. O token não passa pelo ACP.

## 2. O atelier hoje

- Passa em `mcpServers` só o `atelier-conversa`, em stdio (`servidores_mcp()` em `core/src/conversa/mod.rs`). Tarefas
  da equipe não recebem nenhum. Os MCP de terceiros vêm da configuração de cada agente.
- Já anuncia `elicitation.url` (`core/src/conversa/acp.rs`) e mostra o cartão "Abrir no navegador / Pronto / Recusar"
  (`src/components/conversa/Formulario.tsx`). **Então um login pedido pelo Claude ou pelo Codex já aparece na
  conversa.** Não vi isso rodando dentro do app.
- Lacunas encontradas:
  - `elicitation/complete` é descartado (`Entrada::Aviso` que não é `session/update`): o cartão não se resolve sozinho.
  - O título vem em inglês ("Authenticate with MCP server ...").
  - `/mcp reconnect` só é entendido como comando se for o texto inteiro; quando o atelier cola o histórico ou uma nota
    `[atelier]` na frente, deixa de ser. Um botão teria de mandá-lo cru.
  - Tarefas da equipe recusam qualquer elicitation: só usam logins já feitos.
  - Adaptador baixado antigo pode não ter o recurso (o do Claude desta máquina é de antes de o atelier anotar a
    versão): a tela já oferece atualizar.

### O atelier pode ser o dono do login?

Pode. Faria o fluxo da [especificação de autorização do MCP](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization):
descobrir o servidor de autorização, registrar o cliente (documento de metadados, pré-registrado ou registro dinâmico,
este já marcado como obsoleto), PKCE S256, retorno em `127.0.0.1` numa porta livre, conferir `state` e `iss`, mandar
`resource`, guardar e renovar. O [SDK oficial em Rust](https://github.com/modelcontextprotocol/rust-sdk) (`rmcp`, o
que o Codex usa) cobre isso. Há dois jeitos de entregar ao agente:

| | Cabeçalho em `mcpServers` | Ponte local (`atelier-mcp ponte <nome>`, stdio) |
|---|---|---|
| Token sai do atelier | Sim: vai para o processo do agente | Não |
| Vence no meio da sessão | O MCP passa a dar 401 e o Claude não tenta outro login **[testado]**; só reiniciando | O atelier renova, o agente nem percebe |
| Serve para quais | Agentes com `mcpCapabilities.http` | Todos que aceitam MCP do cliente (stdio é obrigatório no ACP); o pi fica de fora |
| Trabalho | Pequeno | Maior: repassar o Streamable HTTP (SSE, sessão, avisos do servidor) |

**A ponte é o jeito certo.** A alternativa de gravar o token no arquivo de cada agente está descartada: formatos
internos, e dois programas renovando o mesmo token rotativo se derrubam.

## 3. Os três caminhos da issue

| | 1. O atelier faz o login | 2. O agente faz, o atelier mostra | 3. Pelo terminal |
|---|---|---|---|
| Vale para | MCP cadastrado no atelier; todos os agentes menos o pi | Claude e Codex pelo ACP; Claude, Codex, OpenCode e pi por comando | Todos |
| MCP que já está na config do agente | Não (cadastrar de novo) | Sim | Sim |
| Logins | Um só | Um por agente | Um por agente |
| Token | Cifrado pelo atelier | Onde o agente guarda | Onde o agente guarda |
| Renovação | O atelier | O agente | O agente |
| Depois de entrar | Vale na hora (ponte) | Pelo ACP, na hora; por comando, reiniciar a sessão (já existe) | Reiniciar a sessão |
| Tamanho (linhas, estimativa grosseira) | 1500 a 2000 e dependências novas | 600 a 900 | menos de 100 |

### Segurança

- **Caminho 2 e 3:** o atelier nunca lê o token. Quem protege é o agente (tabela da seção 1). Ler a saída do comando de
  login expõe só o endereço de autorização; não registrar em log.
- **Caminho 1:** o cofre atual (`core/src/cofre.rs`) já cifra um SQLite com chave no Credential Manager (Windows) ou no
  Secret Service (Linux). Guardar os tokens num banco **irmão, local da máquina**, com a mesma cifra: fora da lista de
  segredos, fora do que o agente lê com `segredo` e **fora da sincronização** (#27), porque o token de renovação
  troca a cada uso. Sem Secret Service, o cofre cai para a chave em arquivo, e a tela tem de dizer.
- A API local não pede senha a processos da máquina (só confere `Host` e `Origin`): nenhuma rota pode devolver token.
  Um processo local ainda poderia **usar** a ponte; um agente no modo sem pedir permissão, rodando como o próprio
  usuário, de todo jeito alcança o que o usuário alcança.
- Só abrir endereço `http`/`https` (a API já faz) e mostrar o domínio antes, como o ACP exige.

### Renovação

Nos caminhos 2 e 3 é do agente: no teste, Claude e Codex trocaram o token recusado usando o de renovação, sem pedir
nada **[testado]**. Sem token de renovação (o servidor pode não dar), o estado volta a "precisa entrar". No caminho 1,
renovar um pouco antes de vencer e uma vez ao receber 401, com trava para duas conversas não renovarem juntas.

## 4. Recomendação

**Começar pelo caminho 2, com o 3 como reserva; o 1 depois, se o Paulo quiser.** O 2 resolve a dor (não ir ao terminal
de cada agente) reaproveitando o que já funciona. Ele não cumpre a frase da issue "o token fica no cofre"; só o 1
cumpre.

1. **Fatia 1, o cartão que já aparece** (umas 150 a 250 linhas): título em português, resolver sozinho no
   `elicitation/complete`, e no aviso de MCP sem login do Codex um botão "Entrar" que manda `/mcp reconnect` cru.
   Testar dentro do app.
2. **Fatia 2, a tela de MCPs** (umas 600 a 900 linhas): lista, estado e botão "Entrar" para Claude, Codex e OpenCode
   (e pi 1.x); terminal para os demais; `_kiro.dev/mcp/oauth_request` virando o mesmo cartão.
3. **Fatia 3, login do atelier** (1500 a 2000 linhas): cadastro de MCP remoto no atelier, OAuth, banco cifrado, ponte.

Antes da fatia 2, conferir nos dois sistemas se o comando de login abre o navegador sozinho (para o atelier não abrir
duas vezes) e, no Windows, o `claude mcp login` no pseudoterminal.

### A tela (fatias 1 e 2)

**Configurações → Integrações → "MCPs dos agentes"**

1. Um bloco por agente instalado. Cada linha: nome, domínio (`mcp.exemplo.com`), de onde vem (usuário ou projeto) e o
   estado:
   - **Conectado**
   - **Precisa entrar** (botão **Entrar**)
   - **Venceu** (botão **Entrar**, com "conectado até dd/mm"): os agentes não separam isso de "precisa entrar"; o
     atelier deduz por ter visto o MCP conectado antes
   - **Não respondeu** (com o erro)
2. A lista é lida ao abrir a tela e no botão **Atualizar**, com "conferindo…": o `claude mcp list` liga os servidores
   para saber e leva alguns segundos.
3. **Entrar** abre o navegador e a linha vira "Esperando você autorizar no navegador…", com **Abrir de novo**,
   **Copiar endereço** e **Cancelar**.
4. Autorizou: a linha vira **Conectado** e aparece **Reiniciar as conversas abertas** desse agente.
5. Agente sem login por comando (Antigravity, Gemini): botão **Entrar pelo terminal**, que abre o terminal do atelier
   já no agente, com a instrução em cima ("digite `/mcp` e escolha Autenticar").

**Na conversa:** cartão "**Entrar no MCP exemplo** (mcp.exemplo.com)" com **Abrir no navegador** e **Agora não**; ao
concluir, vira "Conectado" sozinho.

Na fatia 3, a mesma tela ganha o bloco **Do atelier** em cima, com **Adicionar MCP** (nome e endereço), um **Entrar**
só e a marca de quais agentes recebem.

## Perguntas para o Paulo

1. Nas fatias 1 e 2, o token fica onde o agente guarda (no Claude Code e no OpenCode, um arquivo que só o seu usuário
   lê), e não no cofre. Serve, ou o token no cofre é condição (aí é preciso a fatia 3 e cadastrar esses MCP no
   atelier)?
2. Quais agentes e quantos MCP com login você usa de fato? Se o Antigravity for um deles, hoje só há o terminal, a não
   ser pela fatia 3.
3. Na fatia 3: um login por computador valendo para todos os workspaces, ou um por workspace (contas diferentes)?
