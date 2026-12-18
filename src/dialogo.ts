/**
 * Confirmação e pergunta de texto no tema do atelier, no lugar de os diálogos nativos do navegador (que mudam de cara
 * entre o WebKitGTK e o WebView2 e travam a janela). O modal que mostra isto é o `<DialogoConfirmar />`, montado uma vez
 * no `App`. Os pedidos entram numa fila: um por vez na tela.
 *
 *   if (!(await confirmar("Apagar?", { perigo: true, confirmar: "Apagar" }))) return;
 *   const nome = await pedirTexto("Nome da consulta:", "");   // null = cancelou
 */

export type OpcoesDialogo = {
  titulo?: string;
  /** Texto do botão que confirma (padrão: "OK"). */
  confirmar?: string;
  /** Texto do botão que cancela (padrão: "Cancelar"). */
  cancelar?: string;
  /** Ação que apaga/perde coisa: o botão fica vermelho e o foco começa em Cancelar. */
  perigo?: boolean;
};

export type PedidoDialogo =
  | { id: number; tipo: "confirmar"; mensagem: string; opcoes: OpcoesDialogo; resolver: (v: boolean) => void }
  | { id: number; tipo: "texto"; mensagem: string; inicial: string; opcoes: OpcoesDialogo; resolver: (v: string | null) => void };

let fila: PedidoDialogo[] = [];
let proximo = 1;
const ouvintes = new Set<() => void>();
const avisar = () => ouvintes.forEach((f) => f());

export function inscrever(f: () => void): () => void {
  ouvintes.add(f);
  return () => { ouvintes.delete(f); };
}

/** O pedido que está na tela agora (o mais antigo da fila), ou `undefined`. */
export function pedidoAtual(): PedidoDialogo | undefined {
  return fila[0];
}

/** Tira o pedido da fila (o modal chama depois de resolvê-lo). */
export function encerrar(id: number) {
  fila = fila.filter((p) => p.id !== id);
  avisar();
}

export function confirmar(mensagem: string, opcoes: OpcoesDialogo = {}): Promise<boolean> {
  return new Promise((resolver) => {
    fila = [...fila, { id: proximo++, tipo: "confirmar", mensagem, opcoes, resolver }];
    avisar();
  });
}

export function pedirTexto(mensagem: string, valorInicial = "", opcoes: OpcoesDialogo = {}): Promise<string | null> {
  return new Promise((resolver) => {
    fila = [...fila, { id: proximo++, tipo: "texto", mensagem, inicial: valorInicial, opcoes, resolver }];
    avisar();
  });
}
