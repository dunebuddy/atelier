// Editor de arquivos .md (src/markdown/): abrir e salvar sem mexer não muda um byte, a mudança do agente entra sem
// perder a de quem escreve e o menu da seleção muda só a marcação do trecho.
//   bun scripts/teste-markdown.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { EditorState, EditorSelection } from "@codemirror/state";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { ensureSyntaxTree } from "@codemirror/language";
import { comBom, decodificar, separador } from "../src/markdown/texto.ts";
import { juntar, mudancas } from "../src/markdown/juntar.ts";
import { conflitos, manterMeu, pegarDoAgente, quebra, receber } from "../src/markdown/deFora.ts";
import { texto as textoCm } from "../src/markdown/base.ts";
import { alternar, alternarBloco, inserirTabela, porLink, temBloco, tirarLink } from "../src/markdown/marcas.ts";
import { destacarCodigo, limparCacheCodigoCor } from "../src/markdown/codigoCor.ts";

// ambiente headless do Bun: `src/janela.ts` (importado por `src/api.ts`) lê `location.search` ao carregar
globalThis.location ??= { search: "", pathname: "/" };
const { juntarCaminho, lerBlocoLista, linkDeArquivo, relativo, srcDaImagem } = await import("../src/markdown/links.ts");
const { filtrarComandos, formatarAgora, formatarMarkdownArquivo, podeSubirDiretorio } = await import("../src/markdown/comandos.ts");

let feitos = 0;
const caso = (nome, f) => { f(); feitos++; console.log(`ok  ${nome}`); };
const exemplo = (n) => readFileSync(new URL(`exemplos-markdown/${n}`, import.meta.url));

const estado = (texto, extra = []) =>
  EditorState.create({ doc: texto, extensions: [quebra.of(EditorState.lineSeparator.of(separador(texto))), markdown({ base: markdownLanguage }), conflitos, extra] });
/** o bastante de uma EditorView para o que só mexe no estado */
const tela = (texto) => ({ state: estado(texto), dispatch(...s) { this.state = this.state.update(...s).state; } });

// ---------------------------------------------------------------- ida e volta

/** o que o app faz: bytes do disco → editor → bytes para gravar */
function idaEVolta(bytes, mexer = (s) => s) {
  const { texto, bom, utf8 } = decodificar(bytes);
  assert.ok(utf8);
  return Buffer.from(comBom(mexer(estado(texto)).sliceDoc(), bom), "utf8");
}

const variantes = (lf) => {
  const crlf = lf.replace(/\n/g, "\r\n");
  return {
    "como está": lf,
    "Windows (CRLF)": crlf,
    "com BOM": `\uFEFF${lf}`,
    "BOM e CRLF": `\uFEFF${crlf}`,
    "sem quebra no fim": lf.replace(/\n+$/, ""),
    "CRLF sem quebra no fim": crlf.replace(/(\r\n)+$/, ""),
    "linhas em branco no fim": `${lf}\n\n\n`,
    "quebras misturadas": crlf.replace("\r\n", "\n"),
    "CR solto": lf.replace("\n", "\r"),
    "espaços no fim das linhas": lf.replace(/\n/g, "  \n"),
  };
};

for (const nome of ["dificil.md", "capitulo.md"]) {
  // no Windows o git pode trazer o exemplo com CRLF: as variantes partem sempre de LF
  const lf = exemplo(nome).toString("utf8").replace(/\r\n/g, "\n");
  for (const [v, texto] of Object.entries(variantes(lf))) {
    caso(`${nome}, ${v}: abrir e salvar dá os mesmos bytes`, () => {
      const bytes = Buffer.from(texto, "utf8");
      assert.ok(idaEVolta(bytes).equals(bytes));
    });
    caso(`${nome}, ${v}: digitar e apagar também`, () => {
      const bytes = Buffer.from(texto, "utf8");
      assert.ok(idaEVolta(bytes, (s) => {
        const meio = s.doc.line(Math.ceil(s.doc.lines / 2)).to;
        const s2 = s.update({ changes: { from: meio, insert: "abc" } }).state;
        return s2.update({ changes: { from: meio, to: meio + 3 } }).state;
      }).equals(bytes));
    });
  }
}
caso("linha nova num arquivo do Windows sai com \\r\\n", () => {
  const s = estado("um\r\ndois\r\n");
  assert.equal(s.update({ changes: { from: 2, insert: s.toText("\r\nmeio") } }).state.sliceDoc(), "um\r\nmeio\r\ndois\r\n");
});
caso("arquivo que não é UTF-8 é reconhecido", () => {
  assert.equal(decodificar(new Uint8Array([0x61, 0xe7, 0xe3, 0x6f])).utf8, false);
});

// ---------------------------------------------------------------- mudança do agente

const base = "# Título\n\nprimeira linha\n\nsegunda linha\n\nterceira linha\n";

caso("em outra parte entra sozinha", () => {
  const r = juntar(base, base.replace("primeira", "PRIMEIRA"), base.replace("terceira", "3a"));
  assert.equal(r.texto, base.replace("primeira", "PRIMEIRA").replace("terceira", "3a"));
  assert.deepEqual(r.conflitos, []);
});
caso("na mesma linha fica a minha e a dele fica guardada", () => {
  const r = juntar(base, base.replace("segunda linha", "minha"), base.replace("segunda linha", "dele"));
  assert.equal(r.texto, base.replace("segunda linha", "minha"));
  assert.equal(r.conflitos.length, 1);
  assert.equal(r.conflitos[0].dele.trim(), "dele");
  assert.equal(r.texto.slice(r.conflitos[0].de, r.conflitos[0].ate).trim(), "minha");
});
caso("a linha que estou escrevendo conta como minha mesmo já salva", () => {
  const r = juntar(base, base, base.replace("segunda linha", "dele"), 4);
  assert.equal(r.texto, base);
  assert.equal(r.conflitos.length, 1);
});
caso("o agente acrescenta no fim de um arquivo sem quebra no fim", () => {
  const b = "um\ndois";
  const r = juntar(b, "um!\ndois", "um\ndois\ntrês");
  assert.equal(r.texto, "um!\ndois\ntrês");
  assert.deepEqual(r.conflitos, []);
});
caso("os dois fazendo a mesma mudança não é conflito", () => {
  const m = base.replace("primeira", "1a");
  assert.deepEqual(juntar(base, m, m), { texto: m, conflitos: [] });
});

// bases aleatórias: sem mudança de um lado, o resultado é o outro; e `mudancas` leva de um texto ao outro
caso("20 mil casos aleatórios de junção", () => {
  let semente = 7;
  const acaso = (n) => (semente = (semente * 48271) % 2147483647) % n;
  const letras = ["a", "b", "c", "", "d d"];
  const um = () => Array.from({ length: acaso(8) }, () => letras[acaso(letras.length)]).join("\n") + (acaso(2) ? "\n" : "");
  for (let i = 0; i < 20000; i++) {
    const b = um(), x = um();
    assert.equal(juntar(b, x, b).texto, x);
    assert.equal(juntar(b, b, x).texto, x);
    assert.deepEqual(juntar(b, x, x).conflitos, []);
    let t = b;
    for (const m of [...mudancas(b, x)].reverse()) t = t.slice(0, m.from) + m.insert + t.slice(m.to);
    assert.equal(t, x);
    const y = um(), r = juntar(b, x, y);
    for (const c of r.conflitos) assert.ok(0 <= c.de && c.de <= c.ate && c.ate <= r.texto.length);
  }
});

for (const nl of ["\n", "\r\n"]) {
  const de = (s) => s.replace(/\n/g, nl);
  const nome = nl === "\n" ? "LF" : "CRLF";
  caso(`${nome}: no editor, o cursor fica onde estava e o resto entra`, () => {
    const v = tela(de(base));
    const aqui = v.state.doc.line(3).to;
    v.dispatch({ changes: { from: aqui, insert: " minha" }, selection: { anchor: aqui + 6 } });
    const n = receber(v, de(base), de(base.replace("# Título", "# Outro título\n\nlinha nova").replace("terceira", "3a")), 2);
    assert.equal(n, 0);
    assert.equal(v.state.sliceDoc(), de(base.replace("# Título", "# Outro título\n\nlinha nova").replace("primeira linha", "primeira linha minha").replace("terceira", "3a")));
    assert.equal(v.state.selection.main.head, v.state.doc.line(5).to);
  });
  for (const [escolha, faz, fica] of [["manter a minha", manterMeu, "minha"], ["pegar a do agente", pegarDoAgente, "dele"]]) {
    caso(`${nome}: conflito na mesma linha, ${escolha}`, () => {
      const v = tela(de(base));
      const l = v.state.doc.line(5);
      v.dispatch({ changes: { from: l.from, to: l.to, insert: "minha" } });
      assert.equal(receber(v, de(base), de(base.replace("segunda linha", "dele"))), 1);
      assert.equal(v.state.sliceDoc(), de(base.replace("segunda linha", "minha")));
      faz(v);
      assert.equal(v.state.sliceDoc(), de(base.replace("segunda linha", fica)));
      assert.equal(v.state.field(conflitos).lista.length, 0);
    });
  }
}
caso("o conflito some quando o agente passa a escrever o mesmo que eu", () => {
  const v = tela(base);
  const l = v.state.doc.line(5);
  v.dispatch({ changes: { from: l.from, to: l.to, insert: "minha" } });
  const dele = base.replace("segunda linha", "dele");
  assert.equal(receber(v, base, dele), 1);
  assert.equal(receber(v, dele, base.replace("segunda linha", "minha")), 0);
});
caso("o agente apaga a linha que eu mudei: pegar a dele tira a linha", () => {
  const v = tela(base);
  const l = v.state.doc.line(5);
  v.dispatch({ changes: { from: l.from, to: l.to, insert: "minha" } });
  const dele = base.replace("segunda linha\n", "");
  assert.equal(receber(v, base, dele), 1);
  pegarDoAgente(v);
  assert.equal(v.state.sliceDoc(), dele);
});
caso("eu apago a linha que o agente mudou: pegar a dele traz de volta", () => {
  const v = tela(base);
  const l = v.state.doc.line(5);
  v.dispatch({ changes: { from: l.from, to: l.to + 1 } });
  const dele = base.replace("segunda linha", "dele");
  assert.equal(receber(v, base, dele), 1);
  pegarDoAgente(v);
  assert.equal(v.state.sliceDoc(), dele);
});
for (const b of ["um\ndois", "um\ndois\n"]) {
  for (const [meu, dele] of [[b.replace("dois", "meu"), b.replace("dois", "dele")], [b.replace("dois", "meu"), "um"], ["um", b.replace("dois", "dele")]]) {
    caso(`conflito na última linha ${JSON.stringify([b, meu, dele])}`, () => {
      const v = tela(b);
      v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: v.state.toText(meu) } });
      assert.ok(receber(v, b, dele) > 0);
      assert.equal(v.state.sliceDoc(), meu);
      pegarDoAgente(v);
      assert.equal(v.state.sliceDoc(), dele);
    });
  }
}
caso("3 mil casos aleatórios no editor: sem mudança minha vale o disco; com, pegar a dele resolve", () => {
  let semente = 11;
  const acaso = (n) => (semente = (semente * 48271) % 2147483647) % n;
  const letras = ["a", "b", "c", "", "d d"];
  const um = () => Array.from({ length: acaso(7) }, () => letras[acaso(letras.length)]).join("\n") + (acaso(2) ? "\n" : "");
  const troca = (v, t) => v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: v.state.toText(t) } });
  for (let i = 0; i < 3000; i++) {
    const b = um(), x = um(), y = um();
    const limpo = tela(b);
    assert.equal(receber(limpo, b, y), 0);
    assert.equal(limpo.state.sliceDoc(), y);
    const v = tela(b);
    troca(v, x);
    receber(v, b, y);
    const tinha = v.state.field(conflitos).lista;
    for (const c of tinha) assert.ok(0 <= c.de && c.de <= c.ate && c.ate <= v.state.doc.length, JSON.stringify([b, x, y, c]));
    pegarDoAgente(v);
    assert.equal(receber(v, y, y), 0);
  }
});
caso("o agente regrava o arquivo com quebra do Windows", () => {
  const v = tela(base);
  receber(v, base, base.replace(/\n/g, "\r\n"));
  assert.equal(v.state.sliceDoc(), base.replace(/\n/g, "\r\n"));
});

// ---------------------------------------------------------------- menu da seleção

/** `«` e `»` marcam a seleção no texto de exemplo */
function escolhido(com) {
  const de = com.indexOf("«"), ate = com.indexOf("»") - 1;
  const v = tela(com.replace(/[«»]/g, ""));
  v.dispatch({ selection: EditorSelection.range(de, ate) });
  return v;
}
const marca = (nome, com, f, fica) => caso(nome, () => { const v = escolhido(com); f(v); assert.equal(v.state.sliceDoc(), fica); });

marca("negrito numa palavra", "uma «palavra» aqui\n", (v) => alternar(v, "negrito"), "uma **palavra** aqui\n");
marca("negrito sai", "uma **«palavra»** aqui\n", (v) => alternar(v, "negrito"), "uma palavra aqui\n");
marca("tirar de um pedaço só", "**um «dois» três**\n", (v) => alternar(v, "negrito"), "**um** dois **três**\n");
marca("itálico não mexe no negrito em volta", "**um «dois» três**\n", (v) => alternar(v, "italico"), "**um *dois* três**\n");
marca("espaço nas pontas fica de fora", "uma« palavra »aqui\n", (v) => alternar(v, "riscado"), "uma ~~palavra~~ aqui\n");
marca("juntar com o que já era negrito", "«um **dois** três»\n", (v) => alternar(v, "negrito"), "**um dois três**\n");
marca("código", "rode «bun test» agora\n", (v) => alternar(v, "codigo"), "rode `bun test` agora\n");
marca("lista com várias linhas não marca o sinal", "- «um\n- dois»\n", (v) => alternar(v, "negrito"), "- **um**\n- **dois**\n");
marca("célula de tabela", "| a | «b» |\n| --- | --- |\n", (v) => alternar(v, "negrito"), "| a | **b** |\n| --- | --- |\n");
marca("título", "um «título» de seção\n", (v) => alternarBloco(v, "h2"), "## um título de seção\n");
marca("título sai", "## um «título»\n", (v) => alternarBloco(v, "h2"), "um título\n");
marca("lista", "«um\ndois»\n", (v) => alternarBloco(v, "lista"), "- um\n- dois\n");
marca("link", "veja «o manual» depois\n", (v) => porLink(v, "docs/manual (v2).md"), "veja [o manual](<docs/manual (v2).md>) depois\n");
marca("tirar link", "veja [«o manual»](a.md) depois\n", tirarLink, "veja o manual depois\n");
marca("no Windows", "um\r\n«dois»\r\n", () => {}, "um\r\ndois\r\n");

// ---------------------------------------------------------------- regressão listas mistas (#113) + blocos ricos (0 bytes)

const listasMistas113 = [
  ["comum + tarefa", "- um\n- [ ] três"],
  ["vários comuns + tarefa", "- um\n- dois\n- [ ] três"],
  ["tarefa + comum", "- [ ] tarefa\n- item comum"],
  ["alternados", "- um\n- [ ] dois\n- três\n- [x] quatro"],
  ["aninhada mista em item comum", "- um\n  - dois\n  - [ ] três\n- quatro"],
  ["aninhada mista em tarefa", "- [ ] tarefa\n  - sub-item\n  - [x] sub-tarefa"],
  ["numerada mista com tarefa", "1. um\n2. [ ] dois\n3. três"],
  ["pura de tarefas", "- [ ] a\n- [x] b"],
  ["pura comum", "- a\n- b"],
  ["pura numerada", "1. um\n2. dois"],
  ["pura aninhada comum", "- um\n  - dois\n- três"],
  ["sublista de tarefas em item comum", "- um\n  - [ ] sub-tarefa\n- dois"],
  ["sublista comum em tarefa", "- [ ] tarefa\n  - sub-item"],
];

for (const [nome, md] of listasMistas113) {
  for (const [rotulo, textoCaso] of [["LF", md], ["CRLF", md.replace(/\n/g, "\r\n")]]) {
    caso(`#113 lista (${nome}, ${rotulo}): 0 bytes alterados no round-trip`, () => {
      const bytes = Buffer.from(textoCaso, "utf8");
      const saida = idaEVolta(bytes, (s) => {
        ensureSyntaxTree(s, s.doc.length, 100);
        return s;
      });
      assert.ok(saida.equals(bytes));
      assert.ok(!/^- \[ \] $/m.test(saida.toString("utf8")));
    });
  }
}

const blocosRicos = [
  ["bloco mermaid", "Texto antes.\n\n```mermaid\nflowchart LR\n  A[Início] --> B{Decisão}\n  B -->|Sim| C[Fim]\n```\n\nTexto depois.\n"],
  ["bloco atelier-lista", "# Projetos\n\n```atelier-lista\ntipos: Task, Bug\nrelacao: Pai\nordenar: Título\ncolunas: Status, Prioridade\n```\n"],
  ["blocos de código com linguagens", "```ts\nconst x: number = 42;\n// comentário\n```\n\n```python\ndef soma(a, b):\n    return a + b\n```\n\n```desconhecida\nqualquer coisa\n```\n"],
  ["tabelas desalinhadas", "| Nome|Valor | Obs|\n|---|:---:|---:|\n| item 1 | 10 | com \\| barra |\n|item 2|20|\n"],
  ["HTML e comentários", "<!-- comentário secreto -->\n<details>\n  <summary>Abrir</summary>\n  <div class=\"box\">conteúdo</div>\n</details>\n"],
  ["cabeçalho YAML", "---\ntitulo: Documento de Teste\ntags: [atelier, markdown]\nnumero: 115\n---\n\n# Corpo\n"],
  ["menções #código e links atelier://", "Relacionado a #a3f9c21 e #00ff12a.\n\nVeja atelier://doc/a3f9c21 e [🔒 Token](atelier://cofre/99a1).\n"],
  ["links e imagens com espaços", "Manual: [guia oficial](<docs/manual v2 (final).pdf>)\n\n![captura](insumos/print%20de%20tela.png)\n"],
];

for (const [nome, md] of blocosRicos) {
  for (const [rotulo, textoCaso] of [["LF", md], ["CRLF", md.replace(/\n/g, "\r\n")]]) {
    caso(`round-trip (${nome}, ${rotulo}): 0 bytes alterados`, () => {
      const bytes = Buffer.from(textoCaso, "utf8");
      const saida = idaEVolta(bytes, (s) => {
        ensureSyntaxTree(s, s.doc.length, 100);
        return s;
      });
      assert.ok(saida.equals(bytes));
    });
  }
}

// ---------------------------------------------------------------- coloração de sintaxe (codigoCor)

caso("codigoCor: destaca TypeScript e mapeia spans HAST exatos sem alterar texto", () => {
  limparCacheCodigoCor();
  const cod = "const valor = 42;\n// comentário";
  const spans = destacarCodigo("ts", cod);
  assert.ok(spans.length >= 3);
  for (const sp of spans) {
    assert.ok(sp.de >= 0 && sp.de < sp.ate && sp.ate <= cod.length);
    assert.ok(sp.classe.includes("hljs-"));
  }
  assert.ok(spans.some((sp) => cod.slice(sp.de, sp.ate) === "const" && sp.classe.includes("hljs-keyword")));
  assert.ok(spans.some((sp) => cod.slice(sp.de, sp.ate) === "42" && sp.classe.includes("hljs-number")));
  assert.ok(spans.some((sp) => cod.slice(sp.de, sp.ate) === "// comentário" && sp.classe.includes("hljs-comment")));
});

caso("codigoCor: ignora mermaid, atelier-lista, vazio e linguagem desconhecida sem erro", () => {
  assert.deepEqual(destacarCodigo("mermaid", "flowchart LR\n  A --> B"), []);
  assert.deepEqual(destacarCodigo("atelier-lista", "tipos: Task"), []);
  assert.deepEqual(destacarCodigo("linguagem-que-nao-existe", "foo = 1"), []);
  assert.deepEqual(destacarCodigo("", "const x = 1;"), []);
  assert.deepEqual(destacarCodigo("ts", ""), []);
});

caso("codigoCor: aceita CodeInfo com metadados e mantém cache LRU de 64 blocos", () => {
  limparCacheCodigoCor();
  const a = destacarCodigo("ts title=teste.ts", "const k = 1;");
  const b = destacarCodigo("ts", "const k = 1;");
  assert.strictEqual(a, b);
  for (let i = 0; i < 70; i++) destacarCodigo("js", `const v${i} = ${i};`);
  const c = destacarCodigo("ts", "const k = 1;");
  assert.notStrictEqual(a, c);
  assert.deepEqual(a, c);
});

caso("codigoCor: mapeamento em FencedCode normal e indentado em lista preserva o texto", () => {
  const doc = "- item\n  ```py\n  def f():\n      return 1\n  ```\n";
  const s = estado(doc);
  const arvore = ensureSyntaxTree(s, s.doc.length, 100);
  let achou = false;
  arvore.iterate({
    enter(n) {
      if (n.name !== "FencedCode") return;
      achou = true;
      const partes = n.node.getChildren("CodeText");
      assert.equal(partes.length, 2);
      const segs = [];
      let codigo = "";
      for (const p of partes) {
        const txt = s.doc.sliceString(p.from, p.to);
        segs.push({ docFrom: p.from, ini: codigo.length, fim: codigo.length + txt.length });
        codigo += txt;
      }
      const spans = destacarCodigo("py", codigo);
      const mapeados = [];
      for (const t of spans) {
        for (const seg of segs) {
          if (seg.fim <= t.de || seg.ini >= t.ate) continue;
          const ini = Math.max(t.de, seg.ini);
          const fim = Math.min(t.ate, seg.fim);
          if (fim > ini) mapeados.push({ from: seg.docFrom + (ini - seg.ini), to: seg.docFrom + (fim - seg.ini), classe: t.classe });
        }
      }
      assert.ok(mapeados.some((m) => s.doc.sliceString(m.from, m.to) === "def" && m.classe.includes("hljs-keyword")));
      assert.ok(mapeados.some((m) => s.doc.sliceString(m.from, m.to) === "return" && m.classe.includes("hljs-keyword")));
      assert.ok(mapeados.some((m) => s.doc.sliceString(m.from, m.to) === "1" && m.classe.includes("hljs-number")));
    },
  });
  assert.ok(achou);
  assert.equal(s.sliceDoc(), doc);
});

// ---------------------------------------------------------------- novos helpers de marcas.ts

marca("lista numerada em várias linhas", "«um\ndois\ntrês»\n", (v) => alternarBloco(v, "numerada"), "1. um\n2. dois\n3. três\n");
marca("lista numerada sai", "1. «um\n2. dois»\n", (v) => alternarBloco(v, "numerada"), "um\ndois\n");
marca("citação aplica", "«linha um\nlinha dois»\n", (v) => alternarBloco(v, "citacao"), "> linha um\n> linha dois\n");
marca("citação sai", "> «linha um\n> linha dois»\n", (v) => alternarBloco(v, "citacao"), "linha um\nlinha dois\n");
marca("bloco de código envolve linhas", "«const a = 1;\nconst b = 2;»\n", (v) => alternarBloco(v, "codigoBloco"), "```\nconst a = 1;\nconst b = 2;\n```\n");
marca("bloco de código remove cercas", "```ts\nconst «a» = 1;\n```\n", (v) => alternarBloco(v, "codigoBloco"), "const a = 1;\n");
caso("bloco de código em linha vazia cria cerca e posiciona cursor dentro", () => {
  const v = tela("");
  alternarBloco(v, "codigoBloco");
  assert.equal(v.state.sliceDoc(), "```\n\n```");
  assert.equal(v.state.selection.main.head, 4);
  assert.equal(temBloco(v.state, "codigoBloco"), true);
});
caso("inserirTabela e temBloco('tabela') funcionam sem duplicar", () => {
  const v = tela("");
  alternarBloco(v, "tabela");
  assert.equal(v.state.sliceDoc(), "| Coluna 1 | Coluna 2 |\n| --- | --- |\n|   |   |\n|   |   |");
  assert.equal(temBloco(v.state, "tabela"), true);
  const antes = v.state.sliceDoc();
  alternarBloco(v, "tabela");
  assert.equal(v.state.sliceDoc(), antes);
  const v2 = tela("Parágrafo");
  v2.dispatch({ selection: EditorSelection.cursor(9) });
  inserirTabela(v2, 2, 3);
  assert.ok(v2.state.sliceDoc().startsWith("Parágrafo\n\n| Coluna 1 | Coluna 2 | Coluna 3 |"));
});
caso("porLink atualiza URL quando cursor está dentro de link sem seleção", () => {
  const v = tela("veja [manual](velho.md) aqui");
  v.dispatch({ selection: EditorSelection.cursor(8) });
  porLink(v, "novo/manual v2.md");
  assert.equal(v.state.sliceDoc(), "veja [manual](<novo/manual v2.md>) aqui");
});

// ---------------------------------------------------------------- helpers neutros de links.ts e comandos.ts

caso("links.ts: lerBlocoLista normaliza acentos e preserva dois-pontos no valor", () => {
  const cfg = lerBlocoLista("Tipos: Task, Bug\nRelação: Pai\nOrdenar: Criado: desc\nColunas: Status\nlinha ignorada");
  assert.deepEqual(cfg, {
    tipos: "Task, Bug",
    relacao: "Pai",
    ordenar: "Criado: desc",
    colunas: "Status",
  });
});

caso("links.ts: juntarCaminho, relativo, linkDeArquivo e srcDaImagem", () => {
  assert.equal(juntarCaminho("/home/u/ws/doc", "insumos/../artefatos/a.pdf"), "/home/u/ws/doc/artefatos/a.pdf");
  assert.equal(juntarCaminho("/", ".."), "/");
  assert.equal(relativo("/home/u/ws/a", "/home/u/ws/b/foto.png"), "../b/foto.png");
  assert.equal(linkDeArquivo("insumos/relatorio #1.pdf", "/home/u/ws/doc"), "insumos/relatorio%20%231.pdf");
  assert.equal(linkDeArquivo("../outro/a.pdf", "/home/u/ws/doc"), "file:///home/u/ws/outro/a.pdf");
  assert.equal(linkDeArquivo("/home/u/ws/doc/insumos/ok.txt", "/home/u/ws/doc"), "insumos/ok.txt");
  assert.equal(linkDeArquivo("/tmp/fora.txt", "/home/u/ws/doc"), "file:///tmp/fora.txt");
  assert.equal(linkDeArquivo("C:\\Users\\p\\fora.txt", "C:\\Users\\p\\ws\\doc"), "file:///C:/Users/p/fora.txt");
  assert.equal(linkDeArquivo("C:\\Users\\p\\ws\\doc\\insumos\\ok.txt", "C:\\Users\\p\\ws\\doc"), "insumos/ok.txt");
  assert.equal(srcDaImagem("https://exemplo.com/a.png", "/home/u/ws/doc"), "https://exemplo.com/a.png");
  assert.equal(srcDaImagem("data:image/png;base64,AAA", "/home/u/ws/doc"), "data:image/png;base64,AAA");
  assert.ok(srcDaImagem("insumos/foto.png", "/home/u/ws/doc").includes(encodeURIComponent("/home/u/ws/doc/insumos/foto.png")));
  assert.ok(srcDaImagem("file:///home/u/foto.png").includes(encodeURIComponent("/home/u/foto.png")));
  assert.equal(srcDaImagem("insumos/foto.png"), "insumos/foto.png");
});

caso("comandos.ts: novos comandos /, apelidos EN/PT, limite de '..' e formatação de arquivo", () => {
  assert.ok(filtrarComandos("livelist").some((c) => c.id === "livelist"));
  assert.ok(filtrarComandos("listaaovivo").some((c) => c.id === "livelist"));
  assert.ok(filtrarComandos("now").some((c) => c.id === "now"));
  assert.ok(filtrarComandos("agora").some((c) => c.id === "now"));
  assert.ok(filtrarComandos("mention").some((c) => c.id === "mention"));
  assert.ok(filtrarComandos("mencao").some((c) => c.id === "mention"));
  assert.ok(filtrarComandos("file").some((c) => c.id === "file"));
  assert.ok(filtrarComandos("arquivo").some((c) => c.id === "file"));
  assert.match(formatarAgora(new Date(2026, 11, 25, 14, 5)), /^25\/12\/2026 14:05 $/);
  assert.equal(podeSubirDiretorio("/home/u/ws", 0), true);
  assert.equal(podeSubirDiretorio("/", 0), false);
  assert.equal(podeSubirDiretorio("C:/", 0), false);
  assert.equal(podeSubirDiretorio("/home/u/ws", 8), false);
  assert.equal(formatarMarkdownArquivo("image", "insumos/print (1).png", "/home/u/ws"), "![print (1).png](insumos/print%20%281%29.png)");
  assert.equal(formatarMarkdownArquivo("file", "insumos/doc (v2).pdf", "/home/u/ws"), "[doc (v2).pdf](insumos/doc%20%28v2%29.pdf)");
});

caso("links.ts: checklist em subpasta preserva caminho relativo ../insumos/... sem file:/// e resolve srcDaImagem", () => {
  // subpasta padrão do documento (artefatos / rascunho / subnível)
  assert.equal(
    linkDeArquivo("/home/u/ws/doc/insumos/foto.png", "/home/u/ws/doc/artefatos"),
    "../insumos/foto.png",
  );
  assert.equal(
    linkDeArquivo("../insumos/foto.png", "/home/u/ws/doc/artefatos"),
    "../insumos/foto.png",
  );
  assert.equal(
    linkDeArquivo("/home/u/ws/doc/insumos/print #1 (tela).png", "/home/u/ws/doc/rascunho"),
    "../insumos/print%20%231%20(tela).png",
  );
  assert.equal(
    formatarMarkdownArquivo("image", "/home/u/ws/doc/insumos/foto.png", "/home/u/ws/doc/artefatos"),
    "![foto.png](../insumos/foto.png)",
  );
  assert.equal(
    formatarMarkdownArquivo("image", "/home/u/ws/doc/insumos/print #1 (tela).png", "/home/u/ws/doc/artefatos"),
    "![print #1 (tela).png](../insumos/print%20%231%20%28tela%29.png)",
  );
  assert.equal(
    linkDeArquivo("/home/u/ws/doc/insumos/foto.png", "/home/u/ws/doc/artefatos/sub"),
    "../../insumos/foto.png",
  );
  // documento real em itens/<código>-<slug>/...
  assert.equal(
    linkDeArquivo("/home/u/ws/itens/a3f9c21-proj/insumos/foto.png", "/home/u/ws/itens/a3f9c21-proj/artefatos"),
    "../insumos/foto.png",
  );
  assert.equal(
    linkDeArquivo("/home/u/ws/itens/b444444-outro/insumos/foto.png", "/home/u/ws/itens/a3f9c21-proj/artefatos"),
    "file:///home/u/ws/itens/b444444-outro/insumos/foto.png",
  );
  // Windows
  assert.equal(
    linkDeArquivo("C:\\Users\\p\\ws\\doc\\insumos\\foto.png", "C:\\Users\\p\\ws\\doc\\artefatos"),
    "../insumos/foto.png",
  );
  assert.equal(
    linkDeArquivo("../insumos/foto.png", "C:\\Users\\p\\ws\\doc\\artefatos"),
    "../insumos/foto.png",
  );
  assert.equal(
    linkDeArquivo("C:\\Users\\p\\fora.txt", "C:\\Users\\p\\ws\\doc\\artefatos"),
    "file:///C:/Users/p/fora.txt",
  );
  // preview de imagem com ../insumos/... (inclusive com caracteres codificados)
  assert.ok(
    srcDaImagem("../insumos/foto.png", "/home/u/ws/doc/artefatos")
      .includes(encodeURIComponent("/home/u/ws/doc/insumos/foto.png")),
  );
  assert.ok(
    srcDaImagem("../insumos/print%20%231%20%28tela%29.png", "/home/u/ws/doc/artefatos")
      .includes(encodeURIComponent("/home/u/ws/doc/insumos/print #1 (tela).png")),
  );
  assert.equal(
    relativo("/home/u/ws/doc/artefatos", "/home/u/ws/doc/insumos/foto.png"),
    "../insumos/foto.png",
  );
});

caso("CRLF: inserção múltipla de arquivos via texto(...) preserva \\r\\n sem injetar \\n cru", () => {
  const v = tela("inicio\r\nfim\r\n");
  const pos = v.state.doc.line(1).to;
  const partes = [
    formatarMarkdownArquivo("image", "/home/u/ws/doc/insumos/a.png", "/home/u/ws/doc/artefatos"),
    formatarMarkdownArquivo("file", "/home/u/ws/doc/insumos/b.pdf", "/home/u/ws/doc/artefatos") + " ",
  ];
  const insercao = textoCm("\n" + partes.join("\n"));
  v.dispatch({
    changes: { from: pos, to: pos, insert: insercao },
    selection: { anchor: pos + insercao.length },
  });
  const final = v.state.sliceDoc();
  assert.equal(final, "inicio\r\n![a.png](../insumos/a.png)\r\n[b.pdf](../insumos/b.pdf) \r\nfim\r\n");
  // garante que nenhum \n cru (sem \r imediatamente antes) foi injetado
  assert.equal(/(^|[^\r])\n/.test(final), false);
});

console.log(`\n${feitos} casos, todos certos`);
