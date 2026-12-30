package br.com.atelier.companion.platform.qr

import androidx.camera.core.ExperimentalGetImage
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import com.google.mlkit.vision.barcode.BarcodeScannerOptions
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.common.InputImage
import java.util.concurrent.Executor

/** Analisa o quadro da câmera diretamente com o modelo de QR incluído no app. */
internal class DecodificadorQrMlKit(
    private val principal: Executor,
    private val aoLer: (String) -> Boolean,
) : ImageAnalysis.Analyzer, AutoCloseable {
    private val leitor =
        BarcodeScanning.getClient(
            BarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build()
        )
    private var fechado = false

    @ExperimentalGetImage
    override fun analyze(imagem: ImageProxy) {
        val quadro = if (fechado) null else imagem.image
        if (quadro == null) {
            imagem.close()
            return
        }
        val leitura = try {
            leitor.process(InputImage.fromMediaImage(quadro, imagem.imageInfo.rotationDegrees))
        } catch (_: RuntimeException) {
            imagem.close()
            return
        }
        // O ML Kit usa a imagem até concluir a tarefa, inclusive quando a leitura falha.
        leitura.addOnCompleteListener(principal) { tarefa ->
            imagem.close()
            if (!fechado && tarefa.isSuccessful) {
                tarefa.result.any { codigo -> codigo.rawValue?.let(aoLer) == true }
            }
        }
    }

    override fun close() {
        fechado = true
        leitor.close()
    }
}
