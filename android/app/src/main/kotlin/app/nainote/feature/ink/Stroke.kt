package app.nainote.feature.ink

import app.nainote.core.InkRange
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.ceil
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

/** Read-only drawing data. The core owns masks and returns the visible ranges.
 * Pending pen input can be drawn immediately, before its canonical ID arrives. */
class Stroke private constructor(val points: List<InkPoint>, val brush: Freehand, val width: Float,
                                 val color: Int, val objectId: String?, ranges: List<InkRange>,
                                 private val radii: FloatArray) {
    constructor(samples: List<InkPoint>, brush: Freehand = Freehand(), width: Float = .0045f,
                color: Int = 0xFF3553CD.toInt()) : this(samples.toList(), brush, width, color, null,
        full(samples), FloatArray(samples.size) { brush.diameter(width, samples[it].pressure) / 2 })

    init { require(points.isNotEmpty() && width.isFinite() && width > 0 && radii.size == points.size) }

    val pointsBin get() = PointCodec.encode(points)
    val visible = ranges.map { VisiblePart(it, points, radii) }

    internal fun projected(ranges: List<InkRange>) = Stroke(points, brush, width, color, objectId, ranges, radii)

    internal fun confirmed(id: String, bytes: ByteArray) =
        committed(points, brush, width, color, id, full(points), bytes)

    internal fun sameRadii(other: Stroke) = radii.contentEquals(other.radii)

    companion object {
        private fun full(points: List<InkPoint>) = listOf(InkRange(0.0, max(1, points.lastIndex).toDouble()))

        internal fun committed(points: List<InkPoint>, brush: Freehand, width: Float, color: Int,
                               id: String, ranges: List<InkRange>, bytes: ByteArray): Stroke {
            require(bytes.size == points.size * Float.SIZE_BYTES)
            val radii = FloatArray(points.size)
            ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).asFloatBuffer().get(radii)
            return Stroke(points, brush, width, color, id, ranges, radii)
        }
    }
}

/** Reuse original samples and radii. Only the two cut endpoints can be fractional. */
class VisiblePart internal constructor(val span: InkRange, samples: List<InkPoint>, private val radii: FloatArray) {
    private val offset = span.start.toInt()
    private fun interpolate(t: Double, values: (Int) -> Float): Float {
        val i = t.toInt()
        val a = values(i)
        return if (t == i.toDouble()) a else (a + (values(i + 1).toDouble() - a) * (t - i)).toFloat()
    }

    private fun at(samples: List<InkPoint>, t: Double): InkPoint {
        if (t == t.toInt().toDouble()) return samples[t.toInt()]
        return InkPoint(interpolate(t) { samples[it].x }, interpolate(t) { samples[it].y },
            interpolate(t) { samples[it].pressure })
    }

    val points = if (samples.size == 1 || (span.start == 0.0 && span.end == samples.lastIndex.toDouble())) samples
    else object : AbstractList<InkPoint>() {
        private val first = at(samples, span.start)
        private val last = at(samples, span.end)
        override val size = ceil(span.end).toInt() - offset + 1
        override fun get(index: Int) = when (index) {
            0 -> first
            lastIndex -> last
            else -> samples[offset + index]
        }
    }

    private val firstRadius = interpolate(span.start, radii::get)
    private val lastRadius = if (samples.size == 1) firstRadius else interpolate(span.end, radii::get)
    internal fun radius(index: Int) = when (index) {
        0 -> firstRadius
        points.lastIndex -> lastRadius
        else -> radii[offset + index]
    }

    private val pad = points.indices.maxOf(::radius)
    val left = points.minOf { it.x } - pad
    val right = points.maxOf { it.x } + pad
    val top = points.minOf { it.y } - pad
    val bottom = points.maxOf { it.y } + pad
}
