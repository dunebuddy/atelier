// Os agentes da conversa: nome, cor e ícone oficial (SVG do @lobehub/icons, MIT). O Codex usa o logo da OpenAI, de
// uma cor só, na cor do texto do tema.
import iconeClaude from "../../assets/agentes/claude.svg";
import svgOpenai from "../../assets/agentes/openai.svg?raw";
import iconeAntigravity from "../../assets/agentes/antigravity.svg";

export type AgenteId = "claude" | "codex" | "antigravity";
export const IDS: AgenteId[] = ["claude", "codex", "antigravity"];

export const AGENTES: Record<AgenteId, { nome: string; icone: string; mono?: boolean }> = {
  claude: { nome: "Claude Code", icone: iconeClaude },
  codex: { nome: "Codex", icone: svgOpenai, mono: true },
  antigravity: { nome: "Antigravity", icone: iconeAntigravity },
};

export const nomeDo = (id?: string) => (id && id in AGENTES ? AGENTES[id as AgenteId].nome : "Agente");

export function Selo({ agente, tamanho = 22 }: { agente?: string; tamanho?: number }) {
  const a = agente && agente in AGENTES ? AGENTES[agente as AgenteId] : null;
  if (!a) return <span className="cv-selo" style={{ width: tamanho, height: tamanho }} />;
  if (a.mono) return <span className="cv-selo mono" role="img" aria-label={a.nome} title={a.nome} style={{ width: tamanho, height: tamanho }} dangerouslySetInnerHTML={{ __html: a.icone }} />;
  return <img className="cv-selo" src={a.icone} alt={a.nome} title={a.nome} width={tamanho} height={tamanho} draggable={false} />;
}

/** O agente escolhido por último (a conversa nova nasce com ele). */
export const ultimoAgente = (): AgenteId => {
  const a = localStorage.getItem("atelier.conversa.agente");
  return a && a in AGENTES ? (a as AgenteId) : "claude";
};
export const lembrarAgente = (a: string) => localStorage.setItem("atelier.conversa.agente", a);
