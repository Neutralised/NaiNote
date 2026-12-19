package app.nainote.feature.ink

import org.junit.Assert.*
import org.junit.Test

class PointCodecTest {
    @Test fun matchesProtocolAndPreservesOrder() {
        val outside = listOf(InkPoint(-.1f, 1.35f, .7f))
        assertEquals(outside, PointCodec.decode(PointCodec.encode(outside)))
        val point = InkPoint(.25f, .75f, .5f)
        assertEquals("0000803e0000403f0000003f", PointCodec.encode(listOf(point)).toHexString())
        val stroke = listOf(point, InkPoint(0f, 1f, 1f))
        assertEquals(stroke, PointCodec.decode(PointCodec.encode(stroke)))
    }

    @Test fun rejectsInvalidPackets() {
        for (size in listOf(0, 11, 13)) {
            assertThrows(IllegalArgumentException::class.java) { PointCodec.decode(ByteArray(size)) }
        }
        assertThrows(IllegalArgumentException::class.java) { PointCodec.decode(ByteArray(12) { -1 }) }
        assertThrows(IllegalArgumentException::class.java) { InkPoint(0f, 0f, 1.01f) }
    }
}
