// Perguntas em passo a passo (#100): uma por vez, bolinhas no alto, resumo no fim. Nada sai antes do Enviar.
// Com uma pergunta só não há passo a passo: a escolha única responde no clique.
import { useEffect, useId, useRef, useState } from "react";
import { Check, ChevronLeft, ChevronRight, CircleHelp, MessageCircle, Send, X } from "lucide-react";
import { registrarEnvioDitado } from "../../../ditadoAlvo";
import { Opcao, type DadosOpcao } from "./Opcao";

export interface DadosPergunta {
  id: string;
  pergunta: string;
  detalhe?: string;
  tipo: "unica" | "multipla" | "texto";
  opcoes?: DadosOpcao[];
  /** nas de escolha: aceita também escrever outra coisa */
  livre?: boolean;
  /** o texto é um comentário à escolha, e não outra resposta: escrever não desmarca */
  observacao?: boolean;
  opcional?: boolean;
  /** o campo de escrever, quando não é um texto qualquer */
  entrada?: "password" | "number" | "date";
  inicial?: { marcadas?: string[]; escrito?: string };
}

export interface Dada {
  /** os `valor` das opções marcadas */
  marcadas: string[];
  escrito: string;
  /** o que se lê: os títulos marcados e o que foi escrito */
  texto: string;
}

interface Resposta { marcadas: string[]; escrito: string }

const FRASE_DISCUTIR = "Quero discutir um pouco mais sobre isso antes de decidir.";

const textoDe = (p: DadosPergunta, r: Resposta) =>
  [...r.marcadas.map((v) => p.opcoes?.find((o) => o.valor === v)?.titulo ?? v), p.entrada === "password" && r.escrito ? "••••••" : r.escrito.trim()].filter(Boolean).join(", ");

export function Perguntas({ quem, perguntas, mensagem, respondidas, observacoes: observacoesRespondidas, comObservacoes, comDiscutir, recusada, aoEnviar, aoRecusar }: {
  quem: string; perguntas: DadosPergunta[];
  /** o recado de quem pergunta, acima delas */
  mensagem?: string;
  /** já respondido: o texto de cada resposta, na ordem das perguntas */
  respondidas?: string[];
  /** já respondido: texto livre de "Outras observações", quando houver */
  observacoes?: string;
  /** exibe a caixa opcional "Outras observações" no resumo (apenas quando o chamador aceita esse texto) */
  comObservacoes?: boolean;
  /** mostra "Quero discutir um pouco mais sobre isso": numa pergunta só encerra o cartão; em várias marca a pergunta e avança (só onde o chamador aceita texto livre) */
  comDiscutir?: boolean;
  /** fechado sem resposta: o que o cabeçalho diz */
  recusada?: string;
  aoEnviar: (dadas: Dada[], observacoes?: string) => void; aoRecusar?: () => void;
}) {
  const [passo, setPasso] = useState(0);
  const [mudadas, setMudadas] = useState<Record<string, Resposta>>({});
  const [observacoes, setObservacoes] = useState("");
  const [enviado, setEnviado] = useState<{ textos?: string[]; observacoes?: string; recusada?: string } | null>(null);
  const obsId = useId();
  const espera = useRef<number | undefined>(undefined);
  const caixa = useRef<HTMLDivElement>(null);
  const enviarBtn = useRef<HTMLButtonElement>(null);
  const andou = useRef(false);
  const viuResumo = useRef(false);

  const total = perguntas.length;
  const uma = total === 1;
  const resumo = !uma && passo === total;
  const resposta = (p: DadosPergunta, em = mudadas): Resposta => em[p.id] ?? { marcadas: p.inicial?.marcadas ?? [], escrito: p.inicial?.escrito ?? "" };
  const respondida = (p: DadosPergunta) => !!textoDe(p, resposta(p));
  const faltam = perguntas.map((p, i) => ({ p, i })).filter(({ p }) => !p.opcional && !respondida(p));

  const ir = (i: number) => {
    window.clearTimeout(espera.current);
    andou.current = true;
    if (i >= total) viuResumo.current = true;
    setPasso(Math.max(0, Math.min(total, i)));
  };
  // ao chegar numa pergunta de escrever ou no resumo pronto, o foco vai para o lugar certo (só depois de andar no cartão)
  useEffect(() => {
    if (!andou.current) return;
    if (resumo) {
      if (faltam.length === 0) enviarBtn.current?.focus({ preventScroll: true });
      return;
    }
    caixa.current?.querySelector<HTMLElement>(".nc-passo.atual :is(textarea, input)")?.focus({ preventScroll: true });
  }, [passo]);
  useEffect(() => () => window.clearTimeout(espera.current), []);

  const enviar = (em = mudadas) => {
    const dadas = perguntas.map((p) => ({ ...resposta(p, em), texto: textoDe(p, resposta(p, em)) }));
    const obs = !uma && comObservacoes ? observacoes.trim() : "";
    setEnviado({ textos: dadas.map((d) => d.texto), observacoes: obs || undefined });
    aoEnviar(dadas, obs || undefined);
  };
  // quer conversar antes de decidir. Numa pergunta só, encerra o cartão já; em várias, marca só esta e passa à próxima
  // (as demais seguem normais e o Enviar leva tudo junto).
  const discutir = () => {
    window.clearTimeout(espera.current);
    if (uma) {
      const d = { marcadas: [], escrito: FRASE_DISCUTIR, texto: FRASE_DISCUTIR };
      setEnviado({ textos: [d.texto] });
      aoEnviar([d]);
      return;
    }
    const p = perguntas[passo];
    if (!p) return;
    setMudadas((x) => ({ ...x, [p.id]: { marcadas: [], escrito: FRASE_DISCUTIR } }));
    espera.current = window.setTimeout(() => ir(passo + 1), 220);
  };
  const escolher = (p: DadosPergunta, v: string) => {
    const r = resposta(p);
    if (p.tipo === "multipla") {
      const marcadas = r.marcadas.includes(v) ? r.marcadas.filter((x) => x !== v) : [...r.marcadas, v];
      setMudadas((x) => ({ ...x, [p.id]: { ...r, marcadas } }));
      return;
    }
    const novas = { ...mudadas, [p.id]: { marcadas: [v], escrito: p.observacao ? r.escrito : "" } };
    setMudadas(novas);
    window.clearTimeout(espera.current);
    // um instante para ver o que marcou, e passa para a próxima
    espera.current = window.setTimeout(() => (uma ? enviar(novas) : ir(passo + 1)), 220);
  };
  const escrever = (p: DadosPergunta, escrito: string) => {
    window.clearTimeout(espera.current);
    const r = resposta(p);
    setMudadas((x) => ({ ...x, [p.id]: { marcadas: p.tipo === "unica" && !p.observacao && escrito ? [] : r.marcadas, escrito } }));
  };

  // registra a ação de enviar no campo de texto da pergunta atual (Enter durante o ditado escreve e responde/avança)
  const confirmarCampoRef = useRef<(p: DadosPergunta, escrito: string) => void>(() => {});
  confirmarCampoRef.current = (p, escrito) => {
    window.clearTimeout(espera.current);
    const r = resposta(p);
    const novas = { ...mudadas, [p.id]: { marcadas: p.tipo === "unica" && !p.observacao && escrito ? [] : r.marcadas, escrito } };
    setMudadas(novas);
    if (!(textoDe(p, novas[p.id]) || p.opcional)) return;
    if (uma) enviar(novas);
    else ir(passo + 1);
  };
  useEffect(() => {
    const p = perguntas[passo];
    if (!p || !(p.tipo === "texto" || p.livre) || p.entrada === "password") return;
    const el = caixa.current?.querySelector<HTMLElement>(".nc-passo.atual :is(textarea, input)");
    if (!el) return;
    return registrarEnvioDitado(el, {
      enviar: (t) => confirmarCampoRef.current(p, t),
      destino: () => `${quem}: ${p.pergunta}`,
    });
  }, [passo, perguntas, quem]);

  const fechada = recusada ?? enviado?.recusada;
  const textos = respondidas ?? enviado?.textos;
  const obsFinal = (observacoesRespondidas ?? enviado?.observacoes)?.trim();
  if (fechada || textos) {
    return (
      <div className="nc-cartao nc-perguntas">
        <div className="nc-perg-cab">{fechada ? <><X size={14} /> <b>{fechada}</b></> : <><Check size={14} className="nc-ok" /> <b>Respondido</b></>}</div>
        <dl className="nc-resumo travado">
          {perguntas.map((p, i) => <div key={p.id}><dt>{p.pergunta}</dt>{!fechada && <dd>{textos?.[i] || <i>sem resposta</i>}</dd>}</div>)}
          {!fechada && obsFinal && (
            <div>
              <dt>Outras observações</dt>
              <dd className="nc-resumo-obs">{obsFinal}</dd>
            </div>
          )}
        </dl>
      </div>
    );
  }

  const primeira = perguntas[0];
  const soClique = uma && primeira.tipo === "unica" && !!primeira.opcoes?.length;
  // escreveu em vez de clicar: o botão aparece
  const comBotao = uma && (!soClique || (!primeira.observacao && !!resposta(primeira).escrito.trim()));
  const podeResponder = uma && (respondida(primeira) || !!primeira.opcional);
  const podeDiscutir = !resumo && !!comDiscutir && !!perguntas[passo]?.opcoes?.length;
  const discutindo = podeDiscutir && resposta(perguntas[passo]).escrito === FRASE_DISCUTIR && resposta(perguntas[passo]).marcadas.length === 0;
  const temPe = !uma || comBotao || !!aoRecusar || podeDiscutir;
  // nada obrigatório falta e ele já passou pelo resumo (ou respondeu tudo) e voltou para ajustar: um atalho
  // de volta. Na última pergunta o "Próxima" já leva ao resumo.
  const atalho = !uma && passo < total - 1 && faltam.length === 0 && (viuResumo.current || perguntas.every(respondida));
  return (
    <div
      className="nc-cartao nc-perguntas"
      ref={caixa}
      onKeyDown={(e) => {
        if (!resumo || faltam.length > 0 || e.key !== "Enter" || e.shiftKey || e.altKey || e.ctrlKey || e.metaKey || e.nativeEvent.isComposing) return;
        const interativo = (e.target as HTMLElement | null)?.closest("button, a[href], [role='button'], input, textarea, select");
        if (interativo && interativo !== enviarBtn.current) return;
        e.preventDefault();
        enviar();
      }}
    >
      <div className="nc-perg-cab">
        <CircleHelp size={14} /> <b>{quem} pergunta</b>
        {!uma && <span className="nc-perg-conta">{resumo ? "Resumo" : `${passo + 1} de ${total}`}</span>}
      </div>
      {mensagem && <p className="nc-recado">{mensagem}</p>}
      {!uma && (
        <nav className="nc-bolinhas" aria-label="Perguntas">
          {perguntas.map((p, i) => (
            <button type="button" key={p.id} className={`nc-bolinha${i === passo ? " atual" : respondida(p) ? " feita" : ""}`} onClick={() => ir(i)}
              aria-label={`Pergunta ${i + 1}: ${respondida(p) ? "respondida" : "falta"}`} aria-current={i === passo ? "step" : undefined} title={p.pergunta}><i /></button>
          ))}
          <span className="nc-bolinhas-vao" />
          <button type="button" className={`nc-bolinha${resumo ? " atual" : ""}`} onClick={() => ir(total)} aria-label="Resumo" title="Resumo" aria-current={resumo ? "step" : undefined}><i /></button>
        </nav>
      )}

      {/* os passos ficam empilhados no mesmo lugar: o cartão tem a altura do maior e os botões não pulam */}
      <div className="nc-passos-pilha">
        {perguntas.map((p, i) => (
          <section key={p.id} className={`nc-passo${i === passo ? " atual" : ""}`}>
            <h4>{p.pergunta}</h4>
            {p.detalhe && <p className="nc-fraco">{p.detalhe}</p>}
            {p.tipo === "multipla" && <p className="nc-fraco">Pode marcar mais de uma.</p>}
            {!!p.opcoes?.length && (
              <div className="nc-opcoes" role={p.tipo === "multipla" ? "group" : "radiogroup"}>
                {p.opcoes.map((o) => <Opcao key={o.valor} o={o} multipla={p.tipo === "multipla"} marcada={resposta(p).marcadas.includes(o.valor)} aoClicar={() => escolher(p, o.valor)} />)}
              </div>
            )}
            {(p.tipo === "texto" || p.livre) && (() => {
              const linha = !!p.entrada || p.tipo !== "texto";
              const props = {
                className: `nc-campo${p.tipo === "texto" ? "" : " nc-outra"}`,
                value: resposta(p).escrito,
                "aria-label": p.pergunta,
                placeholder: p.observacao ? "Outra resposta ou observação (opcional)" : p.tipo === "texto" ? (uma ? "Sua resposta (Enter responde)" : "Sua resposta (Enter avança)") : uma ? "Outra coisa… (Enter responde)" : "Outra coisa… (Enter avança)",
                onChange: (e: { target: { value: string } }) => escrever(p, e.target.value),
                onKeyDown: (e: React.KeyboardEvent) => {
                  if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing) return;
                  e.preventDefault();
                  if (!(respondida(p) || p.opcional)) return;
                  if (uma) enviar();
                  else ir(passo + 1);
                },
              };
              return linha ? <input type={p.entrada ?? "text"} {...props} /> : <textarea rows={3} {...props} />;
            })()}
          </section>
        ))}
        {!uma && (
          <section className={`nc-passo${resumo ? " atual" : ""}`}>
            <h4>Confira antes de enviar</h4>
            <dl className="nc-resumo">
              {perguntas.map((p, i) => (
                <div key={p.id}>
                  <dt>{p.pergunta}</dt>
                  <dd><button type="button" onClick={() => ir(i)} title="Voltar a esta pergunta">{textoDe(p, resposta(p)) || <i className={p.opcional ? "nc-fraco" : ""}>{p.opcional ? "sem resposta (opcional)" : "falta responder"}</i>}</button></dd>
                </div>
              ))}
            </dl>
            {comObservacoes && (
              <div className="nc-observacoes">
                <label htmlFor={obsId}>Outras observações</label>
                <textarea
                  id={obsId}
                  className="nc-campo"
                  rows={2}
                  value={observacoes}
                  placeholder="Outras observações (opcional) — Ctrl+Enter envia"
                  onChange={(e) => setObservacoes(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && !e.nativeEvent.isComposing) {
                      if (faltam.length > 0) return;
                      e.preventDefault();
                      enviar();
                    }
                  }}
                />
              </div>
            )}
          </section>
        )}
      </div>

      {temPe && <div className="nc-perg-pe">
        {!uma && <button type="button" className="btn" disabled={passo === 0} onClick={() => ir(passo - 1)}><ChevronLeft size={14} /> Anterior</button>}
        {aoRecusar && <button type="button" className="nc-recusar" onClick={() => { setEnviado({ recusada: "Você não quis responder" }); aoRecusar(); }}>Não responder</button>}
        {podeDiscutir && <button type="button" className={`nc-discutir${discutindo ? " ativo" : ""}`} aria-pressed={discutindo} onClick={discutir}><MessageCircle size={13} /> Quero discutir um pouco mais sobre isso</button>}
        <span className="nc-vao" />
        {atalho && <button type="button" className="btn nc-ir-resumo" onClick={() => ir(total)}>Ir ao resumo</button>}
        {resumo && faltam.length > 0 && <span className="nc-fraco">Falta a {faltam.map(({ i }) => i + 1).join(", ")}</span>}
        {uma ? comBotao && <button type="button" className="btn primario" disabled={!podeResponder} onClick={() => enviar()}><Check size={14} /> Responder</button>
          : resumo ? <button ref={enviarBtn} type="button" className="btn primario" disabled={faltam.length > 0} onClick={() => enviar()}><Send size={13} /> Enviar</button>
          : <button type="button" className="btn primario" onClick={() => ir(passo + 1)}>Próxima <ChevronRight size={14} /></button>}
      </div>}
    </div>
  );
}
