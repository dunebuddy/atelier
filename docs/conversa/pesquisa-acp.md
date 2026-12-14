# Pesquisa: chat único sobre o Agent Client Protocol (ACP) — Claude Code, Codex, Antigravity, Gemini CLI

Data: 2026-12-14. Fontes primárias lidas direto do código, com clones rasos feitos com `gh` em 2026-12-14:
- `agentclientprotocol/agent-client-protocol` (spec, schema e RFDs), commit 6cfd016 de 2026-12-11, schema **1.25.0**.
- `agentclientprotocol/rust-sdk`, commit ba6ead7 de 2026-12-11.
- `agentclientprotocol/claude-agent-acp`, commit 88c4221 de 2026-12-14.
- `agentclientprotocol/codex-acp`, commit 4a93ccc de 2026-12-14.
- `agentclientprotocol/registry`, commit 2004492 de 2026-12-14, com a "protocol matrix" de 2026-12-13.
- `google-gemini/gemini-cli` (checkout esparso), commit 1ae374f de 2026-12-13.
- Antigravity: docs oficiais (antigravity.google), `agy acp --help` do `agy` 1.5.30 instalado nesta máquina e `strings` no binário (só leitura). O binário não foi executado como servidor ACP; o classificador de permissões bloqueou isso.
- Versões dos pacotes conferidas nos registros npm e crates.io.

Legenda: **[confirmado]** = visto no código, no schema ou na doc oficial. **[inferido]** = deduzido de indícios, como strings do binário. **[não achei]** = procurado sem resultado.

---

## 0. Resumo executivo

- O ACP evoluiu muito em 2026. A **v1 é a estável** (schema 1.25.0, de 2026-12-11). A **v2 está em "Preview"** desde 2026-11-20. Os adaptadores de Claude e de Codex servem v1 e v2 lado a lado, negociadas no `initialize`. **Recomendação: implementar v1** e deixar a v2 para depois.
- Quase tudo o que o atelier quer já é **estável na v1**:
  - `session/list`, `session/load`, `session/resume`, `session/close`, `session/delete` e `session/set_title`;
  - `systemPrompt` (append/override) no `session/new`;
  - `usage_update` (tokens usados e tamanho da janela, mais custo);
  - `compaction_update`;
  - `plan` e `plan_update`/`plan_removed`, com planos em checklist ou em Markdown;
  - config options (modelo, modo, esforço, velocidade);
  - `notice`, elicitation e subagentes.
- **Claude Code**: `@agentclientprotocol/claude-agent-acp` 0.117.1. O release no GitHub traz **executável standalone para Linux/Windows/macOS, sem Node** (empacotado com Bun, junto com o `claude`). Usa o login do Claude Code (`claude /login`). O modo `bypassPermissions` aparece se o processo não roda como root. TodoWrite e Tasks viram `plan`/`plan_update`.
- **Codex**: `@agentclientprotocol/codex-acp` 2.14.1. **Agora é TypeScript** (não é mais Rust) e embrulha o `codex app-server`. Só sai **via npm, sem binário no release**, mas o repositório tem `bun build --compile` (`npm run bundle:linux-x64`) para gerar um executável. O modo `agent-full-access` equivale ao yolo. `update_plan` vira `plan_update`.
- **Antigravity**: tem CLI (`agy`) e **fala ACP nativo**: `agy acp`, protocolVersion 1. Está **no registro ACP** (`antigravity-acp`, 1.5.29). Para ligar o modo autônomo: `--dangerously-skip-permissions` ou o modo `auto`/`accept-edits`. A lista de tarefas é um **artefato `task.md`** no diretório "brain" da conversa. **Não achei** evidência de que ela vire `plan`/`plan_update` no ACP.
- **Gemini CLI**: `gemini --acp` (o antigo `--experimental-acp` continua aceito). Tem modo `yolo`. **Não** converte `write_todos` em `plan`: ele chega como tool call comum.
- **Lista de tarefas forçada**: a solução mais confiável e uniforme é **um servidor MCP do próprio atelier** com uma ferramenta `plano`, mais instrução no `systemPrompt` (append) e no AGENTS.md/CLAUDE.md. Para Claude e Codex, combine com o plano nativo (`plan_update`).
- **Transcript entre agentes**: **não existe portabilidade no ACP** (confirmado: nenhum método de importar histórico). O caminho é resumir e reinjetar o texto como prompt ou como `systemPrompt`.

---

## 1. O protocolo (v1 estável; v2 preview)

Spec: https://agentclientprotocol.com/protocol/v1/overview (fonte em `docs/protocol/v1/*.mdx`). Schema: `schema/v1/schema.json` e `schema.unstable.json`. Índice de métodos: `schema/v1/meta.json`.

### 1.1 Transporte e versões
- JSON-RPC 2.0 sobre stdio. Cada mensagem é uma linha JSON (ndjson). O cliente lança o agente como subprocesso. **[confirmado]**
- `protocolVersion` é um inteiro: 1 é a estável, 2 é a preview. O cliente pede uma versão e o agente responde com a que vai usar. **[confirmado]**
- A v2 ([anúncio](https://agentclientprotocol.com/announcements/acp-v2-preview)) muda bastante:
  - o `session/prompt` só confirma a inserção e devolve um `messageId`; o turno não termina na resposta, e há `state_update` idle/running;
  - há `idempotencyKey` e `replay_complete`;
  - `session/load` e `session/set_mode` saem; o modo vira config option.
  - Como ainda não está congelada, **use v1**.

### 1.2 Métodos (v1 estável, de `schema/v1/meta.json`) **[confirmado]**

Agente (o cliente chama):
- `initialize`, `authenticate`, `logout`, `auth/status`;
- `session/new`, `session/load`, `session/resume`, `session/list`, `session/close`, `session/delete`, `session/set_title`;
- `session/prompt`, `session/cancel` (notificação);
- `session/set_mode`, `session/set_config_option`.

Cliente (o agente chama):
- `session/update` (notificação), `session/request_permission`;
- `fs/read_text_file`, `fs/write_text_file`;
- `terminal/create`, `terminal/output`, `terminal/wait_for_exit`, `terminal/kill`, `terminal/release`;
- `elicitation/create`, `elicitation/complete`, `auth/status_update`.

Protocolo: `$/cancel_request`, para cancelar uma requisição específica.

Instáveis (só no `schema.unstable.json`):
- `session/fork`, `session/options`, `session/rewind`, `session/status`, `session/archive`/`unarchive`;
- `mcp/message` (MCP-over-ACP), `providers/*`, `quota/status`;
- `proxy/*`.

**`session/set_model` não está no schema estável.** Foi substituído por config options com `category: "model"`. Na matriz do registro, porém, Codex, Gemini e Antigravity ainda respondem ao método e o adaptador de Claude não. **Use `session/set_config_option`.** **[confirmado]**

### 1.3 `initialize`
Requisição: `protocolVersion`, `clientInfo` e `clientCapabilities`. A doc está em [initialization](https://agentclientprotocol.com/protocol/v1/initialization).

`clientCapabilities` (v1) **[confirmado]**:
- `fs.readTextFile` e `fs.writeTextFile`, ambos booleanos;
- `terminal`: booleano;
- `plan: {}`: aceita `plan_update`/`plan_removed`. Sem isso, o agente manda o `plan` legado;
- `session.compaction: {}`: aceita `compaction_update`/`compaction_summary_chunk`;
- `session.notices: {}`: aceita `notice`;
- `session.configOptions.boolean: {}`: aceita config options booleanas;
- `subagents: {}`: sessões filhas;
- `elicitation: { form: {}, url: {} }`;
- `auth.terminal`: o cliente sabe rodar o login do agente num terminal;
- `_meta`.

`agentCapabilities` (resposta) **[confirmado]**:
- `loadSession`: booleano;
- `promptCapabilities`: `image`, `audio`, `embeddedContext`. O texto e o `resource_link` são sempre aceitos;
- `mcpCapabilities`: `http`, `sse`, e `acp` (instável). O stdio é obrigatório para todo agente;
- `sessionCapabilities`: `list`, `delete`, `additionalDirectories`, `systemPrompt` (com `mode.override` opcional), `title`, `resume`, `close` (e, nas instáveis, `fork`, `options`, `status`, `archive`);
- `auth`, e `authMethods` na raiz da resposta, mais `agentInfo`.

### 1.4 `session/new`, `load`, `resume`, `list`, `close`
`session/new` recebe `{ cwd (absoluto), additionalDirectories?, mcpServers: [...], systemPrompt?, _meta? }` e devolve o `sessionId` e, quando o agente tem, os `modes` e `configOptions` iniciais. **[confirmado]** ([session-setup](https://agentclientprotocol.com/protocol/v1/session-setup))

`mcpServers` aceita três formas:
- stdio: `{name, command, args, env:[{name,value}]}`;
- http: `{type:"http", name, url, headers:[...]}`;
- sse: `{type:"sse", ...}`, que a doc marca como obsoleto pelo MCP.

**Sim, o cliente injeta o próprio servidor MCP.** É exatamente para isso que o campo existe. Para o atelier, que já tem um servidor MCP/HTTP embutido, basta passar `{type:"http", url:"http://127.0.0.1:PORTA/mcp", headers:[token]}`, ou o stdio com o binário do atelier. Há ainda o **MCP-over-ACP** (`type:"acp"`, [RFD](https://agentclientprotocol.com/rfds/mcp-over-acp), instável). Nele as chamadas MCP vêm pelo próprio canal ACP (`mcp/message`), sem porta extra. Claude e Codex já anunciam `mcpCapabilities.acp: true`. **[confirmado]**

`session/load` (se `loadSession`): o agente **reproduz o histórico inteiro** como `session/update` (`user_message_chunk`, `agent_message_chunk`, `tool_call`...) e só depois responde. **[confirmado]**

`session/resume` (se `sessionCapabilities.resume`; estável desde 2026-04-22): reconecta **sem** reproduzir o histórico. **[confirmado]**

`session/list` (se `sessionCapabilities.list`): é paginado, aceita filtro por `cwd` e traz título e `updatedAt`. **[confirmado]**

`session/close`, `session/delete` e `session/set_title`: estáveis. **[confirmado]**

`systemPrompt` (estável desde 2026-11-06; [doc](https://agentclientprotocol.com/protocol/v1/session-setup#system-prompt)) **[confirmado]**:

```json
"systemPrompt": { "mode": "append", "content": [{ "type": "text", "text": "..." }] }
```

- `append` soma ao prompt do agente. O agente deve dar ao texto precedência de sistema, não colocá-lo como mensagem de usuário.
- `override` substitui o prompt, mas só se o agente anunciar `systemPrompt.mode.override`.
- Só aceita blocos de texto.
- Deve ser reenviado no `load` e no `resume`.

### 1.5 `session/prompt`
Recebe `{ sessionId, prompt: ContentBlock[] }`. Na v1, a resposta só chega no fim do turno, com o `stopReason`: `end_turn`, `max_tokens`, `max_turn_requests`, `refusal` ou `cancelled`. **[confirmado]**

Tipos de `ContentBlock` **[confirmado]**:
- `text`;
- `image` (base64 + mimeType, `uri` opcional; requer `promptCapabilities.image`);
- `audio` (requer `audio`);
- `resource_link` (uri, name, mimeType...; sempre aceito);
- `resource` (conteúdo embutido, texto ou blob; requer `embeddedContext`).

O bloco é compatível com o `ContentBlock` do MCP 2025-06-18.

### 1.6 `session/cancel`
É notificação. O agente encerra o turno com `stopReason: "cancelled"`, e o cliente deve responder às permissões pendentes com `outcome: cancelled`. **[confirmado]**

### 1.7 Modos e config options
- `session/set_mode {sessionId, modeId}` e a notificação `current_mode_update` pertencem à API antiga de "Session Modes". Foi **substituída** por config options, mas a spec pede que os agentes mandem as duas durante a transição. **[confirmado]**
- `session/set_config_option {sessionId, configId, value}`. As opções têm `category`: `mode`, `model`, `model_config`, `speed`, `thought_level` ou `other`. Podem ser `select` (com grupos) ou `boolean`. A notificação é `config_option_update`. **[confirmado]**
- `session/options` e `configOptions` no `session/new` permitem escolher modelo e esforço **antes** de criar a sessão. Está em Preview (instável); Claude e Codex já implementam. **[confirmado]**

### 1.8 Todos os `session/update` (v1 estável, de `SessionUpdate` em `schema.json`) **[confirmado]**

| `sessionUpdate` | Para quê |
|---|---|
| `user_message_chunk` | Mensagem do usuário, sobretudo no replay do `load` |
| `agent_message_chunk` | Texto (ou outro ContentBlock) da resposta, em streaming, com `messageId` |
| `agent_thought_chunk` | Raciocínio, em streaming |
| `tool_call` | Nova chamada de ferramenta: `toolCallId`, `title`, `kind` (read/edit/delete/move/search/execute/think/fetch/switch_mode/other), `status` (pending/in_progress/completed/failed), `content[]`, `locations[]`, `rawInput`/`rawOutput` |
| `tool_call_update` | Patch da chamada. O `content[]` pode trazer `{type:"content"}`, `{type:"diff", path, oldText, newText}`, `{type:"terminal", terminalId}` ou `{type:"session", ...}` (subagente) |
| `plan` | Checklist legado, sem id. Cada envio substitui a lista inteira: `entries[{content, priority high/medium/low, status pending/in_progress/completed}]` |
| `plan_update` | Plano identificado por `planId`, do tipo `items` (checklist) ou `markdown` (`content` + `path` opcional). Só se o cliente anunciar `plan: {}` |
| `plan_removed` | Remove o plano daquele `planId` |
| `available_commands_update` | Slash commands disponíveis (`name`, `description`, `input.hint`). O comando é executado mandando `/nome args` como texto no prompt |
| `current_mode_update` | Mudança de modo (API antiga) |
| `config_option_update` | Mudança nas config options (por exemplo, o agente trocou de modelo) |
| `session_info_update` | Título, timestamps e metadados da sessão |
| `usage_update` | **Uso de contexto**: `used` (tokens no contexto atual), `size` (janela) e `cost {amount, currency}` opcional. Estável desde 2026-06-05 |
| `notice` | Aviso fora do histórico; requer `session.notices` |
| `compaction_update` | Compactação de contexto: `compactionId`, `status` (in_progress/completed/failed/cancelled) e `summary` opcional. Requer `session.compaction` |
| `compaction_summary_chunk` | Resumo da compactação, em streaming |
| `subagent_update` | Anuncia uma sessão filha (subagente). Requer `subagents` |
| `session_message` / `session_message_chunk` | Mensagens trocadas entre sessões (pai e filha) |

Só nas instáveis: `prompt_suggestions_update`, `cursor_update` (para fork e rewind) e `session_rewound`.

### 1.9 Métodos que o agente chama no cliente **[confirmado]**
- `session/request_permission {sessionId, toolCall, options[{optionId, name, kind}]}`. O `kind` é `allow_once`, `allow_always`, `reject_once` ou `reject_always`. A resposta é `outcome: {outcome:"selected", optionId}` ou `{outcome:"cancelled"}`. O exemplo oficial em Rust escolhe pelo `kind`, nunca pela posição.
- `fs/read_text_file {sessionId, path, line?, limit?}` e `fs/write_text_file {sessionId, path, content}`. Servem para o agente ler e gravar pelo editor (buffers não salvos). Para um app que não é editor, **dá para não anunciar `fs`**: o agente usa o disco direto.
- `terminal/create {command, args, env, cwd, outputByteLimit}` devolve um `terminalId`; seguem `terminal/output`, `wait_for_exit`, `kill` e `release`. Também é opcional; sem `terminal: true`, o agente roda os comandos ele mesmo.
- `elicitation/create`: perguntas estruturadas ao usuário (formulário ou URL).

### 1.10 Extensões via `_meta`
Todo objeto aceita `_meta`, e métodos com prefixo `_` são extensões ([extensibility](https://agentclientprotocol.com/protocol/v1/extensibility); o RFD de propagação de `_meta` foi concluído em 2026-06). Exemplos reais:
- `_meta.claudeCode.options` no `session/new` repassa opções do Claude Agent SDK;
- extensões "AIR" da JetBrains;
- `_session/steering` (mandar mensagem no meio de um turno; Claude e Codex);
- `_session/read`.

### 1.11 Contexto (tokens) e compactação
- **Uso de contexto: estável** (`usage_update`). Há também o RFD "End-turn token usage" (Draft): tokens do turno na resposta do prompt, atrás da feature `unstable_end_turn_token_usage` no SDK Rust. Há ainda "Quotas and limits" (Draft, `quota/status`). **[confirmado]**
- **Compactação: estável** como notificação (`compaction_update`, desde 2026-10-09). **Não existe método `session/compact`.** Ela é disparada pelo slash command do agente (`/compact` em Claude, Codex e Antigravity) ou automaticamente. **[confirmado]**

---

## 2. SDKs

### Rust: crate `agent-client-protocol` **5.9.0** (2026-12-11)
- Serve para cliente e para agente. Ligue a feature `process` para lançar o agente como subprocesso: `cargo add agent-client-protocol --features process`. Para recursos instáveis, há `unstable` ou features finas (`unstable_session_fork`...). A v2 fica atrás de `unstable_protocol_v2`. **[confirmado]**
- Cliente mínimo, de [`examples/yolo_one_shot_client.rs`](https://github.com/agentclientprotocol/rust-sdk/blob/main/src/agent-client-protocol/examples/yolo_one_shot_client.rs), resumido. Roda em Tokio, que é o runtime do Tauri:

```rust
use agent_client_protocol::{AcpAgent, Agent, schema::ProtocolVersion, v1::ConnectionTo};
use agent_client_protocol::v1::schema::*;
let agent = AcpAgent::from_str("/caminho/claude-agent-acp")?;   // comando + args
agent_client_protocol::Client.v1()
  .on_receive_notification(async move |n: SessionNotification, _cx| { /* n.update -> UI */ Ok(()) },
                           agent_client_protocol::on_receive_notification!())
  .on_receive_request(async move |req: RequestPermissionRequest, responder, _c| {
       /* mostrar ao usuário; responder com optionId escolhido */
       responder.respond(RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)) },
       agent_client_protocol::on_receive_request!())
  .connect_with(agent, |conn: ConnectionTo<Agent>| async move {
       conn.send_request(InitializeRequest::new(ProtocolVersion::V1)).block_task().await?;
       let s = conn.send_request(NewSessionRequest::new(cwd)).block_task().await?;
       conn.send_request(PromptRequest::new(s.session_id,
             vec![ContentBlock::Text(TextContent::new("oi"))])).block_task().await?;
       Ok(()) }).await?;
```

- A API mudou muito entre majors (há guias de migração v2→v3→v5 em `md/`). **Fixe a versão.** O schema também está publicado à parte, como crate `agent-client-protocol-schema` 1.25.0.
- O Zed usa este crate. Há um binário de referência, `yopo` ("you only prompt once"), no mesmo repositório.

### TypeScript: `@agentclientprotocol/sdk` **2.15.0** (2026-12-11)
- Tem as funções `client()`/`agent()`, os tipos e a v2 em `@agentclientprotocol/sdk/experimental/v2`. Os dois adaptadores (Claude e Codex) usam esse SDK. **[confirmado]**
- Para o atelier (Tauri), o caminho natural é o **crate Rust no backend**: ele lança os subprocessos e repassa os eventos ao React por eventos do Tauri. Assim não se põe Node/Bun no meio.

---

## 3. Claude Code via ACP

### Pacote e instalação **[confirmado]**
- O pacote atual é **`@agentclientprotocol/claude-agent-acp` 0.117.1** (2026-12-11), repositório `agentclientprotocol/claude-agent-acp`, com Anthropic, Zed e JetBrains como autores. Os nomes antigos estão **deprecados**: `@zed-industries/claude-code-acp` (último 0.16.2) e `@zed-industries/claude-agent-acp` (0.23.1).
- Ele é feito sobre o **Claude Agent SDK** (`@anthropic-ai/claude-agent-sdk`) e conduz o CLI `claude`.
- **Executáveis standalone** saem em cada release do GitHub: `claude-agent-acp-linux-x64.tar.gz`, `-linux-x64-musl`, `-linux-arm64`, `windows-x64.zip`, `darwin-*`. Segundo o README, eles "**need no Node.js install**". Cada arquivo traz `claude-agent-acp` + `claude`, e os dois devem ficar no mesmo diretório. São compilados com Bun (`npm run build:binary`, que "needs Bun").
- Para usar o `claude` já instalado: `CLAUDE_CODE_EXECUTABLE=/home/.../.local/bin/claude` (versão 2.1.328 ou mais nova).
- O registro ACP aponta exatamente para esses binários, com sha256, e para o npx como alternativa.

**Sem Node:** use o binário do release. **Não precisa de Node nem de Bun.** Isso também resolve o Windows. Rodar via `bunx @agentclientprotocol/claude-agent-acp` provavelmente funciona, porque o projeto já é empacotado com Bun, mas **não testei**: o `engines` declara node>=22.

### Autenticação / assinatura **[confirmado]**
- Usa o **login do próprio Claude Code** (a credencial em `~/.claude`). O método de auth anunciado é do tipo terminal, com descrição "Run `claude /login` in the terminal".
- Se o usuário já fez login no Claude Code, a sessão sobe direto. Na matriz do registro, o `session/new` dá `success` sem auth, porque o `claude` já estava configurado.
- Também aceita `ANTHROPIC_API_KEY`, Bedrock e Vertex.
- Cautela **[não verificado]**: os termos da Anthropic para apps de terceiros que oferecem login claude.ai devem ser revistos. Aqui é uso pessoal, com o login local do próprio usuário, como no Zed.

### Modos e permissões **[confirmado: `src/session-mode.ts`, `src/permissions/modes.ts`]**
- Os modos são `default` (Manual), `acceptEdits`, `plan`, `auto` e `bypassPermissions`.
  - `auto` só aparece quando o modelo e a configuração permitem, e é o padrão quando disponível.
  - `bypassPermissions` aparece se o processo **não é root** (ou se `IS_SANDBOX` está definido) e se `_meta.claudeCode.options.allowDangerouslySkipPermissions` não for `false`.
- Para começar já sem permissão, há três caminhos:
  1. `session/set_mode` (ou `set_config_option` da categoria `mode`) com `bypassPermissions` logo após o `session/new`;
  2. `_meta.claudeCode.options.settings = { permissions: { defaultMode: "bypassPermissions" } }`;
  3. `~/.claude/settings.json` com `permissions.defaultMode`.
- No `load`/`resume`, a sessão continua no modo do último registro.

### Plano / lista de tarefas **[confirmado: `src/plans.ts`]**
- O **TodoWrite** e as ferramentas de **Task** viram `plan_update` com `type:"items"` e `planId:"plan"`, ou o `plan` legado se o cliente não anunciar `plan: {}`. Uma lista vazia vira `plan_removed`. O TodoWrite de subagente usa `planId` `plan:<toolUseId>`.
- O plano aprovado do **modo plan** (ExitPlanMode) sai como um plano separado, em Markdown.

### Contexto, compact e slash commands **[confirmado]**
- `usage_update` com `used`/`size` (`src/session-usage.ts`), e custo quando há.
- Compactação: `compaction_update` se o cliente anunciar `session.compaction`; senão, aparece como tool call sintético "Compact conversation". Há também a compactação ociosa do próprio adaptador.
- `/compact` e os outros comandos do Claude Code vêm por `available_commands_update`, junto com os comandos e skills do usuário e do projeto.
- O `/clear` fica escondido (o cliente abre uma sessão nova). `/mcp` e `/plugin` são tratados pelo adaptador.

### Sessões **[confirmado]**
- `loadSession: true`, com `list`, `resume`, `close`, `delete` e `title`, além de `fork` e `options` (instáveis).
- As sessões são as do próprio Claude Code (em `~/.claude/projects`). Dá para retomar conversas iniciadas no terminal.

### Modelo **[confirmado]**
- O modelo é uma config option da categoria `model`, assim como esforço e `fast`. **Não** implementa `session/set_model`: a matriz dá `method_not_found`.
- Pode ser escolhido antes da sessão com `session/options` e `configOptions` no `session/new`.
- `CLAUDE_MODEL_CONFIG` restringe ou mapeia os modelos.

### Prompt e system prompt **[confirmado]**
- `promptCapabilities`: `image: true`, `embeddedContext: true`, e **sem áudio**.
- O `systemPrompt` é anunciado com **append e override**.
- MCP: aceita `http`, `sse`, `acp` e stdio.

---

## 4. Codex via ACP

### Pacote e instalação **[confirmado]**
- **`@agentclientprotocol/codex-acp` 2.14.1** (2026-12-12), repositório `agentclientprotocol/codex-acp`. O antigo `@zed-industries/codex-acp` está deprecado.
- **Não é mais Rust.** É TypeScript (`vscode-jsonrpc`), lança o **`codex app-server`** e traduz.
- O pacote npm depende de `@openai/codex` (^0.177.3). Para usar outro binário: `CODEX_PATH=/home/.../.local/bin/codex` (o Codex já está instalado nesta máquina).
- O release do GitHub **não tem binários**, e o registro só oferece `npx`.
- Há porém o `npm run bundle:linux-x64`, que roda `bun build src/index.ts --compile` e gera um executável standalone. **Dá para gerar o binário com o Bun que já existe na máquina** e entregá-lo junto com o atelier. Rodar direto com `bunx` é plausível, mas **não testei**.

### Autenticação **[confirmado]**
- Login ChatGPT (a assinatura, lida em `~/.codex`) ou `CODEX_API_KEY`/`OPENAI_API_KEY`.
- Na matriz, o `session/new` dá `auth_required` sem login.

### Modos (yolo) **[confirmado: `src/AgentMode.ts`]**
- `read-only`, `workspace-write`, `agent` ("Auto review", o padrão) e **`agent-full-access`** ("Full access": approval `never` + sandbox `danger-full-access`). Esse último **é o yolo/full-auto**.
- Defina com a variável `INITIAL_AGENT_MODE=agent-full-access` ou com `session/set_mode` / config option.
- Também há perfis de permissão do Codex (`permission-profile:<id>`).

### Plano **[confirmado: `docs/plans.md`]**
- A ferramenta `update_plan` vira `plan_update` com `type:"items"` e `planId:"codex-structured-plan"`, ou o `plan` legado sem a capability. Toda entrada vem com `priority: "medium"`.
- O modo plan gera um plano Markdown (`type:"markdown"`).

### Contexto, compact e modelos **[confirmado]**
- Uso de tokens: `usage_update`.
- `/compact` é um slash command, e há `compaction_update`.
- Outros comandos: `/status`, `/mcp`, `/skills`, `/goal` e `/review*`.
- O modelo, o esforço de raciocínio e os modos Fast/Ultrafast são config options. Pela matriz, aceita também `session/set_model`.

### Sessões, prompt e MCP **[confirmado]**
- Sessões: `loadSession`, `list`, `resume`, `fork`, `close` e `options`. Uma sessão fica presa ao provedor de modelo com que foi criada.
- Prompt: `image`, `embeddedContext` e `resource_link`, **sem áudio**.
- `systemPrompt`: **só append** (`ClientSystemPrompt.ts`); vira `developerInstructions` do Codex.
- MCP: `http`, stdio e `acp` (se suportado); **sem SSE**.

---

## 5. Google Antigravity

### CLI e ACP **[confirmado]**
- **Tem CLI: `agy`.** Nesta máquina está o 1.5.30, em `~/.local/bin/agy`.
- **Fala ACP nativo**: `agy acp` sobe o servidor ACP por stdio. Fontes: [docs/cli/acp](https://antigravity.google/docs/cli/acp) e [docs/ide/extensions/acp](https://antigravity.google/docs/ide/extensions/acp/). Ele se identifica como "Antigravity ACP Server", protocolVersion 1.
- O suporte a ACP apareceu nos releases de nov/2026 (1.5.x).
- **Está no registro ACP** como `antigravity-acp` 1.5.29, com binários do Google Cloud Storage para linux/mac/win. A linha de comando do registro é `antigravity acp --process-per-session`.

Flags (`agy acp --help`) **[confirmado]**:
- `--dangerously-skip-permissions`: aprova tudo;
- `--sandbox`;
- `--process-per-session`: isola cada sessão num worker;
- `--add-dir`;
- `--agent`;
- `--ide-mcp-port`;
- `--login`: login interativo e sai;
- `--log-file`;
- `--disable-telemetry`.

Auth **[confirmado]**:
- Usa o mesmo login Google do CLI, do IDE e do app (`agy acp --login` ou uma sessão interativa do `agy`).
- Métodos: `oauth-personal`, `gemini-api-key` (`GEMINI_API_KEY`), `agent-platform` (Vertex) e `terminal-login`.

### Modos (modo autônomo) **[confirmado]**
- Os modos de sessão são `default`, `accept-edits`, `auto` e `plan`, via `session/set_mode` ou config option `mode`.
  - `auto` aprova edições e comandos dentro do sandbox de terminal, e só existe se o sandbox e a conta permitirem.
- Também são config options `model` e `thought_level`.
- O "totalmente autônomo" é `--dangerously-skip-permissions` na linha de comando.
- O changelog embutido no binário fala de metadados `_meta.antigravity.autoReview` nas permissões.

### Recursos ACP **[confirmado: doc e changelog do binário]**
- Tool calls com diff.
- Permissões.
- Slash commands (`/plan`, `/compact`...).
- Título automático (`session_info_update`).
- Anexos: imagem, **áudio**, vídeo, PDF e resource.
- Elicitation.
- Steering: um prompt enviado durante o turno conduz o turno em andamento.
- `usage_update` ("context window usage updates... after each model call").
- Sessões: `load`, `resume`, `list`, `fork` e `close`.
- MCP do cliente em stdio e http. Por padrão, as ferramentas MCP do cliente são carregadas de forma preguiçosa, por um `call_mcp_tool`.
- Limitação: conversas criadas no app desktop ou no IDE não aparecem no `session/list`.

### Lista de tarefas / artefatos
- No Antigravity, a lista de tarefas, o plano e o walkthrough são **artefatos Markdown**: `task.md`, `implementation_plan.md` e `walkthrough.md`. Ficam no diretório "brain" da conversa (no CLI, `~/.gemini/antigravity-cli/brain/<conversa>/`). **[inferido]** pelos nomes no binário e pelo diretório existente nesta máquina; as docs [artifacts](https://antigravity.google/docs/cli/artifacts) descrevem o `/artifact` e o picker de revisão.
- **Não achei** nenhum indício de que o `task.md` seja enviado como `plan`/`plan_update` no ACP:
  - as strings `plan_update`/`plan_removed` **não aparecem** no binário;
  - a lista de tipos de `sessionUpdate` do pacote ACP dele tem `usage_update`, `available_commands_update`, `config_option_update`, `current_mode_update` e `session_info_update`, mas nenhum plano dedicado.
  - O mais provável é que o cliente veja a escrita do `task.md` como um tool call de edição, com diff.
  - **Precisa de teste real** (o binário não pôde ser executado nesta pesquisa).
- System prompt: o binário tem `extractAntigravitySystemPrompt`, `sessionSystemPromptAppend` e `schema.AntigravitySystemPromptCap`. Isso sugere suporte a append de instruções, talvez por `_meta.antigravity`. O formato exato **não foi confirmado**; conferir o `initialize`.

### Alternativa se algo falhar
O Gemini CLI com `--acp` (seção 6) roda sobre a mesma conta Google. Mas o caminho oficial e mais completo é `agy acp`.

---

## 6. Gemini CLI via ACP (breve) **[confirmado no código]**
- `gemini --acp`. O `--experimental-acp` ainda é aceito como sinônimo (`packages/cli/src/config/config.ts`). Pacote `@google/gemini-cli` 0.73.0, que **precisa de Node ≥20**. Com Bun, **não testado**.
- Modos: `default`, `autoEdit`, **`yolo`** e `plan` (este se habilitado), via `session/set_mode`. Fora do ACP, a flag `--yolo` continua existindo.
- Implementa `session/set_model` (instável), `loadSession` e `usage_update`. **Não** implementa `list`, `resume` nem `fork`.
- Prompt: `image`, `audio` e `embeddedContext`. MCP: `http` e `sse`.
- **`write_todos` não vira `plan`.** Os `sessionUpdate` emitidos em `packages/cli/src/acp/` são só mensagem, pensamento, tool_call/update, comandos e uso. A lista aparece como uma tool call comum.

---

## 7. Como forçar o trabalho por lista de tarefas

As opções, em ordem de confiabilidade:

1. **Ferramenta MCP do próprio atelier (recomendado como base comum).**
   - O atelier injeta o servidor MCP dele em todo `session/new` (`mcpServers`: http para `127.0.0.1`, ou stdio). As ferramentas seriam:
     - `plano_definir(itens[])`;
     - `plano_marcar(id, status)`;
     - `plano_ler()`.
   - O app desenha o checklist a partir do próprio estado, sem depender de qual agente está do outro lado.
   - Vantagens:
     - o formato é uniforme, persiste no banco do atelier e sobrevive à troca de agente;
     - o app pode inclusive **recusar** o fim do turno ("ainda há itens pendentes") e mandar um novo prompt automático do tipo "continue no item X".
   - Funciona nos 4 agentes, porque todos aceitam MCP do cliente.
   - Ressalvas:
     - o Antigravity carrega MCP do cliente de forma preguiçosa (via `call_mcp_tool`), então as ferramentas precisam de nome e descrição bem claros;
     - com Claude e Codex dá para usar `type:"acp"` (MCP-over-ACP), sem abrir porta.

2. **Instrução de sistema pelo ACP (`systemPrompt` append), sempre em conjunto com o item 1.**
   - Algo como: "Antes de executar, chame `plano_definir`; trabalhe item a item; marque cada item com `plano_marcar` ao concluir".
   - Suporte: Claude (append e override) e Codex (append) **[confirmado]**; Antigravity provável, a confirmar no `initialize`; Gemini não anuncia.
   - Tem precedência de sistema, então é mais forte que uma mensagem de usuário.
   - Para agente sem `systemPrompt`, prefixar o primeiro prompt com o mesmo texto.

3. **Plano nativo do agente (`plan`/`plan_update`): usar quando existir, e espelhar.**
   - Claude (TodoWrite) e Codex (`update_plan`) já mandam checklist estruturado de forma confiável; os dois tendem a fazer isso sozinhos em tarefas de várias etapas.
   - O app pode exibir esse plano e copiá-lo para o modelo de dados do atelier.
   - Para esses dois agentes, a ferramenta MCP pode até ser dispensável. A instrução vira "mantenha o TodoWrite / `update_plan` atualizado".

4. **AGENTS.md / CLAUDE.md no `cwd`.**
   - Útil como reforço persistente: o Codex e o Antigravity leem AGENTS.md / `.agents/`; o Claude lê CLAUDE.md.
   - Mas depende de o agente ler o arquivo, e a própria spec do ACP chama isso de "não portável" (RFD client-system-prompt).
   - Serve como complemento, não como mecanismo principal.

5. **Modo `plan` dos agentes** (Claude, Codex, Antigravity e Gemini todos têm um).
   - Serve para a fase "planejar, aprovar, executar": no Claude e no Codex, o plano aprovado vem como plano Markdown.
   - Pode ser o passo 1 do fluxo, antes de trocar para o modo autônomo.

Por agente:
- **Claude:** plano nativo + `systemPrompt` append → muito confiável.
- **Codex:** plano nativo (`update_plan`) + `systemPrompt` append → confiável.
- **Antigravity:** já trabalha com `task.md` por conta própria, mas pelo ACP isso provavelmente não chega estruturado. Use a ferramenta MCP + instrução, ou leia o `task.md` do diretório brain (frágil, interno).
- **Gemini:** ferramenta MCP + prefixo no prompt (o `write_todos` não chega estruturado).

---

## 8. Transcript entre agentes

- **Confirmado: o ACP não tem portabilidade de conversa entre agentes.**
  - Não existe método para importar ou semear histórico.
  - `session/load`/`resume`/`fork` só funcionam com sessões **do mesmo agente**, guardadas por ele. O Antigravity rejeita até sessões do próprio app desktop.
  - O replay do `session/load` só vai do agente para o cliente.
  - Busquei nos RFDs por import, history ou portab: nada. O RFD de client-system-prompt chama arquivos no `cwd` de "não portáveis".
- O caminho prático:
  1. O atelier **guarda o próprio transcript**, montado a partir dos `session/update` (mensagens, tool calls resumidas, planos).
  2. Na troca, gera um **resumo de passagem** (objetivo, decisões, estado do plano, arquivos tocados, próximos passos). Pode pedir ao agente antigo um "handoff" antes de trocar.
  3. Injeta o resumo no novo agente via `systemPrompt` append (se suportado) ou como primeiro prompt, com o plano reaplicado pela ferramenta MCP `plano`.
  4. Os arquivos longos vão como `resource_link` ou `resource`, em vez de texto colado.
- Limites práticos:
  - os formatos internos diferem (thinking criptografado, ids de tool call, imagens);
  - a janela de contexto do alvo varia;
  - os tool results antigos são grandes e quase sempre inúteis no destino.
  - Resumir é melhor que copiar tudo.
  - O `usage_update` de cada agente mostra o tamanho da janela (`size`), o que ajuda a decidir quanto mandar.

---

## Fontes
- Spec ACP v1: https://agentclientprotocol.com/protocol/v1/overview e páginas initialization, session-setup, prompt-turn, tool-calls, agent-plan, session-config-options, slash-commands. Código-fonte em https://github.com/agentclientprotocol/agent-client-protocol/tree/main/docs
- Schema: https://github.com/agentclientprotocol/agent-client-protocol/tree/main/schema/v1 (meta.json, schema.json, schema.unstable.json); CHANGELOG 1.25.0
- Anúncios: v2 preview https://agentclientprotocol.com/announcements/acp-v2-preview ; system prompt, compaction, usage, plan operations e resume em https://agentclientprotocol.com/updates
- RFDs: https://agentclientprotocol.com/rfds/mcp-over-acp , /rfds/client-system-prompt , /rfds/session-usage , /rfds/session-compaction , /rfds/token-usage , /rfds/quotas-and-limits
- SDK Rust: https://github.com/agentclientprotocol/rust-sdk , https://crates.io/crates/agent-client-protocol (5.9.0), https://agentclientprotocol.com/libraries/rust
- SDK TS: https://www.npmjs.com/package/@agentclientprotocol/sdk (2.15.0), https://agentclientprotocol.com/libraries/typescript
- Claude: https://github.com/agentclientprotocol/claude-agent-acp (README, src/session-mode.ts, src/permissions/modes.ts, src/plans.ts, src/new-session-meta.ts, docs/model-configuration.md), releases v0.117.1
- Codex: https://github.com/agentclientprotocol/codex-acp (README, docs/plans.md, docs/session-options.md, src/AgentMode.ts, src/ClientSystemPrompt.ts)
- Registro e matriz: https://github.com/agentclientprotocol/registry (antigravity-acp, claude-acp, codex-acp, gemini; .protocol-matrix/latest.json)
- Antigravity: https://antigravity.google/docs/cli/acp , https://antigravity.google/docs/ide/extensions/acp/ , https://antigravity.google/docs/cli/artifacts ; `agy acp --help` (1.5.30)
- Gemini CLI: https://github.com/google-gemini/gemini-cli/tree/main/packages/cli/src/acp , docs/tools/todos.md

## O que ficou sem confirmar
- Se Antigravity envia `plan`/`plan_update`, e como ele recebe o `systemPrompt` (padrão ou `_meta`). Requer rodar o `agy acp` e olhar a resposta do `initialize` e um turno real.
- Rodar `claude-agent-acp`, `codex-acp` e `gemini` via `bunx`. Para Claude, isso é irrelevante, porque há binário; para Codex, há o caminho do `bun build --compile`.
- Os termos de uso do login claude.ai num app próprio (uso pessoal).
