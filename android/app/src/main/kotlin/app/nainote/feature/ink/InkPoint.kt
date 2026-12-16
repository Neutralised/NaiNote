package app.nainote.feature.ink

import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Coordinates are relative to the displayed, cropped PDF page. */
data class InkPoint(val x: Float, val y: Float, val pressure: Float) {
    init {
        require(x in 0f..1f && y in 0f..1f && pressure in 0f..1f)
    }
}

object PointCodec {
    private const val STRIDE = 12
    // Upper bound for a preview. The sync frame also needs room for metadata.
    const val MAX_POINTS = 1_048_576 / STRIDE

    fun encode(points: List<InkPoint>): ByteArray {
        require(points.size in 1..MAX_POINTS)
        val bytes = ByteBuffer.allocate(points.size * STRIDE).order(ByteOrder.LITTLE_ENDIAN)
        for (p in points) bytes.putFloat(p.x).putFloat(p.y).putFloat(p.pressure)
        return bytes.array()
    }

    fun decode(data: ByteArray): List<InkPoint> {
        require(data.size % STRIDE == 0 && data.size / STRIDE in 1..MAX_POINTS)
        val bytes = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN)
        return List(data.size / STRIDE) { InkPoint(bytes.float, bytes.float, bytes.float) }
    }
}
