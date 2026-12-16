// Diff por linha (LCS) entre o antes e o depois de uma edição do agente, com contexto em volta das mudanças.

export type LinhaDiff = { tipo: "+" | "-" | " " | "…"; texto: string };

export function diffLinhas(antes: string | null | undefined, depois: string): LinhaDiff[] {
  // mudou, mas não é texto
  if (!antes && !depois) return [];
  const a = (antes ?? "").split("\n");
  const b = depois.split("\n");
  if (!antes) return b.map((texto) => ({ tipo: "+", texto }));
  // tira o começo e o fim iguais (quase toda edição é pequena no meio de um arquivo grande)
  let ini = 0;
  while (ini < a.length && ini < b.length && a[ini] === b[ini]) ini++;
  let fa = a.length, fb = b.length;
  while (fa > ini && fb > ini && a[fa - 1] === b[fb - 1]) { fa--; fb--; }
  const ma = a.slice(ini, fa), mb = b.slice(ini, fb);
  let meio: LinhaDiff[];
  if (ma.length * mb.length > 4_000_000) {
    meio = [...ma.map((texto) => ({ tipo: "-" as const, texto })), ...mb.map((texto) => ({ tipo: "+" as const, texto }))];
  } else {
    const n = ma.length, m = mb.length;
    const t = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) t[i][j] = ma[i] === mb[j] ? t[i + 1][j + 1] + 1 : Math.max(t[i + 1][j], t[i][j + 1]);
    meio = [];
    let i = 0, j = 0;
    while (i < n && j < m) {
      if (ma[i] === mb[j]) { meio.push({ tipo: " ", texto: ma[i] }); i++; j++; }
      else if (t[i + 1][j] >= t[i][j + 1]) meio.push({ tipo: "-", texto: ma[i++] });
      else meio.push({ tipo: "+", texto: mb[j++] });
    }
    while (i < n) meio.push({ tipo: "-", texto: ma[i++] });
    while (j < m) meio.push({ tipo: "+", texto: mb[j++] });
  }
  const tudo: LinhaDiff[] = [...a.slice(0, ini).map((texto) => ({ tipo: " " as const, texto })), ...meio, ...a.slice(fa).map((texto) => ({ tipo: " " as const, texto }))];
  // só 3 linhas de contexto em volta de cada mudança
  const perto = new Uint8Array(tudo.length);
  tudo.forEach((l, k) => { if (l.tipo !== " ") for (let d = -3; d <= 3; d++) if (k + d >= 0 && k + d < tudo.length) perto[k + d] = 1; });
  const r: LinhaDiff[] = [];
  tudo.forEach((l, k) => {
    if (perto[k]) r.push(l);
    else if (r[r.length - 1]?.tipo !== "…") r.push({ tipo: "…", texto: "" });
  });
  return r;
}

export function contar(l: LinhaDiff[]) {
  let mais = 0, menos = 0;
  for (const x of l) { if (x.tipo === "+") mais++; else if (x.tipo === "-") menos++; }
  return { mais, menos };
}
