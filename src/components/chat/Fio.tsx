import { Fragment, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowDown } from "lucide-react";
import { falhou } from "../../ui";
import { Pontinhos } from "../conversa/agentes";
import { nomeDoDia } from "../conversa/hora";
import { Aviso } from "./Aviso";
import { CartaoAjuda } from "./CartaoAjuda";
import { CartaoPermissao } from "./CartaoPermissao";
import { Conclusao } from "./Conclusao";
import { aliviar, apiChat, falarDireto, lerAnteriores, lerMensagens, useChat, verCanal } from "./estado";
import { Fala } from "./Fala";
import { Quem } from "./Quem";
import type { Agente, Canal } from "./tipos";

/** Quantas mensagens aparecem de cada vez. */
const PAGINA = 80;

/** As mensagens de um canal. Acompanha o fim enquanto o Paulo está no fim; se ele subiu para ler, fica onde está. */
export function Fio({ canal, membros, foco, verAgente }: { canal: Canal; membros: Agente[]; foco: number | null; verAgente: (id: string, ancora: HTMLElement) => void }) {
  const mensagens = useChat((e) => e.mensagens[canal.id]);
  const ligado = useChat((e) => e.ligacao === "ligado");
  const caixa = useRef<HTMLDivElement>(null);
  const [quantas, setQuantas] = useState(PAGINA);
  const [noFim, setNoFim] = useState(!canal.encerrado);
  /** o canal inteiro cabe na tela: não há o que descer */
  const [cabe, setCabe] = useState(true);
  const noFimAgora = useRef(noFim);
  noFimAgora.current = noFim;
  /** a altura de antes de mostrar as anteriores: o que se lia não sai do lugar */
  const antes = useRef<number | null>(null);

  useEffect(() => verCanal(canal.id), [canal.id]);
  useEffect(() => { if (!mensagens && ligado) lerMensagens(canal.id).catch(falhou); }, [canal.id, mensagens, ligado]);
  // veio por uma mensagem mais antiga que as que estão aqui
  useEffect(() => { if (foco != null && mensagens?.length && foco < mensagens[0].id) lerMensagens(canal.id, foco).catch(falhou); }, [foco, !mensagens]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { if (noFim) aliviar(canal.id); }, [canal.id, noFim, mensagens?.length]);

  const doFoco = foco == null || !mensagens ? -1 : mensagens.findIndex((m) => m.id === foco);
  const inicio = Math.max(0, Math.min((mensagens?.length ?? 0) - quantas, doFoco < 0 ? Infinity : doFoco - 5));
  const vistas = mensagens?.slice(inicio) ?? [];
  const ultima = vistas.at(-1);
  /** há mais antigas: no núcleo, ou aqui mesmo e não mostradas */
  const haNoNucleo = !!mensagens?.length && mensagens[0].id > canal.primeira, haMais = inicio > 0 || haNoNucleo;
  const verAnteriores = async () => {
    if (inicio < PAGINA && haNoNucleo) await lerAnteriores(canal.id);
    antes.current = caixa.current?.scrollHeight ?? null;
    setQuantas(vistas.length + PAGINA);
  };

  useLayoutEffect(() => {
    const el = caixa.current;
    if (!el || antes.current === null) return;
    el.scrollTop += el.scrollHeight - antes.current;
    antes.current = null;
  }, [inicio]);
  // o que o Paulo acabou de mandar aparece, esteja ele onde estiver
  const minha = ultima?.autor === "paulo" ? ultima.id : 0;
  useLayoutEffect(() => { if (minha && caixa.current && foco == null) caixa.current.scrollTop = caixa.current.scrollHeight; }, [minha, foco]);
  useEffect(() => {
    if (doFoco < 0) return;
    // já: o que chegou junto muda a altura antes do próximo desenho
    noFimAgora.current = false;
    setNoFim(false);
    caixa.current?.querySelector(`[data-msg="${foco}"]`)?.scrollIntoView({ block: "center" });
  }, [foco, doFoco >= 0]); // eslint-disable-line react-hooks/exhaustive-deps
  // texto que cresce, cartão que chega, caixa que muda de tamanho: quem estava no fim continua no fim
  useEffect(() => {
    const el = caixa.current;
    if (!el) return;
    const o = new ResizeObserver(() => {
      if (noFimAgora.current) el.scrollTop = el.scrollHeight;
      setCabe(el.scrollHeight - el.clientHeight < 40);
    });
    o.observe(el);
    o.observe(el.firstElementChild!);
    return () => o.disconnect();
  }, []);

  const curto = new Set(membros.map((a) => a.bancada.caminho)).size <= 1;
  const pedindo = canal.permissoes.map((p) => p.agente);
  return (
    <>
      <div className="cv-rolagem" ref={caixa} tabIndex={0} aria-label="Mensagens"
        onScroll={(e) => { const el = e.currentTarget; setNoFim(el.scrollHeight - el.scrollTop - el.clientHeight < 40); }}>
        <div className="cv-fio ch-fio">
          {canal.encerrado && <Conclusao dados={canal.encerrado} />}
          {haMais && <button className="btn ch-antes" onClick={() => { verAnteriores().catch(falhou); }}>Ver as anteriores</button>}
          {!mensagens && <p className="ch-vazio">{ligado ? "Carregando…" : "Sem ligação com o atelier."}</p>}
          {mensagens && !mensagens.some((m) => m.tipo === "fala") && !canal.encerrado && (
            <p className="ch-vazio">{membros.length ? "Ninguém escreveu aqui ainda. Chame alguém com @." : canal.especie === "geral" ? "Nenhum agente neste workspace ainda. Abra uma conversa e chame por aqui." : "Este canal está vazio. Convide alguém para chamar."}</p>
          )}
          {vistas.map((m, k) => {
            const dia = new Date(m.hora);
            return (
              <Fragment key={m.id}>
                {(k === 0 || new Date(vistas[k - 1].hora).toDateString() !== dia.toDateString()) && (haMais || dia.toDateString() !== new Date(mensagens![0].hora).toDateString()) && <div className="cv-dia"><span>{nomeDoDia(dia)}</span></div>}
                {m.tipo === "aviso" ? <Aviso canal={canal.id} aviso={m} />
                  : m.tipo === "ajuda" ? <CartaoAjuda mensagem={m.id} autor={m.autor} quando={m.hora} texto={m.texto} citacoes={m.citacoes} opcoes={m.opcoes ?? []} aberta={!!canal.ajudas?.some((a) => a.mensagem === m.id)} foco={foco === m.id} verAgente={verAgente}
                    responder={(t) => apiChat.falar(canal.id, t, [], { responde: m.id })} />
                  : <Fala fala={m} curto={curto} foco={foco === m.id} verAgente={verAgente} />}
              </Fragment>
            );
          })}
          {canal.permissoes.map((p) => <CartaoPermissao key={`${p.agente} ${p.evento}`} canal={canal.id} pedido={p} verAgente={verAgente} />)}
          {canal.trabalhando.filter((id) => !pedindo.includes(id)).map((id) => <Trabalhando key={id} id={id} />)}
          {canal.na_fila.map((id) => <div key={id} className="ch-escrevendo"><Quem id={id} tamanho={18} /> <span>{canal.ajudas ? "espera a sua resposta para começar" : "está ocupado e responde em seguida"}</span></div>)}
        </div>
      </div>
      {!noFim && !cabe && !canal.encerrado && (
        <div className="cv-descer">
          <button onClick={() => { caixa.current!.scrollTop = caixa.current!.scrollHeight; }} title={`${canal.novas ? "Chegou mensagem nova. " : ""}Descer até o fim`}><ArrowDown size={16} />{canal.novas > 0 && <i />}</button>
        </div>
      )}
    </>
  );
}

/** Quem está trabalhando num chamado daqui; se parou para perguntar, o caminho até a pergunta. */
function Trabalhando({ id }: { id: string }) {
  const agente = useChat((e) => e.agentes.find((a) => a.id === id));
  return (
    <div className="ch-escrevendo">
      <Quem id={id} tamanho={18} />
      {agente?.situacao === "esperando" ? <><span className="ch-estado esperando">tem uma pergunta para você</span><button className="btn btn-pequeno" onClick={() => falarDireto(agente)}>Responder na conversa dele</button></> : <Pontinhos />}
    </div>
  );
}
