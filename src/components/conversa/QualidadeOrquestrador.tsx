// Qualidade e roteamento do orquestrador (#103): o que cada tarefa custou e rendeu, a matriz tipo × modelo, as
// sugestões para a cartela e a avaliação do Paulo. Mora em Configurações → Orquestrador e em Desempenho → Orquestração.
// Quem decide é sempre o Paulo: as sugestões só levam à cartela do modelo, nunca mudam nada sozinhas.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, ArrowUp, Check, ChevronsDown, ChevronsUp, Loader2, MessageSquare, RefreshCw, RotateCcw, Star, X } from "lucide-react";
import { api, type AvaliacaoPauloOrq, type LinhaMatrizOrq, type RegistroTarefaOrq, type RelatorioQualidadeOrq, type SugestaoCartelaOrq } from "../../api";
import { falhou } from "../../ui";
import { BlocoConfig } from "../config/Estrutura";
import {
  DIRECAO_PADRAO, filtrarEOrdenarMatriz, formatarDuracaoSeg, formatarTokens, formatarTokensMedios, formatarUsd,
  notaEfetiva, ROTULO_ACAO, rotuloTipo, type Direcao, type OrdemMatriz,
} from "./qualidadeOrquestradorLogica";
import "./orquestrador.css";

const JANELAS = [
  { dias: 7, rotulo: "7 dias" },
  { dias: 30, rotulo: "30 dias" },
  { dias: 90, rotulo: "90 dias" },
  { dias: 0, rotulo: "Tudo" },
];

const pct = (v: number | null) => (v == null ? "—" : `${Math.round(v)}%`);
const num1 = (v: number | null) => (v == null ? "—" : v.toFixed(1).replace(".", ","));

/** A data da tabela de preços ("2026-05-01" ou ISO) em pt-BR; texto que não é data volta como veio. */
function dataDoPreco(iso: string): string {
  // "2026-12-23" sozinho é meia-noite UTC: no fuso local (UTC-3) viraria o dia 22; data sem hora se formata em UTC
  const soData = /^\d{4}-\d{2}-\d{2}$/.test(iso);
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleDateString("pt-BR", soData ? { timeZone: "UTC" } : undefined);
}

/**
 * As cinco estrelas do Paulo e o "Voltou depois" de uma tarefa, com a resposta na hora (volta atrás se o núcleo recusar).
 * Clicar na estrela que já vale tira a nota. `salvar` grava e devolve o registro que ficou.
 */
export function AvaliacaoPaulo({ nota, voltou, motivo, comMotivo, salvar, aoSalvar }: {
  nota: number | null;
  voltou: boolean;
  motivo?: string | null;
  /** deixa escrever uma frase curta junto da nota */
  comMotivo?: boolean;
  salvar: (d: AvaliacaoPauloOrq) => Promise<{ registro: RegistroTarefaOrq }>;
  aoSalvar?: (r: RegistroTarefaOrq) => void;
}) {
  const [n, setN] = useState(nota);
  const [v, setV] = useState(voltou);
  const [frase, setFrase] = useState<string | null>(null);
  const [gravando, setGravando] = useState(false);
  useEffect(() => setN(nota), [nota]);
  useEffect(() => setV(voltou), [voltou]);
  const enviar = async (d: AvaliacaoPauloOrq, desfazer: () => void) => {
    setGravando(true);
    try {
      const r = await salvar(d);
      aoSalvar?.(r.registro);
    } catch (e) {
      desfazer();
      falhou(e);
    } finally {
      setGravando(false);
    }
  };
  const dar = (x: number) => {
    const antes = n;
    const novo = antes === x ? null : x;
    setN(novo);
    void enviar(novo == null ? { nota_paulo: null, motivo_paulo: null } : { nota_paulo: novo }, () => setN(antes));
  };
  const alternar = () => {
    const antes = v;
    setV(!antes);
    void enviar({ voltou_depois: !antes }, () => setV(antes));
  };
  const guardarFrase = () => {
    const texto = (frase ?? "").trim();
    setFrase(null);
    if (n == null) return;
    void enviar({ nota_paulo: n, motivo_paulo: texto || null }, () => {});
  };
  return (
    <div className="orq-aval">
      <span className="orq-estrelas" role="group" aria-label="Sua nota, de 1 a 5">
        {[1, 2, 3, 4, 5].map((x) => (
          <button key={x} type="button" disabled={gravando} className={x <= (n ?? 0) ? "cheia" : ""} title={n === x ? "Tirar a nota" : `Dar ${x} de 5`} aria-label={`${x} de 5`} aria-pressed={n === x} onClick={() => dar(x)}>
            <Star size={13} fill={x <= (n ?? 0) ? "currentColor" : "none"} />
          </button>
        ))}
      </span>
      {comMotivo && n != null && frase == null && (
        <button type="button" className="orq-aval-motivo" title={motivo ? `Seu motivo: ${motivo}` : "Dizer o porquê da nota"} onClick={() => setFrase(motivo ?? "")}>
          <MessageSquare size={12} /> {motivo ? "motivo" : "porquê?"}
        </button>
      )}
      {frase != null && (
        <input
          autoFocus
          className="campo orq-aval-frase"
          maxLength={200}
          placeholder="Uma frase curta"
          aria-label="Motivo da sua nota"
          value={frase}
          onChange={(e) => setFrase(e.target.value)}
          onBlur={guardarFrase}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
            if (e.key === "Escape") { e.stopPropagation(); setFrase(null); }
          }}
        />
      )}
      <button type="button" disabled={gravando} className={`orq-voltou${v ? " ligado" : ""}`} aria-pressed={v} title={v ? "Marcada: deu defeito depois. Clique para desmarcar." : "Marque se a entrega deu defeito ou o CI ficou vermelho depois"} onClick={alternar}>
        <RotateCcw size={12} /> Voltou depois
      </button>
    </div>
  );
}

export function QualidadeOrquestrador({ aoAbrirModelo }: { aoAbrirModelo?: (provedor: string, modelo: string) => void }) {
  const [dias, setDias] = useState(30);
  const [rel, setRel] = useState<RelatorioQualidadeOrq | null>(null);
  const [lendo, setLendo] = useState(true);
  const [erro, setErro] = useState<string | null>(null);
  const pedido = useRef(0);
  const ler = useCallback((d: number, silencioso = false) => {
    const meu = ++pedido.current;
    if (!silencioso) { setLendo(true); setErro(null); }
    api.qualidadeOrquestrador(d)
      .then((r) => { if (meu === pedido.current) { setRel(r); setErro(null); } })
      .catch((e) => { if (meu === pedido.current && !silencioso) setErro(e instanceof Error ? e.message : String(e)); })
      .finally(() => { if (meu === pedido.current) setLendo(false); });
  }, []);
  useEffect(() => ler(dias), [dias, ler]);

  const trocarRegistro = (r: RegistroTarefaOrq) => {
    setRel((x) => (x ? { ...x, recentes: x.recentes.map((y) => (y.id === r.id ? r : y)) } : x));
    ler(dias, true); // o resumo e a matriz mudam com a nota e o "voltou depois"
  };
  const dispensar = async (s: SugestaoCartelaOrq) => {
    try {
      await api.dispensarSugestaoOrquestrador(s.id, s.amostra);
      setRel((x) => (x ? { ...x, sugestoes: x.sugestoes.filter((y) => y.id !== s.id) } : x));
    } catch (e) { falhou(e); }
  };
  const abrirCartela = (provedor: string, modelo: string) => {
    if (aoAbrirModelo) return aoAbrirModelo(provedor, modelo);
    // fora das Configurações (Desempenho → Orquestração): abre Configurações → Orquestrador direto na página do modelo
    window.dispatchEvent(new CustomEvent("atelier:config", { detail: { secao: "orquestrador", modelo: { provedor, modelo } } }));
  };

  const janela = (
    <div className="orq-q-janela">
      <span className="orq-q-seg" role="group" aria-label="Janela de tempo">
        {JANELAS.map((j) => (
          <button key={j.dias} type="button" className={dias === j.dias ? "ativa" : ""} aria-pressed={dias === j.dias} onClick={() => setDias(j.dias)}>{j.rotulo}</button>
        ))}
      </span>
      <button type="button" className="btn" disabled={lendo} onClick={() => ler(dias)} title="Ler de novo">
        {lendo ? <Loader2 size={13} className="girando" /> : <RefreshCw size={13} />} Atualizar
      </button>
    </div>
  );

  if (!rel) {
    return (
      <div className="orq-wrap orq-q">
        <BlocoConfig titulo="Qualidade e roteamento" descricao="Quanto cada tarefa custou, quanto rendeu e qual modelo vale a pena para cada tipo de trabalho." acoes={janela} alvo="Qualidade e roteamento">
          <p className="orq-q-vazio">
            {erro ? <>Não foi possível ler as medições: {erro}</> : "Lendo as medições…"}
          </p>
        </BlocoConfig>
      </div>
    );
  }
  const r = rel.resumo;
  const nenhuma = r.total_tarefas === 0 && rel.matriz.length === 0;
  return (
    <div className="orq-wrap orq-q">
      <BlocoConfig
        titulo="Qualidade e roteamento"
        descricao="Quanto cada tarefa custou, quanto rendeu e qual modelo vale a pena para cada tipo de trabalho. Os valores em dólar são o equivalente na API, para comparar; não é cobrança."
        acoes={janela}
        alvo="Qualidade e roteamento"
      >
        <div className="orq-q-resumo">
          <div className="orq-q-cartao">
            <small>Tarefas medidas</small>
            <b>{r.total_tarefas}</b>
            <span>{r.avaliadas} {r.avaliadas === 1 ? "avaliada" : "avaliadas"}</span>
          </div>
          <div className="orq-q-cartao">
            <small>Acerto de 1ª</small>
            <b>{pct(r.taxa_primeira_pct)}</b>
            <span>{r.voltas_medias == null ? "sem voltas medidas" : `${num1(r.voltas_medias)} ${r.voltas_medias === 1 ? "volta" : "voltas"} em média`}</span>
          </div>
          <div className="orq-q-cartao">
            <small>Custo equivalente em API</small>
            <b title={r.custo_equiv_total_usd == null ? "Nenhuma tarefa informou tokens" : undefined}>{formatarUsd(r.custo_equiv_total_usd)}</b>
            <span>{r.custo_efetivo_medio_usd == null ? "efetivo médio: desconhecido" : `efetivo médio ${formatarUsd(r.custo_efetivo_medio_usd)} por tarefa`}</span>
            {r.tarefas_sem_tokens > 0 && (
              <em title="Alguns agentes não informam tokens. Essas tarefas ficam como desconhecidas, não como zero.">
                {r.tarefas_sem_tokens} {r.tarefas_sem_tokens === 1 ? "tarefa" : "tarefas"} sem tokens: custo desconhecido, não zero
              </em>
            )}
          </div>
          <div className="orq-q-cartao">
            <small>Retornos depois</small>
            <b className={r.retornos_depois > 0 ? "alerta" : ""}>{r.retornos_depois}</b>
            <span>{r.retornos_depois === 0 ? "nenhuma regressão marcada" : "entregas que deram defeito depois"}</span>
          </div>
        </div>
        {rel.precos_atualizados_em && <p className="orq-q-nota">Tabela de preços da API de {dataDoPreco(rel.precos_atualizados_em)}.</p>}
      </BlocoConfig>

      {(rel.sugestoes.length > 0 || rel.retestes.length > 0) && (
        <BlocoConfig
          titulo="Sugestões para a cartela"
          descricao="O que os números sugerem mudar no texto de cada modelo. É só uma sugestão: quem decide é você."
          alvo="Sugestões para a cartela"
        >
          {rel.sugestoes.length > 0 && (
            <ul className="orq-q-sugestoes">
              {rel.sugestoes.map((s) => (
                <li key={s.id} className={`orq-q-sug ${s.acao}`}>
                  <div className="orq-q-sug-topo">
                    <span className={`orq-q-selo ${s.acao}`}>
                      {s.acao === "subir" ? <ChevronsUp size={12} /> : s.acao === "baixar" ? <ChevronsDown size={12} /> : <RotateCcw size={12} />} {ROTULO_ACAO[s.acao]}
                    </span>
                    <span className="orq-q-tipo">{rotuloTipo(s.tipo)}</span>
                    <b>{s.nome_modelo}{s.nome_modelo_alvo ? ` → ${s.nome_modelo_alvo}` : ""}</b>
                  </div>
                  <p>{s.resumo}</p>
                  <div className="orq-q-sug-pe">
                    <span>
                      {s.amostra} {s.amostra === 1 ? "tarefa" : "tarefas"}
                      {s.taxa_primeira_pct != null && ` · acerto de 1ª ${pct(s.taxa_primeira_pct)}`}
                      {s.nota_media != null && ` · nota ${num1(s.nota_media)}`}
                    </span>
                    <button type="button" className="btn" onClick={() => abrirCartela(s.provedor, s.modelo)}>Abrir cartela</button>
                    <button type="button" className="btn" onClick={() => dispensar(s)} title="Não mostrar de novo até a amostra crescer"><X size={12} /> Dispensar</button>
                  </div>
                </li>
              ))}
            </ul>
          )}
          {rel.retestes.length > 0 && (
            <div className="orq-q-retestes">
              <b>Sondagens sugeridas (balizar para baixo)</b>
              <ul>
                {rel.retestes.map((t) => (
                  <li key={`${t.tipo}/${t.modelo_sugerido}`} title={t.motivo}>
                    <span className="orq-q-tipo">{rotuloTipo(t.tipo)}</span> testar o {t.nome_modelo_sugerido}
                    <small> · {t.tarefas_desde_ultimo} {t.tarefas_desde_ultimo === 1 ? "tarefa" : "tarefas"} desde a última sondagem</small>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </BlocoConfig>
      )}

      <BlocoConfig
        titulo="Desempenho por tipo de trabalho e modelo"
        descricao="Quanto cada modelo acerta de primeira e o que gasta em cada tipo de trabalho. Clique no título de uma coluna para ordenar."
        alvo="Desempenho por tipo de trabalho e modelo"
      >
        {nenhuma ? (
          <p className="orq-q-vazio">
            Ainda não há tarefas medidas nesta janela. Quando o orquestrador entregar tarefas aos modelos, cada uma aparece aqui com o que custou e como foi, e o quadro passa a mostrar qual modelo rende mais em cada tipo de trabalho.
          </p>
        ) : (
          <Matriz matriz={rel.matriz} tipos={rel.tipos} />
        )}
      </BlocoConfig>

      <BlocoConfig
        titulo="Tarefas recentes (avaliação do Paulo e regressões)"
        descricao="Dê a sua nota e marque se a entrega deu defeito depois. A sua nota vale mais que a do orquestrador."
        alvo="Tarefas recentes"
      >
        {rel.recentes.length === 0 ? (
          <p className="orq-q-vazio">Nenhuma tarefa medida nesta janela.</p>
        ) : (
          <ul className="orq-q-recentes">
            {rel.recentes.map((t) => <Recente key={t.id} t={t} aoSalvar={trocarRegistro} />)}
          </ul>
        )}
      </BlocoConfig>
    </div>
  );
}

const COLUNAS: { por: OrdemMatriz; rotulo: string; num?: boolean }[] = [
  { por: "tipo", rotulo: "Tipo" },
  { por: "modelo", rotulo: "Modelo" },
  { por: "tarefas", rotulo: "Amostra", num: true },
  { por: "taxa_primeira", rotulo: "Acerto de 1ª", num: true },
  { por: "voltas", rotulo: "Voltas", num: true },
  { por: "tempo", rotulo: "Tempo mediano", num: true },
  { por: "tokens", rotulo: "Tokens médios", num: true },
  { por: "custo_efetivo", rotulo: "Custo equiv. / efetivo", num: true },
  { por: "nota", rotulo: "Nota média", num: true },
];

function Matriz({ matriz, tipos }: { matriz: LinhaMatrizOrq[]; tipos: string[] }) {
  const [filtro, setFiltro] = useState("todos");
  const [ordem, setOrdem] = useState<{ por: OrdemMatriz; dir: Direcao }>({ por: "tarefas", dir: DIRECAO_PADRAO.tarefas });
  const tiposDaMatriz = useMemo(() => [...new Set([...tipos, ...matriz.map((l) => l.tipo)])], [tipos, matriz]);
  const linhas = useMemo(() => filtrarEOrdenarMatriz(matriz, filtro, ordem.por, ordem.dir), [matriz, filtro, ordem]);
  const ordenar = (por: OrdemMatriz) => setOrdem((o) => (o.por === por ? { por, dir: o.dir === "asc" ? "desc" : "asc" } : { por, dir: DIRECAO_PADRAO[por] }));
  return (
    <div className="orq-q-matriz">
      <div className="orq-q-filtro">
        <label>
          Tipo de trabalho
          <select className="campo" value={filtro} onChange={(e) => setFiltro(e.target.value)}>
            <option value="todos">Todos</option>
            {tiposDaMatriz.map((t) => <option key={t} value={t}>{rotuloTipo(t)}</option>)}
          </select>
        </label>
      </div>
      {linhas.length === 0 ? (
        <p className="orq-q-vazio">Nenhum modelo mediu este tipo de trabalho ainda.</p>
      ) : (
        <div className="orq-q-rolagem">
          <table className="orq-q-tabela">
            <thead>
              <tr>
                {COLUNAS.map((c) => (
                  <th key={c.por} className={c.num ? "num" : ""} aria-sort={ordem.por === c.por ? (ordem.dir === "asc" ? "ascending" : "descending") : "none"}>
                    <button type="button" onClick={() => ordenar(c.por)}>
                      {c.rotulo}
                      {ordem.por === c.por && (ordem.dir === "asc" ? <ArrowUp size={11} /> : <ArrowDown size={11} />)}
                    </button>
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {linhas.map((l) => (
                <tr key={`${l.provedor}/${l.modelo}/${l.tipo}`}>
                  <td><span className="orq-q-tipo">{rotuloTipo(l.tipo)}</span></td>
                  <td>
                    <b>{l.nome_modelo}</b>
                    <span className="orq-gasto" role="img" aria-label={`Gasto ${l.gasto} de 4`} title={`Gasto ${l.gasto} de 4`}>{[1, 2, 3, 4].map((i) => <i key={i} className={i <= l.gasto ? "cheio" : ""} />)}</span>
                    {l.esforco_comum && <small>esforço {l.esforco_comum}</small>}
                  </td>
                  <td className="num">{l.tarefas}<small>{l.avaliadas} aval.</small></td>
                  <td className="num">{pct(l.taxa_primeira_pct)}<small>{l.aceitas_primeira} de {l.desfechos ?? l.avaliadas}</small></td>
                  <td className="num">{num1(l.voltas_medias)}{l.escalonadas > 0 && <small>{l.escalonadas} escal.</small>}{l.retornos_depois > 0 && <small className="alerta">{l.retornos_depois} voltou</small>}</td>
                  <td className="num">{formatarDuracaoSeg(l.tempo_mediano_seg)}</td>
                  <td className="num">{formatarTokensMedios(l)}</td>
                  <td className="num">
                    {formatarUsd(l.custo_equiv_medio_usd)}
                    <small>efetivo {formatarUsd(l.custo_efetivo_medio_usd)}</small>
                    {l.tarefas_com_tokens < l.tarefas && <small title="Tarefas sem tokens ficam de fora da média">{l.tarefas_com_tokens} de {l.tarefas} com tokens</small>}
                  </td>
                  <td className="num">{num1(l.nota_media)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

function Recente({ t, aoSalvar }: { t: RegistroTarefaOrq; aoSalvar: (r: RegistroTarefaOrq) => void }) {
  const efetiva = notaEfetiva(t);
  const custo = t.custo_equiv_usd;
  return (
    <li className={`orq-q-rec${t.voltou_depois ? " voltou" : ""}`}>
      <div className="orq-q-rec-topo">
        <span className="orq-q-tipo">{rotuloTipo(t.tipo)}</span>
        <b title={t.titulo}>{t.titulo}</b>
      </div>
      <div className="orq-q-rec-meta">
        <span>{t.nome_modelo}{t.esforco ? ` · esforço ${t.esforco}` : ""}</span>
        <span>{formatarDuracaoSeg(t.duracao_seg)}</span>
        <span title="Tokens que o agente informou">{t.tokens_entrada == null && t.tokens_saida == null ? "tokens desconhecidos" : formatarTokens(t)}</span>
        {custo != null && <span>{formatarUsd(custo)} equiv.</span>}
        {t.voltas > 0 && <span>{t.voltas} {t.voltas === 1 ? "volta" : "voltas"}</span>}
        {t.aceita_primeira != null && <span className={t.aceita_primeira ? "bom" : ""}>{t.aceita_primeira ? <><Check size={11} /> de 1ª</> : "não foi de 1ª"}</span>}
        {efetiva != null && <span>nota {efetiva}{t.nota_paulo != null ? " (sua)" : " (orquestrador)"}</span>}
      </div>
      {t.motivo_orquestrador && <p className="orq-q-rec-motivo">Orquestrador{t.nota_orquestrador != null ? ` (${t.nota_orquestrador}/5)` : ""}: {t.motivo_orquestrador}</p>}
      {t.motivo_paulo && <p className="orq-q-rec-motivo">Você: {t.motivo_paulo}</p>}
      {t.voltou_depois && t.motivo_retorno && <p className="orq-q-rec-motivo alerta">Voltou: {t.motivo_retorno}</p>}
      <AvaliacaoPaulo
        nota={t.nota_paulo}
        voltou={t.voltou_depois}
        motivo={t.motivo_paulo}
        comMotivo
        salvar={(d) => api.avaliarMedicaoOrquestrador(t.id, d)}
        aoSalvar={aoSalvar}
      />
    </li>
  );
}
