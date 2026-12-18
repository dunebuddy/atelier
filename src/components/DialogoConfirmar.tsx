import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { encerrar, inscrever, pedidoAtual, PedidoDialogo } from "../dialogo";

/** O modal de `confirmar(...)` e `pedirTexto(...)` (src/dialogo.ts). Monte um só, no App. */
export function DialogoConfirmar() {
  const pedido = useSyncExternalStore(inscrever, pedidoAtual);
  return pedido ? <Caixa key={pedido.id} pedido={pedido} /> : null;
}

function Caixa({ pedido }: { pedido: PedidoDialogo }) {
  const { opcoes } = pedido;
  const [texto, setTexto] = useState(pedido.tipo === "texto" ? pedido.inicial : "");
  const caixa = useRef<HTMLDivElement>(null);
  const campo = useRef<HTMLInputElement>(null);
  const cancelar = useRef<HTMLButtonElement>(null);
  const ok = useRef<HTMLButtonElement>(null);
  const resolvido = useRef(false);

  const responder = (confirmou: boolean) => {
    if (resolvido.current) return;
    resolvido.current = true;
    if (pedido.tipo === "confirmar") pedido.resolver(confirmou);
    else pedido.resolver(confirmou ? texto : null);
    encerrar(pedido.id);
  };
  const respostaRef = useRef(responder);
  respostaRef.current = responder;

  // foco inicial (no campo, ou no botão que não perde nada) e devolução do foco ao fechar
  useEffect(() => {
    const antes = document.activeElement as HTMLElement | null;
    if (pedido.tipo === "texto") { campo.current?.focus(); campo.current?.select(); }
    else (opcoes.perigo ? cancelar.current : ok.current)?.focus();
    return () => { if (antes && document.contains(antes)) antes.focus({ preventScroll: true }); };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // enquanto aberto, o teclado é do diálogo: Esc cancela, Enter confirma (menos com o foco num botão), Tab não sai
  useEffect(() => {
    const tecla = (e: KeyboardEvent) => {
      if (e.key === "Escape") { e.preventDefault(); e.stopImmediatePropagation(); respostaRef.current(false); return; }
      if (e.key === "Enter" && !(e.target instanceof HTMLButtonElement)) {
        e.preventDefault(); e.stopImmediatePropagation(); respostaRef.current(true); return;
      }
      if (e.key === "Tab") {
        const itens = [...(caixa.current?.querySelectorAll<HTMLElement>("input, button") ?? [])];
        if (!itens.length) return;
        const i = itens.indexOf(document.activeElement as HTMLElement);
        const prox = e.shiftKey ? (i <= 0 ? itens.length - 1 : i - 1) : (i === itens.length - 1 ? 0 : i + 1);
        e.preventDefault();
        itens[prox].focus();
        return;
      }
      // o que se digita no diálogo não pode virar atalho do app por baixo
      if (!(e.target instanceof Node && caixa.current?.contains(e.target))) e.stopImmediatePropagation();
    };
    window.addEventListener("keydown", tecla, true);
    return () => window.removeEventListener("keydown", tecla, true);
  }, []);

  return (
    <div className="modal-fundo dialogo-fundo" onMouseDown={(e) => e.target === e.currentTarget && responder(false)}>
      <div ref={caixa} className="modal dialogo" role="alertdialog" aria-modal="true" aria-labelledby="dialogo-mensagem">
        {opcoes.titulo && <h3>{opcoes.titulo}</h3>}
        <div id="dialogo-mensagem" className="dialogo-mensagem">{pedido.mensagem}</div>
        {pedido.tipo === "texto" && (
          <input ref={campo} className="campo dialogo-campo" value={texto} onChange={(e) => setTexto(e.target.value)} aria-label={pedido.mensagem} />
        )}
        <div className="dialogo-acoes">
          <button ref={cancelar} type="button" className="btn" onClick={() => responder(false)}>{opcoes.cancelar ?? "Cancelar"}</button>
          <button ref={ok} type="button" className={`btn primario${opcoes.perigo ? " perigo" : ""}`} onClick={() => responder(true)}>{opcoes.confirmar ?? "OK"}</button>
        </div>
      </div>
    </div>
  );
}
