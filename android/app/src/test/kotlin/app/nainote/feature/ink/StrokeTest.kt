package app.nainote.feature.ink

import org.junit.Assert.*
import org.junit.Test

class StrokeTest {
    private fun point(x: Float, y: Float) = InkPoint(x, y, .5f)

    @Test fun fastSweepHitsBetweenSamplesButMissesParallelLine() {
        val line = Stroke(listOf(point(.1f, .5f), point(.9f, .5f)))
        assertTrue(line.visible.single().hit(point(.5f, .2f), point(.5f, .8f), .01f))
        assertFalse(line.visible.single().hit(point(.1f, .55f), point(.9f, .55f), .01f))
        assertTrue(line.visible.single().hit(point(.2f, .5f), point(.8f, .5f), .01f))
    }

    @Test fun hitsDotsUsingIntrinsicUnitsAndPenThickness() {
        val samples = mutableListOf(point(.5f, .5f))
        val thick = Stroke(samples, width = .0045f * 1.8f)
        val thin = Stroke(samples, width = .0045f * .55f)
        samples.clear()
        val tap = point(.5f, .513f)
        assertTrue(thick.visible.single().hit(tap, tap, .01f))
        assertFalse(thin.visible.single().hit(tap, tap, .01f))
        assertTrue(thin.visible.single().hit(tap, tap, .014f))
    }

    @Test fun liftOffKeepsTapPressureAndInvalidGeometryIsRejected() {
        val tap = Stroke(listOf(InkPoint(.5f, .5f, .85f), InkPoint(.5f, .5f, 0f)))
        val edge = point(.5028f, .5f)
        assertTrue(tap.visible.single().hit(edge, edge, 0f))
        assertFalse(Stroke(listOf(tap.points.last())).visible.single().hit(edge, edge, 0f))
        for (bad in listOf(-1f, Float.NaN, Float.POSITIVE_INFINITY)) {
            assertThrows(IllegalArgumentException::class.java) { tap.visible.single().hit(edge, edge, bad) }
        }
    }

    @Test fun masksPreserveIdentityAndOnlyRemoveTheTouchedComponent() {
        val line = Stroke(listOf(point(0f, .1f), point(1f, .1f)), transform = Transform(2f, 0f, .2f, 1f))
        val split = line.erase("remote", listOf(Span(.4f, .6f)))
        assertEquals(2, split.visible.size)
        val tap = point(.5f, 1.2f)
        val touched = split.visible.filter { it.hit(tap, tap, .01f) }
        val erased = split.erase("local", touched.map { it.span })
        assertEquals(Span(.6f, 1f), erased.visible.single().span)
        assertEquals(line.objectId, erased.objectId)
        assertArrayEquals(line.pointsBin, erased.pointsBin)
        assertEquals(split.erasedSpans, erased.restore("local").erasedSpans)
        assertTrue(split.erase("init", listOf(line.domain)).visible.isEmpty())
        assertEquals(Span(.7f, 1f), split.erase("other", listOf(Span(.2f, .7f))).restore("remote").visible.last().span)
    }
}
