package br.com.atelier.companion.ui.components

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.automirrored.outlined.InsertDriveFile
import androidx.compose.material.icons.outlined.Photo
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.AnexoMensagem
import br.com.atelier.companion.model.AnexoRascunho
import br.com.atelier.companion.model.ProgressoUploadAnexo
import br.com.atelier.companion.model.RascunhoAnexosConversa
import br.com.atelier.companion.model.formatarTamanhoAnexo
import br.com.atelier.companion.theme.cores
import br.com.atelier.companion.theme.formas
import br.com.atelier.companion.theme.tipos
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

@Composable
internal fun BandejaAnexos(
    rascunho: RascunhoAnexosConversa,
    avisoEnvio: String?,
    progresso: ProgressoUploadAnexo?,
    remover: (String) -> Unit,
    cancelar: () -> Unit,
) {
    val anexos = rascunho.anexos
    if (anexos.isEmpty() && !rascunho.preparando && rascunho.erro == null && progresso == null) return
    Column(
        Modifier.fillMaxWidth()
            .padding(horizontal = 12.dp)
            .background(cores.surfaceInset, formas.medium)
            .padding(8.dp)
            .testTag("bandeja_anexos"),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (anexos.isNotEmpty()) {
            val contagem = if (anexos.size == 1) "1 anexo" else "${anexos.size} anexos"
            Text(
                "$contagem · ${formatarTamanhoAnexo(anexos.sumOf { it.tamanhoBytes })}",
                style = tipos.labelMedium,
                color = cores.textSecondary,
            )
            Column(
                Modifier.heightIn(max = 132.dp).verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                anexos.forEach { anexo ->
                    key(anexo.idLocal) {
                        AnexoNaBandeja(anexo, podeRemover = !rascunho.enviando, remover = { remover(anexo.idLocal) })
                    }
                }
            }
            if (avisoEnvio != null && progresso == null && !rascunho.enviando) {
                Text(avisoEnvio, style = tipos.labelSmall, color = cores.textSecondary)
            }
        }
        if (rascunho.preparando) {
            Text("Preparando anexos…", style = tipos.labelSmall, color = cores.textSecondary)
        }
        rascunho.erro?.let { Text(it, style = tipos.labelSmall, color = cores.sobreErro) }
        if (progresso != null) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(
                    if (progresso.cancelavel) "Enviando ${progresso.nome} · ${(progresso.fracao * 100).toInt()}%"
                    else "Confirmando envio…",
                    Modifier.weight(1f),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    style = tipos.labelMedium,
                )
                if (progresso.cancelavel) TextButton(onClick = cancelar) { Text("Cancelar") }
            }
            LinearProgressIndicator(
                progress = { if (progresso.cancelavel) progresso.fracao else 1f },
                modifier = Modifier.fillMaxWidth().testTag("progresso_upload_anexos"),
            )
        }
    }
}

@Composable
private fun AnexoNaBandeja(anexo: AnexoRascunho, podeRemover: Boolean, remover: () -> Unit) {
    val arquivo = anexo.miniaturaPath
    val miniatura by produceState<ImageBitmap?>(null, arquivo) {
        value = withContext(Dispatchers.IO) {
            arquivo?.let { BitmapFactory.decodeFile(it.path)?.asImageBitmap() }
        }
    }
    Row(Modifier.fillMaxWidth().heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically) {
        val imagem = miniatura
        if (imagem == null) {
            IconeAnexo(anexo.resumo)
        } else {
            Image(
                imagem, null,
                Modifier.size(36.dp).clip(formas.small),
                contentScale = ContentScale.Crop,
            )
        }
        Column(Modifier.weight(1f).padding(start = 8.dp)) {
            Text(anexo.nome, maxLines = 1, overflow = TextOverflow.Ellipsis, style = tipos.bodySmall)
            Text(formatarTamanhoAnexo(anexo.tamanhoBytes), style = tipos.labelSmall, color = cores.textSecondary)
        }
        IconButton(onClick = remover, enabled = podeRemover) {
            Icon(Icons.Outlined.Close, "Remover ${anexo.nome}", Modifier.size(18.dp))
        }
    }
}

@Composable
internal fun ChipAnexo(anexo: AnexoMensagem, onClick: (() -> Unit)? = null) {
    val clicavel = onClick != null && (!anexo.caminho.isNullOrBlank() || anexo.nome.isNotBlank())
    Row(
        Modifier.clip(formas.small)
            .background(cores.surfaceRaised, formas.small)
            .then(if (clicavel) Modifier.border(1.dp, cores.outline, formas.small).clickable(onClick = onClick!!) else Modifier)
            .padding(horizontal = 8.dp, vertical = 5.dp)
            .testTag("chip_anexo_${anexo.nome}"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        IconeAnexo(anexo)
        Text(
            anexo.nome,
            Modifier.weight(1f, fill = false),
            style = tipos.bodySmall,
            color = if (clicavel) cores.link else cores.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        anexo.tamanhoBytes?.let {
            Text(formatarTamanhoAnexo(it), style = tipos.labelSmall, color = cores.textSecondary)
        }
    }
}

@Composable
private fun IconeAnexo(anexo: AnexoMensagem) {
    Icon(
        if (anexo.ehImagem) Icons.Outlined.Photo else Icons.AutoMirrored.Outlined.InsertDriveFile,
        if (anexo.ehImagem) "Foto" else "Arquivo",
        Modifier.size(18.dp),
        tint = cores.textSecondary,
    )
}
