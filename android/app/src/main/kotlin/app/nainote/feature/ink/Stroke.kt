package app.nainote.feature.ink

import app.nainote.core.InkRange
import kotlin.math.ceil
import kotlin.math.max

enum class ColorSlot(val label: String, val argb: Int) {
    Black("墨黑", 0xFF242B38.toInt()), Blue("靛蓝", 0xFF3553CD.toInt()),
    Red("朱红", 0xFFCE3843.toInt()), Green("松绿", 0xFF007665.toInt()),
    Orange("橙黄", 0xFFF58B19.toInt()), Purple("紫罗兰", 0xFF8047CA.toInt())
}

data class Brush(val slot: ColorSlot = ColorSlot.Blue, val width: Float = 1f, val color: Int = slot.argb) {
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

/** Read-only drawing data. The core owns masks and returns the visible ranges.
 * Pending pen input can be drawn immediately, before its canonical ID arrives. */
class Stroke private constructor(val points: List<InkPoint>, val brush: Freehand, val width: Float,
                                 val color: Int, objectId: String?, ranges: List<InkRange>) {
    constructor(samples: List<InkPoint>, objectId: String? = null, brush: Freehand = Freehand(),
                width: Float = .0045f, color: Int = 0xFF3553CD.toInt(),
                ranges: List<InkRange> = listOf(InkRange(0.0, max(1, samples.lastIndex).toDouble()))) :
        this(samples.toList(), brush, width, color, objectId, ranges)

    init { require(points.isNotEmpty() && width.isFinite() && width > 0) }

    // Only the main-thread ID binding changes. The drawing data stays immutable.
    var objectId = objectId
        internal set
    val pointsBin get() = PointCodec.encode(points)
    val visible = ranges.map { VisiblePart(it, path(it), points, brush, width) }

    internal fun projected(ranges: List<InkRange>) = Stroke(points, brush, width, color, objectId, ranges)

    // Reuse the original samples and interpolate only the two cut endpoints.
    private fun path(span: InkRange): List<InkPoint> {
        if (points.size == 1 || (span.start == 0.0 && span.end == points.lastIndex.toDouble())) return points
        fun at(t: Double): InkPoint {
            val i = t.toInt()
            val a = points[i]
            if (t == i.toDouble()) return a
            val b = points[i + 1]
            fun mix(x: Float, y: Float) = (x + (y.toDouble() - x) * (t - i)).toFloat()
            return InkPoint(mix(a.x, b.x), mix(a.y, b.y), mix(a.pressure, b.pressure))
        }
        val offset = span.start.toInt()
        val first = at(span.start)
        val last = at(span.end)
        return object : AbstractList<InkPoint>() {
            override val size = ceil(span.end).toInt() - offset + 1
            override fun get(index: Int) = when (index) {
                0 -> first
                lastIndex -> last
                else -> points[offset + index]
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

    private val pad = points.indices.maxOf(::radius)
    val left = points.minOf { it.x } - pad
    val right = points.maxOf { it.x } + pad
    val top = points.minOf { it.y } - pad
    val bottom = points.maxOf { it.y } + pad
}
