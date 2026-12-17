import { useEffect, useState } from "react";
import type { LucideIcon } from "lucide-react";

let carregados: Record<string, LucideIcon> | null = null;

/** Um ícone do Lucide pelo nome ("circle-check"). Nome que não existe: nada. */
export function Icone({ nome, tamanho = 14 }: { nome: string; tamanho?: number }) {
  const [, setPronto] = useState(false);
  useEffect(() => {
    if (!carregados) void import("./icones").then((m) => { carregados = m.icons as Record<string, LucideIcon>; setPronto(true); });
  }, []);
  const I = carregados?.[nome.split(/[-_ ]+/).map((p) => p.charAt(0).toUpperCase() + p.slice(1)).join("")];
  return I ? <I size={tamanho} /> : null;
}
