// Configurações → Espaço de trabalho: consolida Painel padrão, Editor de arquivos e Automação.
import { FileCode, LayoutPanelLeft, Timer } from "lucide-react";
import type { Preferencias } from "../../api";
import { SecaoPainelPadrao } from "../ConfigPainel";
import { SecaoAutomacao } from "../Automacao";
import { BlocoConfig } from "./Estrutura";

function rolarAte(alvo: string) {
  const el = document.querySelector<HTMLElement>(`.config-modal [data-alvo="${alvo}"]`);
  if (!el) return;
  el.scrollIntoView({ behavior: "smooth", block: "start" });
}

export function SecaoEspaco({
  prefs,
  mudar,
}: {
  prefs: Preferencias;
  mudar: (d: Partial<Preferencias>) => void;
}) {
  return (
    <>
      <div className="cfg-ancoras" aria-label="Ir para um bloco desta seção">
        <button type="button" className="cfg-ancora" onClick={() => rolarAte("Painel padrão")}>
          <LayoutPanelLeft size={13} /> Painel padrão
        </button>
        <button type="button" className="cfg-ancora" onClick={() => rolarAte("Editor de arquivos")}>
          <FileCode size={13} /> Editor de arquivos
        </button>
        <button type="button" className="cfg-ancora" onClick={() => rolarAte("Automação")}>
          <Timer size={13} /> Automação
        </button>
      </div>

      <BlocoConfig
        titulo="Painel padrão"
        descricao="Define quais painéis, abas e modos (Abas, Tile, Fita) abrem num workspace novo."
        alvo="Painel padrão"
      >
        <div className="cfg-embutido">
          <SecaoPainelPadrao prefs={prefs} mudar={mudar} />
        </div>
      </BlocoConfig>

      <BlocoConfig
        titulo="Editor de arquivos"
        descricao="Vale para os arquivos abertos no painel da direita (texto, código, Markdown, HTML)."
        alvo="Editor de arquivos"
      >
        <h4 style={{ marginTop: 0 }}>Salvar automaticamente</h4>
        <div className="inicio-bancada">
          {([
            ["desligado", "Desligado", "Você salva com Ctrl+S ou no botão Salvar."],
            ["atraso", "Depois de uma pausa", "Salva sozinho quando você para de digitar."],
            ["foco", "Ao sair do arquivo", "Salva quando o foco sai do editor (clicar em outro lugar, trocar de janela)."],
          ] as const).map(([id, nome, dica]) => (
            <label key={id} className={prefs.editor.auto_salvar === id ? "ligado" : ""}>
              <input
                type="radio"
                checked={prefs.editor.auto_salvar === id}
                onChange={() => mudar({ editor: { ...prefs.editor, auto_salvar: id } })}
              />
              <strong>{nome}</strong>
              <small>{dica}</small>
            </label>
          ))}
        </div>
        {prefs.editor.auto_salvar === "atraso" && (
          <div className="auto-campos" style={{ marginBottom: 0 }}>
            <label>
              Pausa de{" "}
              <input
                type="number"
                min={200}
                step={100}
                value={prefs.editor.atraso_ms}
                onChange={(e) => mudar({ editor: { ...prefs.editor, atraso_ms: Math.max(200, Number(e.target.value) || 1000) } })}
              />{" "}
              ms
            </label>
          </div>
        )}
        <p className="dica">
          Se o arquivo mudar fora daqui (o agente editou) enquanto você tem mudanças, nada é salvo por cima: o painel avisa.
        </p>
      </BlocoConfig>

      <BlocoConfig
        titulo="Automação"
        descricao="Rotinas que o atelier pode executar sozinho: backups, captura global, lixeira e arquivamento de workspaces."
        alvo="Automação"
      >
        <div className="cfg-embutido">
          <SecaoAutomacao prefs={prefs} mudar={mudar} />
        </div>
      </BlocoConfig>
    </>
  );
}
