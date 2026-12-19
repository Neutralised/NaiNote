package app.nainote.feature.reader

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.isFinite
import androidx.compose.ui.geometry.isSpecified
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.IntSize
import kotlin.math.abs

/** Translation is a fraction of the unscaled page, so resizing keeps the same content in view. */
class PageZoom(scale: Float = 1f, x: Float = 0f, y: Float = 0f) {
    init { require(valid(scale, x, y)) }

    var scale by mutableFloatStateOf(scale)
        private set
    var x by mutableFloatStateOf(x)
        private set
    var y by mutableFloatStateOf(y)
        private set

    fun reset() {
        scale = 1f
        x = 0f
        y = 0f
    }

    fun transform(focus: Offset, pan: Offset, factor: Float, size: IntSize) {
        if (size.width <= 0 || size.height <= 0 || !factor.isFinite() || factor <= 0) return
        if (!focus.isSpecified || !pan.isSpecified || !focus.isFinite || !pan.isFinite) return
        val next = (scale * factor).coerceIn(1f, 4f)
        val change = next / scale
        fun shift(old: Float, center: Float, movement: Float, extent: Int) =
            (old * change + (center * (1 - change) + movement) / extent).coerceIn(1 - next, 0f)
        x = shift(x, focus.x, pan.x, size.width)
        y = shift(y, focus.y, pan.y, size.height)
        scale = next
    }

    companion object {
        private fun valid(scale: Float, x: Float, y: Float) =
            scale in 1f..4f && x in (1f - scale)..0f && y in (1f - scale)..0f

        val Saver = listSaver<PageZoom, Float>(
            save = { listOf(it.scale, it.x, it.y) },
            restore = {
                if (it.size == 3 && valid(it[0], it[1], it[2])) PageZoom(it[0], it[1], it[2]) else null
            }
        )
    }
}

fun Modifier.pageGestures(zoom: PageZoom, onTap: (Float, Float) -> Unit = { _, _ -> }) = clipToBounds().pointerInput(zoom) {
    awaitEachGesture {
        var captured = false
        var delegated = false
        var travel = Offset.Zero
        var pen = false
        var start: Offset? = null
        var tap = true
        do {
            val event = awaitPointerEvent(PointerEventPass.Initial)
            val contacts = event.changes.filter { it.pressed }
            if (contacts.any { it.type != PointerType.Touch }) pen = true
            val finger = event.changes.singleOrNull()
            if (finger == null || finger.type != PointerType.Touch || finger.isConsumed) tap = false
            if (tap && finger != null) {
                val origin = start ?: finger.position.also { start = it }
                if ((finger.position - origin).getDistance() > viewConfiguration.touchSlop) tap = false
                if (tap && finger.previousPressed && !finger.pressed && !captured && !delegated) {
                    onTap((finger.position.x / size.width - zoom.x) / zoom.scale,
                        (finger.position.y / size.height - zoom.y) / zoom.scale)
                }
            }
            if (pen || contacts.isEmpty() || delegated) continue
            var pan = event.calculatePan()
            val focus = event.calculateCentroid(useCurrent = false)
            val multi = contacts.size >= 2
            if (!multi && !captured && zoom.scale > 1f) {
                travel += pan
                if (travel.getDistance() <= viewConfiguration.touchSlop) continue
                pan = travel
                val verticalRoom = if (pan.y > 0) zoom.y < 0 else zoom.y > 1 - zoom.scale
                captured = abs(pan.x) > abs(pan.y) || verticalRoom
                delegated = !captured
            }
            if (multi) captured = true
            if (captured) {
                if (focus != Offset.Unspecified) zoom.transform(focus, pan, event.calculateZoom(), size)
                event.changes.forEach { it.consume() }
            }
        } while (contacts.isNotEmpty())
    }
}

internal fun PageZoom.window() = PdfWindow(scale, x, y)

internal fun Modifier.pageTransform(viewport: PageZoom, crop: PdfWindow?, base: Boolean) = drawWithContent {
    val current = viewport.window()
    if (base && current == crop) return@drawWithContent
    val zoom = if (base) current else current.relativeTo(requireNotNull(crop))
    withTransform({
        translate(zoom.x * size.width, zoom.y * size.height)
        scale(zoom.scale, zoom.scale, Offset.Zero)
    }) { this@drawWithContent.drawContent() }
}
