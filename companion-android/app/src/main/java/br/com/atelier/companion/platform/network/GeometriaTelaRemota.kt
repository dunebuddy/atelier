package br.com.atelier.companion.platform.network

import kotlin.math.min

/** Estado de zoom e deslocamento (pan) do visor de tela remota. */
data class ViewportTelaRemota(
    val zoom: Float = 1f,
    val panX: Float = 0f,
    val panY: Float = 0f,
) {
    val ampliado: Boolean
        get() = zoom > 1.05f

    companion object {
        const val ZOOM_MIN = 1f
        const val ZOOM_MAX = 5f
    }
}

/** Retângulo (em px de tela) ocupado pela imagem com `ContentScale.Fit` antes de zoom/pan. */
data class RetanguloImagem(
    val left: Float,
    val top: Float,
    val width: Float,
    val height: Float,
)

/** Coordenada normalizada `0.0..=1.0` dentro do monitor remoto ativo. */
data class CoordenadaNormalizada(val x: Float, val y: Float)

/**
 * Matemática pura de viewport (letterbox + pinça/zoom + pan) e conversão de toque na tela do
 * celular para coordenadas normalizadas `(x_norm, y_norm)` do monitor remoto.
 */
object GeometriaTelaRemota {
    /** Calcula o retângulo ocupado pela imagem (`ContentScale.Fit`, centralizada) no contêiner. */
    fun retanguloFit(
        containerLargura: Float,
        containerAltura: Float,
        imagemLargura: Int,
        imagemAltura: Int,
    ): RetanguloImagem? {
        if (
            containerLargura <= 0f ||
                containerAltura <= 0f ||
                imagemLargura <= 0 ||
                imagemAltura <= 0
        ) {
            return null
        }
        val escala = min(containerLargura / imagemLargura, containerAltura / imagemAltura)
        val w = imagemLargura * escala
        val h = imagemAltura * escala
        val left = (containerLargura - w) / 2f
        val top = (containerAltura - h) / 2f
        return RetanguloImagem(left = left, top = top, width = w, height = h)
    }

    /** Aplica zoom (limitado a 1×..5×) e pan mantendo a imagem sempre visível no contêiner. */
    fun aplicarTransformacao(
        atual: ViewportTelaRemota,
        fatorZoom: Float,
        deltaPanX: Float,
        deltaPanY: Float,
        containerLargura: Float,
        containerAltura: Float,
        imagemLargura: Int,
        imagemAltura: Int,
    ): ViewportTelaRemota {
        val novoZoom =
            (atual.zoom * fatorZoom).coerceIn(
                ViewportTelaRemota.ZOOM_MIN,
                ViewportTelaRemota.ZOOM_MAX,
            )
        if (novoZoom <= 1.001f) {
            return ViewportTelaRemota(zoom = 1f, panX = 0f, panY = 0f)
        }
        val fit =
            retanguloFit(containerLargura, containerAltura, imagemLargura, imagemAltura)
                ?: return ViewportTelaRemota(zoom = novoZoom, panX = 0f, panY = 0f)
        val maxPanX = ((fit.width * novoZoom - containerLargura) / 2f).coerceAtLeast(0f)
        val maxPanY = ((fit.height * novoZoom - containerAltura) / 2f).coerceAtLeast(0f)
        return ViewportTelaRemota(
            zoom = novoZoom,
            panX = (atual.panX + deltaPanX).coerceIn(-maxPanX, maxPanX),
            panY = (atual.panY + deltaPanY).coerceIn(-maxPanY, maxPanY),
        )
    }

    /**
     * Converte um toque `(toqueX, toqueY)` no contêiner para `(x_norm, y_norm)` em `0..1`,
     * desfazendo pan, zoom (centrado no contêiner, igual a `graphicsLayer` padrão) e letterbox.
     * Retorna `null` se o toque caiu nas faixas pretas fora da imagem.
     */
    fun converterToqueParaNormalizado(
        toqueX: Float,
        toqueY: Float,
        containerLargura: Float,
        containerAltura: Float,
        imagemLargura: Int,
        imagemAltura: Int,
        viewport: ViewportTelaRemota,
    ): CoordenadaNormalizada? {
        if (!toqueX.isFinite() || !toqueY.isFinite() || !viewport.zoom.isFinite() || viewport.zoom <= 0f) {
            return null
        }
        val fit = retanguloFit(containerLargura, containerAltura, imagemLargura, imagemAltura) ?: return null
        val cx = containerLargura / 2f
        val cy = containerAltura / 2f
        val baseX = (toqueX - viewport.panX - cx) / viewport.zoom + cx
        val baseY = (toqueY - viewport.panY - cy) / viewport.zoom + cy
        if (
            baseX < fit.left ||
                baseX > fit.left + fit.width ||
                baseY < fit.top ||
                baseY > fit.top + fit.height
        ) {
            return null
        }
        val xNorm = ((baseX - fit.left) / fit.width).coerceIn(0f, 1f)
        val yNorm = ((baseY - fit.top) / fit.height).coerceIn(0f, 1f)
        return CoordenadaNormalizada(xNorm, yNorm)
    }
}
