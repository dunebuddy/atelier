// O arquivo mudou no disco (o agente) com o editor aberto: entra só o que mudou, o cursor fica, e onde os dois
// mexeram na mesma linha a escolha é de quem escreve.
import { Annotation, Compartment, EditorState, StateEffect, StateField, Text, Transaction } from "@codemirror/state";
import { Decoration, DecorationSet, EditorView } from "@codemirror/view";
import { Conflito, diferencas, juntar, linhasDe, mudancas, porLinha } from "./juntar";
import { separador } from "./texto";
import { texto } from "./base";

/** Marca o que não foi digitado aqui. */
export const veioDeFora = Annotation.define<boolean>();
/** A quebra de linha do arquivo, trocável: o agente pode regravar com outra. */
export const quebra = new Compartment();

const definir = StateEffect.define<Conflito[]>();

export const conflitos = StateField.define<{ lista: Conflito[]; decos: DecorationSet }>({
  create: () => ({ lista: [], decos: Decoration.none }),
  update(v, tr) {
    let lista = v.lista;
    if (tr.docChanged) lista = lista.map((c) => ({ ...c, de: tr.changes.mapPos(c.de, -1), ate: tr.changes.mapPos(c.ate, c.de === c.ate ? -1 : 1) }));
    for (const e of tr.effects) if (e.is(definir)) lista = e.value;
    if (lista === v.lista) return v;
    const linhas = new Set<number>();
    for (const c of lista) {
      for (let p = c.de; ; ) {
        const l = tr.state.doc.lineAt(p);
        linhas.add(l.from);
        p = l.to + 1;
        if (p >= c.ate) break;
      }
    }
    return { lista, decos: Decoration.set([...linhas].sort((a, b) => a - b).map((p) => Decoration.line({ class: "md-conflito" }).range(p))) };
  },
  provide: (f) => EditorView.decorations.from(f, (v) => v.decos),
});

/**
 * Cada trecho suspeito (o que já estava em aberto e o que acabou de aparecer) contra o disco de agora: onde o texto
 * já bate com o disco não há conflito; onde não bate, a versão do agente é a do disco. Posições e textos com "\n".
 */
function contraODisco(meu: Text, disco: string, suspeitos: { de: number; ate: number }[]): Conflito[] {
  const a = linhasDe(`${meu.toString()}\n`), b = linhasDe(`${disco}\n`);
  const trocas = porLinha(diferencas(a, b));
  const pos = [0];
  for (const l of a) pos.push(pos[pos.length - 1] + l.length);
  const regioes: { de: number; ate: number }[] = []; // em linhas, `ate` de fora
  for (const s of suspeitos) {
    let de = meu.lineAt(s.de).number - 1;
    const u = meu.lineAt(s.ate);
    let ate = s.ate > s.de && u.from === s.ate ? u.number - 1 : u.number;
    const nela = trocas.filter((t) => (t.de < ate && de < t.ate) || (t.de === t.ate && t.de >= de && t.de <= ate));
    if (!nela.length) continue;
    de = Math.min(de, ...nela.map((t) => t.de));
    ate = Math.max(ate, ...nela.map((t) => t.ate));
    // as trocas dizem onde o disco difere: a região encolhe para elas, se a suspeita era maior
    de = Math.max(de, Math.min(...nela.map((t) => t.de)));
    ate = Math.min(ate, Math.max(...nela.map((t) => t.ate)));
    regioes.push({ de, ate });
  }
  regioes.sort((x, y) => x.de - y.de || x.ate - y.ate);
  const juntas: typeof regioes = [];
  for (const r of regioes) {
    const u = juntas[juntas.length - 1];
    if (u && (r.de < u.ate || r.de === u.de)) u.ate = Math.max(u.ate, r.ate);
    else juntas.push({ ...r });
  }
  const fim = meu.length;
  return juntas.map(({ de: l1, ate: l2 }) => {
    // as mesmas linhas no disco: deslocadas pelo que entrou e saiu antes delas e dentro delas
    let j1 = l1, j2 = l2;
    for (const t of trocas) {
      const d = t.novas.length - (t.ate - t.de);
      if (t.ate <= l1 && t.de < l1) j1 += d;
      if (t.de < l2 || (l1 === l2 && t.de === l2)) j2 += d;
    }
    let de = pos[l1];
    let ate: number;
    let dele = b.slice(j1, j2).join("");
    if (l1 === l2) ate = de; // eu tirei, o disco tem
    else if (j1 === j2) ate = pos[l2]; // o disco tirou: a linha vai junto
    else { ate = pos[l2] - 1; dele = dele.slice(0, -1); }
    if (de > fim) { de = ate = fim; dele = `\n${dele.slice(0, -1)}`; }
    else if (ate > fim) {
      ate = fim;
      if (dele.endsWith("\n")) dele = dele.slice(0, -1);
      else if (!dele && de > 0) de--;
    }
    return { de, ate, dele };
  }).filter((c) => meu.sliceString(c.de, c.ate) !== c.dele);
}

/**
 * Traz `novo` (o disco agora) para o editor; `base` é o disco como o editor conhecia. `protegida`: linha que está
 * sendo escrita, que conta como minha mesmo já salva. Devolve quantos trechos ficaram em aberto.
 */
export function receber(view: EditorView, base: string, novo: string, protegida?: number): number {
  const meu = view.state.sliceDoc();
  const r = juntar(base, meu, novo, protegida, separador(base));
  const nl = separador(r.texto);
  // posições no texto do arquivo → posições no editor, onde a quebra conta uma letra só
  const noEditor = (p: number) => (nl === "\r\n" ? p - (r.texto.slice(0, p).split("\r\n").length - 1) : p);
  view.dispatch({
    changes: mudancas(view.state.doc.toString(), r.texto.split(nl).join("\n")).map((m) => ({ from: m.from, to: m.to, insert: texto(m.insert) })),
    effects: nl !== view.state.lineBreak ? [quebra.reconfigure(EditorState.lineSeparator.of(nl))] : [],
    annotations: [veioDeFora.of(true), Transaction.addToHistory.of(false)],
  });
  const suspeitos = [...view.state.field(conflitos).lista, ...r.conflitos.map((c) => ({ de: noEditor(c.de), ate: noEditor(c.ate) }))];
  view.dispatch({
    effects: definir.of(contraODisco(view.state.doc, novo.split(separador(novo)).join("\n"), suspeitos)),
    annotations: veioDeFora.of(true),
  });
  return view.state.field(conflitos).lista.length;
}

/** "Manter a minha": o texto fica como está, e o próximo salvar grava. */
export function manterMeu(view: EditorView) {
  view.dispatch({ effects: definir.of([]) });
}

export function pegarDoAgente(view: EditorView) {
  const lista = view.state.field(conflitos).lista;
  view.dispatch({
    changes: lista.map((c) => ({ from: c.de, to: c.ate, insert: texto(c.dele) })),
    effects: definir.of([]),
    userEvent: "input",
  });
}
