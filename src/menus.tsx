// As ações do botão direito que se repetem em várias telas: as mesmas já oferecidas pelos botões de cada linha.
import { Copy, FolderOpen, Hash, LayoutDashboard, Link2, Maximize2, PanelRight, Star } from "lucide-react";
import { api, Esquema } from "./api";
import { marcarFavorito } from "./components/Estrela";
import { abrirExplorador } from "./components/Explorador";
import { abrirCodigo } from "./components/Mencoes";
import { itensDaPasta } from "./components/MenuPasta";
import { abrirWorkspace } from "./components/Workspaces";
import { copiarCaminho, copiarLink, linkDoArquivo, linkDoc } from "./links";
import type { ItemMenu } from "./menuContexto";
import { abrir, avisar, falhou, Rota } from "./ui";

export const copiar = (texto: string, aviso?: string) =>
  navigator.clipboard.writeText(texto).then(() => { if (aviso) avisar(aviso); }).catch(falhou);

/** "Abrir" e "Abrir ao lado" de qualquer coisa que tem rota. */
export function itensDeAbrir(rota: Rota, ir: (r: Rota) => void = abrir): ItemMenu[] {
  return [
    { rotulo: "Abrir", icone: <Maximize2 size={14} />, ao: () => ir(rota) },
    { rotulo: "Abrir ao lado", icone: <PanelRight size={14} />, ao: () => abrir(rota, true) },
  ];
}

const itensDeCopiar = (codigo: string): ItemMenu[] => [
  { rotulo: "Copiar link", icone: <Link2 size={14} />, ao: () => copiarLink(linkDoc(codigo)) },
  { rotulo: "Copiar código", icone: <Hash size={14} />, ao: () => copiar(`#${codigo}`, `#${codigo} copiado.`) },
];

/** Um documento numa lista, num chip, numa busca... */
export function itensDoDocumento(
  esquema: Esquema,
  it: { id: number; codigo: string; titulo: string; tipo_id: number | null; pasta?: string | null; favorito?: boolean },
  { ir, aoFavorito, aoSair }: {
    ir?: (r: Rota) => void;
    aoFavorito?: (f: boolean) => void;
    /** antes de ir para outro lugar (a busca rápida se fecha) */
    aoSair?: () => void;
  } = {},
): ItemMenu[] {
  const saindo = (itens: ItemMenu[]) => itens.map((i) => (i === "sep" || !aoSair ? i : { ...i, ao: () => { aoSair(); i.ao(); } }));
  return [
    ...saindo([
      ...itensDeAbrir({ v: "item", id: it.id }, ir),
      { rotulo: "Abrir o workspace", icone: <LayoutDashboard size={14} />, ao: () => abrirWorkspace({ id: it.id, titulo: it.titulo, icone: esquema.tipos.find((t) => t.id === it.tipo_id)?.icone }) },
      ...(it.pasta ? [{ rotulo: "Abrir a pasta", icone: <FolderOpen size={14} />, ao: () => abrirExplorador(it.pasta!) }] : []),
    ]),
    "sep",
    // quem só tem o resumo (linha do tempo, recentes) não sabe se é favorito: não oferece
    ...(it.favorito !== undefined
      ? [{ rotulo: it.favorito ? "Tirar dos favoritos" : "Marcar como favorito", icone: <Star size={14} />, ao: () => marcarFavorito(it.id, !it.favorito, aoFavorito) }]
      : []),
    ...itensDeCopiar(it.codigo),
  ];
}

/** Um documento citado só pelo código (#a3f9c21 no texto, resultado de consulta). */
export function itensDoCodigo(codigo: string, ir: (r: Rota) => void = abrir): ItemMenu[] {
  const c = codigo.toLowerCase();
  return [
    { rotulo: "Abrir", icone: <Maximize2 size={14} />, ao: () => abrirCodigo(c, ir) },
    { rotulo: "Abrir ao lado", icone: <PanelRight size={14} />, ao: () => abrirCodigo(c, (r) => abrir(r, true)) },
    "sep",
    ...itensDeCopiar(c),
  ];
}

/** Um arquivo ou pasta do explorador. */
export function itensDoArquivo(caminho: string, ehPasta: boolean, abrirAqui: () => void): ItemMenu[] {
  const link = linkDoArquivo(caminho);
  return [
    { rotulo: "Abrir", icone: <Maximize2 size={14} />, ao: abrirAqui },
    ...(ehPasta
      ? ["sep" as const, ...itensDaPasta(caminho)]
      : [{ rotulo: "Abrir no programa padrão", icone: <FolderOpen size={14} />, ao: () => api.abrirArquivo(caminho).catch(falhou) }]),
    "sep",
    { rotulo: "Copiar o caminho", icone: <Copy size={14} />, ao: () => copiarCaminho(caminho) },
    ...(link ? [{ rotulo: "Copiar link", icone: <Link2 size={14} />, ao: () => copiarLink(link) }] : []),
  ];
}
