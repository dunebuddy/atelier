// Editor de arquivos .md (src/markdown/): abrir e salvar sem mexer não muda um byte, a mudança do agente entra sem
// perder a de quem escreve e o menu da seleção muda só a marcação do trecho.
//   bun scripts/teste-markdown.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { EditorState, EditorSelection } from "@codemirror/state";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { comBom, decodificar, separador } from "../src/markdown/texto.ts";
import { juntar, mudancas } from "../src/markdown/juntar.ts";
import { conflitos, manterMeu, pegarDoAgente, quebra, receber } from "../src/markdown/deFora.ts";
import { alternar, alternarBloco, porLink, tirarLink } from "../src/markdown/marcas.ts";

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

console.log(`\n${feitos} casos, todos certos`);
