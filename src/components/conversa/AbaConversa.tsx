// Camada da aba de conversa: mantém um cache LRU das últimas 6 conversas recentes (mais qualquer conversa ativa
// trabalhando/iniciando/com equipe ativa/com pendência), ocultando as inativas sem desmontar (issue #128).
import { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { VisivelContext } from "../../visivel";
import {
  acessarConversa,
  cacheInicial,
  podarCache,
  removerDoCache,
  type EstadoAtividade,
  type EstadoCacheConversas,
} from "./cacheConversa";
import { ConversaJanela } from "./Conversa";
import { registrarConversasDaAba } from "./daConversa";

export interface AbaConversaProps {
  abaId: string;
  id: number;
  visivel: boolean;
  irPara: (id: number) => void;
  abrirEmNovaAba: (id: number) => void;
  abrirAoLado: (id: number) => void;
  rotular: (titulo: string) => void;
  fechar: () => void;
}

const EVENTO_ASSUMIDA = "atelier:conversa-assumida";

function atividadeIgual(a: EstadoAtividade | undefined, b: EstadoAtividade): boolean {
  return (
    Boolean(a?.trabalhando) === Boolean(b.trabalhando)
    && Boolean(a?.iniciando) === Boolean(b.iniciando)
    && Boolean(a?.equipeAtiva) === Boolean(b.equipeAtiva)
    && (a?.pendencias ?? 0) === (b.pendencias ?? 0)
  );
}

export function AbaConversa({
  abaId,
  id,
  visivel,
  irPara,
  abrirEmNovaAba,
  abrirAoLado,
  rotular,
  fechar,
}: AbaConversaProps) {
  const paiVisivel = useContext(VisivelContext);
  const caixa = useRef<HTMLDivElement>(null);
  const idRef = useRef(id);
  idRef.current = id;
  const rotularRef = useRef(rotular);
  rotularRef.current = rotular;
  const fecharRef = useRef(fechar);
  fecharRef.current = fechar;

  const [cache, setCache] = useState<EstadoCacheConversas>(() => cacheInicial(id));
  const atividadesRef = useRef(new Map<number, EstadoAtividade>());
  const [atividades, setAtividades] = useState<ReadonlyMap<number, EstadoAtividade>>(() => new Map());
  const titulosRef = useRef(new Map<number, string>());

  // atualiza LRU antes do paint ao trocar para outra conversa na mesma aba
  useLayoutEffect(() => {
    setCache((c) => acessarConversa(c, id, atividadesRef.current));
  }, [id]);

  // mantém o título da aba sempre sincronizado com a conversa ativa atual
  useEffect(() => {
    const titulo = titulosRef.current.get(id);
    if (titulo) rotularRef.current(titulo);
  }, [id]);

  // avisa outras abas que esta aba assumiu a conversa `id`, evitando duplicação entre cache oculto e outra aba
  useEffect(() => {
    window.dispatchEvent(new CustomEvent(EVENTO_ASSUMIDA, { detail: { id, abaId } }));
  }, [id, abaId]);

  useEffect(() => {
    const aoAssumir = (e: Event) => {
      const d = (e as CustomEvent<{ id: number; abaId: string }>).detail;
      if (!d || d.abaId === abaId || d.id === idRef.current) return;
      atividadesRef.current.delete(d.id);
      setCache((c) => removerDoCache(c, d.id));
    };
    window.addEventListener(EVENTO_ASSUMIDA, aoAssumir);
    return () => window.removeEventListener(EVENTO_ASSUMIDA, aoAssumir);
  }, [abaId]);

  // mesmo esquema de Painel.tsx: `inert` só entra nas camadas guardadas quando o usuário usa Tab,
  // e sai quando a camada volta a ficar visível (evita custo de DOM em conversas compridas)
  useEffect(() => {
    const aoTab = (e: KeyboardEvent) => {
      if (e.key === "Tab") {
        caixa.current?.querySelectorAll(":scope > .cv-aba-camada.guardada").forEach((x) => x.setAttribute("inert", ""));
      }
    };
    window.addEventListener("keydown", aoTab, true);
    return () => window.removeEventListener("keydown", aoTab, true);
  }, []);

  const montadas = useMemo(
    () => (cache.montadas.includes(id) ? cache.montadas : [...cache.montadas, id]),
    [cache.montadas, id],
  );

  useEffect(() => {
    registrarConversasDaAba(abaId, montadas);
  }, [abaId, montadas]);

  useLayoutEffect(() => {
    const ativaEl = caixa.current?.querySelector<HTMLElement>(`:scope > .cv-aba-camada[data-conversa="${id}"]`);
    ativaEl?.removeAttribute("inert");
  }, [id, montadas]);

  const removerOculta = useCallback((cid: number) => {
    if (cid === idRef.current) return;
    atividadesRef.current.delete(cid);
    setAtividades(new Map(atividadesRef.current));
    setCache((c) => removerDoCache(c, cid));
  }, []);

  const aoMudarAtividade = useCallback((cid: number, a: EstadoAtividade) => {
    const anterior = atividadesRef.current.get(cid);
    if (atividadeIgual(anterior, a)) return;
    atividadesRef.current.set(cid, a);
    setAtividades(new Map(atividadesRef.current));
    setCache((c) => podarCache(c, idRef.current, atividadesRef.current));
  }, []);

  const conversasEmCache = useMemo(() => new Set(montadas), [montadas]);

  return (
    <div className="cv-aba" ref={caixa}>
      {montadas.map((cid) => {
        const estaAtiva = cid === id;
        const camadaVisivel = visivel && estaAtiva;
        return (
          <div
            key={cid}
            data-conversa={cid}
            aria-hidden={!estaAtiva || undefined}
            className={`cv-aba-camada${estaAtiva ? " ativa" : " guardada"}`}
          >
            <VisivelContext.Provider value={paiVisivel && estaAtiva}>
              <ConversaJanela
                id={cid}
                visivel={camadaVisivel}
                irPara={irPara}
                abrirEmNovaAba={abrirEmNovaAba}
                abrirAoLado={abrirAoLado}
                rotular={(titulo) => {
                  titulosRef.current.set(cid, titulo);
                  if (cid === idRef.current) rotularRef.current(titulo);
                }}
                fechar={() => {
                  if (cid === idRef.current) fecharRef.current();
                  else removerOculta(cid);
                }}
                conversasEmCache={conversasEmCache}
                atividadesEmCache={atividades}
                aoMudarAtividade={aoMudarAtividade}
                aoEncerrarSessao={removerOculta}
                aoRemoverDoCache={removerOculta}
              />
            </VisivelContext.Provider>
          </div>
        );
      })}
    </div>
  );
}
