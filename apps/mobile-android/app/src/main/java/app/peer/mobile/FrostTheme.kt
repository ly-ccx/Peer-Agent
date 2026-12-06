package app.peer.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

data class FrostPalette(
    val paper: Color, val sunken: Color, val hover: Color, val hair: Color, val ink: Color,
    val soft: Color, val muted: Color, val keycap: Color, val keycapInk: Color, val ok: Color,
    val warning: Color, val warningWash: Color, val danger: Color, val dangerWash: Color,
    val diffAdd: Color, val diffDel: Color, val stop: Color,
)
val Paper = FrostPalette(
    Color(0xfffafafb), Color(0xffefeff2), Color(0xffeeeeef), Color(0xffe5e5e8),
    Color(0xff1a1b1e), Color(0xff555a65), Color(0xff5b616c), Color(0xff1c1d21), Color(0xfffafafb),
    Color(0xff1f8a4c), Color(0xffb87414), Color(0xfff5ede4), Color(0xffa52f33), Color(0xfff4e7e7),
    Color(0xffd8e4de), Color(0xffeadbdc), Color(0xffa52f33),
)
val Obsidian = FrostPalette(
    Color(0xff18181c), Color(0xff222226), Color(0xff26262a), Color(0xff303035),
    Color(0xfff2f3f5), Color(0xffa6aab4), Color(0xff989eaa), Color(0xfff2f3f5), Color(0xff141518),
    Color(0xff50c878), Color(0xffe5a93c), Color(0xff302a22), Color(0xfff08080), Color(0xff302125),
    Color(0xff25392e), Color(0xff412b2e), Color(0xffa52f33),
)
private val LocalFrost = staticCompositionLocalOf { Paper }
val frost: FrostPalette @Composable get() = LocalFrost.current

@Composable
fun FrostTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    val palette = if (dark) Obsidian else Paper
    val scheme = (if (dark) darkColorScheme() else lightColorScheme()).copy(
        primary = palette.keycap, onPrimary = palette.keycapInk, background = palette.paper,
        surface = palette.paper, onBackground = palette.ink, onSurface = palette.ink,
        surfaceContainer = palette.sunken, onSurfaceVariant = palette.soft, outline = palette.muted,
        error = palette.danger, scrim = Color.Black,
    )
    CompositionLocalProvider(LocalFrost provides palette) {
        MaterialTheme(colorScheme = scheme) { Surface(color = palette.paper, content = content) }
    }
}

fun contrast(a: Color, b: Color): Float {
    val light = maxOf(a.luminance(), b.luminance())
    val dark = minOf(a.luminance(), b.luminance())
    return (light + .05f) / (dark + .05f)
}

@Composable
fun Ink(
    text: String, size: Int = 13, color: Color = frost.ink, weight: FontWeight = FontWeight.Normal,
    modifier: Modifier = Modifier, mono: Boolean = false, lines: Int = Int.MAX_VALUE,
) = Text(
    text, modifier, color = color, fontSize = size.sp, fontWeight = weight,
    lineHeight = (size * 1.38).sp, fontFamily = if (mono) FontFamily.Monospace else FontFamily.Default,
    maxLines = lines, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
)

@Composable
fun Hair() = HorizontalDivider(thickness = .5.dp, color = frost.hair)

@Composable
fun Dot(color: Color) = Box(Modifier.size(9.dp).background(color, RoundedCornerShape(50)))

@Composable
fun Keycap(
    label: String, modifier: Modifier = Modifier, primary: Boolean = false, enabled: Boolean = true,
    background: Color = if (primary) frost.keycap else frost.sunken,
    ink: Color = if (primary) frost.keycapInk else frost.ink,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(8.dp)
    Box(
        modifier.defaultMinSize(minWidth = 48.dp, minHeight = 48.dp).clip(shape)
            .background(background).clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 5.dp),
        contentAlignment = Alignment.Center,
    ) { Ink(label, 12, if (enabled) ink else frost.muted, FontWeight.SemiBold) }
}

@Composable
fun Header(
    title: String, subtitle: String? = null, action: @Composable RowScope.() -> Unit = {},
) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).padding(end = 6.dp)) {
            Ink(title, 16, weight = FontWeight.SemiBold)
            subtitle?.let { Ink(it, 11, frost.soft) }
        }
        action()
    }
    Hair()
}

@Composable
fun Chip(
    label: String, enabled: Boolean = true, dot: Color? = null, icon: Glyph? = null, onClick: () -> Unit,
) {
    Box(
        Modifier.heightIn(min = 48.dp).clip(RoundedCornerShape(8.dp)).clickable(
            interactionSource = remember { MutableInteractionSource() }, indication = null,
            enabled = enabled, role = Role.Button, onClick = onClick,
        ), contentAlignment = Alignment.Center,
    ) {
        Row(
            Modifier.background(frost.sunken, RoundedCornerShape(8.dp)).padding(horizontal = 9.dp, vertical = 5.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            dot?.let { Dot(it) }
            Ink(label, 12, if (enabled) frost.ink else frost.muted, FontWeight.Medium)
            icon?.let { FrostIcon(it, Modifier.size(13.dp)) }
        }
    }
}
