import { memo, useRef } from "react";
import {
  caminhoSetaLivre,
  ehCorHex,
  ehCorPaleta,
  GeometriaSeta,
  Lado,
  Ponto,
  pontosPontaSeta,
  SetaMapa,
} from "../../mapa";
import { menuDe } from "../../menuContexto";
import { ArrowLeftRight, Pencil, Trash2 } from "lucide-react";

export interface PuxandoSeta {
  deId: string;
  deLado: Lado;
  origem: Ponto;
  cursor: Ponto;
  alvoId?: string;
  alvoLado?: Lado;
}

export interface SetaCalculada {
  seta: SetaMapa;
  geo: GeometriaSeta;
}

function corDaSeta(cor: string | undefined, selecionada: boolean): string {
  if (selecionada) return "var(--acento)";
  if (ehCorPaleta(cor)) return `var(--mp-t${cor})`;
  if (ehCorHex(cor)) return cor!.trim();
  return "var(--texto-3)";
}

function tracoDaSeta(estilo?: SetaMapa["style"]): string | undefined {
  if (estilo === "dashed") return "8 6";
  if (estilo === "dotted") return "2 5";
  return undefined;
}

function InputRotuloSeta({
  inicial,
  aoSalvar,
  aoCancelar,
}: {
  inicial: string;
  aoSalvar: (valor: string) => void;
  aoCancelar: () => void;
}) {
  const cancelouRef = useRef(false);
  return (
    <input
      className="mp-seta-rotulo-input"
      autoFocus
      defaultValue={inicial}
      placeholder="Rótulo…"
      onBlur={(e) => {
        if (cancelouRef.current) return;
        aoSalvar(e.currentTarget.value.trim());
      }}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") {
          e.preventDefault();
          cancelouRef.current = true;
          aoSalvar(e.currentTarget.value.trim());
        } else if (e.key === "Escape") {
          e.preventDefault();
          cancelouRef.current = true;
          aoCancelar();
        }
      }}
    />
  );
}

export const Setas = memo(function Setas({
  setas,
  selecaoSetas,
  destaqueIds,
  editandoRotuloId,
  puxando,
  aoSelecionar,
  aoEditarRotulo,
  aoSalvarRotulo,
  aoCancelarRotulo,
  aoInverter,
  aoApagar,
}: {
  setas: SetaCalculada[];
  selecaoSetas: Set<string>;
  destaqueIds: Set<string>;
  editandoRotuloId: string | null;
  puxando: PuxandoSeta | null;
  aoSelecionar: (id: string, somar: boolean) => void;
  aoEditarRotulo: (id: string) => void;
  aoSalvarRotulo: (id: string, rotulo: string) => void;
  aoCancelarRotulo: () => void;
  aoInverter: (id: string) => void;
  aoApagar: (id: string) => void;
}) {
  const normais = setas.filter((c) => !selecaoSetas.has(c.seta.id));
  const selecionadas = setas.filter((c) => selecaoSetas.has(c.seta.id));

  const desenhar = (lista: SetaCalculada[], ehTopo: boolean) => (
    <svg className={`mp-setas-svg${ehTopo ? " topo" : ""}`}>
      {lista.map(({ seta, geo }) => {
        const sel = selecaoSetas.has(seta.id);
        const cor = corDaSeta(seta.color, sel);
        const largura = seta.width ?? 2;
        const dash = tracoDaSeta(seta.style);
        const pontaTam = 8 + largura * 1.35;
        const mostrarFim = (seta.toEnd ?? "arrow") === "arrow";
        const mostrarIni = seta.fromEnd === "arrow";
        const destaque = destaqueIds.has(seta.id);
        return (
          <g key={seta.id}>
            <path
              className="mp-seta-hitbox"
              d={geo.d}
              onPointerDown={(e) => {
                if (e.button !== 0) return;
                e.stopPropagation();
                aoSelecionar(seta.id, e.shiftKey);
              }}
              onDoubleClick={(e) => {
                e.stopPropagation();
                aoEditarRotulo(seta.id);
              }}
              onContextMenu={menuDe(() => [
                { rotulo: "Editar rótulo", icone: <Pencil size={14} />, ao: () => aoEditarRotulo(seta.id) },
                { rotulo: "Inverter direção", icone: <ArrowLeftRight size={14} />, ao: () => aoInverter(seta.id) },
                "sep",
                { rotulo: "Excluir seta", icone: <Trash2 size={14} />, perigo: true, ao: () => aoApagar(seta.id) },
              ], { sozinho: true })}
            />
            <path
              className={`mp-seta-linha${destaque ? " destaque" : ""}`}
              d={geo.d}
              stroke={cor}
              strokeWidth={sel ? largura + 0.7 : largura}
              strokeDasharray={dash}
              strokeLinecap="round"
            />
            {mostrarFim && (
              <polygon
                points={pontosPontaSeta(geo.p2.x, geo.p2.y, geo.angFim, pontaTam)}
                fill={cor}
                style={{ pointerEvents: "none" }}
              />
            )}
            {mostrarIni && (
              <polygon
                points={pontosPontaSeta(geo.p1.x, geo.p1.y, geo.angIni, pontaTam)}
                fill={cor}
                style={{ pointerEvents: "none" }}
              />
            )}
          </g>
        );
      })}
      {ehTopo && puxando && (() => {
        const tmp = caminhoSetaLivre(puxando.origem, puxando.deLado, puxando.cursor, puxando.alvoLado);
        return (
          <g>
            <path
              className="mp-seta-linha"
              d={tmp.d}
              stroke="var(--acento)"
              strokeWidth={2}
              strokeDasharray="6 5"
              strokeLinecap="round"
            />
            <polygon
              points={pontosPontaSeta(puxando.cursor.x, puxando.cursor.y, tmp.angFim, 10)}
              fill="var(--acento)"
              style={{ pointerEvents: "none" }}
            />
          </g>
        );
      })()}
    </svg>
  );

  return (
    <>
      {desenhar(normais, false)}
      {desenhar(selecionadas, true)}
      {setas.map(({ seta, geo }) => {
        const editando = editandoRotuloId === seta.id;
        if (!seta.label && !editando) return null;
        const sel = selecaoSetas.has(seta.id);
        return (
          <div
            key={`rot-${seta.id}`}
            className={`mp-seta-rotulo${sel ? " selecionada" : ""}`}
            style={{ left: geo.mx, top: geo.my }}
            onPointerDown={(e) => {
              e.stopPropagation();
              if (!editando && e.button === 0) aoSelecionar(seta.id, e.shiftKey);
            }}
            onDoubleClick={(e) => {
              e.stopPropagation();
              aoEditarRotulo(seta.id);
            }}
          >
            {editando ? (
              <InputRotuloSeta
                inicial={seta.label ?? ""}
                aoSalvar={(v) => aoSalvarRotulo(seta.id, v)}
                aoCancelar={aoCancelarRotulo}
              />
            ) : (
              seta.label
            )}
          </div>
        );
      })}
    </>
  );
});
