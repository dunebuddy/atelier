// Configurações → Aparência: tema (dropdown com busca + swatches + prévia Aa), tamanho da letra e cores dos gráficos.
import { useEffect, useState } from "react";
import { FolderOpen, RefreshCw } from "lucide-react";
import { api, type Preferencias, type TemaArquivo } from "../../api";
import { falhou, type Tema } from "../../ui";
import { CATEGORICAS, ESCALAS, achar, type Base } from "../conversa/componentes/graficos/esquemas";
import { Seletor, type ItemSeletor } from "../Seletor";
import { BlocoConfig, LinhaConfig } from "./Estrutura";

type PaletaTema = {
  nome: string;
  origem: string;
  bg: string;
  elev: string;
  moldura: string;
  borda: string;
  acento: string;
  acentoTexto: string;
  texto: string;
  texto2: string;
  swatches: [string, string, string, string];
};

const PALETA_FABRICA: Record<"claro" | "escuro", PaletaTema> = {
  claro: {
    nome: "Claro",
    origem: "Tema de fábrica",
    bg: "#fbfaf6",
    elev: "#ffffff",
    moldura: "#ebe7dc",
    borda: "#e3dfd3",
    acento: "#b8572f",
    acentoTexto: "#ffffff",
    texto: "#29261f",
    texto2: "#6a655a",
    swatches: ["#fbfaf6", "#ebe7dc", "#b8572f", "#29261f"],
  },
  escuro: {
    nome: "Escuro",
    origem: "Tema de fábrica",
    bg: "#252422",
    elev: "#2e2d2a",
    moldura: "#1b1a18",
    borda: "#363430",
    acento: "#e0835f",
    acentoTexto: "#1b1a18",
    texto: "#ebe9e3",
    texto2: "#a7a397",
    swatches: ["#252422", "#1b1a18", "#e0835f", "#ebe9e3"],
  },
};

const TEMAS_FABRICA: { id: "claro" | "escuro"; nome: string; swatches: [string, string, string, string] }[] = [
  { id: "claro", nome: PALETA_FABRICA.claro.nome, swatches: PALETA_FABRICA.claro.swatches },
  { id: "escuro", nome: PALETA_FABRICA.escuro.nome, swatches: PALETA_FABRICA.escuro.swatches },
];

const ROTULOS_SWATCH = ["Fundo", "Moldura", "Acento", "Texto"] as const;

function paletaDoArquivo(arq: TemaArquivo): PaletaTema {
  const base = arq.base === "claro" ? PALETA_FABRICA.claro : PALETA_FABRICA.escuro;
  const c = arq.cores ?? {};
  const bg = c["bg"] ?? base.bg;
  const moldura = c["moldura"] ?? base.moldura;
  const elev = c["bg-elev"] ?? base.elev;
  const borda = c["borda"] ?? base.borda;
  const acento = c["acento"] ?? base.acento;
  const acentoTexto = c["acento-texto"] ?? base.acentoTexto;
  const texto = c["texto"] ?? base.texto;
  const texto2 = c["texto-2"] ?? base.texto2;
  return {
    nome: arq.nome,
    origem: "Arquivo .toml",
    bg,
    elev,
    moldura,
    borda,
    acento,
    acentoTexto,
    texto,
    texto2,
    swatches: [bg, moldura, acento, texto],
  };
}

function paletaDoTema(tema: Tema, temas: TemaArquivo[]): PaletaTema {
  if (tema === "claro") return PALETA_FABRICA.claro;
  if (tema === "escuro") return PALETA_FABRICA.escuro;
  const arq = temas.find((t) => t.id === tema && !t.erro);
  if (arq) return paletaDoArquivo(arq);
  return PALETA_FABRICA.escuro;
}

function BolinhasTema({ cores }: { cores: readonly string[] }) {
  return (
    <span className="cfg-bolinhas-tema" aria-hidden="true">
      {cores.map((cor, i) => (
        <i key={i} style={{ background: cor }} />
      ))}
    </span>
  );
}

function PreviaTema({ paleta }: { paleta: PaletaTema }) {
  return (
    <div
      className="cfg-tema-previa"
      style={{
        background: paleta.bg,
        borderColor: paleta.borda,
        color: paleta.texto,
      }}
      aria-label={`Prévia do tema ${paleta.nome}`}
    >
      {/* Mini barra lateral simulando a moldura do atelier */}
      <aside
        className="cfg-tema-mini-nav"
        style={{ background: paleta.moldura, borderColor: paleta.borda }}
      >
        <div className="cfg-tema-mini-topo">
          <span className="cfg-tema-mini-marca" style={{ background: paleta.acento, color: paleta.acentoTexto }}>A</span>
          <span className="cfg-tema-mini-workspace" style={{ color: paleta.texto }}>{paleta.nome}</span>
        </div>
        <div className="cfg-tema-mini-itens">
          <span
            className="cfg-tema-mini-item ativo"
            style={{
              background: paleta.elev,
              color: paleta.texto,
              boxShadow: `inset 2.5px 0 0 ${paleta.acento}`,
            }}
          >
            Hoje
          </span>
          <span className="cfg-tema-mini-item" style={{ color: paleta.texto2 }}>Documentos</span>
          <span className="cfg-tema-mini-item" style={{ color: paleta.texto2 }}>Mapas</span>
        </div>
        <span className="cfg-tema-mini-origem" style={{ color: paleta.texto2 }}>{paleta.origem}</span>
      </aside>

      {/* Mini área principal simulando um documento aberto */}
      <div className="cfg-tema-mini-corpo">
        <div className="cfg-tema-mini-abas" style={{ borderColor: paleta.borda }}>
          <span
            className="cfg-tema-mini-aba ativa"
            style={{ color: paleta.texto, borderColor: paleta.acento }}
          >
            Notas da história
          </span>
          <span className="cfg-tema-mini-aba" style={{ color: paleta.texto2 }}>
            ato-1.map.json
          </span>
          <span className="cfg-tema-mini-aa" style={{ color: paleta.texto2 }} title="Tipografia e contraste">
            Aa
          </span>
        </div>

        <div className="cfg-tema-mini-doc">
          <div className="cfg-tema-mini-meta">
            <span className="cfg-tema-mini-cod" style={{ color: paleta.texto2, background: paleta.elev, borderColor: paleta.borda }}>
              #a3f9c21
            </span>
            <span className="cfg-tema-mini-status" style={{ background: paleta.acento, color: paleta.acentoTexto }}>
              Em andamento
            </span>
          </div>
          <div className="cfg-tema-mini-titulo" style={{ color: paleta.texto }}>
            A Biblioteca Submersa
          </div>
          <p className="cfg-tema-mini-texto" style={{ color: paleta.texto2 }}>
            A neblina cobria o cais quando Elara abriu o caderno e marcou a primeira rota no mapa.
          </p>

          <div className="cfg-tema-mini-cartao" style={{ background: paleta.elev, borderColor: paleta.borda }}>
            <div className="cfg-tema-mini-cartao-txt">
              <span style={{ color: paleta.texto }}>Próximo passo</span>
              <span style={{ color: paleta.texto2 }}>Revisar cenas do Ato 1 com o agente</span>
            </div>
            <span className="cfg-tema-mini-btn" style={{ background: paleta.acento, color: paleta.acentoTexto }}>
              Abrir
            </span>
          </div>
        </div>

        <div className="cfg-tema-mini-pe" style={{ borderColor: paleta.borda }}>
          {paleta.swatches.map((cor, i) => (
            <span key={ROTULOS_SWATCH[i]} className="cfg-tema-previa-swatch" title={`${ROTULOS_SWATCH[i]}: ${cor}`}>
              <i style={{ background: cor, borderColor: paleta.borda }} />
              <span style={{ color: paleta.texto2 }}>{ROTULOS_SWATCH[i]}</span>
            </span>
          ))}
        </div>
      </div>
    </div>
  );
}

function CoresDosGraficos({
  base,
  graficos,
  mudar,
}: {
  base: Base;
  graficos: Preferencias["graficos"];
  mudar: (g: Preferencias["graficos"]) => void;
}) {
  const categorias = achar(CATEGORICAS, graficos.categorias);
  const escala = achar(ESCALAS, graficos.escala);

  return (
    <BlocoConfig
      titulo="Cores dos gráficos"
      descricao="Esquemas usados em gráficos de categorias e escalas contínuas."
      alvo="Cores dos gráficos"
      semPreenchimento
    >
      <LinhaConfig
        rotulo="Categorias"
        descricao="Para separar séries, barras e fatias."
        alvo="Categorias"
      >
        <Seletor
          className="campo"
          style={{ width: 270 }}
          value={categorias.id}
          aria-label="Cores das categorias"
          aoMudar={(id) => mudar({ ...graficos, categorias: id })}
          opcoes={CATEGORICAS.map((e) => ({
            valor: e.id,
            rotulo: e.nome,
            direita: (
              <span className="cfg-swatches-inline" aria-hidden="true">
                {e.cores[base].map((c, i) => (
                  <i key={i} style={{ background: c }} />
                ))}
              </span>
            ),
          }))}
        />
      </LinhaConfig>

      <LinhaConfig
        rotulo="Escala contínua"
        descricao="Para valores do menor ao maior (mapas de calor e gradientes)."
        alvo="Escala contínua"
      >
        <Seletor
          className="campo"
          style={{ width: 270 }}
          value={escala.id}
          aria-label="Escala contínua"
          aoMudar={(id) => mudar({ ...graficos, escala: id })}
          opcoes={ESCALAS.map((e) => ({
            valor: e.id,
            rotulo: e.nome,
            direita: (
              <span
                className="cfg-rampa-inline"
                aria-hidden="true"
                style={{ background: `linear-gradient(to right in oklab, ${e.cores[base].join(", ")})` }}
              />
            ),
          }))}
        />
      </LinhaConfig>
    </BlocoConfig>
  );
}

export function SecaoAparencia({
  tema,
  temas,
  setTema,
  recarregar,
  zoom,
  setZoom,
  graficos,
  setGraficos,
}: {
  tema: Tema;
  temas: TemaArquivo[];
  setTema: (t: Tema) => void;
  recarregar: () => void;
  zoom: number;
  setZoom: (z: number) => void;
  graficos?: Preferencias["graficos"];
  setGraficos: (g: Preferencias["graficos"]) => void;
}) {
  const [pasta, setPasta] = useState("");
  useEffect(() => {
    recarregar();
    api.temas().then((r) => setPasta(r.pasta)).catch(() => {});
  }, [recarregar]);

  const paletaAtual = paletaDoTema(tema, temas);
  const temasComErro = temas.filter((t) => t.erro);

  const opcoesTema: ItemSeletor[] = [
    {
      grupo: "De fábrica",
      opcoes: TEMAS_FABRICA.map((t) => ({
        valor: t.id,
        rotulo: t.nome,
        direita: <BolinhasTema cores={t.swatches} />,
      })),
    },
    ...(temas.length > 0
      ? [
          {
            grupo: "Pasta de temas",
            opcoes: temas.map((t) => ({
              valor: t.id,
              rotulo: t.erro ? `${t.nome} (erro no arquivo)` : t.nome,
              desligada: !!t.erro,
              direita: t.erro ? undefined : <BolinhasTema cores={paletaDoArquivo(t).swatches} />,
            })),
          },
        ]
      : []),
  ];

  return (
    <>
      <BlocoConfig
        titulo="Tema"
        descricao="Vale para todos os workspaces. Aceita temas de fábrica e arquivos .toml."
        alvo="De fábrica"
        acoes={
          <>
            <button
              type="button"
              className="btn"
              onClick={() => pasta && api.abrirPasta(pasta).catch(falhou)}
              title={pasta ? `Abrir ${pasta}` : "Abrir pasta de temas"}
            >
              <FolderOpen size={14} /> Abrir pasta de temas
            </button>
            <button type="button" className="btn" onClick={recarregar} title="Recarregar lista de temas da pasta">
              <RefreshCw size={14} /> Recarregar
            </button>
          </>
        }
      >
        <div className="cfg-tema-linha">
          <Seletor
            className="campo"
            style={{ width: 280 }}
            value={tema}
            comBusca
            trocarComSetas
            placeholderBusca="Filtrar temas…"
            aria-label="Tema do atelier"
            aoMudar={(v) => setTema(v)}
            opcoes={opcoesTema}
          />
        </div>

        <PreviaTema paleta={paletaAtual} />

        {pasta && (
          <p className="dica cfg-dica-compacta">
            Pasta de temas: <code>{pasta}</code>
          </p>
        )}

        {temasComErro.length > 0 && (
          <p className="dica cfg-aviso-erro cfg-dica-compacta">
            {temasComErro.length === 1
              ? `1 tema com erro de leitura: ${temasComErro[0].nome} (${temasComErro[0].erro}).`
              : `${temasComErro.length} temas com erro de leitura na pasta de temas.`}
          </p>
        )}
      </BlocoConfig>

      <BlocoConfig alvo="Tamanho da letra" semPreenchimento>
        <LinhaConfig
          rotulo="Tamanho da letra"
          descricao="Escala geral da interface · atalhos Ctrl + / Ctrl − / Ctrl 0"
          alvo="Tamanho da letra"
        >
          <div className="zoom-linha" style={{ marginBottom: 0 }}>
            {[85, 90, 100, 110, 125, 140].map((z) => (
              <button key={z} type="button" className={`chip${zoom === z ? " ligado" : ""}`} onClick={() => setZoom(z)}>
                {z}%
              </button>
            ))}
          </div>
        </LinhaConfig>
      </BlocoConfig>

      {graficos && (
        <CoresDosGraficos
          base={tema === "claro" || temas.find((t) => t.id === tema)?.base === "claro" ? "claro" : "escuro"}
          graficos={graficos}
          mudar={setGraficos}
        />
      )}
    </>
  );
}
