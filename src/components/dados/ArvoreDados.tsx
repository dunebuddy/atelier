// A árvore: cada objeto e lista abre e fecha no + e no −, com o tipo e o tamanho; Ctrl+F em chaves e valores; copiar o
// valor e o caminho (na escrita do jq). Só as linhas à vista existem na tela.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Copy, Route, Search, TextSelect, X } from "lucide-react";
import { avisar, falhou } from "../../ui";
import { Abertura, aberto, abrirAte, buscar, caminho, Chave, circular, definir, Dentro, ehRamo, indiceDe, jsonNoTexto, linhas, No, paraCopiar, rotulo, tipoDe } from "../../dados/arvore";
import { BarraBusca, copiar, useCtrlF, useTermo } from "./Busca";
import { ListaVirtual } from "./ListaVirtual";
import { VisorTexto } from "./VisorTexto";
import { Seletor } from "../Seletor";

const NIVEIS = [1, 2, 3, 4, 5, 6];
const TIPOS = { texto: "texto", numero: "número", logico: "sim/não", nulo: "nulo", objeto: "objeto", lista: "lista" };
/** Quanto de um texto comprido vai para a linha. */
const NA_LINHA = 300;

const comprido = (v: unknown): v is string => typeof v === "string" && (v.length > 80 || v.includes("\n"));

/** Começa com dois níveis abertos; um dado muito largo, só o primeiro. */
function nivelInicial(valor: unknown) {
  if (!ehRamo(valor)) return 1;
  const filhos = Object.values(valor);
  if (filhos.length > 2000) return 1;
  return filhos.reduce<number>((n, f) => n + (ehRamo(f) ? Object.keys(f).length : 0), 0) > 5000 ? 1 : 2;
}

export function ArvoreDados({ valor, antes }: { valor: unknown; antes?: React.ReactNode }) {
  const caixa = useRef<HTMLDivElement>(null);
  const estado = useRef<{ de: unknown; abertura: Abertura; dentro: Dentro } | null>(null);
  if (!estado.current || estado.current.de !== valor) estado.current = { de: valor, abertura: { nivel: nivelInicial(valor), trocados: new Set() }, dentro: new Map() };
  const { abertura, dentro } = estado.current;
  /** muda quando algo abre ou fecha */
  const [vez, setVez] = useState(0);
  const redesenhar = () => setVez((n) => n + 1);
  const vistas = useMemo(() => linhas(valor, abertura, dentro), [valor, abertura, dentro, vez]); // eslint-disable-line react-hooks/exhaustive-deps

  const [escolhido, setEscolhido] = useState<No | null>(null);
  const [lendo, setLendo] = useState<{ nome: string; texto: string } | null>(null);
  useEffect(() => { setEscolhido(null); setLendo(null); }, [valor]);

  const [buscando, setBuscando] = useState(false);
  const [foco, setFoco] = useState(0);
  const { digitado, termo, setDigitado } = useTermo();
  const [atual, setAtual] = useState(0);
  const [rolar, setRolar] = useState<{ i: number; vez: number } | null>(null);
  const procurar = useCallback(() => { setBuscando(true); setFoco((n) => n + 1); }, []);
  useCtrlF(caixa, procurar);
  const resultado = useMemo(() => buscar(valor, buscando ? termo : "", dentro), [valor, termo, buscando, dentro]);
  const { achados, mais } = resultado;
  /** por objeto ou lista, as chaves que casaram */
  const marcados = useMemo(() => {
    const m = new Map<unknown, Set<Chave>>();
    for (const a of achados) {
      const k = a.pai?.valor ?? null;
      const s = m.get(k);
      if (s) s.add(a.chave); else m.set(k, new Set([a.chave]));
    }
    return m;
  }, [achados]);
  const alvo = achados[atual];
  const irAte = (i: number) => {
    const n = achados[i];
    if (!n) return;
    setAtual(i);
    abrirAte(abertura, [n]);
    const onde = indiceDe(linhas(valor, abertura, dentro), n);
    redesenhar();
    setRolar((r) => ({ i: onde, vez: (r?.vez ?? 0) + 1 }));
    setEscolhido(n);
  };
  // achou: abre os ramos de todos e vai ao primeiro
  useEffect(() => {
    setAtual(0);
    if (!achados.length) return;
    abrirAte(abertura, achados);
    irAte(0);
  }, [resultado]); // eslint-disable-line react-hooks/exhaustive-deps

  const alternar = (no: No) => {
    if (ehRamo(no.valor)) definir(abertura, no.valor, no.nivel, !aberto(abertura, no.valor, no.nivel));
    redesenhar();
  };
  const abrirTexto = (no: No, lido: object) => {
    const pai = no.pai!.valor as object;
    (dentro.get(pai) ?? dentro.set(pai, new Map()).get(pai)!).set(no.chave, lido);
    definir(abertura, lido, no.nivel, true);
    redesenhar();
  };
  const ate = (nivel: number) => { abertura.nivel = nivel; abertura.trocados.clear(); redesenhar(); };

  const copiarValor = (no: No) => copiar(paraCopiar(no.valor), avisar, falhou, "Valor copiado.");
  const copiarCaminho = (no: No) => copiar(caminho(no), avisar, falhou, "Caminho copiado.");

  const linha = (i: number) => {
    const no = vistas[i];
    const v = no.valor;
    const ramo = ehRamo(v);
    const volta = ramo && circular(no);
    const escondido = !ramo && typeof v === "string" && no.pai ? jsonNoTexto(v) : null;
    const abre = ramo && !volta && aberto(abertura, v, no.nivel);
    const casou = marcados.get(no.pai?.valor ?? null)?.has(no.chave);
    const eAtual = alvo && alvo.chave === no.chave && alvo.pai?.valor === no.pai?.valor;
    const eEscolhido = escolhido && escolhido.chave === no.chave && escolhido.pai?.valor === no.pai?.valor;
    const tipo = tipoDe(v);
    return (
      <div key={i} className={`vd-no${casou ? " achado" : ""}${eAtual ? " atual" : ""}${eEscolhido ? " escolhido" : ""}`} style={{ paddingLeft: 6 + no.nivel * 16 }}
        onClick={() => setEscolhido(no)} onDoubleClick={() => (ramo ? alternar(no) : comprido(v) && setLendo({ nome: caminho(no), texto: v }))}>
        {(ramo && !volta) || escondido ? (
          <button className="vd-mais" aria-label={abre ? "Fechar" : "Abrir"} title={escondido ? "Abrir o JSON que está neste texto" : abre ? "Fechar" : "Abrir"}
            onClick={(e) => { e.stopPropagation(); if (escondido) abrirTexto(no, escondido); else alternar(no); }}>
            {abre ? "−" : "+"}
          </button>
        ) : <span className="vd-mais vazio" />}
        {no.chave != null && <span className={typeof no.chave === "number" ? "vd-indice" : "vd-chave"}>{no.chave === "" ? '""' : no.chave}<i>:</i></span>}
        {ramo ? (
          <>
            <span className="vd-fecho">{Array.isArray(v) ? "[ ]" : "{ }"}</span>
            <span className="vd-tipo">{volta ? "aponta para um nó de cima" : rotulo(v)}{no.deTexto ? " · era texto" : ""}</span>
          </>
        ) : (
          <>
            <span className={`vd-valor ${tipo}`}>{typeof v === "string" ? JSON.stringify(v.length > NA_LINHA ? v.slice(0, NA_LINHA) + "…" : v) : String(v)}</span>
            {typeof v === "string" && v.length > NA_LINHA && <span className="vd-tipo">{v.length} caracteres</span>}
            {escondido && <span className="vd-tipo">JSON no texto</span>}
          </>
        )}
        <span className="vd-acoes">
          {comprido(v) && <button title="Ver o texto inteiro" onClick={(e) => { e.stopPropagation(); setLendo({ nome: caminho(no), texto: v }); }}><TextSelect size={12} /></button>}
          <button title="Copiar o valor" onClick={(e) => { e.stopPropagation(); copiarValor(no); }}><Copy size={12} /></button>
          <button title="Copiar o caminho" onClick={(e) => { e.stopPropagation(); copiarCaminho(no); }}><Route size={12} /></button>
        </span>
      </div>
    );
  };

  const e = escolhido?.valor;
  return (
    <div className="vd-caixa" ref={lendo ? undefined : caixa}>
      {lendo ? (
        <VisorTexto texto={lendo.texto} antes={<><button className="btn" onClick={() => setLendo(null)}><X size={14} /> Voltar à árvore</button><code className="vd-caminho">{lendo.nome}</code></>} />
      ) : (
        <>
          <div className="vd-barra">
            {antes}
            <button className="btn" onClick={() => ate(Infinity)}>Abrir tudo</button>
            <button className="btn" onClick={() => ate(1)}>Fechar tudo</button>
            <Seletor className="vd-nivel" title="Abrir até um nível" value="" aoMudar={(v) => ate(Number(v))}>
              <option value="" disabled>Até o nível…</option>
              {NIVEIS.map((n) => <option key={n} value={n}>Nível {n}</option>)}
            </Seletor>
            <span className="vd-vao" />
            <span className="vd-conta">{vistas.length} {vistas.length === 1 ? "linha" : "linhas"}</span>
            <button className="btn-icone" title="Procurar em chaves e valores (Ctrl+F)" onClick={procurar}><Search size={14} /></button>
          </div>
          {buscando && <BarraBusca valor={digitado} mudar={setDigitado} atual={atual} total={achados.length} mais={mais} foco={foco} onde="em chaves e valores"
            ir={(p) => achados.length && irAte((atual + p + achados.length) % achados.length)} fechar={() => setBuscando(false)} />}
          <ListaVirtual total={vistas.length} linha={linha} rolarPara={rolar} />
          {escolhido && (
            <div className="vd-rodape">
              <code className="vd-caminho" title={caminho(escolhido)}>{caminho(escolhido)}</code>
              <span className="vd-conta">{ehRamo(e) ? rotulo(e) : typeof e === "string" ? `texto · ${e.length} caracteres` : TIPOS[tipoDe(e)]}</span>
              <span className="vd-vao" />
              <button className="btn" onClick={() => copiarCaminho(escolhido)}>Copiar caminho</button>
              <button className="btn" onClick={() => copiarValor(escolhido)}>Copiar valor</button>
            </div>
          )}
        </>
      )}
    </div>
  );
}
