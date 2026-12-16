// Os agentes da conversa: nome, cor e ícone oficial (SVG do @lobehub/icons, MIT). Os de uma cor só (o Codex, com o
// logo da OpenAI, o OpenCode, o Copilot e o pi) ficam na cor do texto do tema.
import iconeClaude from "../../assets/agentes/claude.svg";
import svgOpenai from "../../assets/agentes/openai.svg?raw";
import iconeAntigravity from "../../assets/agentes/antigravity.svg";
import iconeGemini from "../../assets/agentes/gemini.svg";
import svgOpencode from "../../assets/agentes/opencode.svg?raw";
import iconeKiro from "../../assets/agentes/kiro.svg";
import svgCopilot from "../../assets/agentes/copilot.svg?raw";
import svgPi from "../../assets/agentes/pi.svg?raw";

export type AgenteId = "claude" | "codex" | "antigravity" | "gemini" | "opencode" | "kiro" | "copilot" | "pi";
export const IDS: AgenteId[] = ["claude", "codex", "antigravity", "gemini", "opencode", "kiro", "copilot", "pi"];

export const AGENTES: Record<AgenteId, { nome: string; icone: string; mono?: boolean }> = {
  claude: { nome: "Claude Code", icone: iconeClaude },
  codex: { nome: "Codex", icone: svgOpenai, mono: true },
  antigravity: { nome: "Antigravity", icone: iconeAntigravity },
  gemini: { nome: "Gemini CLI", icone: iconeGemini },
  opencode: { nome: "OpenCode", icone: svgOpencode, mono: true },
  kiro: { nome: "Kiro", icone: iconeKiro },
  copilot: { nome: "GitHub Copilot", icone: svgCopilot, mono: true },
  pi: { nome: "pi", icone: svgPi, mono: true },
};

export const nomeDo = (id?: string) => (id && id in AGENTES ? AGENTES[id as AgenteId].nome : "Agente");

export function Selo({ agente, tamanho = 22 }: { agente?: string; tamanho?: number }) {
  const a = agente && agente in AGENTES ? AGENTES[agente as AgenteId] : null;
  if (!a) return <span className="cv-selo" style={{ width: tamanho, height: tamanho }} />;
  if (a.mono) return <span className="cv-selo mono" role="img" aria-label={a.nome} title={a.nome} style={{ width: tamanho, height: tamanho }} dangerouslySetInnerHTML={{ __html: a.icone }} />;
  return <img className="cv-selo" src={a.icone} alt={a.nome} title={a.nome} width={tamanho} height={tamanho} draggable={false} />;
}

/** O agente padrão (Configurações → Conversa): a conversa nova nasce com ele. O App define ao ler as preferências. */
let padrao: AgenteId = "claude";
export const agentePadrao = (): AgenteId => padrao;
export function definirAgentePadrao(a: string | undefined) {
  padrao = a && a in AGENTES ? (a as AgenteId) : "claude";
}

/** Três pontinhos subindo e descendo, em miniatura: alguém está trabalhando. (A rodinha é só para o que carrega.) */
export const Pontinhos = () => <span className="cv-pontinhos" aria-hidden="true"><i /><i /><i /></span>;

/** Nas listas da lateral, onde vários trabalham ao mesmo tempo: um ponto que respira (a luz no nome é do CSS). */
export const Trabalhando = () => <svg className="cv-respira" width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><circle cx="6" cy="6" r="3.5" fill="currentColor" /></svg>;
