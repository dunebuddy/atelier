export interface AncoraMenu {
  /** Coordenadas na viewport (ex.: `coordsAtPos`). */
  top: number;
  bottom: number;
  left: number;
}

export interface MedidaMenu {
  /** Largura e altura naturais do menu em px CSS locais (`offsetWidth` / `offsetHeight`). */
  largura: number;
  altura: number;
  /** Dimensões da janela em px reais (`window.innerWidth` / `window.innerHeight`). */
  janelaLargura: number;
  janelaAltura: number;
  /** Fator de zoom CSS aplicado ao `body` (ex.: `1` ou `1.3`). */
  zoom?: number;
  /** Largura desejada do menu em px CSS locais. */
  larguraBase?: number;
}

export interface PosicaoMenu {
  top: number;
  left: number;
  maxHeight?: number;
  maxWidth?: number;
  acima: boolean;
}

/** Lê o fator de zoom CSS aplicado ao `document.body` (padrão `1`). */
export function zoomDoBody(): number {
  const bruto = getComputedStyle(document.body).zoom?.trim() ?? "";
  if (!bruto) return 1;
  const valor = bruto.endsWith("%") ? parseFloat(bruto) / 100 : parseFloat(bruto);
  return Number.isFinite(valor) && valor > 0 ? valor : 1;
}

/** Calcula a posição `fixed` de um menu flutuante dentro do `body` (considerando zoom CSS, bordas e altura).
 *  Abre abaixo da âncora quando cabe; se não couber, abre acima; se não couber em nenhum dos dois lados,
 *  escolhe o lado com mais espaço e limita a altura para permitir rolagem. */
export function calcularPosicaoMenu(ancora: AncoraMenu, m: MedidaMenu): PosicaoMenu {
  const z = m.zoom && Number.isFinite(m.zoom) && m.zoom > 0 ? m.zoom : 1;
  const vw = m.janelaLargura / z;
  const vh = m.janelaAltura / z;
  const aTop = ancora.top / z;
  const aBottom = ancora.bottom / z;
  const aLeft = ancora.left / z;

  const margem = 8 / z;
  const folga = 6;

  const maxW = Math.max(160, Math.floor(vw - 2 * margem));
  const larguraDesejada = m.larguraBase ?? m.largura;
  const w = Math.min(larguraDesejada, maxW);
  const maxWidth = larguraDesejada > maxW ? maxW : undefined;

  let left = aLeft;
  if (left + w > vw - margem) left = vw - w - margem;
  left = Math.max(margem, left);

  const espacoAbaixo = Math.max(0, vh - margem - (aBottom + folga));
  const espacoAcima = Math.max(0, (aTop - folga) - margem);

  if (m.altura <= espacoAbaixo) {
    return { top: aBottom + folga, left, acima: false, maxWidth };
  }
  if (m.altura <= espacoAcima) {
    return { top: aTop - folga - m.altura, left, acima: true, maxWidth };
  }

  const acima = espacoAcima > espacoAbaixo;
  const disponivel = acima ? espacoAcima : espacoAbaixo;
  const maxHeight = Math.max(80, Math.floor(disponivel));
  const alturaFinal = Math.min(m.altura, maxHeight);
  const top = acima
    ? Math.max(margem, aTop - folga - alturaFinal)
    : Math.max(margem, Math.min(aBottom + folga, vh - margem - alturaFinal));

  return { top, left, maxHeight, maxWidth, acima };
}
