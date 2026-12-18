import { memo, useCallback, useMemo, useRef } from "react";
import { Map as MapIcon, Maximize2, Minus, Plus } from "lucide-react";
import { caixaDosNos, ehCorHex, ehCorPaleta, NoMapa, Viewport } from "../../mapa";
import { zoomDoBody } from "../../menuFlutuante";

const LARGURA_MINI = 148;
const ALTURA_MINI = 98;

function corMini(no: NoMapa): string {
  if (ehCorPaleta(no.color)) return `var(--mp-t${no.color})`;
  if (ehCorHex(no.color)) return no.color!.trim();
  return no.type === "group" ? "var(--borda-forte)" : "var(--texto-3)";
}

export const Minimapa = memo(function Minimapa({
  nos,
  viewport,
  larguraTela,
  alturaTela,
  aberto,
  aoAlternarAberto,
  aoMudarViewport,
  aoZoom,
  aoResetarZoom,
  aoEnquadrar,
}: {
  nos: NoMapa[];
  viewport: Viewport;
  larguraTela: number;
  alturaTela: number;
  aberto: boolean;
  aoAlternarAberto: () => void;
  aoMudarViewport: (vp: Viewport) => void;
  aoZoom: (fator: number) => void;
  aoResetarZoom: () => void;
  aoEnquadrar: () => void;
}) {
  const caixaRef = useRef<HTMLDivElement>(null);

  const bounds = useMemo(() => {
    const vpMinX = -viewport.tx / viewport.z;
    const vpMinY = -viewport.ty / viewport.z;
    const vpMaxX = (larguraTela - viewport.tx) / viewport.z;
    const vpMaxY = (alturaTela - viewport.ty) / viewport.z;
    const caixa = caixaDosNos(nos);
    const minX = caixa ? Math.min(caixa.minX, vpMinX) : vpMinX;
    const minY = caixa ? Math.min(caixa.minY, vpMinY) : vpMinY;
    const maxX = caixa ? Math.max(caixa.maxX, vpMaxX) : vpMaxX;
    const maxY = caixa ? Math.max(caixa.maxY, vpMaxY) : vpMaxY;
    const folga = 120;
    const w = Math.max(400, maxX - minX + folga * 2);
    const h = Math.max(300, maxY - minY + folga * 2);
    const escala = Math.min((LARGURA_MINI - 10) / w, (ALTURA_MINI - 10) / h);
    const ox = (LARGURA_MINI - w * escala) / 2 - (minX - folga) * escala;
    const oy = (ALTURA_MINI - h * escala) / 2 - (minY - folga) * escala;
    return { escala, ox, oy, vpMinX, vpMinY, vpW: vpMaxX - vpMinX, vpH: vpMaxY - vpMinY };
  }, [nos, viewport, larguraTela, alturaTela]);

  const navegarPara = useCallback(
    (clientX: number, clientY: number) => {
      const el = caixaRef.current;
      if (!el) return;
      const r = el.getBoundingClientRect();
      const zb = (el.offsetWidth > 0 ? r.width / el.offsetWidth : zoomDoBody()) || 1;
      const lx = (clientX - r.left) / zb;
      const ly = (clientY - r.top) / zb;
      const mundoX = (lx - bounds.ox) / bounds.escala;
      const mundoY = (ly - bounds.oy) / bounds.escala;
      aoMudarViewport({
        z: viewport.z,
        tx: larguraTela / 2 - mundoX * viewport.z,
        ty: alturaTela / 2 - mundoY * viewport.z,
      });
    },
    [bounds, viewport.z, larguraTela, alturaTela, aoMudarViewport],
  );

  const aoPressionar = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    const el = e.currentTarget;
    try { el.setPointerCapture(e.pointerId); } catch { /* ok */ }
    navegarPara(e.clientX, e.clientY);
    const mover = (ev: PointerEvent) => navegarPara(ev.clientX, ev.clientY);
    const soltar = () => {
      window.removeEventListener("pointermove", mover);
      window.removeEventListener("pointerup", soltar);
      window.removeEventListener("pointercancel", soltar);
    };
    window.addEventListener("pointermove", mover);
    window.addEventListener("pointerup", soltar);
    window.addEventListener("pointercancel", soltar);
  };

  return (
    <div className="mp-canto-dir" onPointerDown={(e) => e.stopPropagation()} onWheel={(e) => e.stopPropagation()}>
      {aberto && (
        <div ref={caixaRef} className="mp-minimapa" onPointerDown={aoPressionar} title="Clique ou arraste para navegar pelo mapa">
          <svg viewBox={`0 0 ${LARGURA_MINI} ${ALTURA_MINI}`}>
            {nos.map((n) => {
              const rw = Math.max(2, n.width * bounds.escala);
              const rh = Math.max(2, n.height * bounds.escala);
              const ehElipse = n.type === "shape" && n.shape === "ellipse";
              const ehPlain = n.type === "shape" && n.shape === "plain";
              return (
                <rect
                  key={n.id}
                  x={n.x * bounds.escala + bounds.ox}
                  y={n.y * bounds.escala + bounds.oy}
                  width={rw}
                  height={rh}
                  rx={ehElipse ? Math.max(rw, rh) / 2 : 1.5}
                  fill={corMini(n)}
                  fillOpacity={n.type === "group" ? 0.16 : ehPlain ? 0.35 : 0.52}
                  stroke={n.type === "group" ? corMini(n) : "none"}
                  strokeOpacity={0.6}
                  strokeWidth={n.type === "group" ? 0.8 : 0}
                />
              );
            })}
            <rect
              x={bounds.vpMinX * bounds.escala + bounds.ox}
              y={bounds.vpMinY * bounds.escala + bounds.oy}
              width={Math.max(6, bounds.vpW * bounds.escala)}
              height={Math.max(6, bounds.vpH * bounds.escala)}
              rx={2}
              fill="var(--acento-suave)"
              stroke="var(--acento)"
              strokeWidth={1.2}
            />
          </svg>
        </div>
      )}

      <div className="mp-zoom-barra">
        <button type="button" className="mp-flut-btn" title="Diminuir zoom" onClick={() => aoZoom(1 / 1.2)}>
          <Minus size={13} />
        </button>
        <button type="button" className="mp-zoom-pct" title="Voltar a 100%" onClick={aoResetarZoom}>
          {Math.round(viewport.z * 100)}%
        </button>
        <button type="button" className="mp-flut-btn" title="Aumentar zoom" onClick={() => aoZoom(1.2)}>
          <Plus size={13} />
        </button>
        <span className="mp-sep" />
        <button type="button" className="mp-flut-btn" title="Ajustar todos os cartões à tela (Ctrl+0)" onClick={aoEnquadrar}>
          <Maximize2 size={13} />
        </button>
        <button
          type="button"
          className={`mp-flut-btn${aberto ? " ativo" : ""}`}
          title={aberto ? "Recolher minimapa" : "Mostrar minimapa"}
          onClick={aoAlternarAberto}
        >
          <MapIcon size={13} />
        </button>
      </div>
    </div>
  );
});
