#!/usr/bin/env python3
"""Gera a fonte de emojis do atelier (src/fontes/): os desenhos do Lucide no lugar dos emojis de mapa.txt, e o Noto
Emoji (vazado) para os outros. Só as bolinhas, os quadrados e os corações de cor são coloridos (COLRv0: o WebKit do
AppImage cai com COLRv1).

    python3 -I scripts/emojis/gerar.py NotoEmoji.ttf lucide.ttf info.json

NotoEmoji.ttf: github.com/google/fonts, ofl/notoemoji/NotoEmoji[wght].ttf
lucide.ttf e info.json: pacote npm lucide-static, pasta font/
Precisa de: pip install fonttools brotli
"""
import json, math, sys
from pathlib import Path
from fontTools.colorLib.builder import buildCOLR, buildCPAL
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.pens.boundsPen import BoundsPen
from fontTools.ttLib import TTFont
from fontTools.ttLib.tables._c_m_a_p import CmapSubtable
from fontTools.varLib import instancer

AQUI = Path(__file__).resolve().parent
RAIZ = AQUI.parent.parent
SAIDA = RAIZ / "src" / "fontes"
NOME = "Atelier Emoji"
PESO_NOTO = 450
LADO = 1.2        # o quadro de 24x24 do Lucide, em em
AVANCO = 1.28
CENTRO = 0.36     # altura do meio do desenho: o meio das maiúsculas do Inter
VS16, ZWJ = 0xFE0F, 0x200D
TONS = range(0x1F3FB, 0x1F400)

noto, lucide, info = sys.argv[1:4]
f = instancer.instantiateVariableFont(TTFont(noto), {"wght": PESO_NOTO})
for t in ("vmtx", "vhea", "VORG"):
    if t in f:
        del f[t]
em = f["head"].unitsPerEm
cmap = f.getBestCmap()
luc, desenhos = TTFont(lucide), json.load(open(info))
lcmap, lgs = luc.getBestCmap(), luc.getGlyphSet()

# as ligaduras (sequências de vários códigos): (glifos de entrada) -> glifo
ligs = {}
for lk in f["GSUB"].table.LookupList.Lookup:
    for st in lk.SubTable:
        st = getattr(st, "ExtSubTable", st)
        for pri, ls in getattr(st, "ligatures", {}).items():
            for l in ls:
                ligs[(pri, *l.Component)] = l.LigGlyph


def limites(gs, n):
    p = BoundsPen(gs)
    gs[n].draw(p)
    return p.bounds


def glifo_do_lucide(nome):
    return lcmap[int(desenhos[nome]["encodedCode"].lstrip("\\"), 16)]


# no Lucide, "square" vai de 2 a 22 no quadro de 24 (o traço incluso)
x0, y0, x1, y1 = limites(lgs, glifo_do_lucide("square"))
k = LADO * em / 24 * 20 / (x1 - x0)
cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
MEIO = AVANCO * em / 2
T = (k, 0, 0, k, MEIO - cx * k, CENTRO * em - cy * k)


def por(nome, g):
    f["glyf"][nome] = g
    g.recalcBounds(f["glyf"])
    f["hmtx"].metrics[nome] = (round(AVANCO * em), getattr(g, "xMin", 0))


def novo(nome, g):
    f.setGlyphOrder([*f.getGlyphOrder(), nome])
    f["glyf"].glyphOrder = f.getGlyphOrder()
    f["glyf"].glyphs[nome] = g
    por(nome, g)


def do_lucide(nome, escala=T):
    pen = TTGlyphPen(None)
    d = DecomposingRecordingPen(lgs)
    lgs[glifo_do_lucide(nome)].draw(d)
    d.replay(TransformPen(Cu2QuPen(pen, em / 1000, reverse_direction=False), escala))
    return pen.glyph()


def glifo_de(emoji):
    cods = [ord(c) for c in emoji if ord(c) != VS16]
    if any(c not in cmap for c in cods):
        return None
    g = tuple(cmap[c] for c in cods)
    return g[0] if len(g) == 1 else ligs.get(g)


tons = {cmap[c] for c in TONS if c in cmap}
faltam = []
for linha in (AQUI / "mapa.txt").read_text().splitlines():
    if not linha.strip() or linha.startswith("# ") or linha == "#":
        continue
    emoji, nome = linha.split()
    if emoji[0] in "#*":
        g = ligs.get((cmap[ord(emoji[0])], cmap[0x20E3]))
    else:
        g = glifo_de(emoji)
    if not g:
        faltam.append(emoji)
        continue
    desenho = do_lucide(nome)
    por(g, desenho)
    # com tom de pele: o mesmo desenho
    for entrada, saida in ligs.items():
        if entrada[0] == g and all(x in tons for x in entrada[1:]):
            por(saida, desenho)
if faltam:
    print("sem glifo no Noto:", *faltam)

# ---------- os de cor ----------
CORES = {"vermelho": "#e5484d", "laranja": "#f0883a", "amarelo": "#e6b422", "verde": "#3fa66a", "azul": "#4a90d9", "roxo": "#9a6dd7", "marrom": "#9c6b48", "preto": "#5c626d"}
ordem = list(CORES)


def poligono(pen, pontos):
    pen.moveTo(pontos[0])
    for p in pontos[1:]:
        pen.lineTo(p)
    pen.closePath()


def bola(r, furo=0.0):
    pen = TTGlyphPen(None)
    c = (MEIO, CENTRO * em)
    for raio, sentido in ((r, -1), (furo, 1)):
        if raio:
            poligono(pen, [(c[0] + raio * em * math.cos(sentido * 2 * math.pi * i / 64), c[1] + raio * em * math.sin(sentido * 2 * math.pi * i / 64)) for i in range(64)])
    return pen.glyph()


def quadrado(l, canto=0.09):
    pen, c, p = TTGlyphPen(None), (MEIO, CENTRO * em), []
    for q, (sx, sy) in enumerate(((1, 1), (1, -1), (-1, -1), (-1, 1))):
        for i in range(9):
            a = math.pi / 2 - q * math.pi / 2 - i * math.pi / 16
            p.append((c[0] + (sx * (l - canto) + canto * math.cos(a)) * em, c[1] + (sy * (l - canto) + canto * math.sin(a)) * em))
    poligono(pen, p)
    return pen.glyph()


def coracao():
    """O coração do Lucide cheio: só o contorno de fora."""
    d = DecomposingRecordingPen(lgs)
    lgs[glifo_do_lucide("heart")].draw(d)
    partes, atual = [], []
    for op in d.value:
        atual.append(op)
        if op[0] in ("closePath", "endPath"):
            partes.append(atual)
            atual = []

    def tamanho(c):
        xs = [pt[0] for _, a in c for pt in a if pt]
        return max(xs) - min(xs)

    pen = TTGlyphPen(None)
    t = TransformPen(Cu2QuPen(pen, em / 1000), T)
    for op, a in max(partes, key=tamanho):
        getattr(t, op)(*a)
    return pen.glyph()


novo("cor.bola", bola(0.36))
novo("cor.quadrado", quadrado(0.34))
novo("cor.coracao", coracao())
camadas = {}
for forma, emojis in {
    "cor.bola": {"🔴": "vermelho", "🟠": "laranja", "🟡": "amarelo", "🟢": "verde", "🔵": "azul", "🟣": "roxo", "🟤": "marrom", "⚫": "preto"},
    "cor.quadrado": {"🟥": "vermelho", "🟧": "laranja", "🟨": "amarelo", "🟩": "verde", "🟦": "azul", "🟪": "roxo", "🟫": "marrom", "⬛": "preto"},
    "cor.coracao": {"🧡": "laranja", "💛": "amarelo", "💚": "verde", "💙": "azul", "💜": "roxo", "🤎": "marrom", "🖤": "preto"},
}.items():
    for e, cor in emojis.items():
        g = cmap[ord(e)]
        por(g, f["glyf"][forma])
        camadas[g] = [(forma, ordem.index(cor))]
# os brancos: só o contorno, na cor do texto
por(cmap[ord("⚪")], bola(0.36, 0.27))
por(cmap[ord("⬜")], do_lucide("square"))
por(cmap[ord("🤍")], do_lucide("heart"))
f["COLR"] = buildCOLR(camadas, version=0)
f["CPAL"] = buildCPAL([[tuple(int(c[i:i + 2], 16) / 255 for i in (1, 3, 5)) + (1.0,) for c in CORES.values()]])

# ---------- o seletor U+FE0F, as medidas e o nome ----------
if VS16 not in cmap:
    vazio = TTGlyphPen(None).glyph()
    novo("vs16", vazio)
    f["hmtx"].metrics["vs16"] = (0, 0)
    for s in f["cmap"].tables:
        if s.isUnicode() and s.format in (4, 12):
            s.cmap[VS16] = "vs16"
if not any(s.format == 14 for s in f["cmap"].tables):
    s = CmapSubtable.newSubtable(14)
    s.platformID, s.platEncID, s.language, s.cmap = 0, 5, 0, {}
    s.uvsDict = {VS16: [(c, None) for c in sorted(cmap) if c > 0x22 and c not in (VS16, ZWJ)]}
    f["cmap"].tables.append(s)
# a altura da linha é a do texto em volta: o emoji não a aumenta
for t, a, d in (("hhea", "ascent", "descent"), ("OS/2", "sTypoAscender", "sTypoDescender")):
    setattr(f[t], a, round(0.95 * em))
    setattr(f[t], d, -round(0.24 * em))
f["hhea"].lineGap = f["OS/2"].sTypoLineGap = 0
f["OS/2"].usWinAscent, f["OS/2"].usWinDescent = round(0.95 * em), round(0.24 * em)
for r in f["name"].names:
    if r.nameID in (1, 3, 4, 16):
        r.string = NOME
    elif r.nameID == 6:
        r.string = NOME.replace(" ", "")
f.flavor = "woff2"
SAIDA.mkdir(parents=True, exist_ok=True)
f.save(SAIDA / "atelier-emoji.woff2")

# ---------- o CSS: a fonte entra dentro das famílias do app, só para os emojis ----------
# O que a fonte de texto já desenha continua com ela, menos os ícones do seletor (src/emojis.ts).
seletor = {ord(c) for l in (RAIZ / "src" / "emojis.ts").read_text().splitlines() if l and ord(l[0]) > 0x2000 for c in l.split()[0]}
NUNCA = {*range(0x00, 0x2000), 0x2122, 0x2139}
nossos = {c for c in cmap if c not in NUNCA} | {VS16, ZWJ, 0x20E3}
nossos.add(0x2139)


def faixas(cods):
    l, saida = sorted(cods), []
    for c in l:
        if saida and c == saida[-1][1] + 1:
            saida[-1][1] = c
        else:
            saida.append([c, c])
    return ", ".join(f"U+{a:X}" if a == b else f"U+{a:X}-{b:X}" for a, b in saida)


def do_pacote(p):
    c = set()
    for a in (RAIZ / "node_modules" / "@fontsource-variable" / p / "files").glob("*-wght-normal.woff2"):
        c |= set(TTFont(a).getBestCmap())
    return c


css = ["/* Gerado por scripts/emojis/gerar.py: não editar à mão. A fonte de emojis do atelier entra nas famílias do texto,\n   dos títulos e do código, só nos códigos dos emojis: vale em todo lugar, inclusive no terminal. */"]
for familia, pacote, extra in (("Inter Variable", "inter", ""), ("Fraunces Variable", "fraunces", ""), ("Cascadia Code Variable", "cascadia-code", " size-adjust: 91%;"), (NOME, None, "")):
    tem = do_pacote(pacote) if pacote else set()
    cods = {c for c in nossos if c not in tem or (pacote != "cascadia-code" and c in seletor) or c in (VS16, ZWJ, 0x20E3)}
    if not pacote:
        # sozinha na lista de fontes, depois da do texto: pega os números das teclas (1️⃣), que não podem entrar acima
        cods |= {ord(c) for c in "0123456789#*"}
    css.append(f'@font-face {{\n  font-family: "{familia}"; src: url("./atelier-emoji.woff2") format("woff2"); font-weight: 100 900; font-style: normal; font-display: block;{extra}\n  unicode-range: {faixas(cods)};\n}}')
(SAIDA / "emojis.css").write_text("\n".join(css) + "\n")
print("ok", (SAIDA / "atelier-emoji.woff2").stat().st_size // 1024, "KB")
