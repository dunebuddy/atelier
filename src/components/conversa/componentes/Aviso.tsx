import { CircleCheck, CircleX, Info, Lightbulb, TriangleAlert } from "lucide-react";

export type TomAviso = "info" | "sucesso" | "atencao" | "erro" | "nota";
const ICONES = { info: Info, sucesso: CircleCheck, atencao: TriangleAlert, erro: CircleX, nota: Lightbulb };

export function Aviso({ tom, titulo, texto }: { tom: TomAviso; titulo: string; texto?: string }) {
  const Icone = ICONES[tom];
  return (
    <div className={`nc-aviso tom-${tom}`} role={tom === "erro" ? "alert" : "note"}>
      <Icone size={16} />
      <div><b>{titulo}</b>{texto && <p>{texto}</p>}</div>
    </div>
  );
}
