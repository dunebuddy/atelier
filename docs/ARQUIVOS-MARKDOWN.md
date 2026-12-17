# Arquivos Markdown editáveis ao vivo (issue #88)

Estudo de 2026-12-17, aprovado no mesmo dia (decisões na #88). **Os arquivos `.md` já são editados com o CodeMirror**;
os documentos continuam no Tiptap até a #115. O que ficou no app está em [No app](#no-app).

## Recomendação

**CodeMirror 6, com a marcação desenhada por cima do texto, no estilo Obsidian** (a marcação aparece na linha do
cursor). O que se edita é o próprio texto do arquivo, então nada é reescrito. O estilo Notion (marcação sempre
escondida) sai do mesmo código, trocando uma opção.

O editor dos documentos (Tiptap) continua nos documentos, mas não serve para arquivos: ao salvar, ele reescreve o
arquivo inteiro e estraga o cabeçalho YAML, o HTML e as notas de rodapé.

## As opções

| | CodeMirror 6 (recomendado) | Tiptap (o dos documentos) | Milkdown |
|---|---|---|---|
| Como guarda | o texto do arquivo | árvore própria, convertida de volta | árvore própria, convertida de volta |
| Arquivo difícil de 57 linhas, sem mexer em nada | **0 linhas mudam** | 35 linhas mudam ou somem | 26 linhas mudam ou somem |
| Capítulo comum de 41 linhas | **0** | 5 | 8 |
| Estilo Notion / Obsidian | os dois | só Notion | só Notion |
| Abrir 5 mil linhas | 65 ms | 420 ms | 300 ms |
| Processador por tecla em 5 mil linhas | 5 ms | 46 ms (engasga) | 15 ms |
| Comentários em trechos | grifo anda junto com o texto | dá para fazer | dá para fazer |
| Agente muda o arquivo | entra só o que mudou; o cursor fica | recarrega tudo | recarrega tudo (se fizer como o Tiptap) |
| Trabalho | escrever o desenho (~600 linhas no protótipo) | já existe | trocar de biblioteca |
| Tamanho que entra no app | ~190 KB comprimido (560 KB), +5 MB em `node_modules` | 0 | ~150 KB comprimido |

## Ida e volta (o que muda ao salvar)

| No arquivo | CodeMirror | Tiptap | Milkdown |
|---|---|---|---|
| Cabeçalho YAML | igual | vira um título no meio do texto | quebrado (sem o complemento de YAML) |
| HTML e comentário `<!-- -->` | igual | vira texto (`&lt;div&gt;`) | igual |
| Notas de rodapé | igual | ganham `\` e se juntam | igual |
| Tabela (alinhamento) | igual | perde o alinhamento | realinha as colunas |
| Listas com `*` e `+` | igual | viram `-` | recuo muda |
| Linhas em branco a mais | igual | somem | somem |
| Linhas quebradas à mão | igual | viram uma só | igual |
| Título sublinhado, link `[x][ref]`, `~~~` | igual | convertidos | convertidos |
| Quebras de linha do Windows | igual | não testado | não testado |

CodeMirror: conferido nos dois estilos. Abrir não muda nada; digitar uma letra muda só aquela linha; apagar volta
byte por byte.

Como foi medido: Chromium sem janela, versão montada (não a de desenvolvimento), num Ryzen 7 9800X3D. Num
computador mais fraco os números sobem, mas a proporção é a mesma. O Milkdown foi testado só com o básico e o GFM,
fora do protótipo.

## Notion ou Obsidian

- **Obsidian:** previsível, porque se vê o que se está apagando. A linha "abre" quando o cursor entra.
- **Notion:** mais limpo, mas como o arquivo é texto, apagar e digitar na beirada de um negrito ou link precisa de
  regras próprias. O protótipo tem as duas principais (apagar e espaço no fim do negrito); outras vão aparecer com o
  uso.
- Nos dois, as linhas em branco do arquivo aparecem na tela, e tabela dentro de lista ou citação fica como texto.

## Formatar

Os dois jeitos: atalhos do Markdown (`# `, `- `, `- [ ] `, `**negrito**`) e o menu `/`, que só escreve Markdown.
Ctrl+B e Ctrl+I.

## Comentários

Hoje o comentário guarda o trecho como se lê, com um pouco do texto em volta. No protótipo ele é achado do mesmo
jeito dentro do editor (tirando a marcação) e o grifo anda junto enquanto se digita: o formato do
`.comentarios.json` não precisa mudar. Falta resolver: trecho dentro de tabela (não grifa) e trecho que atravessa
parágrafos.

## Agente mudando durante a edição

- Sem mudança pendente: entra na hora, só o que mudou; cursor e desfazer continuam.
- Com mudança pendente em linhas diferentes: junta os dois e avisa.
- Na mesma linha: pergunta "ficar com o do agente" ou "com o meu".

Hoje o app só avisa e oferece recarregar, perdendo a edição.

## No app

- `src/components/EditorMarkdown.tsx` (editor e menu da seleção) e `src/markdown/` (o desenho, o menu `/`, as
  marcas, a busca, os bytes e a junção com o disco). Só é baixado quando se clica em Editar.
- O "Ver" continua como antes, com os comentários e o Mermaid desenhado.
- Abrir e salvar sem mexer não muda um byte: quebra do Windows, BOM e fim do arquivo ficam. Arquivo que não é UTF-8
  não abre para editar.
- Disco mudou com o editor aberto: o que é de outra parte entra sozinho; na mesma linha, pergunta, e enquanto não se
  escolhe nada é gravado. A linha em uso (digitada há menos de 30 s) pergunta mesmo que o auto-salvar já a tenha
  gravado.
- Teste: `bun scripts/teste-markdown.mjs` (bytes, junção e marcas).

Ficou para depois:

1. Mermaid desenhado dentro do editor (hoje: bloco de código; o desenho aparece no "Ver").
2. Comentários durante a edição (grifo e caixinha ao selecionar).
3. Colar e soltar imagem.
4. Os documentos (#115) e, depois, os outros arquivos de texto com cores.

## O protótipo

`src/prototipo/` (fora do git, como a Galeria; só existe na pasta em que foi feito). Sem o núcleo e sem gravar nada:

```
bun src/prototipo/servir.mjs <porta>
```
