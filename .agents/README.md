# `.agents/` — fonte da verdade para agentes de IA

**Para humanos:** este repositório mantém todas as instruções de agentes de IA num
lugar só — esta pasta `.agents/`. Em vez de cada ferramenta carregar sua própria
configuração divergente, a *verdade* vive aqui uma vez e cada agente aponta para cá.

Se quiser saber "como um agente deve se comportar no `atelier`?", leia
[AGENTS.md](AGENTS.md). Esse é o documento único que rege todos eles.

## Como cada agente chega aqui

Nenhum agente descobre `.agents/AGENTS.md` sozinho — cada um procura um **nome de
arquivo** específico na raiz do repositório. Por isso cada um recebe um **ponteiro**
fino na raiz, sem regras próprias, apenas redirecionando para cá:

| Agente | Ponteiro que lê | Stub de skill / comando |
|---|---|---|
| Pi | `AGENTS.md` | `.agents/skills/<nome>/SKILL.md` (descoberta direta) |
| Codex CLI | `AGENTS.md` | `.codex/skills/<nome>/SKILL.md` |
| OpenCode | `AGENTS.md` | `.opencode/skills/<nome>/SKILL.md` |
| Claude Code | `CLAUDE.md` | `.claude/commands/<nome>.md` |
| Gemini CLI | `GEMINI.md` | — |
| Cursor | `.cursor/rules/agents.mdc` | — |
| GitHub Copilot | `.github/copilot-instructions.md` | — |

O `AGENTS.md` na raiz é o mais crítico: Pi, Codex e OpenCode não encontram nada sem ele.

## Estrutura

```
.agents/
├── AGENTS.md     ← instruções e regras do repositório (comece por aqui)
└── README.md     ← este arquivo (o que é o sistema e como alterar)
```

## Como alterar

- **Adicionar ou mudar uma regra / convenção** → edite [AGENTS.md](AGENTS.md).
  **Não** adicione regras nos arquivos ponteiro da raiz.
- **Adicionar uma skill / comando** → escreva a lógica agnóstica em
  `.agents/skills/<nome>/SKILL.md` e crie stubs finos nos entrypoints nativos
  dos demais agentes (tabela acima).

## O que este sistema *não* unifica

Servidores MCP e permissões de ferramenta continuam por agente (`.mcp.json` no
Claude, `[mcp_servers]` no Codex, `mcp` no OpenCode etc.) — esta pasta unifica
*instruções*, não a fiação de cada ferramenta.
