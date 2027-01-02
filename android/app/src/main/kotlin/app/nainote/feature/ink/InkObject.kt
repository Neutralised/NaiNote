package app.nainote.feature.ink

import android.graphics.BlendMode
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import android.graphics.RectF
import android.os.Build
import androidx.core.graphics.ColorUtils
import app.nainote.feature.reader.PageSpace
import kotlin.math.sqrt

/** Expanded parameters for the preview's solid, linear, round freehand preset.
 * No filtering or taper. These defaults reproduce 0.002..0.007 page widths. */
data class Freehand(val thinning: Float = 5f / 9f, val multiply: Boolean = false) {
    init { require(thinning in -1f..1f) }
    fun diameter(width: Float, pressure: Float) = width * (1 + thinning * (2 * pressure - 1)).coerceIn(.08f, 2f)
}

internal fun Canvas.enterPage(space: PageSpace, widthPx: Int) {
    val units = widthPx / space.displayWidth
    translate(space.originX * units, space.originY * units)
    rotate(space.degrees.toFloat())
    scale(units, units)
}

// PorterDuff MULTIPLY is premultiplied modulation. An opaque source preserves
// the destination alpha while multiplying its RGB by (1 - a) + a * C.
private val modulate = PorterDuffXfermode(PorterDuff.Mode.MULTIPLY)

internal fun Paint.inkBlend(multiply: Boolean) {
    if (Build.VERSION.SDK_INT >= 29) blendMode = if (multiply) BlendMode.MULTIPLY else BlendMode.SRC_OVER
    else xfermode = if (multiply) modulate else null
}

/** The sweep of linearly interpolated disks is the convex hull of the endpoint disks. */
internal class InkPen {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val modulation by lazy { Paint(Paint.ANTI_ALIAS_FLAG).apply { xfermode = modulate } }
    private val strip = Path()

    // A single nonzero-winding fill blends translucent ink once, even across erased parts.
    private val outline by lazy { Path() }

    fun preview(canvas: Canvas, points: List<InkPoint>, tools: InkTools, color: Int, start: Int = 0, mask: Boolean = false) {
        if (points.size <= start) return
        paintStroke(canvas, color, tools.brush.multiply && !mask) { path ->
            draw(canvas, points, path, start, null) { tools.tip.diameter(tools.width, points[it].pressure) / 2 }
        }
    }

    fun draw(
        canvas: Canvas,
        stroke: Stroke,
        clip: RectF? = null,
        underlay: Canvas? = null,
        partFilter: ((Int) -> Boolean)? = null,
    ) = paintStroke(canvas, stroke.color, stroke.brush.multiply, underlay) { path ->
        stroke.visible.forEachIndexed { index, part ->
            if (partFilter != null && !partFilter(index)) return@forEachIndexed
            if (clip == null || clip.intersects(part.left, part.top, part.right, part.bottom)) {
                draw(canvas, part.points, path, 0, clip, part::radius)
            }
        }
    }

    private inline fun paintStroke(canvas: Canvas, color: Int, multiply: Boolean,
                                   underlay: Canvas? = null, build: (Path?) -> Unit) {
        if (Color.alpha(color) == 0) return
        paint.inkBlend(multiply)
        paint.color = color
        if (!multiply && paint.alpha == 255) return build(null)
        outline.rewind()
        build(outline)
        if (multiply) {
            // On API 26–28 the page multiplier is stored against white.
            val coefficient = ColorUtils.compositeColors(color, Color.WHITE)
            if (underlay != null) {
                modulation.color = coefficient
                underlay.drawPath(outline, modulation)
            }
            paint.color = if (Build.VERSION.SDK_INT >= 29) color else coefficient
        }
        canvas.drawPath(outline, paint)
    }

    private fun disk(canvas: Canvas, path: Path?, point: InkPoint, radius: Float) {
        if (path == null) canvas.drawCircle(point.x, point.y, radius, paint)
        else path.addCircle(point.x, point.y, radius, Path.Direction.CCW)
    }

    private inline fun draw(canvas: Canvas, points: List<InkPoint>, path: Path?, start: Int, clip: RectF?, radius: (Int) -> Float) {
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
