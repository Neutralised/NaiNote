package app.nainote.feature.ink

import kotlin.math.max
import kotlin.math.min

enum class InkColor(val label: String, val argb: Int) {
    Black("墨黑", 0xFF242B38.toInt()), Blue("靛蓝", 0xFF3553CD.toInt()),
    Red("朱红", 0xFFCE3843.toInt()), Green("松绿", 0xFF007665.toInt())
}

data class Brush(val color: InkColor = InkColor.Blue, val width: Float = 1f) {
    init { require(width in WIDTHS) }
    val baseWidth = width * .0045f
    val preset = Freehand()
    fun diameter(pressure: Float) = preset.diameter(baseWidth, pressure)

    companion object { val WIDTHS = .25f..4f }
}

data class InkTools(val brush: Brush = Brush(), val erasing: Boolean = false, val eraserDiameterDp: Float = 20f) {
    init { require(eraserDiameterDp in DIAMETERS) }

    companion object { val DIAMETERS = 4f..64f }
}

data class Transform(val scale: Float = 1f, val angle: Float = 0f, val tx: Float = 0f, val ty: Float = 0f) {
    init { require(scale > 0 && scale.isFinite() && angle.isFinite() && tx.isFinite() && ty.isFinite()) }
    private val c = kotlin.math.cos(angle) * scale
    private val s = kotlin.math.sin(angle) * scale
    fun apply(p: InkPoint) = InkPoint(c * p.x - s * p.y + tx, s * p.x + c * p.y + ty, p.pressure)
}

data class Span(val start: Float, val end: Float) {
    init { require(start >= 0 && start < end && end.isFinite()) }
}

private fun mergeSpans(spans: List<Span>): List<Span> {
    val merged = mutableListOf<Span>()
    for (span in spans.sortedBy { it.start }) {
        val last = merged.lastOrNull()
        if (last == null || last.end < span.start) merged.add(span)
        else merged[merged.lastIndex] = Span(last.start, max(last.end, span.end))
    }
    return merged
}

/** Immutable document projection. A mask affects visibility, never the source samples or list order. */
class Stroke(samples: List<InkPoint>, val objectId: String = newId(), val brush: Freehand = Freehand(),
             val width: Float = .0045f, val color: Int = 0xFF3553CD.toInt(), val transform: Transform = Transform(),
             erasedSpans: Map<String, List<Span>> = emptyMap()) {
    val points = samples.toList()
    val pointsBin get() = PointCodec.encode(points)
    val pageWidth = (width * transform.scale).coerceIn(.00001f, 1f)
    val domain = Span(0f, max(1, points.lastIndex).toFloat())
    val erasedSpans = erasedSpans.mapValues { mergeSpans(it.value) }
    val visible: List<VisiblePart>

    init {
        require(points.isNotEmpty() && objectId.isNotBlank() && width.isFinite() && width > 0)
        require(this.erasedSpans.all { (id, ranges) -> id.isNotBlank() && ranges.all { it.end <= domain.end } })
        visible = buildList {
            var start = 0f
            for (gap in mergeSpans(this@Stroke.erasedSpans.values.flatten())) {
                if (start < gap.start) add(part(Span(start, gap.start)))
                start = gap.end
            }
            if (start < domain.end) add(part(Span(start, domain.end)))
        }
    }

    private fun part(span: Span): VisiblePart {
        fun at(t: Float): InkPoint {
            val i = t.toInt().coerceAtMost(points.lastIndex)
            val a = points[i]
            if (t == i.toFloat() || i == points.lastIndex) return a
            val b = points[i + 1]
            fun mix(x: Float, y: Float) = x + (y - x) * (t - i)
            return InkPoint(mix(a.x, b.x), mix(a.y, b.y), mix(a.pressure, b.pressure))
        }
        val path = buildList {
            add(transform.apply(at(span.start)))
            for (i in span.start.toInt() + 1 until kotlin.math.ceil(span.end).toInt()) add(transform.apply(points[i]))
            if (points.size > 1) add(transform.apply(at(span.end)))
        }
        return VisiblePart(span, path, brush, pageWidth)
    }

    fun erase(id: String, spans: List<Span>) = Stroke(points, objectId, brush, width, color, transform,
        erasedSpans + (id to (erasedSpans[id].orEmpty() + spans)))

    fun restore(id: String) = Stroke(points, objectId, brush, width, color, transform, erasedSpans - id)
}

/** The renderer and the eraser use the same transformed, clipped centreline. */
class VisiblePart internal constructor(val span: Span, val points: List<InkPoint>, brush: Freehand, width: Float) {
    private val radii = FloatArray(points.size) { brush.diameter(width, points[it].pressure) / 2 }
    private val pad = radii.max()
    val left = points.minOf { it.x } - pad
    val right = points.maxOf { it.x } + pad
    val top = points.minOf { it.y } - pad
    val bottom = points.maxOf { it.y } + pad

    fun hit(from: InkPoint, to: InkPoint, radius: Float): Boolean {
        require(radius.isFinite() && radius >= 0f)
        if (max(from.x, to.x) + radius < left || min(from.x, to.x) - radius > right ||
            max(from.y, to.y) + radius < top || min(from.y, to.y) - radius > bottom) return false
        val ex = to.x - from.x
        val ey = to.y - from.y
        val length = ex * ex + ey * ey
        fun touches(p: InkPoint, reach: Float): Boolean {
            val dx = p.x - from.x
            val dy = p.y - from.y
            val t = if (length == 0f) 0f else ((dx * ex + dy * ey) / length).coerceIn(0f, 1f)
            val x = dx - ex * t
            val y = dy - ey * t
            return x * x + y * y <= reach * reach
        }
        if (touches(points.first(), radius + radii.first())) return true
        for (i in 1 until points.size) {
            val a = points[i - 1]
            val b = points[i]
            val dx = b.x - a.x
            val dy = b.y - a.y
            if (dx == 0f && dy == 0f) continue
            val reach = radius + radii[i - 1]
            if (touches(a, reach) || touches(b, radius + radii[i])) return true
            val det = ex * dy - ey * dx
            if (det != 0f) {
                val t = ((a.x - from.x) * dy - (a.y - from.y) * dx) / det
                val u = ((a.x - from.x) * ey - (a.y - from.y) * ex) / det
                if (t in 0f..1f && u in 0f..1f) return true
            }
            // Minimise squared distance minus squared interpolated reach at each sweep endpoint.
            val dr = radii[i] - radii[i - 1]
            val quadratic = dx * dx + dy * dy - dr * dr
            if (quadratic <= 0f) continue
            fun tip(p: InkPoint): Boolean {
                val x = p.x - a.x
                val y = p.y - a.y
                val t = ((x * dx + y * dy + reach * dr) / quadratic).coerceIn(0f, 1f)
                val rx = x - t * dx
                val ry = y - t * dy
                val r = reach + t * dr
                return rx * rx + ry * ry <= r * r
            }
            if (tip(from) || tip(to)) return true
        }
        return false
    }
}
