package br.com.atelier.companion.platform.qr

import android.content.ContextWrapper
import android.util.Size
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleOwner
import java.util.concurrent.Executors

/** Pré-visualização da câmera traseira com leitura contínua de QR; solta a câmera ao sair. */
@Composable
fun CameraQr(modifier: Modifier, aoLer: (String) -> Unit, aoFalhar: () -> Unit) {
    val contexto = LocalContext.current
    val dono = remember(contexto) {
        generateSequence(contexto) { (it as? ContextWrapper)?.baseContext }
            .filterIsInstance<LifecycleOwner>()
            .first()
    }
    val ler by rememberUpdatedState(aoLer)
    val falhar by rememberUpdatedState(aoFalhar)
    val visor = remember(contexto) { PreviewView(contexto) }
    DisposableEffect(dono) {
        val executor = Executors.newSingleThreadExecutor()
        val principal = ContextCompat.getMainExecutor(contexto)
        val futuro = ProcessCameraProvider.getInstance(contexto)
        var provedor: ProcessCameraProvider? = null
        futuro.addListener(
            {
                try {
                    val camera = futuro.get().also { provedor = it }
                    val previa = Preview.Builder().build().also { it.surfaceProvider = visor.surfaceProvider }
                    val analise =
                        ImageAnalysis.Builder()
                            .setResolutionSelector(
                                ResolutionSelector.Builder()
                                    .setResolutionStrategy(
                                        ResolutionStrategy(
                                            Size(1280, 720),
                                            ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                                        )
                                    )
                                    .build()
                            )
                            .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                            .build()
                            .also { it.setAnalyzer(executor, DecodificadorQrZxing { texto -> principal.execute { ler(texto) } }) }
                    camera.unbindAll()
                    camera.bindToLifecycle(dono, CameraSelector.DEFAULT_BACK_CAMERA, previa, analise)
                } catch (_: Exception) {
                    falhar()
                }
            },
            ContextCompat.getMainExecutor(contexto),
        )
        onDispose {
            provedor?.unbindAll()
            executor.shutdown()
        }
    }
    AndroidView({ visor }, modifier)
}
