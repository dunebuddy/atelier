// Status dos agentes rodando nos terminais do atelier, por sessão de terminal. Quem avisa é o hook do agente
// (atelier-mcp hook ..., pela API → tela) e o sino do terminal (BEL), que vários agentes tocam quando esperam.
// O status de uma bancada é o mais importante dos agentes dela: esperando > trabalhando > terminou > parado.

export type EstadoAgente = "esperando" | "trabalhando" | "terminou" | "parado";

const ORDEM: EstadoAgente[] = ["esperando", "trabalhando", "terminou", "parado"];
const estados = new Map<number, EstadoAgente>();
/** desde quando a sessão está no estado de agora (a fila da barra de status: quem espera há mais tempo vem antes) */
const desde = new Map<number, number>();
/** já atendidas: a pessoa foi até o agente; saem da fila até ele mudar de estado de novo */
const atendidas = new Set<number>();
/** marcadas como não lidas à mão enquanto ainda estão à vista: o auto-visto não as limpa até a pessoa sair de perto */
const naoLidasAteSair = new Set<number>();

/** o último estado que virou notificação, por sessão (o mesmo aviso repetido não vira outro toast) */
const avisado = new Map<number, EstadoAgente>();

/** Avisar (toast/sininho) deste estado? Não, se já avisou dele e ninguém foi ver nem o agente mudou de estado. */
export function deveAvisar(sessao: number, estado: EstadoAgente): boolean {
  if (avisado.get(sessao) === estado) return false;
  avisado.set(sessao, estado);
  return true;
}

export function marcarAgente(sessao: number, estado: EstadoAgente) {
  if (avisado.has(sessao) && avisado.get(sessao) !== estado) avisado.delete(sessao);
  // o mesmo estado de novo: só importa se já tinha sido atendido (o agente pediu de novo: volta para a fila)
  if (estados.get(sessao) === estado && !atendidas.has(sessao)) return;
  // mudou de estado de verdade: a marca manual de "não lida" acabou (voltou a trabalhar e terminou de novo, por exemplo)
  if (estados.get(sessao) !== estado) naoLidasAteSair.delete(sessao);
  estados.set(sessao, estado);
  desde.set(sessao, Date.now());
  atendidas.delete(sessao);
  window.dispatchEvent(new Event("atelier:agentes"));
}

/** Esperam você: terminaram ou pedem uma ação, e ninguém foi ver ainda. A mais antiga primeiro. */
export function filaDeEspera(): { sessao: number; estado: EstadoAgente; desde: number }[] {
  return [...estados.entries()]
    .filter(([s, e]) => (e === "esperando" || e === "terminou") && !atendidas.has(s))
    .map(([s, e]) => ({ sessao: s, estado: e, desde: desde.get(s) ?? 0 }))
    .sort((a, b) => a.desde - b.desde);
}

function atenderSessoes(sessoes: number[], respeitarManuais: boolean) {
  let mudou = false;
  for (const s of sessoes) {
    if (respeitarManuais && naoLidasAteSair.has(s)) continue;
    naoLidasAteSair.delete(s);
    avisado.delete(s);
    const e = estados.get(s);
    if (e === "terminou") { estados.set(s, "parado"); mudou = true; }
    if (e === "esperando" && !atendidas.has(s)) { atendidas.add(s); mudou = true; }
  }
  if (mudou) window.dispatchEvent(new Event("atelier:agentes"));
}

/** A pessoa foi até estes agentes de propósito (clique): saem da fila, inclusive os marcados como não lidos à mão. */
export function atender(sessoes: number[]) { atenderSessoes(sessoes, false); }

/** O app viu estes agentes à vista (foco, troca de aba): igual a `atender`, mas não limpa o que a pessoa acabou de marcar como não lido. */
export function atenderAutomatico(sessoes: number[]) { atenderSessoes(sessoes, true); }

/** "Marcar como não lida": volta para a fila da barra de status, mesmo estando à vista. Não rebaixa quem trabalha ou espera. */
export function marcarNaoLida(sessao: number) {
  const e = estados.get(sessao);
  if (e === "trabalhando" || e === "esperando") return;
  estados.set(sessao, "terminou");
  desde.set(sessao, Date.now());
  atendidas.delete(sessao);
  avisado.delete(sessao);
  naoLidasAteSair.add(sessao);
  window.dispatchEvent(new Event("atelier:agentes"));
}

export function desmarcarNaoLida(sessao: number) {
  naoLidasAteSair.delete(sessao);
  atender([sessao]);
}

export const ehNaoLida = (sessao: number): boolean => estados.get(sessao) === "terminou" && !atendidas.has(sessao);

/** Quem não está mais à vista deixa de ser protegido: ao voltar, o auto-visto a marca como lida. */
export function atualizarVisibilidade(estaAVista: (sessao: number) => boolean) {
  for (const s of [...naoLidasAteSair]) if (!estaAVista(s)) naoLidasAteSair.delete(s);
}

/** O terminal da sessão acabou (o processo saiu): esquece tudo dela, para um "trabalhando" não ficar preso. */
export function esquecerAgente(sessao: number) {
  const mudou = estados.delete(sessao) || pendencias.delete(sessao);
  desde.delete(sessao);
  atendidas.delete(sessao);
  avisado.delete(sessao);
  naoLidasAteSair.delete(sessao);
  if (mudou) window.dispatchEvent(new Event("atelier:agentes"));
}

/**
 * O que o xterm manda sozinho (foco, mouse, respostas a consultas do programa) não é a pessoa mexendo no agente.
 * Só tecla de verdade (texto, Enter, Ctrl+C, setas...) conta como entrada.
 */
export function ehEntradaDeUsuarioTerminal(dados: string): boolean {
  if (dados === "") return false;
  if (/^\x1b\[[IO]$/.test(dados)) return false; // foco
  if (/^\x1b\[<\d+;\d+;\d+[Mm]$/.test(dados)) return false; // mouse SGR
  if (/^\x1b\[M[\s\S]{3}$/.test(dados)) return false; // mouse X10
  if (/^\x1b\[[?>=]?[\d;]*[cRn]$/.test(dados)) return false; // DA / DSR / CPR
  if (/^\x1b\]\d+;[\s\S]*(\x07|\x1b\\)$/.test(dados)) return false; // resposta OSC
  return true;
}

/** Quantas coisas cada conversa espera de você (a sessão é `-id`): acende a aba, mesmo com o turno já terminado. */
const pendencias = new Map<number, number>();
export function marcarPendencias(sessao: number, n: number) {
  if ((pendencias.get(sessao) ?? 0) === n) return;
  pendencias.set(sessao, n);
  window.dispatchEvent(new Event("atelier:agentes"));
}
export const pendenciasDe = (sessao: number) => pendencias.get(sessao) ?? 0;

/** A sessão do terminal que está com o foco agora (o app em foco e o cursor nele), ou null. */
export function sessaoEmFoco(): number | null {
  if (!document.hasFocus()) return null;
  const t = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>(".pt-term[data-sessao]");
  return t ? Number(t.dataset.sessao) : null;
}

export function estadoDaSessao(sessao: number): EstadoAgente | undefined {
  return estados.get(sessao);
}

/** O mais importante entre as sessões (null: nenhuma tem agente que avisou). */
export function estadoDe(sessoes: number[]): EstadoAgente | null {
  let melhor: EstadoAgente | null = null;
  for (const s of sessoes) {
    const e = estados.get(s);
    if (e && (melhor === null || ORDEM.indexOf(e) < ORDEM.indexOf(melhor))) melhor = e;
  }
  return melhor;
}

/** Abriu a bancada: o que tinha terminado passa a "parado" (já foi visto). */
export function verSessoes(sessoes: number[]) {
  let mudou = false;
  for (const s of sessoes) {
    if (estados.get(s) === "terminou" && !naoLidasAteSair.has(s)) {
      estados.set(s, "parado");
      mudou = true;
    }
  }
  if (mudou) window.dispatchEvent(new Event("atelier:agentes"));
}
