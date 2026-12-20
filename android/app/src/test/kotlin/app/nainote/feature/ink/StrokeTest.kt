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

    @Test fun sideContactDoesNotSplitThickInkUntilTheCentrelineIsReached() {
        for (steps in listOf(1, 100)) {
            val line = Stroke((0..steps).map { point(.5f, .4f + .2f * it / steps) }, width = .03f)
            val part = line.visible.single()
            val from = point(.6f, .45f)
            val side = point(.52f, .5f)
            assertTrue(part.hit(from, side, .015f))
            assertTrue(part.cuts(from, side, .015f).isEmpty())
            val cut = part.cuts(side, point(.48f, .5f), .005f).single()
            val result = line.erase("cut", listOf(cut))
            assertEquals(2, result.visible.size)
            assertEquals(.48f, result.visible.first().points.last().y, .00001f)
            assertEquals(.52f, result.visible.last().points.first().y, .00001f)
        }
    }

    @Test fun nearMissOnCurveAndDotKeepsInk() {
        val curve = Stroke(listOf(point(.46f, .46f), point(.5f, .5f), point(.49f, .55f)), width = .03f)
        val dot = Stroke(listOf(point(.5f, .5f)), width = .03f)
        for (part in listOf(curve, dot).map { it.visible.single() }) {
            val from = point(.6f, .45f)
            val side = point(.52f, .5f)
            assertTrue(part.hit(from, side, .015f))
            assertTrue(part.cuts(from, side, .015f).isEmpty())
        }
    }

    @Test fun partialSweepCutsSparseLineAtBothTipBoundaries() {
        val line = Stroke(listOf(point(0f, .5f), point(1f, .5f)), width = .02f)
        val part = line.visible.single()
        val gap = part.cuts(point(.5f, 0f), point(.5f, 1f), .04f).single()
        assertEquals(.45f, gap.start, .00001f)
        assertEquals(.55f, gap.end, .00001f)
        assertTrue(part.cuts(point(.1f, .56f), point(.9f, .56f), .04f).isEmpty())
        val along = part.cuts(point(.2f, .5f), point(.8f, .5f), .04f).single()
        assertEquals(.15f, along.start, .00001f)
        assertEquals(.85f, along.end, .00001f)
    }

    @Test fun repeatedPartialCutsKeepFractionalIndicesAndOriginalMasks() {
        val line = Stroke(listOf(point(0f, 0f), point(.5f, 0f), point(1f, 0f)), width = .02f,
            transform = Transform(2f, 0f, .2f, 1f), erasedSpans = mapOf("prior" to listOf(Span(.2f, .4f), Span(1.6f, 2f))))
        val tap = point(1.2f, 1f)
        val cut = line.visible.last().cuts(tap, tap, .08f).single()
        assertEquals(.9f, cut.start, .00001f)
        assertEquals(1.1f, cut.end, .00001f)
        val result = line.erase("new", listOf(cut))
        assertEquals(3, result.visible.size)
        assertEquals(line.erasedSpans, result.restore("new").erasedSpans)
        assertArrayEquals(line.pointsBin, result.pointsBin)
    }

    @Test fun partialEraserUsesPressureAndRemovesWholeDots() {
        val tap = point(.5f, .5f)
        val dot = Stroke(listOf(tap, InkPoint(.5f, .5f, 0f)))
        assertEquals(listOf(dot.domain), dot.visible.single().cuts(tap, tap, .01f))
        val line = Stroke(listOf(InkPoint(0f,.5f,0f), InkPoint(1f,.5f,1f)), width = .1f)
        val gap = line.visible.single().cuts(tap, tap, .05f).single()
        assertTrue(gap.start > .4f && gap.end > .6f)
    }
}
