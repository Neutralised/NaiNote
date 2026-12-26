package app.nainote.feature.ink

import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Local coordinates use intrinsic page widths on both axes. Clip only when drawing. */
interface Position { val x: Float; val y: Float }

data class InkPoint(override val x: Float, override val y: Float, val pressure: Float) : Position {
    init {
        require(x.isFinite() && y.isFinite() && pressure in 0f..1f)
    }
}

object PointCodec {
    private const val STRIDE = 12
    // Interactive capture budget, independent of the storage format.
    const val MAX_POINTS = 1_048_576 / STRIDE

    fun encode(points: List<InkPoint>): ByteArray {
        require(points.size in 1..Int.MAX_VALUE / STRIDE)
        val bytes = ByteBuffer.allocate(points.size * STRIDE).order(ByteOrder.LITTLE_ENDIAN)
        for (p in points) bytes.putFloat(p.x).putFloat(p.y).putFloat(p.pressure)
        return bytes.array()
    }

    fun decode(data: ByteArray): List<InkPoint> {
        require(data.size % STRIDE == 0 && data.isNotEmpty())
        val bytes = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN)
        return List(data.size / STRIDE) { InkPoint(bytes.float, bytes.float, bytes.float) }
    }
}
