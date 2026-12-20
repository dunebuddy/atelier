import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowRight, AtSign, CircleAlert, Users } from "lucide-react";
import { falhou, guardar, ler as lerGuardado } from "../../ui";
import { registrarEnvioDitado } from "../../ditadoAlvo";
import { SituacaoDoAgente } from "./SituacaoDoAgente";
import { apiChat, ErroDoChat, useChat, useNomes } from "./estado";
import { ler, mesmoNome, procurar, rotuloPara, type Duvida } from "./nomes";
import { Quem } from "./Quem";
import { QuemAcorda } from "./QuemAcorda";
import { chamavel, conectado, type Agente, type CandidatoEnderecoAmbiguo, type Canal } from "./tipos";

const TODOS = "todos";
type Opcao = Agente | typeof TODOS;
/** O que está na caixa, e de quem é cada nome que entrou pela lista. */
interface Rascunho { texto: string; escolhidos: Record<string, string> }
const VAZIO: Rascunho = { texto: "", escolhidos: {} };

/** A caixa de texto do canal. O @ completa os nomes; a linha de cima diz quem vai trabalhar; ao núcleo vai o endereço. */
export function Escrever({ canal, membros }: { canal: Canal; membros: Agente[] }) {
  const todos = useChat((e) => e.agentes), nomes = useNomes();
  const caixa = useRef<HTMLTextAreaElement>(null);
  const lista = useRef<HTMLDivElement>(null);
  /** onde o cursor deve ficar depois de completar um nome */
  const por = useRef<number | null>(null);
  const chave = `chat.rascunho.${canal.id}`;
  const [rascunho, setRascunho] = useState<Rascunho>(() => lerGuardado(chave, VAZIO));
  const { texto, escolhidos } = rascunho;
  const [cursor, setCursor] = useState(0);
  /** a linha escolhida na lista; null: a primeira, se ela não deixa dúvida */
  const [sel, setSel] = useState<number | null>(null);
  const [semLista, setSemLista] = useState(false);
  /** o @ ambíguo que a lista está perguntando */
  const [perguntando, setPerguntando] = useState<number | null>(null);
  const [indo, setIndo] = useState(false);
  /** o núcleo recusou o envio: o endereço serve para mais de um agente, e ele diz quais */
  const [candidatos, setCandidatos] = useState<CandidatoEnderecoAmbiguo[] | null>(null);
  /** chamar, ou não, quem responde sem ser citado; null: o de sempre */
  const [padraoSim, setPadraoSim] = useState<boolean | null>(null);

  const daqui = useMemo(() => membros.filter(chamavel).sort((a, b) => Number(conectado(b)) - Number(conectado(a))), [membros]);
  const lido = useMemo(() => ler(texto, escolhidos, daqui, todos, nomes), [texto, escolhidos, daqui, todos, nomes]);
  const ambiguos = lido.duvidas.filter((d) => d.opcoes.length);
  // sem @: num canal, quem o abriu. Fechada, ninguém a acorda sem querer: a linha de cima oferece
  const padrao = daqui.find((a) => a.id === canal.sem_citar) ?? null;
  // com um pedido de ajuda aberto, escrever é responder: quem pediu acorda sempre (o núcleo chama), e quem mais for citado
  const resposta = daqui.filter((a) => canal.ajudas?.some((x) => x.agente === a.id));
  const citou = !!canal.ajudas || lido.citados.length > 0 || lido.todos || lido.duvidas.length > 0;
  const sugerido = !citou && !!padrao && (padraoSim ?? conectado(padrao));
  const chamados = sugerido ? [padrao] : daqui.filter((a) => !resposta.includes(a)).filter((a) => lido.citados.includes(a.id) || (lido.todos && conectado(a)));

  // ---------- a lista de nomes ----------
  const meio = /(?:^|[^\p{L}\p{N}_.])@([^\s@()]*(?: [^\s@()]+)*)$/u.exec(texto.slice(0, cursor));
  const duvida = ambiguos.find((d) => d.inicio === perguntando);
  const busca = meio?.[1] ?? "";
  const aberta = duvida ?? (meio && !semLista ? { inicio: cursor - busca.length - 1, fim: cursor } : null);
  const opcoes: Opcao[] = duvida ? duvida.opcoes : !aberta ? []
    : [...procurar(busca ? daqui : daqui.filter(conectado), nomes, busca).slice(0, 30), ...(daqui.length > 1 && TODOS.startsWith(busca.toLowerCase()) ? [TODOS as typeof TODOS] : [])];
  // com mais de um de mesmo nome, o Enter não escolhe nenhum sozinho
  const primeiro = opcoes[0];
  const incerto = !!duvida || ambiguos.some((d) => d.inicio === aberta?.inicio && d.fim === aberta.fim)
    || opcoes.some((o) => o !== primeiro && o !== TODOS && primeiro !== TODOS && mesmoNome(o, primeiro));
  const atual = opcoes.length ? Math.min(sel ?? (incerto ? -1 : 0), opcoes.length - 1) : -1;

  useEffect(() => {
    if (texto) guardar(chave, rascunho);
    else localStorage.removeItem(`atelier.${chave}`);
  }, [chave, rascunho, texto]);
  useLayoutEffect(() => {
    const el = caixa.current;
    if (!el) return;
    el.style.height = "0";
    el.style.height = `${Math.min(180, Math.max(50, el.scrollHeight))}px`;
  }, [texto]);
  useLayoutEffect(() => {
    if (por.current === null) return;
    caixa.current?.focus();
    caixa.current?.setSelectionRange(por.current, por.current);
    por.current = null;
  });
  useLayoutEffect(() => { lista.current?.querySelector(".atual")?.scrollIntoView({ block: "nearest" }); }, [atual]);

  const escrever = (t: string, pos: number, mais: Record<string, string> = {}) => {
    // um nome que saiu do texto deixa de ser de quem foi escolhido
    setRascunho({ texto: t, escolhidos: Object.fromEntries(Object.entries({ ...escolhidos, ...mais }).filter(([r]) => t.includes(`@${r}`))) });
    setCursor(pos); setSel(null); setSemLista(false); setPerguntando(null); setCandidatos(null);
  };
  /** troca `@<base>` (escrito, ou o nome escolhido na lista) pelo endereço canônico, sem mexer no resto */
  const desambiguar = (c: CandidatoEnderecoAmbiguo) => {
    const base = c.endereco.replace(/-[0-9a-f]+$/i, "");
    const escapar = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const rotulos = Object.keys(escolhidos).filter((r) => escolhidos[r] === base);
    const alvo = new RegExp(`@(?:${[...rotulos.map(escapar).sort((a, b) => b.length - a.length), escapar(base)].join("|")})(?![\\p{L}\\p{N}_/-])`, "gu");
    const novo = texto.replace(alvo, () => `@${c.endereco}`);
    setRascunho({ texto: novo, escolhidos: Object.fromEntries(Object.entries(escolhidos).filter(([r]) => novo.includes(`@${r}`))) });
    setCandidatos(null);
    por.current = cursor + (novo.length - texto.length);
  };
  const citar = (o: Opcao) => {
    const { inicio, fim } = aberta!;
    const rotulo = o === TODOS ? TODOS : rotuloPara(o, nomes, escolhidos);
    const depois = texto.slice(fim);
    const novo = `@${rotulo}${/^[\s,.;:!?)]/.test(depois) ? "" : " "}`;
    por.current = inicio + novo.length;
    escrever(texto.slice(0, inicio) + novo + depois, por.current, o === TODOS ? {} : { [rotulo]: o.id });
  };
  const escolher = (d: Duvida) => { setPerguntando(d.inicio); setSel(null); caixa.current?.focus(); };
  const mandar = (textoForcado?: string) => {
    const atualTexto = textoForcado ?? texto;
    if (!atualTexto.trim() || indo) return;
    const lidoAgora = textoForcado === undefined ? lido : ler(atualTexto, escolhidos, daqui, todos, nomes);
    const ambiguosAgora = lidoAgora.duvidas.filter((d) => d.opcoes.length);
    // o @ que serve para mais de um não sai no chute: a lista abre para escolher
    if (ambiguosAgora.length) return escolher(ambiguosAgora[0]);
    const citouAgora = !!canal.ajudas || lidoAgora.citados.length > 0 || lidoAgora.todos || lidoAgora.duvidas.length > 0;
    const sugeridoAgora = !citouAgora && !!padrao && (padraoSim ?? conectado(padrao));
    const chamadosAgora = sugeridoAgora ? [padrao] : daqui.filter((a) => !resposta.includes(a)).filter((a) => lidoAgora.citados.includes(a.id) || (lidoAgora.todos && conectado(a)));
    setIndo(true);
    apiChat.falar(canal.id, lidoAgora.texto.trim(), chamadosAgora.map((a) => a.id), { todos: lidoAgora.todos })
      .then(() => { setRascunho((r) => (r === rascunho || textoForcado !== undefined ? VAZIO : r)); setPadraoSim(null); setCandidatos(null); },
        (e) => (e instanceof ErroDoChat && e.candidatos.length ? setCandidatos(e.candidatos) : falhou(e)))
      .finally(() => setIndo(false));
  };
  const mandarRef = useRef(mandar);
  mandarRef.current = mandar;
  useEffect(() => {
    const el = caixa.current;
    if (!el) return;
    return registrarEnvioDitado(el, {
      enviar: (t) => mandarRef.current(t),
      destino: () => `Swarm: ${canal.nome}`,
    });
  }, [canal.nome]);

  return (
    <div className="cv-base ch-base">
      <QuemAcorda resposta={resposta} chamados={chamados} todos={lido.todos} deFora={canal.especie === "canal" && lido.todos ? daqui.filter((a) => !conectado(a) && !lido.citados.includes(a.id)).length : 0} duvidas={lido.duvidas} escolher={escolher}
        sugerido={sugerido} tirarSugestao={() => { setPadraoSim(false); caixa.current?.focus(); }}
        oferta={!citou && !sugerido ? padrao : null} chamar={() => { setPadraoSim(true); caixa.current?.focus(); }} />
      {candidatos && (
        <div className="ch-desambiguar" role="group" aria-label="Qual agente?">
          <span><CircleAlert size={13} /> Este endereço serve para mais de um:</span>
          {candidatos.map((c) => (
            <button key={c.endereco} onMouseDown={(e) => e.preventDefault()} onClick={() => desambiguar(c)} title={[c.bancada, c.papel].filter(Boolean).join(" · ") || undefined}>@{c.endereco} · {c.nome}</button>
          ))}
          <button className="ch-fecha" onClick={() => setCandidatos(null)} aria-label="Dispensar">×</button>
        </div>
      )}
      <div className="cv-compositor">
        {opcoes.length > 0 && (
          <div className="cv-sugestoes ch-nomes" role="listbox" aria-label="Quem chamar" ref={lista}>
            {duvida && <p className="ch-nada">Qual {duvida.nome}?</p>}
            {opcoes.map((o, k) => (
              <button key={o === TODOS ? o : o.id} role="option" aria-selected={k === atual} className={k === atual ? "atual" : ""} title={o === TODOS ? undefined : o.titulo} onMouseDown={(e) => { e.preventDefault(); citar(o); }}>
                {o === TODOS ? <><Users size={16} /> <b>todos</b> <em>chama os {daqui.filter(conectado).length} conectados</em></>
                  : <><Quem id={o.id} />{o.papel && <small>{o.titulo}</small>} <em><SituacaoDoAgente situacao={o.situacao} executor_nome={o.executor_nome} executor_online={o.executor_online} /></em></>}
              </button>
            ))}
          </div>
        )}
        <textarea ref={caixa} rows={2} value={texto} aria-label="Mensagem para o canal" placeholder={canal.ajudas ? "Responda aqui para a troca seguir" : "Escreva no canal. Use @ para chamar alguém"}
          onChange={(e) => escrever(e.target.value, e.target.selectionStart)}
          onSelect={(e) => setCursor(e.currentTarget.selectionStart)}
          onBlur={() => { setSemLista(true); setPerguntando(null); }}
          onKeyDown={(e) => {
            if (opcoes.length && !e.altKey) {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); const passo = e.key === "ArrowDown" ? 1 : -1; setSel(atual < 0 ? (passo > 0 ? 0 : opcoes.length - 1) : (atual + passo + opcoes.length) % opcoes.length); return; }
              if ((e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) && atual >= 0) { e.preventDefault(); citar(opcoes[atual]); return; }
              if (e.key === "Escape") { e.preventDefault(); setSemLista(true); setPerguntando(null); return; }
            }
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); mandar(); }
          }} />
        <div className="cv-comp-barra">
          <button className="cv-icone" title="Chamar alguém (ou digite @)" aria-label="Chamar alguém" onMouseDown={(e) => e.preventDefault()} onClick={() => {
            const antes = texto.slice(0, cursor), ins = antes && !/\s$/.test(antes) ? " @" : "@";
            por.current = cursor + ins.length;
            escrever(antes + ins + texto.slice(cursor), por.current);
          }}><AtSign size={16} /></button>
          <span className="ch-vao" />
          <button className="cv-enviar" onMouseDown={(e) => e.preventDefault()} onClick={() => mandar()} disabled={!texto.trim() || indo} title="Enviar (Enter)" aria-label="Enviar"><ArrowRight size={16} style={{ transform: "rotate(-90deg)" }} /></button>
        </div>
      </div>
    </div>
  );
}
