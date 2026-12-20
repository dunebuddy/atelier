import type { Trabalho } from "./Trabalhos";

const limpa = (s: unknown) =>
  (typeof s === "string" ? s : "")
    .trim()
    .toLowerCase()
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/^\d+[.)]\s+/, "")
    .replace(/[.…:;!?]+$/, "")
    .replace(/\s+/g, " ");

/** Reduz gerúndio em português (-ando/-endo/-indo/-ondo) ao infinitivo (-ar/-er/-ir/-or),
 *  cobrindo a forma em andamento (`activeForm`) que agentes como o Claude Code enviam enquanto executam um item. */
function canonPt(s: unknown): string {
  return limpa(s).replace(/\b([a-z]+?)(ando|endo|indo|ondo)\b/g, (_, rad: string, term: string) => {
    const vogal = term === "ando" ? "ar" : term === "endo" ? "er" : term === "indo" ? "ir" : "or";
    return `${rad}${vogal}`;
  });
}

function basesIngles(palavra: string): string[] {
  if (!palavra.endsWith("ing") || palavra.length <= 4) return [palavra];
  const rad = palavra.slice(0, -3);
  const out = [rad, `${rad}e`];
  if (rad.length >= 2 && rad[rad.length - 1] === rad[rad.length - 2]) out.push(rad.slice(0, -1));
  if (rad.endsWith("y")) out.push(`${rad.slice(0, -1)}ie`);
  return out;
}

/** Verdadeiro se dois títulos representam a mesma tarefa (mesmo texto, pontuação/numeração leve,
 *  ou variação infinitivo ↔ gerúndio). */
export function mesmaTarefa(a: unknown, b: unknown): boolean {
  if (typeof a !== "string" || typeof b !== "string") return false;
  const ca = canonPt(a);
  const cb = canonPt(b);
  if (!ca || !cb) return false;
  if (ca === cb) return true;
  const pa = ca.split(" ");
  const pb = cb.split(" ");
  if (pa.length !== pb.length) return false;
  for (let i = 1; i < pa.length; i++) if (pa[i] !== pb[i]) return false;
  const ba = basesIngles(pa[0]);
  const bb = basesIngles(pb[0]);
  return ba.some((x) => bb.includes(x));
}

export function correspondeAoTrabalho(t: Trabalho, texto: unknown): boolean {
  if (typeof texto !== "string" || !texto.trim()) return false;
  return mesmaTarefa(t?.tarefa, texto) || !!t?.anteriores?.some((a) => mesmaTarefa(a, texto));
}

/** Quanto o trabalho pesa na hora de escolher entre execuções do mesmo título: quem anda (rodando, esperando) ganha da fila,
 *  e a fila ganha de quem já acabou. */
const peso = (t: Trabalho) => (t.estado === "rodando" || t.estado === "esperando" ? 0 : t.estado === "fila" ? 1 : 2);

/** Todas as execuções que correspondem ao item: as de título igual ao de agora; só sem nenhuma, as que já tiveram esse título
 *  (`anteriores`). A melhor primeiro: a que anda, depois a da fila, depois a mais recente (maior `id`). */
export function trabalhosDaTarefa(equipe: Trabalho[], texto: unknown): Trabalho[] {
  if (typeof texto !== "string" || !texto.trim()) return [];
  const atuais = equipe.filter((t) => mesmaTarefa(t?.tarefa, texto));
  const achadas = atuais.length ? atuais : equipe.filter((t) => t?.anteriores?.some((a) => mesmaTarefa(a, texto)));
  return [...achadas].sort((a, b) => peso(a) - peso(b) || b.id - a.id);
}

/** A execução que representa o item: a primeira de [`trabalhosDaTarefa`]. */
export function trabalhoDaTarefa(equipe: Trabalho[], texto: unknown): Trabalho | undefined {
  return trabalhosDaTarefa(equipe, texto)[0];
}
