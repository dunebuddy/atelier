import { guardar, ler } from "./ui";

// Fonte do terminal (Configurações → Terminal). Fica no navegador desta máquina: fonte instalada é coisa da máquina.
// Os ícones dos prompts (oh-my-posh, starship...) vêm das Nerd Fonts: a "Atelier Nerd Symbols" vai junto com o app
// (src/fontes/nerd.css) e entra logo depois da escolhida, só para os caracteres que a escolhida não tem; o resto do
// texto continua na escolhida. As Nerd Fonts instaladas na máquina ficam na fila como reserva.

/** A Cascadia Code vai junto com o app (styles.css), com este nome: o terminal padrão é igual em qualquer computador. */
const EMBUTIDA = "Cascadia Code Variable";

/** Os ícones Nerd Font do app (src/fontes/nerd.css): Powerline, git, pastas, linguagens... em qualquer máquina. */
const NERD = "Atelier Nerd Symbols";

/** Os emojis do app (src/fontes): as famílias embutidas já os trazem; esta completa as teclas (1️⃣). */
const EMOJI = "Atelier Emoji";

export interface FonteTerminal { familia: string; tamanho: number }

export const FONTE_PADRAO: FonteTerminal = { familia: "Cascadia Code", tamanho: 13 };

const SIMBOLOS = [
  "CaskaydiaCove Nerd Font Mono", "CaskaydiaMono Nerd Font Mono", "CaskaydiaCove NFM", "Symbols Nerd Font Mono",
  "Symbols Nerd Font", "JetBrainsMono Nerd Font Mono", "MesloLGM Nerd Font Mono", "MesloLGS NF", "Hack Nerd Font Mono",
  "FiraCode Nerd Font Mono",
];

/** Fontes de terminal comuns, para sugerir na configuração (só as instaladas aparecem). */
export const SUGESTOES = [
  "Cascadia Code", "Cascadia Mono", "CaskaydiaCove Nerd Font Mono", "CaskaydiaMono Nerd Font Mono", "JetBrains Mono",
  "JetBrainsMono Nerd Font Mono", "Fira Code", "FiraCode Nerd Font Mono", "MesloLGS NF", "Hack Nerd Font Mono",
  "Consolas", "Lucida Console", "Courier New", "DejaVu Sans Mono", "Ubuntu Mono", "Liberation Mono", "Noto Sans Mono",
];

const aspas = (f: string) => (/^[\w-]+$/.test(f) ? f : `"${f.replace(/"/g, "")}"`);

export function lerFonteTerminal(): FonteTerminal {
  const f = ler<Partial<FonteTerminal>>("terminal.fonte", {});
  return {
    familia: (f.familia ?? "").trim() || FONTE_PADRAO.familia,
    tamanho: Math.min(32, Math.max(8, Number(f.tamanho) || FONTE_PADRAO.tamanho)),
  };
}

export function guardarFonteTerminal(f: FonteTerminal) {
  guardar("terminal.fonte", f);
  window.dispatchEvent(new Event("atelier:fonte-terminal"));
}

/** A pilha de fontes para o xterm: a escolhida, a Nerd Font embutida para os ícones, as instaladas e as de sempre. */
export function pilhaDeFontes(familia: string): string {
  const lista = [familia === FONTE_PADRAO.familia ? EMBUTIDA : familia, NERD, ...SIMBOLOS, EMBUTIDA, EMOJI];
  return [...new Set(lista)].map(aspas).join(", ") + ", monospace";
}

/** A fonte está instalada? (mede um texto com ela e com as genéricas; se nenhuma medida muda, ela não existe) */
export function instalada(familia: string): boolean {
  if (familia === FONTE_PADRAO.familia) return true;
  const c = document.createElement("canvas").getContext("2d");
  if (!c) return true;
  const t = "mmmmmmmmmmlli1WW@#";
  return ["monospace", "serif", "sans-serif"].some((g) => {
    c.font = `40px ${g}`;
    const base = c.measureText(t).width;
    c.font = `40px ${aspas(familia)}, ${g}`;
    return c.measureText(t).width !== base;
  });
}

/** Espera a fonte embutida (letras, negrito, as linhas das caixas, os ícones Nerd Font e os emojis): o terminal mede a largura da coluna com ela. */
export function fonteEmbutidaPronta(): Promise<unknown> {
  const f = document.fonts;
  if (!f) return Promise.resolve();
  return Promise.all([f.load(`13px "${EMBUTIDA}"`, "aã─█"), f.load(`700 13px "${EMBUTIDA}"`, "a"), f.load(`13px "${EMBUTIDA}"`, "🚀"), f.load(`13px "${EMOJI}"`, "1"), f.load(`13px "${NERD}"`, "\ue0b0\uf07c\ue725"), f.ready]).catch(() => {});
}
