package app.nainote.feature.ink

import android.graphics.Color as AndroidColor
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush as Gradient
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke as Ring
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

private fun hsv(rgb: Int) = FloatArray(3).also { AndroidColor.colorToHSV(rgb, it) }
private fun hex(rgb: Int) = "%06X".format(rgb and 0xffffff)
private val spectrum = Gradient.horizontalGradient((0..6).map { Color.hsv(it * 60f, 1f, 1f) })

@Composable
internal fun ColorPicker(initial: Int, cancel: () -> Unit, confirm: (Int) -> Unit) {
    val start = remember { hsv(initial) }
    var hue by rememberSaveable { mutableFloatStateOf(start[0]) }
    var saturation by rememberSaveable { mutableFloatStateOf(start[1]) }
    var brightness by rememberSaveable { mutableFloatStateOf(start[2]) }
    var alpha by rememberSaveable { mutableIntStateOf(AndroidColor.alpha(initial)) }
    var rgb by rememberSaveable { mutableStateOf(hex(initial)) }
    var percent by rememberSaveable { mutableStateOf((alpha * 100f / 255).roundToInt().coerceAtLeast(1).toString()) }
    fun updateOpacity(input: String) {
        percent = input
        input.toIntOrNull()?.takeIf { it in 1..100 }?.let { alpha = (it * 255 + 50) / 100 }
    }
    val validAlpha = percent.toIntOrNull() in 1..100
    val validRgb = rgb.length == 6
    fun updateHex() { rgb = hex(AndroidColor.HSVToColor(floatArrayOf(hue, saturation, brightness))) }
    val value = (alpha shl 24) or (if (validRgb) rgb.toInt(16) else AndroidColor.HSVToColor(
        floatArrayOf(hue, saturation, brightness)) and 0xffffff)
    val opaque = Color(value).copy(alpha = 1f)
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.height(40.dp)) {
            Text("调色板", Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
            Canvas(Modifier.size(64.dp, 26.dp).clip(RoundedCornerShape(7.dp))) {
                checkerboard()
                drawRect(Color(initial), size = Size(center.x, size.height))
                drawRect(Color(value), Offset(center.x, 0f), Size(center.x, size.height))
            }
        }
        Canvas(Modifier.fillMaxWidth().height(152.dp).clip(RoundedCornerShape(10.dp))
            .pick("饱和度与明度") { x, y -> saturation = x; brightness = 1f - y; updateHex() }) {
            drawRect(Gradient.horizontalGradient(listOf(Color.White, Color.hsv(hue, 1f, 1f))))
            drawRect(Gradient.verticalGradient(listOf(Color.Transparent, Color.Black)))
            marker(Offset(size.width * saturation, size.height * (1f - brightness)))
        }
        Spacer(Modifier.height(6.dp))
        ColorTrack("色相", hue / 360f, spectrum) { hue = it * 360f; updateHex() }
        ColorTrack("不透明度", alpha / 255f, Gradient.horizontalGradient(listOf(opaque.copy(alpha = 0f), opaque)), true) {
            updateOpacity((it * 100).roundToInt().coerceAtLeast(1).toString())
        }
        Row(Modifier.fillMaxWidth().padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedTextField(rgb, { input ->
                val text = input.trim().removePrefix("#")
                if (text.length <= 6 && text.all { it in "0123456789abcdefABCDEF" }) {
                    rgb = text.uppercase()
                    if (rgb.length == 6) {
                        val next = hsv(rgb.toInt(16))
                        if (next[1] > 0f) hue = next[0]
                        saturation = next[1]
                        brightness = next[2]
                    }
                }
            }, Modifier.weight(1.3f), label = { Text("Hex") }, prefix = { Text("#") },
                singleLine = true, isError = !validRgb, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Ascii))
            OutlinedTextField(percent, { input ->
                if (input.length <= 3 && input.all { it in '0'..'9' }) {
                    updateOpacity(input)
                }
            }, Modifier.weight(1f), label = { Text(if (validAlpha) "Alpha" else "1–100") }, suffix = { Text("%") },
                singleLine = true, isError = !validAlpha, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
        }
        Row(Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.End) {
            TextButton(cancel) { Text("取消") }
            Spacer(Modifier.width(8.dp))
            Button({ confirm(value) }, enabled = validRgb && validAlpha) { Text("确定") }
        }
    }
}

@Composable
private fun ColorTrack(label: String, position: Float, gradient: Gradient, alpha: Boolean = false, change: (Float) -> Unit) {
    Box(Modifier.fillMaxWidth().height(40.dp).pick(label) { x, _ -> change(x) }, contentAlignment = Alignment.Center) {
        Canvas(Modifier.fillMaxWidth().height(20.dp).clip(RoundedCornerShape(10.dp))) {
            if (alpha) checkerboard()
            drawRect(gradient)
        }
        Canvas(Modifier.fillMaxSize()) { marker(Offset(position * size.width, center.y)) }
    }
}

private fun DrawScope.marker(at: Offset) {
    if (size.isEmpty()) return
    val r = minOf(8.dp.toPx(), size.minDimension / 2f)
    val point = Offset(at.x.coerceIn(r, size.width - r), at.y.coerceIn(r, size.height - r))
    drawCircle(Color(0x88000000), r * .75f, point, style = Ring(4.dp.toPx()))
    drawCircle(Color.White, r * .75f, point, style = Ring(2.dp.toPx()))
}

internal fun DrawScope.checkerboard() {
    drawRect(Color.White)
    val cell = 5.dp.toPx()
    for (y in 0..(size.height / cell).toInt()) for (x in y % 2..(size.width / cell).toInt() step 2) {
        drawRect(Color(0xffcdced1), Offset(x * cell, y * cell), Size(cell, cell))
    }
}

@Composable
private fun Modifier.pick(label: String, change: (Float, Float) -> Unit): Modifier {
    val latest by rememberUpdatedState(change)
    return semantics { contentDescription = label }.pointerInput(Unit) {
        awaitEachGesture {
            var event = awaitFirstDown()
            val id = event.id
            while (event.pressed) {
                val (x, y) = event.position
                if (size.width <= 0 || size.height <= 0 || !x.isFinite() || !y.isFinite()) break
                event.consume()
                latest((x / size.width).coerceIn(0f, 1f), (y / size.height).coerceIn(0f, 1f))
                event = awaitPointerEvent().changes.firstOrNull { it.id == id } ?: break
            }
        }
    }
}
