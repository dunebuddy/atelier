# Ícone do atelier — o pedido

Prompt para quem for desenhar (um agente como o Codex, um gerador de imagem ou uma pessoa).

## O que o programa é

O **atelier** é um app desktop pessoal (Windows e Linux), tipo um Notion sob medida. Ele guarda **itens com
propriedades** (o dono decide quais: status, datas, listas, ligações entre itens) e os mostra em **visões** (tabela,
lista, kanban, linha do tempo). Cada item pode ter uma **pasta de trabalho** e uma **bancada**: um painel de janelas
lado a lado (páginas, arquivos, terminais) onde o dono trabalha junto com **agentes de IA**, que têm controle total do
app via MCP. Serve para qualquer coisa: o trabalho do dia, um projeto, uma aventura de RPG.

O nome vem de ateliê: a oficina, a **bancada** onde se trabalha. Até a v0.7.x "bancada" era também o nome de cada base do app; desde a v0.8.0 a base se chama **workspace**, e "bancada" ficou só para a mesa interna de abas, que ainda carrega a imagem do ateliê.

## O que o ícone precisa ser

- **Simples**: lê bem a 16 px (bandeja do Windows, barra de título) e a 256 px (atalho, instalador).
- Fundo em quadrado arredondado, cores chapadas, sem degradê, sem sombra, sem texto além de no máximo uma letra.
- Paleta do tema padrão do app (Nord): azul `#5E81AC`, gelo `#88C0D0`, escuro `#2E3440`, claro `#ECEFF4`, e um
  toque de âmbar `#EBCB8B` se precisar de destaque.
- Nada de pincel, paleta de pintor ou cavalete (o "atelier" aqui é oficina de trabalho, não de pintura).

## Ideias que valem

1. **A bancada** (a marca nasceu da base do app, hoje workspace): um tampo com dois pés, visto de frente (já é a marca dentro do app).
2. **O painel**: três blocos lado a lado, um alto e dois baixos (o painel de trabalho em mosaico).
3. **A letra**: um "a" minúsculo de serifa, com um pontinho de destaque (o agente trabalhando junto).

Entregar em SVG 1024×1024 (a fonte do `tauri icon`, que gera todos os tamanhos e o `.ico`).
