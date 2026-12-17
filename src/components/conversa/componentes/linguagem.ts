// O leitor do programa que o agente passa à ferramenta `mostrar`. É a OpenUI Lang (Thesys, MIT), que os agentes já
// sabem escrever e que está gravada nas conversas: `nome = Componente(arg, ...)`, um comando por linha, argumentos
// por posição, `root` na entrada, e um nome pode ser usado antes de definido. Aqui só o que é preciso para desenhar:
// das contas e condições que a linguagem aceita, vale o `+` (juntar textos, somar) e o `.campo`; o resto é ignorado.

export interface Elemento { tipo: string; args: Valor[] }
export type Valor = string | number | boolean | null | Elemento | Valor[] | { [chave: string]: Valor };

export const eElemento = (v: unknown): v is Elemento =>
  !!v && typeof v === "object" && typeof (v as Elemento).tipo === "string" && Array.isArray((v as Elemento).args);

type No =
  | { n: "v"; v: string | number | boolean | null }
  | { n: "lista"; itens: No[] }
  | { n: "obj"; pares: [string, No][] }
  | { n: "comp"; tipo: string; args: No[] }
  | { n: "ref"; nome: string }
  | { n: "campo"; de: No; chave: string | No }
  | { n: "soma"; a: No; b: No };

interface Ficha { t: "nome" | "texto" | "num" | "sinal" | "linha"; v: string; n?: number }

function fichas(fonte: string): Ficha[] {
  const r: Ficha[] = [];
  const re = /(\r?\n)|([ \t\r]+)|(#[^\n]*|\/\/[^\n]*)|("(?:\\[\s\S]|[^"\\])*"?)|('(?:\\[\s\S]|[^'\\])*'?)|(\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|([$@]?[A-Za-z_À-ÿ][A-Za-z0-9_À-ÿ]*)|(==|!=|>=|<=|&&|\|\||[\s\S])/g;
  for (let m; (m = re.exec(fonte)); ) {
    if (m[1]) r.push({ t: "linha", v: "\n" });
    else if (m[2] || m[3]) continue;
    else if (m[4] != null) r.push({ t: "texto", v: textoEntreAspas(m[4]) });
    else if (m[5] != null) r.push({ t: "texto", v: textoEntreAspas(m[5]) });
    else if (m[6] != null) r.push({ t: "num", v: m[6], n: Number(m[6]) });
    else if (m[7] != null) r.push({ t: "nome", v: m[7] });
    else r.push({ t: "sinal", v: m[8] });
  }
  return r;
}

const ESCAPES: Record<string, string> = { n: "\n", t: "\t", r: "\r", b: "\b", f: "\f" };
function textoEntreAspas(s: string): string {
  const aspa = s[0];
  const miolo = s.length > 1 && s.endsWith(aspa) ? s.slice(1, -1) : s.slice(1);
  return miolo.replace(/\\(u[0-9a-fA-F]{4}|[\s\S])/g, (_, c: string) => (c.length > 1 ? String.fromCharCode(parseInt(c.slice(1), 16)) : ESCAPES[c] ?? c));
}

/** Separa os comandos: a quebra de linha só termina um quando não há parêntese, colchete ou chave abertos. */
function comandos(f: Ficha[]): { nome: string; expr: Ficha[] }[] {
  const r: { nome: string; expr: Ficha[] }[] = [];
  let i = 0;
  while (i < f.length) {
    const nome = f[i];
    if (nome.t !== "nome" || f[i + 1]?.v !== "=" || f[i + 1].t !== "sinal") {
      while (i < f.length && f[i].t !== "linha") i++;
      i++;
      continue;
    }
    i += 2;
    const expr: Ficha[] = [];
    let fundo = 0;
    for (; i < f.length; i++) {
      const x = f[i];
      if (x.t === "linha") {
        if (fundo <= 0 && expr.length) break;
        continue;
      }
      if (x.t === "sinal" && "([{".includes(x.v)) fundo++;
      else if (x.t === "sinal" && ")]}".includes(x.v)) fundo--;
      expr.push(x);
    }
    if (expr.length) r.push({ nome: nome.v, expr });
  }
  return r;
}

function lerExpressao(f: Ficha[]): No {
  let i = 0;
  const sinal = (v: string) => f[i]?.t === "sinal" && f[i].v === v;
  const nulo: No = { n: "v", v: null };

  /** os itens até o fecho, separados por vírgula; o que não se entende é pulado */
  function ate<T>(fecho: string, um: () => T): T[] {
    const r: T[] = [];
    while (i < f.length && !sinal(fecho)) {
      if (sinal(",")) { i++; continue; }
      r.push(um());
      // sobrou algo antes da vírgula (conta, condição): vai até a próxima
      let fundo = 0;
      while (i < f.length && !(fundo === 0 && (sinal(",") || sinal(fecho)))) {
        if (f[i].t === "sinal" && "([{".includes(f[i].v)) fundo++;
        else if (f[i].t === "sinal" && ")]}".includes(f[i].v)) fundo--;
        i++;
      }
    }
    i++;
    return r;
  }

  function primario(): No {
    const x = f[i];
    if (!x) return nulo;
    if (x.t === "texto") { i++; return { n: "v", v: x.v }; }
    if (x.t === "num") { i++; return { n: "v", v: x.n! }; }
    if (x.t === "sinal") {
      if (x.v === "-" && f[i + 1]?.t === "num") { i += 2; return { n: "v", v: -f[i - 1].n! }; }
      if (x.v === "[") { i++; return { n: "lista", itens: ate("]", expressao) }; }
      if (x.v === "(") { i++; return ate(")", expressao)[0] ?? nulo; }
      if (x.v === "{") {
        i++;
        return {
          n: "obj",
          pares: ate("}", (): [string, No] => {
            const chave = f[i++]?.v ?? "";
            if (sinal(":")) i++;
            return [chave, expressao()];
          }),
        };
      }
      // um sinal solto onde se esperava um valor
      if (!",)]}".includes(x.v)) i++;
      return nulo;
    }
    i++;
    if (x.v === "true" || x.v === "false") return { n: "v", v: x.v === "true" };
    if (x.v === "null") return nulo;
    if (sinal("(")) { i++; return { n: "comp", tipo: x.v, args: ate(")", expressao) }; }
    return { n: "ref", nome: x.v };
  }

  function posfixo(): No {
    let no = primario();
    for (;;) {
      if (sinal(".") && f[i + 1]?.t === "nome") { no = { n: "campo", de: no, chave: f[i + 1].v }; i += 2; }
      else if (sinal("[")) { i++; no = { n: "campo", de: no, chave: ate("]", expressao)[0] ?? nulo }; }
      else return no;
    }
  }

  function expressao(): No {
    let no = posfixo();
    while (sinal("+")) { i++; no = { n: "soma", a: no, b: posfixo() }; }
    return no;
  }

  return expressao();
}

/** O programa como árvore de componentes, a partir de `root`. `null`: não há nada para desenhar. */
export function lerPrograma(codigo: string): Elemento | null {
  // às vezes o agente embrulha o programa numa cerca de markdown
  const fonte = codigo.replace(/^\s*```[\w-]*[ \t]*\n/, "").replace(/\n```\s*$/, "");
  const nos = new Map<string, No>();
  for (const c of comandos(fichas(fonte))) nos.set(c.nome, lerExpressao(c.expr));
  const feitos = new Map<string, Valor>();
  const abertos = new Set<string>();
  let passos = 0;

  const referencia = (nome: string): Valor => {
    if (feitos.has(nome)) return feitos.get(nome)!;
    const no = nos.get(nome);
    if (!no || abertos.has(nome)) return null;
    abertos.add(nome);
    const v = valor(no);
    abertos.delete(nome);
    feitos.set(nome, v);
    return v;
  };
  const valor = (no: No): Valor => {
    // um programa que se expande sem fim não trava a tela
    if (++passos > 200_000) throw new Error("programa grande demais");
    switch (no.n) {
      case "v": return no.v;
      case "lista": return no.itens.map(valor);
      case "obj": return Object.fromEntries(no.pares.map(([k, v]) => [k, valor(v)]));
      case "comp": return { tipo: no.tipo, args: no.args.map(valor) };
      case "ref": return referencia(no.nome);
      case "soma": {
        const a = valor(no.a), b = valor(no.b);
        if (typeof a === "number" && typeof b === "number") return a + b;
        return `${a ?? ""}${b ?? ""}`;
      }
      case "campo": {
        const de = valor(no.de);
        const chave = typeof no.chave === "string" ? no.chave : valor(no.chave);
        const um = (x: Valor): Valor => (x && typeof x === "object" && !Array.isArray(x) && !eElemento(x) ? x[String(chave)] ?? null : null);
        if (Array.isArray(de)) return typeof chave === "number" ? de[chave] ?? null : de.map(um);
        return um(de);
      }
    }
  };

  const nomeDaRaiz = nos.has("root") ? "root"
    : [...nos].find(([, n]) => n.n === "comp" && n.tipo === "Card")?.[0] ?? [...nos].find(([, n]) => n.n === "comp")?.[0];
  if (!nomeDaRaiz) return null;
  const raiz = referencia(nomeDaRaiz);
  return eElemento(raiz) ? raiz : null;
}
