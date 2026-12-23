// Versões do app (semver) para os scripts de release: validação estrita do que o atelier aceita (`X.Y.Z` e `X.Y.Z-rc.N`) e
// comparação por precedência semver (0.9.1 > 0.9.1-rc.2 > 0.9.1-rc.1 > 0.9.0), a mesma que o atualizador do Tauri usa para
// decidir se há versão nova. Sem dependências: roda no Node puro, no CI e nos testes.

const NUM = "(0|[1-9]\\d*)";
/** `X.Y.Z` ou `X.Y.Z-rc.N` (N ≥ 1): sem zero à esquerda (`00.8.0`, `0.08.0`, `rc.01`) e sem `rc1` nem `rc.0`. */
const RE_VERSAO_APP = new RegExp(`^${NUM}\\.${NUM}\\.${NUM}(?:-rc\\.([1-9]\\d*))?$`);

/** A versão que o atelier publica (estável ou RC). */
export function versaoDoApp(v) {
  return typeof v === "string" && RE_VERSAO_APP.test(v);
}

/** `true` para `X.Y.Z-rc.N`. */
export function ehRc(v) {
  return versaoDoApp(v) && v.includes("-");
}

/** `0.9.1-rc.2` → `0.9.1`. */
export function versaoFinalDoRc(v) {
  if (!ehRc(v)) throw new Error(`${v} não é uma versão RC (X.Y.Z-rc.N)`);
  return v.split("-")[0];
}

/** `0.9.1-rc.2` → { nucleo: [0, 9, 1], pre: ["rc", 2] }; `0.9.1` → pre vazio. Aceita o `v` da tag. Semver completo no pré-lançamento. */
export function analisar(v) {
  const m = /^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/.exec(String(v).trim());
  if (!m) throw new Error(`versão inválida: ${JSON.stringify(v)}`);
  const pre = m[4] ? m[4].split(".").map((p) => (/^\d+$/.test(p) ? Number(p) : p)) : [];
  return { nucleo: [Number(m[1]), Number(m[2]), Number(m[3])], pre };
}

/** -1, 0 ou 1, pela precedência do semver: um pré-lançamento vem antes da versão final do mesmo núcleo. */
export function comparar(a, b) {
  const x = analisar(a);
  const y = analisar(b);
  for (let i = 0; i < 3; i++) {
    if (x.nucleo[i] !== y.nucleo[i]) return x.nucleo[i] < y.nucleo[i] ? -1 : 1;
  }
  if (x.pre.length === 0 && y.pre.length === 0) return 0;
  if (x.pre.length === 0) return 1;
  if (y.pre.length === 0) return -1;
  for (let i = 0; i < Math.max(x.pre.length, y.pre.length); i++) {
    const p = x.pre[i];
    const q = y.pre[i];
    if (p === undefined) return -1;
    if (q === undefined) return 1;
    if (p === q) continue;
    const pn = typeof p === "number";
    const qn = typeof q === "number";
    if (pn && qn) return p < q ? -1 : 1;
    if (pn) return -1; // identificador numérico < alfanumérico
    if (qn) return 1;
    return p < q ? -1 : 1;
  }
  return 0;
}
