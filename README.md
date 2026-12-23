# atelier

Gestão pessoal no estilo Notion, local e sob medida: um app desktop (Tauri + SQLite) em que tudo é **item** com
**propriedades** que você cria e muda a qualquer hora. Feito para trabalhar junto com agentes de IA: o atelier tem um
servidor **MCP** que dá aos agentes (Claude Code, Codex, Gemini CLI, OpenCode, Kiro, Copilot...) leitura, escrita e
controle da tela.

- Visões em tabela, lista, quadro e linha do tempo, com filtros; a barra lateral mostra a visão em árvore.
- Painel de trabalho com abas, tile ou fita (colunas que rolam), em uma ou duas metades.
- Relações entre itens como propriedades; links por ferramenta; busca no texto e nas anotações.
- Workspaces: cada um é uma pasta com o banco e as pastas de trabalho dos itens; cada workspace e cada documento têm a sua bancada, a mesa interna de abas.
- Agentes no terminal embutido e no editor (`/prompt`), só depois de terem o MCP instalado.
- Exportar item ou visão em Markdown, HTML, PDF, Excel ou CSV.
- Temas em arquivo (`~/atelier/temas/*.toml`), lixeira, versões do texto, backup.

Os dados ficam na sua máquina (`~/atelier`); nada vai para a nuvem.

## Instalar

Baixe o instalador da [última versão](https://github.com/dunebuddy/atelier/releases/latest): Windows
(`atelier_*_x64-setup.exe`) ou Linux (`.AppImage` ou `.deb`). O app avisa quando sai versão nova.

No Linux (qualquer distribuição, x86_64), sem root, com entrada no menu de aplicativos:

```bash
curl -fsSL https://raw.githubusercontent.com/dunebuddy/atelier/master/install.sh | sh
```

Rodar de novo atualiza; `| sh -s -- --desinstalar` remove (os dados em `~/atelier` ficam).

## Desenvolver

Precisa de Rust, Bun e Node.

```bash
bun install
bun run tauri dev
```

Testes do núcleo: `cargo test -p atelier-core`. Para testar sem mexer nos seus dados:
`ATELIER_HOME=<pasta> ATELIER_AGENTES_HOME=<pasta> bun run tauri dev`.

## Publicar uma versão

O projeto segue o versionamento semântico. Para escolher o número:

- **Minor (0.3.0, 0.4.0...):** uma capacidade nova grande, que muda como o Paulo usa o atelier (ex.: o Chat, o
  orquestrador, o ditado no app). A revisão volta a zero.
- **Revisão (0.3.1, 0.3.2...):** correções e ajustes pequenos.
- **1.0:** quando o Paulo passar uma semana usando sem achar nada que precise arrumar na hora. Hoje, a edição de
  arquivos (Markdown à mão) ainda impede.

Antes de tudo, deixe as ferramentas deste computador iguais às do GitHub. O GitHub usa sempre a versão estável mais nova; se aqui estiver mais velha, os testes passam aqui e falham lá.

```bash
rustup update stable && rustc --version   # o mesmo Rust (e Cargo) do GitHub
bun upgrade && bun --version               # o mesmo Bun do setup-bun
node --version                             # o Node que o Vite pede
```

Se alguma versão mudou, rodar os testes (`cargo test -p atelier-core`) e o `tsc` aqui antes do commit da versão.

```bash
node scripts/versao.mjs X.Y.Z
git commit -am "Versão X.Y.Z"
git push origin master
gh run watch            # escolha o "testes" deste commit e espere passar
git tag vX.Y.Z          # só com os testes verdes
git push origin vX.Y.Z
```

O workflow "testes" roda os testes do núcleo, confere os nomes e os tipos da tela e compila o app no Windows (sem gerar instalador).

Se os testes falharem: conserte, faça um novo commit e não crie a tag.

O GitHub Actions gera os instaladores, assina as atualizações e publica a release.
