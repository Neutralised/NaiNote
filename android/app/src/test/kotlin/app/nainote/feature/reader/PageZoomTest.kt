package app.nainote.feature.reader

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.unit.IntSize
import org.junit.Assert.*
import org.junit.Test

class PageZoomTest {
    @Test fun rejectsInvalidViewport() {
        for (scale in listOf(Float.NaN, 0f, 0.5f, 4.1f, Float.POSITIVE_INFINITY)) {
            assertThrows(IllegalArgumentException::class.java) { PageZoom(scale) }
        }
        for (shift in listOf(Float.NaN, -1.01f, .01f)) {
            assertThrows(IllegalArgumentException::class.java) { PageZoom(2f, shift, 0f) }
            assertThrows(IllegalArgumentException::class.java) { PageZoom(2f, 0f, shift) }
        }
    }

    @Test fun skipsInvalidGesturesAndClampsToBothEdges() {
        val zoom = PageZoom(2f, -.5f, -.5f)
        val size = IntSize(400, 800)
        for (bad in listOf(Offset.Unspecified, Offset(Float.NaN, 0f), Offset(0f, Float.POSITIVE_INFINITY))) {
            zoom.transform(bad, Offset.Zero, 2f, size)
            zoom.transform(Offset.Zero, bad, 2f, size)
        }
        assertEquals(listOf(2f, -.5f, -.5f), listOf(zoom.scale, zoom.x, zoom.y))
        zoom.transform(Offset.Zero, Offset(5000f, -5000f), 3f, size)
        assertEquals(listOf(4f, 0f, -3f), listOf(zoom.scale, zoom.x, zoom.y))
        zoom.transform(Offset.Zero, Offset(-5000f, 5000f), 1f, size)
        assertEquals(Offset(-3f, 0f), Offset(zoom.x, zoom.y))
    }
}
