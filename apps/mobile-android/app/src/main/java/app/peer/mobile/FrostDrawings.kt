package app.peer.mobile

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.unit.dp

enum class Glyph { Down, Forward, Send, Work, Qr, Back, Codex, Terminal, Peer }

@Composable
fun FrostIcon(glyph: Glyph, modifier: Modifier = Modifier, ink: Color = frost.ink) {
    Canvas(modifier) {
        scale(size.width / 24f, size.height / 24f, Offset.Zero) {
            fun path(vararg coordinates: Float) {
                val outline = Path().apply {
                    moveTo(coordinates[0], coordinates[1])
                    for (i in 2 until coordinates.size step 2) lineTo(coordinates[i], coordinates[i + 1])
                }
                drawPath(outline, ink, style = Stroke(1.8f, cap = StrokeCap.Round))
            }
            when (glyph) {
                Glyph.Down -> path(5f, 9f, 12f, 16f, 19f, 9f)
                Glyph.Forward -> { path(4f, 12f, 20f, 12f); path(13f, 5f, 20f, 12f, 13f, 19f) }
                Glyph.Back -> { path(20f, 12f, 4f, 12f); path(11f, 5f, 4f, 12f, 11f, 19f) }
                Glyph.Send -> { path(12f, 20f, 12f, 4f); path(5f, 11f, 12f, 4f, 19f, 11f) }
                Glyph.Work -> {
                    drawRoundRect(ink, Offset(3f, 4f), Size(18f, 16f), CornerRadius(2f), style = Stroke(1.5f))
                    path(3f, 9f, 21f, 9f); path(8f, 9f, 8f, 20f)
                }
                Glyph.Qr -> {
                    listOf(Offset(3f, 3f), Offset(14f, 3f), Offset(3f, 14f)).forEach {
                        drawRect(ink, it, Size(7f, 7f), style = Stroke(1.6f))
                    }
                    path(14f, 14f, 14f, 21f, 21f, 21f, 21f, 17f, 17f, 17f)
                    path(17f, 13f, 21f, 13f)
                }
                Glyph.Codex -> {
                    val shape = Path().apply {
                        moveTo(12f, 3f); lineTo(20f, 7f); lineTo(20f, 17f)
                        lineTo(12f, 21f); lineTo(4f, 17f); lineTo(4f, 7f); close()
                    }
                    drawPath(shape, ink, style = Stroke(1.6f))
                    path(9f, 9f, 12f, 12f, 9f, 15f); path(14f, 15f, 17f, 15f)
                }
                Glyph.Terminal -> { path(4f, 6f, 11f, 12f, 4f, 18f); path(13f, 18f, 21f, 18f) }
                Glyph.Peer -> path(3f, 12f, 10f, 18f, 21f, 6f)
            }
        }
    }
}

private val catColors = mapOf(
    Coat.Pearl to listOf(0xff2c3347, 0xffe8eaef, 0xfff2f3f6),
    Coat.Ginger to listOf(0xff3a2c24, 0xffe59c5b, 0xfff3b679),
    Coat.Mint to listOf(0xff233834, 0xff8ac4b3, 0xffb7dfd2),
    Coat.Slate to listOf(0xff293746, 0xff92b4d4, 0xffbecfe0),
    Coat.Cream to listOf(0xff4b372b, 0xffeab990, 0xfff4dfc1),
    Coat.Smoke to listOf(0xff29282d, 0xffa198a7, 0xffc9c0ce),
    Coat.Calico to listOf(0xff423436, 0xffc48363, 0xfff4ddc0),
    Coat.Tuxedo to listOf(0xff25292d, 0xff747e87, 0xffd5dae0),
)

@Composable
fun BotAvatar(cat: Cat, modifier: Modifier = Modifier.size(42.dp), badge: Boolean = true) {
    Box(modifier) {
        Canvas(Modifier.fillMaxSize()) {
            val colors = catColors.getValue(cat.coat).map { Color(it) }
            val ink = Color(0xff23262e)
            scale(size.width / 64f, size.height / 64f, Offset.Zero) {
                drawRoundRect(colors[0], Offset(4f, 4f), Size(56f, 56f), CornerRadius(16f))
                rotate(-19f, Offset(32f, 36f)) {
                    drawPath(Path().apply {
                        moveTo(18f, 30f); lineTo(15f, 16f); lineTo(27f, 23f); close()
                        moveTo(46f, 30f); lineTo(49f, 16f); lineTo(37f, 23f); close()
                    }, colors[1])
                    drawOval(colors[2], Offset(15f, 21f), Size(34f, 30f))
                    if (cat.coat == Coat.Calico) drawOval(colors[1], Offset(34f, 24f), Size(12f, 10f))
                    drawCircle(ink, 2.3f, Offset(26f, 34f))
                    drawCircle(ink, 2.3f, Offset(38f, 34f))
                    drawPath(Path().apply {
                        moveTo(30f, 38.5f); quadraticTo(32f, 40.5f, 34f, 38.5f)
                    }, ink, style = Stroke(1.6f, cap = StrokeCap.Round))
                    accessory(cat.accessory, ink, colors[1])
                }
            }
        }
        if (badge && cat.executor != Executor.Peer) {
            val glyph = if (cat.executor == Executor.Codex) Glyph.Codex else Glyph.Terminal
            Box(
                Modifier.align(Alignment.BottomEnd).size(16.dp).background(frost.paper, RoundedCornerShape(5.dp)),
                contentAlignment = Alignment.Center,
            ) { FrostIcon(glyph, Modifier.size(12.dp)) }
        }
    }
}

private fun DrawScope.accessory(accessory: Accessory, ink: Color, accent: Color) {
    when (accessory) {
        Accessory.None -> Unit
        Accessory.Glasses -> {
            drawCircle(ink, 4.8f, Offset(26f, 34f), style = Stroke(1.3f))
            drawCircle(ink, 4.8f, Offset(38f, 34f), style = Stroke(1.3f))
            drawLine(ink, Offset(31f, 34f), Offset(33f, 34f), 1.3f)
        }
        Accessory.Cap -> drawRoundRect(ink, Offset(21f, 18f), Size(24f, 7f), CornerRadius(3f))
        Accessory.Bow -> drawPath(Path().apply {
            moveTo(22f, 45f); lineTo(32f, 48f); lineTo(42f, 45f)
            lineTo(42f, 52f); lineTo(32f, 49f); lineTo(22f, 52f); close()
        }, accent)
        Accessory.Bandana -> drawPath(Path().apply {
            moveTo(22f, 45f); lineTo(43f, 45f); lineTo(33f, 53f); close()
        }, accent)
    }
}

@Composable
fun CatStack(cats: List<Cat>) {
    Box(Modifier.width(52.dp).height(24.dp)) {
        cats.take(3).forEachIndexed { index, cat ->
            BotAvatar(cat, Modifier.offset(x = (index * 14).dp).size(24.dp), badge = false)
        }
    }
}
