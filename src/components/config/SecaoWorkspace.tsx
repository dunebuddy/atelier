// Configurações → Este workspace: Geral do workspace (nome, pasta, bancada) e Tipos e modelos.
import { useEffect, useState } from "react";
import { ArrowRight, FolderOpen, LayoutPanelLeft, Plus } from "lucide-react";
import { api, type Workspace, type Esquema } from "../../api";
import { falhou } from "../../ui";
import { abrirBancada } from "../Bancadas";
import { BlocoConfig } from "./Estrutura";

export function SecaoEsteWorkspace({
  workspace,
  aoFechar,
  aoIrWorkspaces,
}: {
  workspace: Workspace;
  aoFechar: () => void;
  aoIrWorkspaces: () => void;
}) {
  const [nome, setNome] = useState(workspace.nome);
  useEffect(() => { setNome(workspace.nome); }, [workspace.nome, workspace.caminho]);

  const gravarNome = async () => {
    if (nome.trim() && nome.trim() !== workspace.nome) {
      await api.renomearWorkspace(workspace.caminho, nome.trim()).catch(falhou);
    }
  };

  return (
    <>
      <BlocoConfig
        titulo="Identificação e pasta"
        descricao="Os tipos, propriedades, visões e documentos deste workspace ficam no banco dele, na pasta abaixo."
        alvo="Workspace"
      >
        <div className="nova-workspace">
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
              <code className="cfg-caminho-codigo" title={workspace.caminho}>{workspace.caminho}</code>
              <button type="button" className="btn" onClick={() => api.abrirPasta(workspace.caminho).catch(falhou)}>
                <FolderOpen size={14} /> Abrir a pasta
              </button>
            </div>
          </label>
        </div>
      </BlocoConfig>

      <BlocoConfig
        titulo="Bancada do workspace"
        descricao="O painel de trabalho do workspace inteiro, fora de qualquer documento. Terminal e agente abertos nele nascem na pasta do workspace: é o lugar do agente que coordena tudo (o do bom dia, do ponto, das regras do dia)."
        alvo="Bancada do workspace"
      >
        <div className="cfg-acoes">
          <button
            type="button"
            className="btn primario"
            onClick={() => { abrirBancada(); aoFechar(); }}
          >
            <LayoutPanelLeft size={14} /> Abrir a bancada do workspace
          </button>
        </div>
      </BlocoConfig>

      <p className="dica">
        Para criar, trocar ou tirar workspaces desta máquina:{" "}
        <button type="button" className="cfg-atalho-secao" onClick={aoIrWorkspaces}>
          Ir para Workspaces <ArrowRight size={13} />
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
        <div className="workspaces-lista">
          {esquema.tipos.map((t) => {
            const n = esquema.modelos.filter((m) => m.tipo_id === t.id).length;
            return (
              <div key={t.id} className="workspace-linha">
                <span className="tipo-chip">{t.icone}</span>
                <div className="workspace-info">
                  <div className="workspace-nome">{t.nome}</div>
                  <div className="workspace-caminho">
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
