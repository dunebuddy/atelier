// Os componentes que o agente mostra (OpenUI, da Thesys, MIT): o programa OpenUI Lang que chega pela ferramenta
// `mostrar` desenhado com a biblioteca do atelier e os temas dele. Carregado só quando aparece (o pacote é grande).
import { Component, type ReactNode } from "react";
import { Renderer, type ActionEvent } from "@openuidev/react-lang";
import { bibliotecaDoAtelier } from "./openuiLib";
import { ComTema } from "./openuiComTema";

class Guarda extends Component<{ children: ReactNode; codigo: string }, { erro: string | null }> {
  state = { erro: null as string | null };
  static getDerivedStateFromError(e: unknown) { return { erro: e instanceof Error ? e.message : String(e) }; }
  render() {
    if (this.state.erro) return <pre className="cv-saida">Não consegui desenhar o componente: {this.state.erro}{"\n\n"}{this.props.codigo}</pre>;
    return this.props.children;
  }
}

/** A mensagem que um clique (botão, formulário) manda ao agente. */
export function textoDaAcao(e: ActionEvent): string {
  const partes = [e.humanFriendlyMessage || "Ok"];
  const valores = Object.entries(e.formState ?? {}).map(([campo, v]) => {
    const x = v && typeof v === "object" && "value" in (v as Record<string, unknown>) ? (v as { value: unknown }).value : v;
    return `- ${campo}: ${typeof x === "string" ? x : JSON.stringify(x)}`;
  });
  if (valores.length) partes.push(valores.join("\n"));
  if (e.params && Object.keys(e.params).length && e.type !== "open_url") partes.push(`(${JSON.stringify(e.params)})`);
  return partes.join("\n");
}

export default function OpenUI({ codigo, aoAgir, usado }: { codigo: string; aoAgir: (texto: string) => void; usado?: boolean }) {
  return (
    <Guarda codigo={codigo}>
      <ComTema>
        <div className={`cv-openui${usado ? " usado" : ""}`}>
          <Renderer
            response={codigo}
            library={bibliotecaDoAtelier()}
            isStreaming={false}
            onAction={(e) => {
              if (usado) return;
              if (e.type === "open_url" && typeof e.params?.url === "string") {
                window.dispatchEvent(new CustomEvent("atelier:abrir", { detail: { rota: { v: "site", url: e.params.url }, nova: true } }));
                return;
              }
              aoAgir(textoDaAcao(e));
            }}
          />
        </div>
      </ComTema>
    </Guarda>
  );
}
