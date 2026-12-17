import type { ReactNode } from "react";

/** As nove cores de opção do atelier (as mesmas das propriedades dos documentos). */
export type Cor = "gray" | "brown" | "orange" | "yellow" | "green" | "blue" | "purple" | "pink" | "red";
export interface DadosEtiqueta { texto: string; cor?: Cor; icone?: ReactNode }

export const Etiqueta = ({ texto, cor = "gray", icone }: DadosEtiqueta) => <span className={`nc-etiqueta ${cor}`}>{icone}{texto}</span>;

export const Etiquetas = ({ itens }: { itens: DadosEtiqueta[] }) => <div className="nc-etiquetas">{itens.map((e, i) => <Etiqueta key={i} {...e} />)}</div>;
