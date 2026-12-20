package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.R
import br.com.atelier.companion.theme.*

@Composable
fun AtelierMark(tamanho: Dp = 32.dp) {
    Image(
        ImageVector.vectorResource(R.drawable.carimbo),
        "Atelier",
        Modifier.size(tamanho).clip(androidx.compose.foundation.shape.RoundedCornerShape(22)),
    )
}
