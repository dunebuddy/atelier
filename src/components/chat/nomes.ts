// Como cada agente é mostrado e chamado, sem dúvida de quem é: o nome (papel, ou título da conversa) com o workspace do lado
// e, se ainda assim dois ficarem iguais, o número da conversa. O que se guarda e o que vai ao núcleo é sempre o endereço.
import type { Agente, CitacaoResolvida } from "./tipos";

const simples = (s: string) => s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase();

/** Sem o workspace e o número, os dois teriam o mesmo nome. */
export const mesmoNome = (a: Agente, b: Agente) => simples(a.papel ?? a.titulo) === simples(b.papel ?? b.titulo);

export interface Nome { nome: string; workspace: string; /** quando há outro workspace com este nome, o que separa as duas pastas */ pasta: string; caminho: string }

/** O fim do caminho que distingue `c` dos outros: "casa", ou "obras/casa" se as duas pastas se chamam casa. */
function cauda(c: string, outros: string[]) {
  const partes = (x: string) => x.split(/[\\/]/).filter(Boolean);
  const fim = (x: string, n: number) => partes(x).slice(-n).join("/");
  let n = 1;
  while (n < partes(c).length && outros.some((o) => simples(fim(o, n)) === simples(fim(c, n)))) n++;
  return fim(c, n);
}

export class Nomes {
  private de = new Map<string, Nome>();
  /** o agente de hoje de cada uuid: o endereço pode mudar de dono, o uuid não */
  private uuids = new Map<string, string>();
  constructor(agentes: Agente[], readonly marca: string) {
    const workspaces = new Map(agentes.map((a) => [a.bancada.caminho, a.bancada.nome]));
    const pastas = new Map([...workspaces].map(([c, nome]) => {
      const iguais = [...workspaces].filter(([o, n]) => o !== c && simples(n) === simples(nome)).map(([o]) => o);
      return [c, iguais.length ? cauda(c, iguais) : ""];
    }));
    // a remota (de um workspace que não está aqui) também é chamada e citada pelo nome
    const vivos = agentes.filter((a) => a.conversa != null || a.situacao === "remota");
    const nomes = new Map(vivos.map((a) => [a, (a.papel ?? a.titulo).normalize("NFC")]));
    const chave = (a: Agente) => `${a.bancada.caminho}\n${simples(nomes.get(a)!)}`;
    // duas vezes: alguém pode se chamar como o número deixaria outro ("Reforma #12")
    for (let vez = 0; vez < 2; vez++) {
      const quantos = new Map<string, number>();
      for (const a of vivos) quantos.set(chave(a), (quantos.get(chave(a)) ?? 0) + 1);
      for (const a of vivos.filter((a) => quantos.get(chave(a))! > 1)) nomes.set(a, `${nomes.get(a)} #${numero(a)}`);
    }
    for (const a of agentes) if (a.uuid) this.uuids.set(a.uuid, a.id);
    for (const a of agentes) this.de.set(a.id, { nome: nomes.get(a) ?? `${a.titulo} (apagada)`, workspace: a.bancada.nome, pasta: pastas.get(a.bancada.caminho)!, caminho: a.bancada.caminho });
  }
  /** O agente que um endereço citado numa mensagem quer dizer hoje: pelo uuid que o núcleo gravou, e só depois pelo endereço. */
  resolver = (endereco: string, citacoes?: CitacaoResolvida[]) => {
    const uuid = citacoes?.find((c) => c.endereco === endereco)?.agente_uuid;
    return (uuid && this.uuids.get(uuid)) || endereco;
  };
  ver = (id: string): Nome => this.de.get(id) ?? { nome: id, workspace: "", pasta: "", caminho: "" };
  nome = (id: string) => this.ver(id).nome;
  workspace = (id: string) => { const n = this.ver(id); return n.pasta ? `${n.workspace} · ${n.pasta}` : n.workspace; };
  /** Como ele aparece na caixa de texto, depois do @. */
  rotulo = (id: string) => `${this.nome(id)} (${this.workspace(id)})`;
}

let ultimo: Nomes | null = null;
/** Os nomes só mudam de objeto quando algum muda: a situação de um agente não redesenha as mensagens. */
export function nomear(agentes: Agente[]): Nomes {
  const marca = agentes.map((a) => [a.id, a.uuid, a.conversa, a.situacao === "remota", a.papel, a.titulo, a.bancada.nome, a.bancada.caminho].join("\t")).sort().join("\n");
  return ultimo?.marca === marca ? ultimo : (ultimo = new Nomes(agentes, marca));
}

// ---------- mostrar ----------

/**
 * Um endereço citado: `casa/12`; `casa/12-2` é a segunda conversa que teve aquele número; `casa/12-a1b2` leva o sufixo de uma
 * colisão de sync; `casa/12-2-a1b2` os dois. O mesmo que `tamanho_do_endereco`, no núcleo.
 */
export const ENDERECO = "[a-z0-9-]+\\/\\d+(?:-(?:(?=\\d*[a-f])[0-9a-f]{4}(?![0-9a-f])|\\d+(?:-[0-9a-f]{4}(?![0-9A-Za-z]))?))?";
/** Fora de trecho de código. */
const CITADO = new RegExp(`(\`\`\`[\\s\\S]*?(?:\`\`\`|$)|\`[^\`\\n]*\`)|@(${ENDERECO})`, "g");

const existe = (nomes: Nomes, id?: string) => !!id && nomes.nome(id) !== id;

/** O número da conversa no endereço, para quem não tem conversa aqui (remota): `casa/12` → 12. */
export const numero = (a: Agente) => a.conversa ?? a.id.split("/")[1];

/** Para o markdown: cada endereço vira um link que abre a ficha do agente. `curto`: sem o workspace. */
export function comLinks(texto: string, nomes: Nomes, curto: boolean, citacoes?: CitacaoResolvida[]) {
  return texto.replace(CITADO, (tudo, _codigo, endereco?: string) => {
    const id = endereco && nomes.resolver(endereco, citacoes);
    return existe(nomes, id)
    ? `[@${`${nomes.nome(id!)}${curto ? "" : ` · ${nomes.workspace(id!)}`}`.replace(/[\\[\]*_`~<>|]/g, "\\$&")}](atelier://agente/${id})` : tudo;
  });
}

/** Uma frase curta em pedaços: texto, ou o endereço de um agente. */
export function pedacos(texto: string, nomes: Nomes, citacoes?: CitacaoResolvida[]): { texto?: string; id?: string }[] {
  const l: { texto?: string; id?: string }[] = [];
  let de = 0;
  for (const m of texto.matchAll(CITADO)) {
    const id = m[2] && nomes.resolver(m[2], citacoes);
    if (!existe(nomes, id)) continue;
    l.push({ texto: texto.slice(de, m.index) }, { id });
    de = m.index + m[0].length;
  }
  return [...l, { texto: texto.slice(de) }];
}

// ---------- chamar ----------

/** Os agentes que o que foi digitado depois do @ encontra: alguma palavra do nome, do título ou do workspace começa assim. */
export function procurar(agentes: Agente[], nomes: Nomes, busca: string) {
  const q = simples(busca.trim());
  if (!q) return agentes;
  return agentes.filter((a) => {
    const t = simples(`${nomes.nome(a.id)} ${a.titulo} ${nomes.workspace(a.id)}`);
    return t.startsWith(q) || t.split(/[\s·/]+/).some((p) => p.startsWith(q)) || t.includes(` ${q}`);
  });
}

/** O que um @ escrito à mão quer dizer quando não é um agente só. */
export interface Duvida { nome: string; inicio: number; fim: number; /** os que servem; vazio, ninguém */ opcoes: Agente[]; /** existe, mas não pode ser chamado daqui */ fora?: Agente; /** foi escolhido na lista, e a conversa não existe mais */ sumiu?: boolean }
export interface Lido { /** com os endereços no lugar dos nomes */ texto: string; citados: string[]; todos: boolean; duvidas: Duvida[] }

/**
 * Lê o que está na caixa. `escolhidos`: os rótulos que entraram pela lista, e de quem é cada um: valem sempre esse agente,
 * mesmo que outro passe a se chamar assim. O que foi escrito à mão só vale se um agente só servir: nunca se adivinha.
 */
export function ler(texto: string, escolhidos: Record<string, string>, daqui: Agente[], todos: Agente[], nomes: Nomes): Lido {
  const r: Lido = { texto: "", citados: [], todos: false, duvidas: [] };
  const bate = (resto: string, nome: string) => simples(resto.slice(0, nome.length)) === simples(nome) && !/^[\p{L}\p{N}_/]/u.test(resto.slice(nome.length));
  /** os agentes com o nome mais comprido que está escrito ali, no workspace que vier entre parênteses */
  const servem = (l: Agente[], resto: string) => {
    const formas = l.flatMap((a) => [a.papel, a.titulo, nomes.nome(a.id), nomes.rotulo(a.id), a.id, a.apelido_local].filter((f) => !!f).map((f) => ({ a, f: f!.normalize("NFC") }))).filter(({ f }) => bate(resto, f));
    const maior = Math.max(0, ...formas.map(({ f }) => f.length));
    const workspace = /^ \(([^)\n]+)\)/.exec(resto.slice(maior));
    const diz = workspace && todos.some((a) => bate(workspace[1], a.bancada.nome));
    const achados = [...new Set(formas.filter(({ f }) => f.length === maior).map(({ a }) => a))];
    return { tamanho: maior + (diz ? workspace[0].length : 0), agentes: diz ? achados.filter((a) => bate(workspace[1], a.bancada.nome)) : achados };
  };
  let k = 0;
  while (k < texto.length) {
    const codigo = /^(```[\s\S]*?(?:```|$)|`[^`\n]*`)/.exec(texto.slice(k));
    if (codigo) { r.texto += codigo[0]; k += codigo[0].length; continue; }
    if (texto[k] !== "@" || (k > 0 && /[\p{L}\p{N}_.]/u.test(texto[k - 1]))) { r.texto += texto[k++]; continue; }
    const resto = texto.slice(k + 1);
    const rotulo = Object.keys(escolhidos).filter((x) => resto.startsWith(x)).sort((a, b) => b.length - a.length)[0];
    // quem foi escolhido e saiu daqui não vira outro de mesmo nome: cai em "não está neste canal"
    const achado = rotulo !== undefined ? { tamanho: rotulo.length, agentes: daqui.filter((a) => a.id === escolhidos[rotulo]) } : servem(daqui, resto);
    // "@todos" sozinho é todo mundo, mesmo que uma conversa se chame assim: para ela, a lista ou "@todos (Casa)"
    if (achado.tamanho <= 5 && /^todos(?![\p{L}\p{N}_])/iu.test(resto) && rotulo === undefined) {
      r.todos = true;
      r.texto += "@todos"; k += 6;
      continue;
    }
    if (achado.agentes.length === 1) {
      const id = achado.agentes[0].id;
      if (!r.citados.includes(id)) r.citados.push(id);
      r.texto += `@${id}`; k += 1 + achado.tamanho;
      continue;
    }
    const palavra = /^[\p{L}\p{N}][\p{L}\p{N}_./-]*/u.exec(resto)?.[0].replace(/[./-]+$/, "") ?? "";
    const fora = achado.agentes.length ? null : rotulo !== undefined ? { tamanho: 0, agentes: todos.filter((a) => a.id === escolhidos[rotulo]) } : servem(todos, resto);
    const tamanho = achado.tamanho || fora?.tamanho || palavra.length;
    if (tamanho) r.duvidas.push({ nome: resto.slice(0, tamanho), inicio: k, fim: k + 1 + tamanho, opcoes: achado.agentes, fora: fora?.agentes[0], sumiu: rotulo !== undefined && !fora?.agentes.length && !achado.agentes.length });
    r.texto += texto.slice(k, k + 1 + tamanho); k += 1 + tamanho;
  }
  return r;
}

/** O texto que entra na caixa quando um agente é escolhido. Nunca igual ao de outro escolhido antes. */
export function rotuloPara(a: Agente, nomes: Nomes, escolhidos: Record<string, string>) {
  const r = nomes.rotulo(a.id);
  return (escolhidos[r] ?? a.id) === a.id ? r : `${nomes.nome(a.id)} #${numero(a)} (${nomes.workspace(a.id)})`;
}
