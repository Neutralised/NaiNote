package app.nainote.feature.ink

import android.graphics.RectF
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

/** The sweep of linearly interpolated disks is the convex hull of the endpoint disks. */
internal class InkPen {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val strip = Path()

    // A single nonzero-winding fill blends translucent ink once, even across erased parts.
    private val outline by lazy { Path() }

    // The same core tip projection as the web canvas, grouped for single-alpha fills.
    fun drawTips(canvas: Canvas, paths: List<List<Tip>>, color: Int) = paintStroke(canvas, color) { path ->
        for (points in paths) if (points.isNotEmpty()) {
            draw(canvas, points, path, 0, null) { points[it].radius }
        }
    }

    data class Tip(override val x: Float, override val y: Float, val radius: Float) : Position

    fun preview(canvas: Canvas, points: List<InkPoint>, brush: Brush, color: Int, start: Int = 0) {
        if (points.size <= start) return
        paintStroke(canvas, color) { path ->
            draw(canvas, points, path, start, null) { brush.diameter(points[it].pressure) / 2 }
        }
    }

    fun draw(canvas: Canvas, stroke: Stroke, clip: RectF? = null) = paintStroke(canvas, stroke.color) { path ->
        for (part in stroke.visible) {
            if (clip == null || clip.intersects(part.left, part.top, part.right, part.bottom)) {
                draw(canvas, part.points, path, 0, clip, part::radius)
            }
        }
    }

    private inline fun paintStroke(canvas: Canvas, color: Int, build: (Path?) -> Unit) {
        paint.color = color
        if (paint.alpha == 255) return build(null)
        if (paint.alpha == 0) return
        outline.rewind()
        build(outline)
        canvas.drawPath(outline, paint)
    }

    private fun disk(canvas: Canvas, path: Path?, point: Position, radius: Float) {
        if (path == null) canvas.drawCircle(point.x, point.y, radius, paint)
        else path.addCircle(point.x, point.y, radius, Path.Direction.CCW)
    }

    private inline fun draw(canvas: Canvas, points: List<Position>, path: Path?, start: Int, clip: RectF?, radius: (Int) -> Float) {
        val next = maxOf(1, start)
        var previousRadius = radius(next - 1)
        val first = points.first()
        if (start == 0 && (clip == null || clip.intersects(first.x - previousRadius, first.y - previousRadius,
                first.x + previousRadius, first.y + previousRadius))) disk(canvas, path, first, previousRadius)
        for (i in next until points.size) {
            val a = points[i - 1]
            val b = points[i]
            val dx = b.x - a.x
            val dy = b.y - a.y
            val distance2 = dx * dx + dy * dy
            val r0 = previousRadius
            val r1 = radius(i)
            previousRadius = r1
            // The swept tip lies inside the convex hull of the two endpoint disks.
            if (clip != null && (a.x + r0 < clip.left && b.x + r1 < clip.left ||
                    a.x - r0 > clip.right && b.x - r1 > clip.right ||
                    a.y + r0 < clip.top && b.y + r1 < clip.top ||
                    a.y - r0 > clip.bottom && b.y - r1 > clip.bottom)) continue
            val dr = r0 - r1
            if (distance2 <= dr * dr) {
                // Containment includes stationary pressure changes. The start disk is already drawn.
                if (r1 > r0) disk(canvas, path, b, r1)
                continue
            }
            // A common tangent's unit normal n satisfies n · (b - a) = r0 - r1.
            // Resolve both normals along the edge and its perpendicular, without angles.
            val along = dr / distance2
            val across = sqrt(distance2 - dr * dr) / distance2
            val x1 = dx * along - dy * across
            val y1 = dy * along + dx * across
            val x2 = dx * along + dy * across
            val y2 = dy * along - dx * across
            val segment = path ?: strip.apply { rewind() }
            segment.moveTo(a.x + x1 * r0, a.y + y1 * r0)
            segment.lineTo(b.x + x1 * r1, b.y + y1 * r1)
            segment.lineTo(b.x + x2 * r1, b.y + y2 * r1)
            segment.lineTo(a.x + x2 * r0, a.y + y2 * r0)
            segment.close()
            if (path == null) canvas.drawPath(strip, paint)
            disk(canvas, path, b, r1)
        }
    }
}
