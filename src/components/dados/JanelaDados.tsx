// A aba aberta pelo "Abrir" de uma chamada de ferramenta: busca o texto inteiro no núcleo, descobre o que é e mostra no
// visualizador certo, ao lado da conversa.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { RefreshCw } from "lucide-react";
import { BASE } from "../../api";
import { detectar, foiCortado } from "../../dados/detectar";
import { useFocoAoAbrir, VisorDados } from "./VisorDados";
import { VisorTexto } from "./VisorTexto";
import "./dados.css";

export default function JanelaDados({ conversa, evento, ferramenta, campo, titulo }: {
  conversa: number; evento: number; ferramenta: string; campo: "entrada" | "saida"; titulo: string;
}) {
  const [texto, setTexto] = useState<string | null>(null);
  const [erro, setErro] = useState<string | null>(null);
  const raiz = useRef<HTMLDivElement>(null);
  const ler = useCallback(async () => {
    try {
      const q = new URLSearchParams({ evento: String(evento), ferramenta, campo });
      const r = await fetch(`${BASE}/conversas/${conversa}/texto?${q}`, { cache: "no-store" });
      if (!r.ok) throw new Error((await r.json().catch(() => ({}))).erro ?? `erro ${r.status}`);
      setTexto(await r.text());
      setErro(null);
    } catch (e) {
      setErro(e instanceof Error ? e.message : String(e));
    }
  }, [conversa, evento, ferramenta, campo]);
  useEffect(() => { ler(); }, [ler]);
  const visto = useMemo(() => (texto == null ? null : detectar(texto)), [texto]);
  useFocoAoAbrir(raiz, visto?.formato === "texto");
  const aviso = texto != null && foiCortado(texto) ? "Este texto foi cortado quando a conversa foi guardada: o fim não existe mais." : undefined;

  return (
    <div className="ex-previa">
      <div className="ex-barra">
        <strong className="vd-titulo" title={titulo}>{titulo}</strong>
        <span className="ex-meta">{campo === "entrada" ? "entrada" : "resultado"}{visto ? ` · ${visto.formato}` : ""}{texto != null ? ` · ${texto.length.toLocaleString("pt-BR")} caracteres` : ""}</span>
        <span style={{ flex: 1 }} />
        <button className="btn-icone" title="Reler" onClick={ler}><RefreshCw size={14} /></button>
      </div>
      {erro ? <div className="vazio-grande">Não consegui abrir: {erro}</div>
        : !visto ? <div className="vazio-grande">Abrindo…</div>
        : visto.formato === "texto" ? (
          <div className="vd-caixa visor-raiz" ref={raiz} tabIndex={-1}>
            {aviso && <div className="vd-aviso">{aviso}</div>}
            <VisorTexto texto={visto.texto} />
          </div>
        ) : <VisorDados texto={visto.texto} formato={visto.formato} aviso={aviso} />}
    </div>
  );
}
