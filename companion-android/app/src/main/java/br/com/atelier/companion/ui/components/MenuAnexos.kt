package br.com.atelier.companion.ui.components

import android.Manifest
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia.ImageOnly
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.CameraAlt
import androidx.compose.material.icons.outlined.Description
import androidx.compose.material.icons.outlined.PhotoLibrary
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.model.MAX_ANEXOS_MENSAGEM
import java.io.File

@Composable
internal fun MenuAnexos(
    sessao: Sessao,
    chave: Pair<String?, String>,
    visivel: Boolean,
    habilitado: Boolean,
    vagas: Int,
) {
    val contexto = LocalContext.current
    var aberto by remember { mutableStateOf(false) }
    var nomeCaptura by rememberSaveable(chave) { mutableStateOf<String?>(null) }

    val contratoCamera = remember { CapturarFotoComPermissao() }
    val tirarFoto = rememberLauncherForActivityResult(contratoCamera) { sucesso ->
        val nome = nomeCaptura
        nomeCaptura = null
        if (nome != null) {
            val captura = File(File(contexto.cacheDir, "anexos_captura"), nome)
            sessao.concluirCaptura(chave, captura, sucesso)
        }
    }
    fun abrirCamera() {
        var captura: File? = null
        try {
            captura = sessao.criarCapturaAnexo()
            nomeCaptura = captura.name
            val uri = FileProvider.getUriForFile(contexto, "${contexto.packageName}.fileprovider", captura)
            tirarFoto.launch(uri)
        } catch (_: Exception) {
            captura?.let { sessao.concluirCaptura(chave, it, false) }
            nomeCaptura = null
            sessao.registrarErroAnexo(chave, "Não foi possível abrir a câmera.")
        }
    }
    val pedirCamera = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { concedeu ->
        if (concedeu && habilitado && visivel) abrirCamera()
        if (!concedeu) sessao.registrarErroAnexo(chave, "Permita o acesso à câmera para tirar uma foto.")
    }
    val contratoGaleria = remember { ActivityResultContracts.PickMultipleVisualMedia(MAX_ANEXOS_MENSAGEM) }
    val galeria = rememberLauncherForActivityResult(contratoGaleria) {
        sessao.prepararAnexos(chave, it, galeria = true)
    }
    val fotoUnica = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) {
        sessao.prepararAnexos(chave, listOfNotNull(it), galeria = true)
    }
    val contratoArquivos = remember { ActivityResultContracts.OpenMultipleDocuments() }
    val arquivos = rememberLauncherForActivityResult(contratoArquivos) {
        sessao.prepararAnexos(chave, it, galeria = false)
    }

    if (!visivel) return
    Box {
        IconButton(
            onClick = { aberto = true },
            enabled = habilitado && vagas > 0,
            modifier = Modifier.testTag("btn_anexar"),
        ) { Icon(Icons.Outlined.Add, "Anexar") }
        DropdownMenu(expanded = aberto && habilitado && vagas > 0, onDismissRequest = { aberto = false }) {
            DropdownMenuItem(
                text = { Text("Tirar foto") },
                leadingIcon = { Icon(Icons.Outlined.CameraAlt, null) },
                onClick = {
                    aberto = false
                    if (ContextCompat.checkSelfPermission(contexto, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                        abrirCamera()
                    } else {
                        pedirCamera.launch(Manifest.permission.CAMERA)
                    }
                },
            )
            DropdownMenuItem(
                text = { Text("Galeria") },
                leadingIcon = { Icon(Icons.Outlined.PhotoLibrary, null) },
                onClick = {
                    aberto = false
                    try {
                        if (vagas == 1) fotoUnica.launch(PickVisualMediaRequest(ImageOnly))
                        else galeria.launch(
                            PickVisualMediaRequest.Builder().setMediaType(ImageOnly).setMaxItems(vagas).build()
                        )
                    } catch (_: Exception) {
                        sessao.registrarErroAnexo(chave, "Não foi possível abrir a galeria.")
                    }
                },
            )
            DropdownMenuItem(
                text = { Text("Arquivo") },
                leadingIcon = { Icon(Icons.Outlined.Description, null) },
                onClick = {
                    aberto = false
                    try {
                        arquivos.launch(arrayOf("*/*"))
                    } catch (_: Exception) {
                        sessao.registrarErroAnexo(chave, "Não foi possível abrir o seletor de arquivos.")
                    }
                },
            )
        }
    }
}

private class CapturarFotoComPermissao : ActivityResultContracts.TakePicture() {
    override fun createIntent(context: Context, input: Uri): Intent =
        super.createIntent(context, input).apply {
            clipData = ClipData.newRawUri("Foto do Atelier", input)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        }
}
