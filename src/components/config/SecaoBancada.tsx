// Configurações → Esta bancada: Geral da bancada (nome, pasta, workspace) e Tipos e modelos.
import { useEffect, useState } from "react";
import { ArrowRight, FolderOpen, LayoutPanelLeft, Plus } from "lucide-react";
import { api, type Bancada, type Esquema } from "../../api";
import { falhou } from "../../ui";
import { abrirWorkspace } from "../Workspaces";
import { BlocoConfig } from "./Estrutura";

export function SecaoEstaBancada({
  bancada,
  aoFechar,
  aoIrBancadas,
}: {
  bancada: Bancada;
  aoFechar: () => void;
  aoIrBancadas: () => void;
}) {
  const [nome, setNome] = useState(bancada.nome);
  useEffect(() => { setNome(bancada.nome); }, [bancada.nome, bancada.caminho]);

  const gravarNome = async () => {
    if (nome.trim() && nome.trim() !== bancada.nome) {
      await api.renomearBancada(bancada.caminho, nome.trim()).catch(falhou);
    }
  };

  return (
    <>
      <BlocoConfig
        titulo="Identificação e pasta"
        descricao="Os tipos, propriedades, visões e documentos desta bancada ficam no banco dela, na pasta abaixo."
        alvo="Bancada"
      >
        <div className="nova-bancada">
          <label>
            <span>Nome</span>
            <input
              className="campo"
              style={{ maxWidth: 320 }}
              value={nome}
              onChange={(e) => setNome(e.target.value)}
              onBlur={gravarNome}
              onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
            />
          </label>
          <label>
            <span>Pasta</span>
            <div className="cfg-caminho-linha">
              <code className="cfg-caminho-codigo" title={bancada.caminho}>{bancada.caminho}</code>
              <button type="button" className="btn" onClick={() => api.abrirPasta(bancada.caminho).catch(falhou)}>
                <FolderOpen size={14} /> Abrir a pasta
              </button>
            </div>
          </label>
        </div>
      </BlocoConfig>

      <BlocoConfig
        titulo="Workspace da bancada"
        descricao="O painel de trabalho da bancada inteira, fora de qualquer documento. Terminal e agente abertos nele nascem na pasta da bancada: é o lugar do agente que coordena tudo (o do bom dia, do ponto, das regras do dia)."
        alvo="Workspace da bancada"
      >
        <div className="cfg-acoes">
          <button
            type="button"
            className="btn primario"
            onClick={() => { abrirWorkspace(); aoFechar(); }}
          >
            <LayoutPanelLeft size={14} /> Abrir o workspace da bancada
          </button>
        </div>
      </BlocoConfig>

      <p className="dica">
        Para criar, trocar ou tirar bancadas desta máquina:{" "}
        <button type="button" className="cfg-atalho-secao" onClick={aoIrBancadas}>
          Ir para Bancadas <ArrowRight size={13} />
        </button>
      </p>
    </>
  );
}

export function SecaoTipos({
  esquema,
  irTipo,
  aoMudarEsquema,
}: {
  esquema: Esquema;
  irTipo: (id: number) => void;
  aoMudarEsquema: () => Promise<void>;
}) {
  const [nome, setNome] = useState("");
  const criar = async () => {
    if (!nome.trim()) return;
    try {
      const { id } = await api.criarTipo({ nome: nome.trim() });
      await aoMudarEsquema();
      setNome("");
      irTipo(id);
    } catch (e) {
      falhou(e);
    }
  };

  return (
    <>
      <BlocoConfig
        titulo="Tipos cadastrados"
        descricao="O tipo diz o que um item é: quais propriedades ele tem, os status e os modelos (templates) com que nasce. Tipo novo já ganha uma visão no menu."
        alvo="Tipos e modelos"
      >
        <div className="bancadas-lista">
          {esquema.tipos.map((t) => {
            const n = esquema.modelos.filter((m) => m.tipo_id === t.id).length;
            return (
              <div key={t.id} className="bancada-linha">
                <span className="tipo-chip">{t.icone}</span>
                <div className="bancada-info">
                  <div className="bancada-nome">{t.nome}</div>
                  <div className="bancada-caminho">
                    {t.propriedades.length} propriedades · {n} {n === 1 ? "modelo" : "modelos"}
                  </div>
                </div>
                <button type="button" className="btn" onClick={() => irTipo(t.id)}>
                  Configurar
                </button>
              </div>
            );
          })}
        </div>
      </BlocoConfig>

      <BlocoConfig titulo="Novo tipo" alvo="Novo tipo">
        <div style={{ display: "flex", gap: 8, maxWidth: 460 }}>
          <input
            className="campo"
            placeholder="Ex.: Demanda, Reunião, Leitura…"
            value={nome}
            onChange={(e) => setNome(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && criar()}
          />
          <button type="button" className="btn primario" onClick={criar} disabled={!nome.trim()}>
            <Plus size={14} /> Criar
          </button>
        </div>
      </BlocoConfig>
    </>
  );
}
