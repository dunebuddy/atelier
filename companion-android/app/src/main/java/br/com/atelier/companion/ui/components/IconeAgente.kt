package br.com.atelier.companion.ui.components

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.AutoAwesome
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.cores

/** Id canônico do agente (os apelidos do PC viram um só). `null` = agente desconhecido. */
internal fun chaveAgente(agente: String?): String? =
    when (agente?.trim()?.lowercase()) {
        "antigravity", "agy" -> "antigravity"
        "claude-code", "claude" -> "claude"
        "codex" -> "codex"
        "gemini", "gemini-cli" -> "gemini"
        "opencode" -> "opencode"
        "kiro" -> "kiro"
        "copilot", "copilot-cli" -> "copilot"
        "pi" -> "pi"
        else -> null
    }

/**
 * Barrinha lateral do card: mesmas cores/gradientes do desktop (`conversa.css`, `.ag-*`).
 * [neutra] cobre o OpenCode (cor de texto do tema) e agentes sem identidade.
 */
internal fun barraDoAgente(agente: String?, neutra: Color): Brush =
    when (chaveAgente(agente)) {
        "antigravity" ->
            Brush.verticalGradient(
                0f to Color(0xFF4285F4), 0.35f to Color(0xFF00B95C),
                0.65f to Color(0xFFFFE432), 1f to Color(0xFFFC413D),
            )
        "codex" ->
            Brush.verticalGradient(
                0f to Color(0xFFB1A7FF), 0.5f to Color(0xFF7A9DFF), 1f to Color(0xFF3941FF),
            )
        "claude" -> SolidColor(Color(0xFFD97757))
        "gemini" ->
            Brush.verticalGradient(
                0f to Color(0xFF4285F4), 0.6f to Color(0xFF9B72CB), 1f to Color(0xFFD96570),
            )
        "kiro" -> SolidColor(Color(0xFF9046FF))
        "copilot" -> Brush.verticalGradient(0f to Color(0xFF3FB27F), 1f to Color(0xFF8957E5))
        "pi" -> SolidColor(Color(0xFFD4A72C))
        else -> SolidColor(neutra)
    }

// Caminhos SVG (viewBox 24x24) dos ícones oficiais usados no desktop (`src/assets/agentes`, @lobehub/icons, MIT).
private const val CLAUDE = "M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z"
private const val OPENAI = "M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"
private const val OPENCODE = "M16 6H8v12h8V6zm4 16H4V2h16v20z"
private const val COPILOT = "M19.245 5.364c1.322 1.36 1.877 3.216 2.11 5.817.622 0 1.2.135 1.592.654l.73.964c.21.278.323.61.323.955v2.62c0 .339-.173.669-.453.868C20.239 19.602 16.157 21.5 12 21.5c-4.6 0-9.205-2.583-11.547-4.258-.28-.2-.452-.53-.453-.868v-2.62c0-.345.113-.679.321-.956l.73-.963c.392-.517.974-.654 1.593-.654l.029-.297c.25-2.446.81-4.213 2.082-5.52 2.461-2.54 5.71-2.851 7.146-2.864h.198c1.436.013 4.685.323 7.146 2.864zm-7.244 4.328c-.284 0-.613.016-.962.05-.123.447-.305.85-.57 1.108-1.05 1.023-2.316 1.18-2.994 1.18-.638 0-1.306-.13-1.851-.464-.516.165-1.012.403-1.044.996a65.882 65.882 0 00-.063 2.884l-.002.48c-.002.563-.005 1.126-.013 1.69.002.326.204.63.51.765 2.482 1.102 4.83 1.657 6.99 1.657 2.156 0 4.504-.555 6.985-1.657a.854.854 0 00.51-.766c.03-1.682.006-3.372-.076-5.053-.031-.596-.528-.83-1.046-.996-.546.333-1.212.464-1.85.464-.677 0-1.942-.157-2.993-1.18-.266-.258-.447-.661-.57-1.108-.32-.032-.64-.049-.96-.05zm-2.525 4.013c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zm5 0c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zM7.635 5.087c-1.05.102-1.935.438-2.385.906-.975 1.037-.765 3.668-.21 4.224.405.394 1.17.657 1.995.657h.09c.649-.013 1.785-.176 2.73-1.11.435-.41.705-1.433.675-2.47-.03-.834-.27-1.52-.63-1.813-.39-.336-1.275-.482-2.265-.394zm6.465.394c-.36.292-.6.98-.63 1.813-.03 1.037.24 2.06.675 2.47.968.957 2.136 1.104 2.776 1.11h.044c.825 0 1.59-.263 1.995-.657.555-.556.765-3.187-.21-4.224-.45-.468-1.335-.804-2.385-.906-.99-.088-1.875.058-2.265.394zM12 7.615c-.24 0-.525.015-.84.044.03.16.045.336.06.526l-.001.159a2.94 2.94 0 01-.014.25c.225-.022.425-.027.612-.028h.366c.187 0 .387.006.612.028-.015-.146-.015-.277-.015-.409.015-.19.03-.365.06-.526a9.29 9.29 0 00-.84-.044z"
private const val PI_1 = "M1 1h16.5v11H12v5.5H6.5V23H1V1zm5.5 5.5V12H12V6.5H6.5z"
private const val PI_2 = "M17.5 12H23v11h-5.5V12z"
private const val KIRO_CORPO = "M18.8 0H5.2A5.2 5.2 0 000 5.2v13.6A5.2 5.2 0 005.2 24h13.6a5.2 5.2 0 005.2-5.2V5.2A5.2 5.2 0 0018.8 0z"
private const val KIRO_FANTASMA = "M7.97 16.376c-1.644 3.642 1.86 4.556 4.443 2.424.76 2.39 3.608.607 4.631-1.247 2.251-4.084 1.342-8.249 1.108-9.108-1.6-5.859-9.6-5.869-10.976.03-.323 1.033-.328 2.206-.507 3.423-.09.617-.16 1.009-.393 1.655-.139.373-.323.7-.62 1.257-.458.865-.264 2.53 2.101 1.665l.224-.1h-.01l-.001.001z"
private const val KIRO_OLHOS = "M12.722 10.985c-.656 0-.755-.785-.755-1.252 0-.423.074-.756.218-.97a.61.61 0 01.537-.283c.229 0 .428.095.567.289.159.218.243.55.243.964 0 .785-.303 1.252-.805 1.252h-.005zm2.703 0c-.656 0-.755-.785-.755-1.252 0-.423.074-.756.219-.97a.61.61 0 01.536-.283c.229 0 .428.095.567.289.159.218.243.55.243.964 0 .785-.303 1.252-.805 1.252h-.005z"
private const val GEMINI_FUNDO = "M0 4.391A4.391 4.391 0 014.391 0h15.217A4.391 4.391 0 0124 4.391v15.217A4.391 4.391 0 0119.608 24H4.391A4.391 4.391 0 010 19.608V4.391z"
private const val GEMINI_SIMBOLO = "M19.74 1.444a2.816 2.816 0 012.816 2.816v15.48a2.816 2.816 0 01-2.816 2.816H4.26a2.816 2.816 0 01-2.816-2.816V4.26A2.816 2.816 0 014.26 1.444h15.48zM7.236 8.564l7.752 3.728-7.752 3.727v2.802l9.557-4.596v-3.866L7.236 5.763v2.801z"
private const val ANTIGRAVITY = "M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"

private val cacheIcones = HashMap<String, ImageVector>()

private fun vetor(chave: String, montar: ImageVector.Builder.() -> Unit): ImageVector =
    cacheIcones.getOrPut(chave) {
        ImageVector.Builder(chave, 24.dp, 24.dp, 24f, 24f).apply(montar).build()
    }

private fun ImageVector.Builder.caminho(
    dados: String,
    cor: Brush = SolidColor(Color.Black),
    par: Boolean = false,
) = addPath(
    addPathNodes(dados),
    pathFillType = if (par) PathFillType.EvenOdd else PathFillType.NonZero,
    fill = cor,
)

/** O vetor de cada agente. Os de uma cor só (Codex, OpenCode, Copilot, pi) saem pretos e são tingidos. */
private fun iconeVetorial(chave: String): ImageVector? =
    when (chave) {
        "claude" -> vetor(chave) { caminho(CLAUDE, SolidColor(Color(0xFFD97757))) }
        "codex" -> vetor(chave) { caminho(OPENAI, par = true) }
        "opencode" -> vetor(chave) { caminho(OPENCODE, par = true) }
        "copilot" -> vetor(chave) { caminho(COPILOT, par = true) }
        "pi" -> vetor(chave) { caminho(PI_1, par = true); caminho(PI_2) }
        "kiro" ->
            vetor(chave) {
                caminho(KIRO_CORPO, SolidColor(Color(0xFF9046FF)))
                caminho(KIRO_FANTASMA, SolidColor(Color.White))
                caminho(KIRO_OLHOS, SolidColor(Color.Black))
            }
        "gemini" ->
            vetor(chave) {
                caminho(
                    GEMINI_FUNDO,
                    Brush.linearGradient(
                        0f to Color(0xFFEE4D5D), 0.328f to Color(0xFFB381DD), 0.476f to Color(0xFF207CFE),
                        start = androidx.compose.ui.geometry.Offset(24f, 6.587f),
                        end = androidx.compose.ui.geometry.Offset(0f, 16.494f),
                    ),
                )
                caminho(GEMINI_SIMBOLO, SolidColor(Color(0xFF1E1E2E)), par = true)
            }
        "antigravity" ->
            // O desktop mistura manchas desfocadas dentro do arco; aqui o arco leva o gradiente equivalente.
            vetor(chave) {
                caminho(
                    ANTIGRAVITY,
                    Brush.linearGradient(
                        0f to Color(0xFFFC413D), 0.3f to Color(0xFFFFE432),
                        0.6f to Color(0xFF00B95C), 1f to Color(0xFF3186FF),
                        start = androidx.compose.ui.geometry.Offset(12f, 1f),
                        end = androidx.compose.ui.geometry.Offset(12f, 23f),
                    ),
                )
            }
        else -> null
    }

private val monocromaticos = setOf("codex", "opencode", "copilot", "pi")

/** Ícone do agente (o mesmo do desktop); sem identidade conhecida, um brilho vetorial limpo. */
@Composable
fun IconeAgente(agente: String?, modifier: Modifier = Modifier, tamanho: Dp = 20.dp) {
    val chave = chaveAgente(agente)
    val vetor = chave?.let(::iconeVetorial)
    if (vetor == null) {
        Icon(Icons.Outlined.AutoAwesome, null, modifier.size(tamanho), tint = cores.primary)
        return
    }
    Image(
        rememberVectorPainter(vetor),
        contentDescription = null,
        modifier = modifier.size(tamanho),
        colorFilter = if (chave in monocromaticos) ColorFilter.tint(cores.textPrimary) else null,
    )
}
