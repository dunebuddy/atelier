import { createPortal } from "react-dom";
import { configuracao, notificar } from "../notificacoes";
import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { CircleCheck, Download, Sparkles, X } from "lucide-react";
import { abrirNoNavegador, api, Preferencias } from "../api";
import { avisar, falhou, guardar, ler } from "../ui";
import { procurarModelosNovos } from "../ditado";
import { criarAtualizador, ehPrerelease, rotuloProgresso, type AtualizacaoTauri, type EstadoAtualizacao, type EventoDownload } from "../atualizador";

// Atualização: o app pergunta ao atualizador do Tauri se tem versão nova para esta plataforma. Só instala se o Paulo mandar.
// Fora do app (navegador de teste) não há atualizador: não faz nada.

// A lógica (single-flight, instalação fixa, progresso, troca de canal) mora em `../atualizador.ts`, que tem teste
// (`bun scripts/teste-atualizador.mjs`). Aqui só se liga o atualizador do Tauri e a tela. A oferta de versão vem SEMPRE do
// Tauri; o canal (Estável ou RC, issue #152) escolhe o manifesto: o `check()` do plugin JS só enxerga o endpoint fixo do
// `tauri.conf.json` (o Estável), então a checagem e a instalação passam pelos comandos `verificar_atualizacao` e
// `instalar_atualizacao` do núcleo, que montam o atualizador com o endpoint do canal.
interface OfertaDoNucleo {
  versao: string;
  notas: string | null;
  data: string | null;
  canal: string;
  prerelease: boolean;
}

async function checarNoCanal(canal: string): Promise<AtualizacaoTauri | null> {
  const { invoke, Channel } = await import("@tauri-apps/api/core");
  const oferta = await invoke<OfertaDoNucleo | null>("verificar_atualizacao", { canal });
  if (!oferta) return null;
  return {
    version: oferta.versao,
    prerelease: oferta.prerelease,
    downloadAndInstall: async (aoEvento) => {
      // os mesmos eventos do `downloadAndInstall` do plugin JS (`Started` / `Progress` / `Finished`)
      const onEvent = new Channel<EventoDownload>();
      onEvent.onmessage = aoEvento;
      await invoke("instalar_atualizacao", { canal: oferta.canal, onEvent });
    },
  };
}

const atualizador = criarAtualizador({
  checar: checarNoCanal,
  lerCanal: async () => (await api.canalAtualizacao()).canal,
  gravarCanal: async (canal) => { await api.mudarCanalAtualizacao(canal); },
  reiniciar: async () => {
    // pelo núcleo: no AppImage a versão nova abre com o ambiente do sistema, não com o desta montagem
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("reiniciar_app");
  },
  aoIniciarInstalacao: () => guardar("atualizacao.antes", __VERSAO__),
  aoFalharInstalacao: (e) => {
    guardar("atualizacao.antes", null);
    falhou(e);
  },
});

/** Troca o canal de atualização desta instalação (Configurações → Atualizações): grava, descarta a oferta do canal anterior e
 *  procura no novo na hora. Com uma instalação em andamento não troca. */
export async function trocarCanalAtualizacao(canal: string) {
  try {
    if ((await atualizador.trocarCanal(canal)) === "ocupado") avisar("Espere a instalação terminar para trocar o canal.");
  } catch (e) {
    falhou(e);
  }
}

/** Procura agora (botão nas Configurações). Responde com aviso quando já está na última. */
export function procurarAtualizacao() {
  window.dispatchEvent(new Event("atelier:atualizacao"));
}

// O que se sabe da atualização, num lugar só: o cartão do canto (AvisoAtualizacao) e a seção Configurações →
// Atualizações mostram o mesmo achado e o mesmo progresso, e qualquer um dos dois pode mandar instalar.
export type { EstadoAtualizacao };

export function useEstadoAtualizacao(): EstadoAtualizacao {
  return useSyncExternalStore(atualizador.assinar, atualizador.estado, atualizador.estado);
}

/** Ao abrir as Configurações → Atualizações: procura se ninguém procurou ainda (a mesma promessa do cartão). */
export function verificarAtualizacaoSeNecessario() {
  atualizador.verificarSeNecessario().catch(() => { /* o erro fica em `estado.erro` */ });
}

/** Botão «Atualizar para vX.Y.Z» das Configurações: instala direto o que o atualizador achou; se ainda não procurou,
 *  procura primeiro e instala em seguida. */
export async function atualizarAgora() {
  try {
    if ((await atualizador.atualizarAgora()) === "em-dia") avisar("Você já está na versão mais nova.");
  } catch (e) {
    falhou(e);
  }
}

export function AvisoAtualizacao({ prefs }: { prefs: Preferencias | null }) {
  const { versao, prerelease, progresso, indeterminado } = useEstadoAtualizacao();
  const [fechado, setFechado] = useState(false);
  // a versão de antes da atualização: ao reabrir numa versão diferente, avisa que deu certo
  const [atualizado, setAtualizado] = useState<string | null>(() => {
    const antes = ler<string | null>("atualizacao.antes", null);
    guardar("atualizacao.antes", null);
    return antes && antes !== __VERSAO__ ? antes : null;
  });

  const verificar = useCallback(async (manual: boolean) => {
    // a lista de modelos de ditado também mora no GitHub: modelo novo vira aviso
    procurarModelosNovos();
    if (atualizador.instalando()) return;
    try {
      const versaoAchada = await atualizador.verificar();
      // vai para o sininho; o cartão só aparece se as notificações de atualização estão ligadas
      const c = configuracao();
      if (versaoAchada) notificar({ msg: `Tem versão nova do atelier: ${versaoAchada}${ehPrerelease(versaoAchada) ? " (RC)" : ""}. Para instalar: Configurações → Atualizações.`, nivel: "info", assunto: "atualizacao" }, true);
      setFechado(!!versaoAchada && !manual && (c.soGuardar || !c.assuntos.atualizacao));
      if (!versaoAchada && manual) avisar("Você já está na versão mais nova.");
    } catch (e) {
      if (manual) falhou(e);
    }
  }, []);

  // ao abrir (se ligado nas Configurações) e quando o Paulo pede
  useEffect(() => {
    if (prefs?.atualizacao?.avisar) verificar(false);
  }, [prefs?.atualizacao?.avisar, verificar]);
  useEffect(() => {
    const f = () => verificar(true);
    window.addEventListener("atelier:atualizacao", f);
    return () => window.removeEventListener("atelier:atualizacao", f);
  }, [verificar]);
  useEffect(() => {
    if (!atualizado) return;
    const t = window.setTimeout(() => setAtualizado(null), 12000);
    return () => window.clearTimeout(t);
  }, [atualizado]);

  const instalar = () => { void atualizador.instalar(); };

  // os cartões ficam na pilha de avisos (o mesmo canto dos outros), não soltos na tela
  const pilha = document.getElementById("pilha-avisos");
  if (atualizado) {
    return pilha && createPortal(
      <div className="cartao-aviso" role="status" onContextMenu={(e) => { e.preventDefault(); setAtualizado(null); }}>
        <div className="ca-cabeca">
          <CircleCheck size={16} className="ca-icone" />
          <span className="ca-titulo">Atualizado para a versão {__VERSAO__}</span>
          <button className="btn-icone" title="Fechar" onClick={() => setAtualizado(null)}><X size={14} /></button>
        </div>
        <div className="ca-texto">Estava na {atualizado}. Deu tudo certo; seus dados continuam onde estavam.</div>
        <div className="ca-acoes">
          <button className="btn" onClick={() => { abrirNotas(); setAtualizado(null); }}>O que mudou</button>
        </div>
      </div>,
      pilha,
    );
  }
  if (!versao || fechado) return null;
  const baixando = progresso !== null;
  if (!pilha) return null;
  return createPortal(
    <div className="cartao-aviso" role="dialog" aria-label="Versão nova" onContextMenu={(e) => { e.preventDefault(); if (!baixando) setFechado(true); }}>
      <div className="ca-cabeca">
        <Sparkles size={16} className="ca-icone" />
        <span className="ca-titulo">Tem versão nova do atelier: {versao}{prerelease && <span className="tag cor-yellow ca-selo-rc" title="Pré-lançamento (Release Candidate)">RC</span>}</span>
        {!baixando && <button className="btn-icone" title="Fechar" onClick={() => setFechado(true)}><X size={14} /></button>}
      </div>
      <div className="ca-texto">
        {!baixando
          ? "Quer instalar? O app reinicia sozinho no fim; seus dados ficam onde estão."
          : progresso < 100
            ? rotuloProgresso(progresso, indeterminado)
            : "Instalando… Se demorar, o antivírus pode estar conferindo o instalador: espere, não precisa clicar de novo."}
      </div>
      {baixando && <div className={`ca-barra${indeterminado ? " indeterminada" : ""}`}><span style={{ width: indeterminado ? undefined : `${progresso}%` }} /></div>}
      {!baixando && (
        <div className="ca-acoes">
          <button className="btn" onClick={() => setFechado(true)}>Agora não</button>
          <button className="btn primario" onClick={instalar}><Download size={14} /> Instalar</button>
        </div>
      )}
    </div>,
    pilha,
  );
}

function abrirNotas() {
  const url = "https://github.com/dunebuddy/atelier/releases";
  abrirNoNavegador(url);
}
