package app.nainote.feature.ink

import android.graphics.RectF
import app.nainote.core.InkRange
import kotlin.math.ceil
import kotlin.math.max

enum class ColorSlot(val label: String, val argb: Int) {
    Black("墨黑", 0xFF242B38.toInt()), Blue("靛蓝", 0xFF3553CD.toInt()),
    Red("朱红", 0xFFCE3843.toInt()), Green("松绿", 0xFF007665.toInt()),
    Orange("橙黄", 0xFFF58B19.toInt()), Purple("紫罗兰", 0xFF8047CA.toInt())
}

enum class BrushPresetId(val label: String) {
    Pressure("压感笔"),
    Ballpoint("圆珠笔"),
    Highlighter("荧光笔")
}

enum class EraseFilter(val label: String) {
    All("全部"),
    NormalOnly("仅普通"),
    MultiplyOnly("仅正片叠底")
}

data class Brush(
    val slot: ColorSlot? = ColorSlot.Blue,
    val width: Float = 1f,
    val pressure: Boolean = true,
    val multiply: Boolean = false,
) {
    init { require(width in WIDTHS) }
    val baseWidth = width * BASE_WIDTH
    val preset = Freehand(thinning = if (pressure) 5f / 9f else 0f, multiply = multiply)
    fun diameter(pressure: Float) = preset.diameter(baseWidth, pressure)
    internal fun color(palette: InkPalette) = slot?.let { palette[it] } ?: 0x80FFEB3B.toInt()

    companion object {
        const val BASE_WIDTH = .0045f
        val WIDTHS = .25f..8f
        fun defaultFor(id: BrushPresetId) = when (id) {
            BrushPresetId.Pressure -> Brush()
            BrushPresetId.Ballpoint -> Brush(slot = ColorSlot.Black, pressure = false)
            BrushPresetId.Highlighter -> Brush(null, .025f / BASE_WIDTH, pressure = false, multiply = true)
        }
    }
}

enum class Eraser(val label: String) { Whole("整笔擦除"), Partial("局部擦除") }

data class InkTools(
    val activePreset: BrushPresetId = BrushPresetId.Pressure,
    val presets: Map<BrushPresetId, Brush> = BrushPresetId.entries.associateWith(Brush::defaultFor),
    val eraser: Eraser? = null,
    val lasso: Boolean = false,
    val eraserDiameterDp: Float = 20f,
    val eraseFilter: EraseFilter = EraseFilter.All,
) {
    val brush: Brush get() = presets.getValue(activePreset)
    internal val tip get() = brush.preset
    internal val width get() = brush.baseWidth
    val erasing get() = eraser != null
    val activeBrush get() = !erasing && !lasso
    init { require(eraserDiameterDp in DIAMETERS) }

    companion object { val DIAMETERS = 4f..64f }
}

internal fun clampTranslation(bounds: RectF, pageHeight: Float, dx: Float, dy: Float): Pair<Float, Float> {
    val loX = minOf(-bounds.left, 1f - bounds.right)
    val hiX = maxOf(-bounds.left, 1f - bounds.right)
    val loY = minOf(-bounds.top, pageHeight - bounds.bottom)
    val hiY = maxOf(-bounds.top, pageHeight - bounds.bottom)
    return dx.coerceIn(loX, hiX) to dy.coerceIn(loY, hiY)
}

/** Read-only drawing data. The core owns masks and returns the visible ranges.
 * Pending pen input can be drawn immediately, before its canonical ID arrives. */
class Stroke private constructor(val points: List<InkPoint>, val brush: Freehand, val width: Float,
                                 val color: Int, objectId: String?, ranges: List<InkRange>,
                                 previous: List<VisiblePart> = emptyList()) {
    constructor(samples: List<InkPoint>, objectId: String? = null, brush: Freehand = Freehand(),
                width: Float = .0045f, color: Int = 0xFF3553CD.toInt(),
                ranges: List<InkRange> = listOf(InkRange(0.0, max(1, samples.lastIndex).toDouble()))) :
        this(samples.toList(), brush, width, color, objectId, ranges)

    init { require(points.isNotEmpty() && width.isFinite() && width > 0) }

    // Only the main-thread ID binding changes. The drawing data stays immutable.
    var objectId = objectId
        internal set
    val pointsBin get() = PointCodec.encode(points)
    val visible: List<VisiblePart>
    init {
        // Core projections are ordered and disjoint. Unchanged slices share immutable geometry.
        var cursor = 0
        visible = ranges.map { span ->
            while (cursor < previous.size && previous[cursor].span.start < span.start) cursor++
            val old = previous.getOrNull(cursor)
            if (old != null && old.span == span) old else VisiblePart(span, path(span), points, brush, width)
        }
    }

    internal fun projected(ranges: List<InkRange>) = Stroke(points, brush, width, color, objectId, ranges, visible)

    internal fun withPoints(newPoints: List<InkPoint>, ranges: List<InkRange>) =
        Stroke(newPoints, brush, width, color, objectId, ranges)

    internal fun bounds(out: RectF) {
        for (part in visible) out.union(part.left, part.top, part.right, part.bottom)
    }

    // Merge visibility boundaries solely for raster invalidation. Between consecutive
    // unmatched boundaries the before/after pixels can differ, including both caps.
    internal fun damage(next: Stroke, out: RectF) {
        fun edge(parts: List<VisiblePart>, i: Int): Double {
            val span = parts.getOrNull(i / 2)?.span ?: return Double.POSITIVE_INFINITY
            return if (i % 2 == 0) span.start else span.end
        }
        val pad = width.coerceIn(.00001f, 1f) // maximum radius at 2x pressure gain
        fun include(p: InkPoint) = out.union(p.x - pad, p.y - pad, p.x + pad, p.y + pad)
        var i = 0
        var j = 0
        var start = -1.0
        while (i < visible.size * 2 || j < next.visible.size * 2) {
            val a = edge(visible, i)
            val b = edge(next.visible, j)
            if (a <= b) i++
            if (b <= a) j++
            if (a == b) continue
            val t = minOf(a, b)
            if (start < 0) start = t else {
                include(at(start))
                for (k in start.toInt() + 1 until ceil(t).toInt()) include(points[k])
                include(at(t))
                start = -1.0
            }
        }
    }

    private fun at(t: Double): InkPoint {
        if (points.size == 1) return points.first()
        val i = t.toInt()
        val a = points[i]
        if (t == i.toDouble()) return a
        val b = points[i + 1]
        fun mix(x: Float, y: Float) = (x + (y.toDouble() - x) * (t - i)).toFloat()
        return InkPoint(mix(a.x, b.x), mix(a.y, b.y), mix(a.pressure, b.pressure))
    }

    // Reuse the original samples and interpolate only the two cut endpoints.
    private fun path(span: InkRange): List<InkPoint> {
        if (points.size == 1 || (span.start == 0.0 && span.end == points.lastIndex.toDouble())) return points
        // A shared slice must not retain the previous Stroke and all its parts.
        val samples = points
        val offset = span.start.toInt()
        val first = at(span.start)
        val last = at(span.end)
        return object : AbstractList<InkPoint>() {
            override val size = ceil(span.end).toInt() - offset + 1
            override fun get(index: Int) = when (index) {
                0 -> first
                lastIndex -> last
                else -> samples[offset + index]
            }
        }
    }
}

/** The renderer uses the same linear interpolation of tip radii as the core. */
class VisiblePart internal constructor(val span: InkRange, val points: List<InkPoint>,
                                       private val samples: List<InkPoint>, private val brush: Freehand, width: Float) {
    private val base = width.coerceIn(.00001f, 1f)
    private fun tip(point: InkPoint) = brush.diameter(base, point.pressure) / 2

    internal fun radius(index: Int): Float {
        val t = when (index) {
            0 -> span.start
            points.lastIndex -> span.end
            else -> return tip(points[index])
        }
        val i = t.toInt()
        if (t == i.toDouble()) return tip(points[index])
        // Apply the brush limits at both original samples before interpolating a cut.
        val a = tip(samples[i])
        return (a + (tip(samples[i + 1]).toDouble() - a) * (t - i)).toFloat()
    }

    val left: Float
    val right: Float
    val top: Float
    val bottom: Float
    init {
        var l = Float.POSITIVE_INFINITY
        var t = Float.POSITIVE_INFINITY
        var r = Float.NEGATIVE_INFINITY
        var b = Float.NEGATIVE_INFINITY
        for (i in points.indices) {
            val p = points[i]
            val radius = radius(i)
            l = minOf(l, p.x - radius)
            r = maxOf(r, p.x + radius)
            t = minOf(t, p.y - radius)
            b = maxOf(b, p.y + radius)
        }
        left = l
        right = r
        top = t
        bottom = b
    }
}
