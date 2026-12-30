package br.com.atelier.companion.platform.qr

import android.content.ContextWrapper
import android.os.Handler
import android.os.Looper
import android.util.Size
import android.view.MotionEvent
import androidx.camera.core.CameraSelector
import androidx.camera.core.FocusMeteringAction
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.MeteringPoint
import androidx.camera.core.Preview
import androidx.camera.core.SurfaceOrientedMeteringPointFactory
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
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
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleOwner
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** Pré-visualização da câmera traseira com leitura contínua de QR; solta a câmera ao sair. */
@Composable
fun CameraQr(modifier: Modifier, aoLer: (String) -> Boolean, aoFalhar: () -> Unit) {
    val contexto = LocalContext.current
    val dono = remember(contexto) {
        generateSequence(contexto) { (it as? ContextWrapper)?.baseContext }
            .filterIsInstance<LifecycleOwner>()
            .first()
    }
    val ler by rememberUpdatedState(aoLer)
    val falhar by rememberUpdatedState(aoFalhar)
    val visor = remember(contexto) {
        PreviewView(contexto).apply {
            implementationMode = PreviewView.ImplementationMode.COMPATIBLE
        }
    }
    DisposableEffect(dono, visor) {
        val principal = ContextCompat.getMainExecutor(contexto)
        val agenda = Handler(Looper.getMainLooper())
        val capturado = AtomicBoolean(false)
        var encerrado = false
        var ultimoRejeitado: String? = null
        var decodificador: DecodificadorQrMlKit? = null
        val futuro = ProcessCameraProvider.getInstance(contexto)
        var provedor: ProcessCameraProvider? = null
        val previa = Preview.Builder().build().also { it.surfaceProvider = visor.surfaceProvider }
        val analise = ImageAnalysis.Builder()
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
        var focoPeriodico: Runnable? = null
        futuro.addListener(
            {
                if (encerrado) return@addListener
                try {
                    val provedorCamera = futuro.get().also { provedor = it }
                    val leitor = DecodificadorQrMlKit(principal) { texto ->
                        if (encerrado || texto == ultimoRejeitado || !capturado.compareAndSet(false, true)) {
                            false
                        } else if (ler(texto)) {
                            analise.clearAnalyzer()
                            focoPeriodico?.let(agenda::removeCallbacks)
                            true
                        } else {
                            ultimoRejeitado = texto
                            capturado.set(false)
                            false
                        }
                    }
                    decodificador = leitor
                    analise.setAnalyzer(principal, leitor)
                    val controle = provedorCamera.bindToLifecycle(
                        dono, CameraSelector.DEFAULT_BACK_CAMERA, previa, analise,
                    ).cameraControl
                    val centro = SurfaceOrientedMeteringPointFactory(1f, 1f).createPoint(0.5f, 0.5f)
                    val repetirFoco = object : Runnable {
                        override fun run() {
                            if (capturado.get()) return
                            controle.startFocusAndMetering(acaoFoco(centro))
                            agenda.postDelayed(this, INTERVALO_FOCO_MS)
                        }
                    }
                    focoPeriodico = repetirFoco
                    agenda.post(repetirFoco)
                    visor.setOnTouchListener { view, evento ->
                        if (evento.actionMasked == MotionEvent.ACTION_UP && !capturado.get()) {
                            view.performClick()
                            val ponto = visor.meteringPointFactory.createPoint(evento.x, evento.y)
                            controle.startFocusAndMetering(acaoFoco(ponto))
                            agenda.removeCallbacks(repetirFoco)
                            agenda.postDelayed(repetirFoco, INTERVALO_FOCO_MS)
                        }
                        true
                    }
                } catch (_: Exception) {
                    falhar()
                }
            },
            principal,
        )
        onDispose {
            encerrado = true
            focoPeriodico?.let(agenda::removeCallbacks)
            visor.setOnTouchListener(null)
            analise.clearAnalyzer()
            decodificador?.close()
            provedor?.unbind(previa, analise)
        }
    }
    AndroidView({ visor }, modifier)
}

private const val INTERVALO_FOCO_MS = 3_500L

private fun acaoFoco(ponto: MeteringPoint): FocusMeteringAction =
    FocusMeteringAction.Builder(ponto, FocusMeteringAction.FLAG_AF or FocusMeteringAction.FLAG_AE)
        .setAutoCancelDuration(3, TimeUnit.SECONDS)
        .build()
