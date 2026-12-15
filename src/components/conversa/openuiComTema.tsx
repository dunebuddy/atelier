// O tema do atelier para tudo o que é do OpenUI. O ThemeProvider do pacote põe uma folha de estilo na página a cada
// uso, e aqui cada mensagem usaria a sua: um só, montado à parte, serve a todas e acompanha a troca de tema.
import { useEffect, useState, useSyncExternalStore, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { ThemeContext, ThemeProvider, useTheme } from "@openuidev/react-ui";
import "@openuidev/react-ui/styles/index.css";
import { temaAtelier } from "./openuiTema";

/** O tema do atelier é claro ou escuro? (pela luz do fundo; vale também para os temas em arquivo) */
function modo(): "light" | "dark" {
  const bg = getComputedStyle(document.documentElement).getPropertyValue("--bg").trim();
  const m = bg.match(/^#([0-9a-f]{6})$/i);
  if (!m) return document.documentElement.dataset.tema === "claro" ? "light" : "dark";
  const n = parseInt(m[1], 16);
  return 0.2126 * ((n >> 16) & 255) + 0.7152 * ((n >> 8) & 255) + 0.0722 * (n & 255) < 128 ? "dark" : "light";
}

type Tema = ReturnType<typeof useTheme>;
let atual: Tema | null = null;
const ouvintes = new Set<() => void>();
function Avisa() {
  const t = useTheme();
  useEffect(() => { atual = t; ouvintes.forEach((f) => f()); }, [t]);
  return null;
}
function Raiz() {
  const [m, setM] = useState(modo);
  useEffect(() => {
    const o = new MutationObserver(() => setM(modo()));
    o.observe(document.documentElement, { attributes: true, attributeFilter: ["data-tema", "style"] });
    return () => o.disconnect();
  }, []);
  return <ThemeProvider mode={m} lightTheme={temaAtelier} darkTheme={temaAtelier} cssSelector=".cv-openui"><Avisa /></ThemeProvider>;
}
createRoot(document.createElement("div")).render(<Raiz />);

export function ComTema({ children }: { children: ReactNode }) {
  const t = useSyncExternalStore((f) => { ouvintes.add(f); return () => { ouvintes.delete(f); }; }, () => atual);
  return t && <ThemeContext.Provider value={t}>{children}</ThemeContext.Provider>;
}
