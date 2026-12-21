package app.nainote.feature.ink

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import kotlin.math.sqrt
import app.nainote.feature.reader.PageSpace

/** Expanded parameters for the preview's solid, linear, round freehand preset.
 * No filtering or taper. These defaults reproduce 0.002..0.007 page widths. */
data class Freehand(val thinning: Float = 5f / 9f) {
    init { require(thinning in -1f..1f) }
    fun diameter(width: Float, pressure: Float) = width * (1 + thinning * (2 * pressure - 1)).coerceIn(.08f, 2f)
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

    fun preview(canvas: Canvas, points: List<InkPoint>, brush: Brush) =
        draw(canvas, points, brush.color.argb) { brush.diameter(points[it].pressure) / 2 }

    fun draw(canvas: Canvas, part: VisiblePart, color: Int) = draw(canvas, part.points, color, part::radius)

    private inline fun draw(canvas: Canvas, points: List<InkPoint>, color: Int, radius: (Int) -> Float) {
        val first = points.firstOrNull() ?: return
        paint.color = color
        var previousRadius = radius(0)
        canvas.drawCircle(first.x, first.y, previousRadius, paint)
        for (i in 1 until points.size) {
            val a = points[i - 1]
            val b = points[i]
            val dx = b.x - a.x
            val dy = b.y - a.y
            val length = sqrt(dx * dx + dy * dy)
            val r0 = previousRadius
            val r1 = radius(i)
            previousRadius = r1
            if (length == 0f) {
                // A stationary pen can deposit more ink as pressure increases.
                if (r1 > r0) canvas.drawCircle(b.x, b.y, r1, paint)
                continue
            }
            val nx = -dy / length
            val ny = dx / length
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
