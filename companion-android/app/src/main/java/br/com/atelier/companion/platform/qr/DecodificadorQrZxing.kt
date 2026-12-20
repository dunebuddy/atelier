package br.com.atelier.companion.platform.qr

import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer

/** Analisador do CameraX: lê só o plano de luminância (Y) e decodifica QR com ZXing, offline. */
class DecodificadorQrZxing(private val aoLer: (String) -> Unit) : ImageAnalysis.Analyzer {
    private val leitor =
        MultiFormatReader().apply {
            setHints(
                mapOf(
                    DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
                    DecodeHintType.TRY_HARDER to true,
                )
            )
        }

    override fun analyze(imagem: ImageProxy) {
        try {
            val plano = imagem.planes[0]
            val buffer = plano.buffer
            val bytes = ByteArray(buffer.remaining()).also { buffer.get(it) }
            val fonte =
                PlanarYUVLuminanceSource(
                    bytes,
                    plano.rowStride,
                    imagem.height,
                    0,
                    0,
                    imagem.width,
                    imagem.height,
                    false,
                )
            aoLer(leitor.decodeWithState(BinaryBitmap(HybridBinarizer(fonte))).text)
        } catch (_: NotFoundException) {
            // Quadro sem QR: segue para o próximo.
        } catch (_: RuntimeException) {
            // Quadro ilegível: ignora.
        } finally {
            leitor.reset()
            imagem.close()
        }
    }
}
