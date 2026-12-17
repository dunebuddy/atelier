import { ArrowRight, CornerDownRight } from "lucide-react";

export interface ItemClicavel { titulo: string; subtitulo?: string; rotuloAcao?: string; clicar?: () => void }

export function ListaClicavel({ itens, numerada, desligada }: { itens: ItemClicavel[]; numerada?: boolean; desligada?: boolean }) {
  return (
    <div className="nc-lista">
      {itens.map((it, i) => {
        const corpo = (
          <>
            {numerada && <span className="nc-lista-num">{i + 1}</span>}
            <span className="nc-lista-texto"><b>{it.titulo}</b>{it.subtitulo && <span>{it.subtitulo}</span>}</span>
            {it.clicar && <span className="nc-lista-acao">{it.rotuloAcao}<ArrowRight size={14} /></span>}
          </>
        );
        // sem ação é só texto
        return it.clicar ? <button type="button" key={i} className="nc-lista-item" disabled={desligada} onClick={it.clicar}>{corpo}</button> : <div key={i} className="nc-lista-item">{corpo}</div>;
      })}
    </div>
  );
}

/** O formato curto, no fim da resposta: o que o Paulo pode pedir em seguida. */
export function Sugestoes({ itens, desligadas, aoAgir }: { itens: string[]; desligadas?: boolean; aoAgir: (t: string) => void }) {
  return (
    <div className="nc-sugestoes">
      <span className="nc-fraco">Para continuar</span>
      {itens.map((t, i) => <button type="button" key={i} disabled={desligadas} onClick={() => aoAgir(t)}><CornerDownRight size={13} /> {t}</button>)}
    </div>
  );
}
