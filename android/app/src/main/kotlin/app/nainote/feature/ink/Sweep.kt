package app.nainote.feature.ink

import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

/** Clip each consecutive movement independently, including crossings with both tips outside. */
internal class SweepWindow(private val left: Float, private val top: Float,
                           private val right: Float, private val bottom: Float) {
    fun clip(a: InkPoint, b: InkPoint, radius: Float): Sweep? {
        var enter = 0.0
        var exit = 1.0
        fun intersect(start: Float, end: Float, low: Float, high: Float): Boolean {
            if (start in low..high && end in low..high) return true
            if (start == end) return false
            val delta = end.toDouble() - start
            val t0 = (low.toDouble() - start) / delta
            val t1 = (high.toDouble() - start) / delta
            enter = max(enter, min(t0, t1))
            exit = min(exit, max(t0, t1))
            return enter <= exit
        }
        if (!intersect(a.x, b.x, left, right) || !intersect(a.y, b.y, top, bottom)) return null
        fun at(t: Double): InkPoint = when (t) {
            0.0 -> a
            1.0 -> b
            else -> {
                fun mix(from: Float, to: Float) = ((1 - t) * from + t * to).toFloat()
                InkPoint(mix(a.x, b.x), mix(a.y, b.y), mix(a.pressure, b.pressure))
            }
        }
        return Sweep(at(enter), at(exit), radius)
    }
}

/** Capsule swept between two consecutive eraser samples, in page coordinates. */
internal class Sweep(private val from: InkPoint, to: InkPoint, private val radius: Float) {
    init { require(radius.isFinite() && radius >= 0f) }
    private val left = min(from.x, to.x) - radius
    private val right = max(from.x, to.x) + radius
    private val top = min(from.y, to.y) - radius
    private val bottom = max(from.y, to.y) + radius
    private val ex = to.x.toDouble() - from.x
    private val ey = to.y.toDouble() - from.y
    private val length2 = ex * ex + ey * ey

    fun overlaps(x0: Float, y0: Float, x1: Float, y1: Float) =
        x0 <= right && x1 >= left && y0 <= bottom && y1 >= top

    private fun distance(x: Double, y: Double): Double {
        val u = if (length2 == 0.0) 0.0 else ((x * ex + y * ey) / length2).coerceIn(0.0, 1.0)
        val dx = x - u * ex
        val dy = y - u * ey
        return sqrt(dx * dx + dy * dy)
    }

    fun touches(p: InkPoint, r: Float) = distance(p.x.toDouble() - from.x, p.y.toDouble() - from.y) <= radius.toDouble() + r

    fun cut(a: InkPoint, b: InkPoint, r0: Float, r1: Float, start: Float, end: Float, mode: Eraser): Span? {
        val pad = max(r0, r1)
        if (!overlaps(min(a.x, b.x) - pad, min(a.y, b.y) - pad, max(a.x, b.x) + pad, max(a.y, b.y) + pad)) return null
        val x = a.x.toDouble() - from.x
        val y = a.y.toDouble() - from.y
        val dx = b.x.toDouble() - a.x
        val dy = b.y.toDouble() - a.y
        val reach = radius.toDouble() + r0
        val dr = r1.toDouble() - r0
        // Distance to a segment is convex. Subtracting a linear tip radius leaves one contact interval.
        fun gap(t: Double) = distance(x + t * dx, y + t * dy) - (reach + t * dr)
        val first = gap(0.0) <= 0
        val last = gap(1.0) <= 0
        if (first && last) return Span(start, end)
        val inside = when {
            first -> 0.0
            last -> 1.0
            else -> {
                // Both ends can miss even when a fast sweep crosses the middle of a sparse line.
                var lo = 0.0
                var hi = 1.0
                repeat(48) {
                    val step = (hi - lo) / 3
                    if (gap(lo + step) <= gap(hi - step)) hi -= step else lo += step
                }
                ((lo + hi) / 2).also { if (gap(it) > 0) return null }
            }
        }
        if (mode == Eraser.Whole) return Span(start, end)
        fun boundary(outside: Double): Float {
            var hit = inside
            var miss = outside
            repeat(28) {
                val mid = (hit + miss) / 2
                if (gap(mid) <= 0) hit = mid else miss = mid
            }
            return (start + (end.toDouble() - start) * hit).toFloat()
        }
        val low = if (first) start else boundary(0.0)
        val high = if (last) end else boundary(1.0)
        return if (low < high) Span(low, high) else null
    }
}
