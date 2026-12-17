// Lista de linhas de altura fixa: só as que estão à vista existem na tela.
import { useLayoutEffect, useRef, useState } from "react";

export const ALTURA_DA_LINHA = 21;
/** Acima disto o navegador não desenha uma caixa: a barra de rolagem passa a andar em proporção. */
const MAXIMO = 8_000_000;
const FOLGA = 8;

export function ListaVirtual({ total, linha, rolarPara, largura }: {
  total: number;
  linha: (i: number) => React.ReactNode;
  /** leva a linha `i` para o meio; `vez` repete o pedido */
  rolarPara?: { i: number; vez: number } | null;
  largura?: string;
}) {
  const caixa = useRef<HTMLDivElement>(null);
  const [topo, setTopo] = useState(0);
  const [alto, setAlto] = useState(400);
  const tudo = total * ALTURA_DA_LINHA;
  const area = Math.min(tudo, MAXIMO);
  // quanto cada ponto da barra vale em pontos da lista
  const razao = tudo > MAXIMO ? (tudo - alto) / (area - alto) : 1;
  const virtual = topo * razao;

  useLayoutEffect(() => {
    const el = caixa.current!;
    const o = new ResizeObserver(() => { if (el.clientHeight) setAlto(el.clientHeight); });
    o.observe(el);
    return () => o.disconnect();
  }, []);
  useLayoutEffect(() => {
    const el = caixa.current;
    if (!el || !rolarPara || rolarPara.i < 0) return;
    const alvo = rolarPara.i * ALTURA_DA_LINHA - el.clientHeight / 2;
    el.scrollTop = Math.max(0, alvo / razao);
    setTopo(el.scrollTop);
  }, [rolarPara]); // eslint-disable-line react-hooks/exhaustive-deps

  const primeira = Math.max(0, Math.min(total, Math.floor(virtual / ALTURA_DA_LINHA) - FOLGA));
  const ultima = Math.min(total, Math.ceil((virtual + alto) / ALTURA_DA_LINHA) + FOLGA);
  const vistas = [];
  for (let i = primeira; i < ultima; i++) vistas.push(linha(i));
  return (
    <div className="vd-lista" ref={caixa} onScroll={(e) => setTopo(e.currentTarget.scrollTop)}>
      <div style={{ height: area, position: "relative", minWidth: largura }}>
        <div className="vd-janela" style={{ top: topo + primeira * ALTURA_DA_LINHA - virtual }}>{vistas}</div>
      </div>
    </div>
  );
}
