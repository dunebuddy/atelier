// O visualizador de dado estruturado (JSON, JSONL, YAML, TOML): árvore, JSON recuado ou YAML, consulta jq. Só mostra:
// o original não muda. O que não dá para ler aparece como texto, com a linha do erro marcada.
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Braces } from "lucide-react";
import { analisar, Analise, temNumeroGrande } from "../../dados/analisar";
import type { Formato } from "../../dados/detectar";
import type { Pedido } from "../../dados/dados.worker";
import { ArvoreDados } from "./ArvoreDados";
import { Consulta, Saidas } from "./Consulta";
import { VisorTexto } from "./VisorTexto";
import "./dados.css";

type Vista = "arvore" | "json" | "yaml" | "original";

/** Faz uma tarefa na outra linha de execução, que sai da memória quando acaba. */
function noTrabalhador<T>(pedido: Pedido) {
  const w = new Worker(new URL("../../dados/dados.worker.ts", import.meta.url), { type: "module" });
  const resposta = new Promise<T>((ok, erro) => {
    w.onmessage = (e) => { if (e.data.erro != null) erro(new Error(e.data.erro)); else ok(e.data.ok as T); w.terminate(); };
    w.onerror = (e) => { erro(new Error(e.message || "não consegui ler o dado")); w.terminate(); };
    w.postMessage(pedido);
  });
  return { resposta, parar: () => w.terminate() };
}

/** Põe o teclado no visualizador que acabou de abrir, sem tirar de quem está escrevendo. */
export function useFocoAoAbrir(ref: React.RefObject<HTMLElement | null>, pronto: boolean) {
  useEffect(() => {
    const a = document.activeElement as HTMLElement | null;
    if (pronto && !a?.closest("input, textarea, [contenteditable='true'], .xterm")) ref.current?.focus({ preventScroll: true });
  }, [pronto]); // eslint-disable-line react-hooks/exhaustive-deps
}

export function VisorDados({ texto, formato, aviso }: { texto: string; formato: Exclude<Formato, "texto">; aviso?: string }) {
  const raiz = useRef<HTMLDivElement>(null);
  const [analise, setAnalise] = useState<{ de: string; r: Analise } | null>(null);
  const [vista, setVista] = useState<Vista>("arvore");
  const [consultando, setConsultando] = useState(false);
  const [saidas, setSaidas] = useState<Saidas | null>(null);
  useFocoAoAbrir(raiz, !!analise);

  useEffect(() => {
    setSaidas(null);
    const feito = (r: Analise) => setAnalise({ de: texto, r });
    const falhou = (e: unknown) => feito({ ok: false, erro: e instanceof Error ? e.message : String(e), linha: 1, coluna: 1 });
    if (formato === "yaml" || formato === "toml") {
      const t = noTrabalhador<Analise>({ op: "analisar", texto, formato });
      t.resposta.then(feito, falhou);
      return t.parar;
    }
    // deixa o "Lendo…" aparecer antes
    const t = window.setTimeout(() => feito(analisar(texto, formato)), 20);
    return () => window.clearTimeout(t);
  }, [texto, formato]);

  const ok = analise?.r.ok ? analise.r : null;
  // o que está à vista: o documento, ou o resultado da consulta
  const valor = saidas ? (saidas.total === 1 ? saidas.saidas[0] : saidas.saidas) : ok?.valor;

  const [convertido, setConvertido] = useState<{ de: unknown; vista: Vista; texto: string } | null>(null);
  useLayoutEffect(() => {
    if (!ok || (vista !== "json" && vista !== "yaml") || (convertido && convertido.de === valor && convertido.vista === vista)) return;
    const feito = (t: string) => setConvertido({ de: valor, vista, texto: t });
    const falhou = () => feito("(este dado aponta para si mesmo e não cabe neste formato)");
    if (vista === "yaml") {
      const t = noTrabalhador<string>({ op: "yaml", valor });
      t.resposta.then(feito, falhou);
      return t.parar;
    }
    const t = window.setTimeout(() => { try { feito(JSON.stringify(valor, null, 2)); } catch { falhou(); } }, 20);
    return () => window.clearTimeout(t);
  }, [vista, valor, !!ok]); // eslint-disable-line react-hooks/exhaustive-deps

  /** o documento em JSON, para o jq (o JSON vai como está, para não arredondar número grande) */
  const entrada = useCallback(() => (formato === "json" ? texto : JSON.stringify(ok?.valor)), [texto, formato, ok]);

  if (!analise) return <div className="vd-caixa visor-raiz" ref={raiz} tabIndex={-1}><div className="vazio-grande">Lendo…</div></div>;
  if (!analise.r.ok) {
    const r = analise.r;
    return (
      <div className="vd-caixa visor-raiz" ref={raiz} tabIndex={-1}>
        <div className="vd-aviso erro">Não é um {formato.toUpperCase()} válido. Linha {r.linha}, coluna {r.coluna}: {r.erro}</div>
        <VisorTexto texto={analise.de} erro={{ linha: r.linha, coluna: r.coluna }} />
      </div>
    );
  }

  const nomes: [Vista, string][] = [["arvore", "Árvore"], ["json", "JSON"], ["yaml", "YAML"], ["original", "Original"]];
  const abas = (
    <span className="vd-abas" role="tablist">
      {nomes.map(([v, nome]) => <button key={v} role="tab" aria-selected={vista === v} className={vista === v ? "ativa" : undefined} onClick={() => setVista(v)}>{nome}</button>)}
    </span>
  );
  const jq = (
    <button className={`btn${consultando ? " vd-ligado" : ""}`} aria-pressed={consultando} title="Consultar com jq (nada sai do computador)"
      onClick={() => { setConsultando(!consultando); setSaidas(null); }}><Braces size={14} /> jq</button>
  );
  const antes = <>{abas}{jq}</>;
  const pronto = convertido && convertido.de === valor && convertido.vista === vista ? convertido.texto : null;
  return (
    <div className="vd-caixa visor-raiz" ref={raiz} tabIndex={-1}>
      {aviso && <div className="vd-aviso">{aviso}</div>}
      {(formato === "json" || formato === "jsonl") && temNumeroGrande(texto) && (
        <div className="vd-aviso">Há números inteiros grandes demais para a árvore, que aparecem arredondados. O exato está em “Original” (e o jq lê o original).</div>
      )}
      {consultando && <Consulta entrada={entrada} resultado={saidas} mostrar={setSaidas} fechar={() => { setConsultando(false); setSaidas(null); }} />}
      {/* a árvore fica montada nas outras vistas: o que estava aberto continua aberto */}
      <div className="vd-caixa" style={{ display: vista === "arvore" ? undefined : "none" }}><ArvoreDados valor={valor} antes={antes} /></div>
      {vista === "original" && <VisorTexto texto={texto} antes={antes} />}
      {(vista === "json" || vista === "yaml") && (pronto != null
        ? <VisorTexto key={vista} texto={pronto} antes={antes} />
        : <><div className="vd-barra">{antes}</div><div className="vazio-grande">Convertendo…</div></>)}
    </div>
  );
}
