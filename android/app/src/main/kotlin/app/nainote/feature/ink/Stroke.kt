package app.nainote.feature.ink

import kotlin.math.hypot
import kotlin.math.max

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

enum class Eraser(val label: String) { Whole("整笔擦除"), Partial("局部擦除") }

data class InkTools(val brush: Brush = Brush(), val eraser: Eraser? = null, val eraserDiameterDp: Float = 20f) {
    val erasing get() = eraser != null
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

    companion object {
        fun full(points: List<InkPoint>) = Span(0f, max(1, points.lastIndex).toFloat())
    }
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
    val domain = Span.full(points)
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

    fun hit(from: InkPoint, to: InkPoint, radius: Float) =
        intersections(Sweep(from, to, radius), Eraser.Whole).isNotEmpty()

    fun cuts(from: InkPoint, to: InkPoint, radius: Float) =
        intersections(Sweep(from, to, radius), Eraser.Partial)

    internal fun intersections(sweep: Sweep, mode: Eraser): List<Span> {
        if (!sweep.overlaps(left, top, right, bottom)) return emptyList()
        // Only whole-stroke selection uses the outer edge of the ink for hit testing.
        fun hitRadius(i: Int) = if (mode == Eraser.Whole) radii[i] else 0f
        // A stylus tap may include a second, zero-pressure lift sample at the same position.
        if (points.all { it.x == points.first().x && it.y == points.first().y }) {
            return if (sweep.touches(points.first(), hitRadius(0))) listOf(span) else emptyList()
        }
        val ranges = mutableListOf<Span>()
        for (i in 1 until points.size) {
            val cut = sweep.cut(points[i - 1], points[i], hitRadius(i - 1), hitRadius(i),
                parameter(i - 1), parameter(i), mode) ?: continue
            if (mode == Eraser.Whole) return listOf(span)
            ranges.add(cut)
        }
        if (ranges.isEmpty()) return emptyList()
        return mergeSpans(mergeSpans(ranges).map { Span(clearCap(it.start, -1), clearCap(it.end, 1)) })
    }

    // Clipped endpoints can be fractional. Interior vertices retain the original sample index.
    private fun parameter(i: Int) = when (i) {
        0 -> span.start
        points.lastIndex -> span.end
        else -> (span.start.toInt() + i).toFloat()
    }

    // After a centreline hit, walk outwards until the new round cap fits behind the cut.
    // Distance along the polyline and pen radius are both linear within each segment.
    private fun clearCap(boundary: Float, direction: Int): Float {
        val limit = if (direction < 0) span.start else span.end
        if (boundary == limit) return limit
        var i = boundary.toInt() - span.start.toInt()
        if (direction < 0 && boundary == parameter(i)) i--
        var t = boundary
        var walked = 0f
        while (i in 0 until points.lastIndex) {
            val a = points[i]
            val b = points[i + 1]
            val start = parameter(i)
            val end = parameter(i + 1)
            val next = if (direction < 0) i else i + 1
            val fraction = (t - start) / (end - start)
            val radius = radii[i] + fraction * (radii[i + 1] - radii[i])
            val remaining = radius - walked
            walked += hypot(b.x - a.x, b.y - a.y) * if (direction < 0) fraction else 1f - fraction
            val spare = walked - radii[next]
            if (spare >= 0f) return t + (parameter(next) - t) * (remaining / (remaining + spare))
            t = parameter(next)
            i += direction
        }
        return limit
    }
}
