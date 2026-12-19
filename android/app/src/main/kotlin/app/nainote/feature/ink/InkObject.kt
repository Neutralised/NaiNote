package app.nainote.feature.ink

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import kotlin.math.sqrt
import app.nainote.feature.reader.PageSpace
import java.util.UUID

/** Local preview objects, ordered by insertion, never by clock or ID. */
internal fun newId(): String {
    val random = UUID.randomUUID()
    val high = (System.currentTimeMillis() shl 16) or 0x7000L or (random.mostSignificantBits and 0xfffL)
    return UUID(high, random.leastSignificantBits).toString()
}

/** Expanded parameters for the preview's solid, linear, round freehand preset.
 * No filtering or taper. These defaults reproduce 0.002..0.007 page widths. */
data class Freehand(val thinning: Float = 5f / 9f) {
    init { require(thinning in -1f..1f) }
    fun diameter(width: Float, pressure: Float) = width * (1 + thinning * (2 * pressure - 1)).coerceIn(.08f, 2f)
}

class Stroke(samples: List<InkPoint>, val objectId: String = newId(), val brush: Freehand = Freehand(),
             val width: Float = .0045f, val color: Int = 0xFF3553CD.toInt()) {
    init { require(width > 0 && width.isFinite()) }
    val points = samples.toList().also { require(it.isNotEmpty()) }
    val pointsBin get() = PointCodec.encode(points)
}

internal fun Canvas.enterPage(space: PageSpace, widthPx: Int) {
    val units = widthPx / space.displayWidth
    translate(space.originX * units, space.originY * units)
    rotate(space.degrees.toFloat())
    scale(units, units)
}

/** Opaque round freehand. Connect normal offsets at the two endpoint radii. */
internal class InkPen {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val strip = Path()

    fun draw(canvas: Canvas, points: List<InkPoint>, brush: Freehand, width: Float, color: Int) {
        val first = points.firstOrNull() ?: return
        paint.color = color
        val base = width.coerceIn(.00001f, 1f)
        canvas.drawCircle(first.x, first.y, brush.diameter(base, first.pressure) / 2, paint)
        for (i in 1 until points.size) {
            val a = points[i - 1]
            val b = points[i]
            val dx = b.x - a.x
            val dy = b.y - a.y
            val length = sqrt(dx * dx + dy * dy)
            if (length == 0f) continue
            val nx = -dy / length
            val ny = dx / length
            val r0 = brush.diameter(base, a.pressure) / 2
            val r1 = brush.diameter(base, b.pressure) / 2
            strip.rewind()
            strip.moveTo(a.x + nx * r0, a.y + ny * r0)
            strip.lineTo(b.x + nx * r1, b.y + ny * r1)
            strip.lineTo(b.x - nx * r1, b.y - ny * r1)
            strip.lineTo(a.x - nx * r0, a.y - ny * r0)
            strip.close()
            canvas.drawPath(strip, paint)
            canvas.drawCircle(b.x, b.y, r1, paint)
        }
    }
}
