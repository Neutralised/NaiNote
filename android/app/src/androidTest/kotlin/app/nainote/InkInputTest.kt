package app.nainote

import android.graphics.Canvas
import android.graphics.Color
import android.os.SystemClock
import android.view.InputDevice
import android.view.MotionEvent
import android.view.ViewGroup
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ActivityScenario
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.data.core.appendStroke
import app.nainote.data.core.toStroke
import app.nainote.feature.ink.Eraser
import app.nainote.feature.ink.InkTools
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.Span
import app.nainote.feature.reader.PageSpace
import app.nainote.feature.ink.InkView
import app.nainote.feature.ink.InkSession
import app.nainote.feature.ink.PointCodec
import app.nainote.feature.ink.Stroke
import org.junit.Assert.assertTrue
import org.junit.Test

class InkInputTest {
    private fun withPage(strokes: MutableList<Stroke> = mutableListOf(), test: (InkView) -> Unit) {
        ActivityScenario.launch(ReaderPreviewActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val view = InkView(activity, InkSession {}.page("test").also { layer -> layer.strokes.addAll(strokes) }) {}
                activity.setContentView(view, ViewGroup.LayoutParams(1000, 1000))
                view.layout(0, 0, 1000, 1000)
                test(view)
            }
        }
    }

    private val pen = MotionEvent.PointerProperties().apply { id = 0; toolType = MotionEvent.TOOL_TYPE_STYLUS }
    private val start = SystemClock.uptimeMillis()

    private fun InkView.send(action: Int, x: Float, y: Float, force: Float, extra: Int = 0) {
        val tip = MotionEvent.PointerCoords().apply { this.x = x; this.y = y; pressure = force }
        val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, 1, arrayOf(pen),
            arrayOf(tip), 0, 0, 1f, 1f, -100, 0, InputDevice.SOURCE_STYLUS, 0)
        try {
            repeat(extra) { event.addBatch(SystemClock.uptimeMillis(), arrayOf(tip), 0) }
            assertTrue(dispatchTouchEvent(event))
        } finally {
            event.recycle()
        }
    }

    private fun InkView.image() = createBitmap(width, height).also { draw(Canvas(it)) }

    @Test fun stylusInputSurvivesCoreSnapshotAndRedraw() {
        lateinit var original: Stroke
        withPage { view ->
            view.send(MotionEvent.ACTION_DOWN, 200f, 500f, .8f)
            view.send(MotionEvent.ACTION_MOVE, 500f, 500f, .6f)
            view.send(MotionEvent.ACTION_UP, 800f, 500f, 0f)
            original = view.page.objects.single()
        }
        val bytes = NoteSession().use { note ->
            note.appendStroke(note.addPage(Paper.Blank(1.0)), original)
            note.snapshot()
        }
        val restored = NoteSession.fromSnapshot(bytes).use { note ->
            note.view().pages.single().strokes.single().toStroke()
        }
        assertTrue(original.points == restored.points)
        withPage(mutableListOf(restored)) { view ->
            assertTrue(Color.alpha(view.image().getPixel(500, 500)) > 100)
        }
    }

    @Test fun tapsRetainPressureWhenLiftHasZeroPressure() = withPage { page ->
        page.send(MotionEvent.ACTION_DOWN, 300f, 500f, .85f)
        page.send(MotionEvent.ACTION_UP, 300f, 500f, 0f)
        page.send(MotionEvent.ACTION_DOWN, 700f, 500f, 0f)
        page.send(MotionEvent.ACTION_UP, 700f, 500f, 0f)
        val bitmap = page.image()
        fun diameter(x: Int) = (490..510).count { Color.alpha(bitmap.getPixel(x, it)) > 100 }
        assertTrue(diameter(700) > 0 && diameter(300) >= diameter(700) + 3)
    }

    @Test fun zoomedExitFollowsDiagonalWithoutDrawingAlongEdge() = withPage { page ->
        page.setViewport(2f, -.5f, -.5f)
        page.send(MotionEvent.ACTION_DOWN, 800f, 200f, .8f)
        page.send(MotionEvent.ACTION_MOVE, 1200f, 600f, .8f)
        page.send(MotionEvent.ACTION_UP, 1300f, 900f, 0f)
        val zoomed = page.image()
        assertTrue(Color.alpha(zoomed.getPixel(999, 399)) > 100)
        assertTrue((420..700).all { Color.alpha(zoomed.getPixel(999, it)) == 0 })
        page.setViewport(1f, 0f, 0f)
        val bitmap = page.image()
        assertTrue(Color.alpha(bitmap.getPixel(749, 449)) > 100)
        assertTrue((460..700).all { Color.alpha(bitmap.getPixel(750, it)) == 0 })
        assertTrue(Color.alpha(bitmap.getPixel(800, 500)) > 100)
    }

    @Test fun penReentersAsOneStrokeWithoutBridgingOrLeakingAcrossThePageEdge() = withPage { view ->
        val session = view.page.session
        fun checkClipped() {
            val image = createBitmap(1300, 1000)
            view.draw(Canvas(image))
            fun ink(x: Int, y: Int) = Color.alpha(image.getPixel(x, y)) > 0
            assertTrue(ink(850, 200) && ink(850, 800))
            assertTrue(!ink(999, 500) && !ink(1100, 200) && !ink(1200, 500))
        }
        view.send(MotionEvent.ACTION_DOWN, 500f, 200f, .7f)
        view.send(MotionEvent.ACTION_MOVE, 1200f, 200f, .6f)
        view.send(MotionEvent.ACTION_MOVE, 1200f, 800f, .4f)
        view.send(MotionEvent.ACTION_MOVE, 500f, 800f, .7f)
        checkClipped()
        view.send(MotionEvent.ACTION_UP, 400f, 800f, .5f)
        checkClipped()
        val original = view.page.objects.single()
        assertTrue(original.points[2] == InkPoint(1.2f, .8f, .4f))
        NoteSession().use { core ->
            core.appendStroke(core.addPage(Paper.Blank(1.0)), original)
            NoteSession.fromSnapshot(core.snapshot()).use { copy ->
                assertTrue(copy.view().pages.single().strokes.single().toStroke().points == original.points)
            }
        }
        session.undo()
        assertTrue(!session.canUndo && view.page.objects.single().visible.isEmpty())
        session.redo()
        checkClipped()
    }

    @Test fun bothErasersReenterWithoutSweepingTheEdgeAndCancelAsOneGesture() {
        for (mode in Eraser.entries) {
            val dots = listOf(.2f, .5f, .8f).map { y -> Stroke(listOf(InkPoint(.995f, y, .5f))) }
            withPage(dots.toMutableList()) { view ->
                view.tools = InkTools(eraser = mode)
                val session = view.page.session
                fun visible() = view.page.objects.map { it.visible.isNotEmpty() }
                fun sweep(end: Int) {
                    view.send(MotionEvent.ACTION_DOWN, 700f, 200f, .5f)
                    view.send(MotionEvent.ACTION_MOVE, 1100f, 200f, .5f)
                    view.send(MotionEvent.ACTION_MOVE, 1100f, 800f, .5f)
                    view.send(MotionEvent.ACTION_MOVE, 700f, 800f, .5f)
                    assertTrue(visible() == listOf(false, true, false))
                    view.send(end, 600f, 800f, .5f)
                }
                sweep(MotionEvent.ACTION_CANCEL)
                assertTrue(visible().all { it } && !session.canUndo)
                sweep(MotionEvent.ACTION_UP)
                session.undo()
                assertTrue(visible().all { it } && !session.canUndo)
                session.redo()
                assertTrue(visible() == listOf(false, true, false))
            }
        }
    }

    @Test fun zoomedEraserSkipsHiddenInkAndKeepsFastCrossingsBetweenOutsideSamples() {
        val dots = listOf(.5f, .85f).map { x -> Stroke(listOf(InkPoint(x, .5f, .5f))) }
        withPage(dots.toMutableList()) { view ->
            view.setViewport(2f, -.5f, -.5f)
            view.tools = InkTools(eraser = Eraser.Whole)
            view.send(MotionEvent.ACTION_DOWN, 500f, 100f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 1200f, 100f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 1200f, 500f, .5f)
            view.send(MotionEvent.ACTION_UP, -200f, 500f, .5f)
            assertTrue(view.page.objects.map { it.visible.isNotEmpty() } == listOf(false, true))
        }
    }

    @Test fun continuousEraseOutlastsStrokeEncodingLimit() = withPage { page ->
        page.send(MotionEvent.ACTION_DOWN, 500f, 500f, .85f)
        page.send(MotionEvent.ACTION_UP, 500f, 500f, 0f)
        assertTrue(Color.alpha(page.image().getPixel(500, 500)) > 0)
        page.tools = InkTools(eraser = Eraser.Whole)
        page.send(MotionEvent.ACTION_DOWN, 500f, 500f, .5f)
        repeat(PointCodec.MAX_POINTS / 128 + 1) { page.send(MotionEvent.ACTION_MOVE, 510f, 510f, .5f, 127) }
        page.send(MotionEvent.ACTION_UP, 510f, 510f, 0f)
        assertTrue(Color.alpha(page.image().getPixel(500, 500)) == 0)
    }

    @Test fun rotatedInputStaysInIntrinsicSpace() {
        val strokes = mutableListOf<Stroke>()
        withPage(strokes) { page ->
            page.layout(0, 0, 900, 600)
            page.setPageSpace(PageSpace(1.5f, 90))
            page.send(MotionEvent.ACTION_DOWN, 720f, 120f, .8f)
            page.send(MotionEvent.ACTION_UP, 720f, 120f, 0f)
            val point = page.page.objects.single().points.first()
            assertTrue(kotlin.math.abs(point.x - .2f) < .0001f && kotlin.math.abs(point.y - .3f) < .0001f)
            page.layout(0, 0, 600, 900)
            page.setPageSpace(PageSpace(1.5f))
            assertTrue(Color.alpha(page.image().getPixel(120, 180)) > 100)
        }
    }

    @Test fun eraseInRotatedViewKeepsUntouchedComponentAndOriginalSamples() {
        val line = Stroke(listOf(InkPoint(.1f, .5f, .5f), InkPoint(.9f, .5f, .5f)),
            erasedSpans = mapOf("other" to listOf(Span(.4f, .6f))))
        val strokes = mutableListOf(line)
        withPage(strokes) { page ->
            page.setPageSpace(PageSpace(1f, 90))
            assertTrue(Color.alpha(page.image().getPixel(500, 200)) > 100)
            page.tools = InkTools(eraser = Eraser.Whole)
            page.send(MotionEvent.ACTION_DOWN, 500f, 200f, .5f)
            page.send(MotionEvent.ACTION_UP, 500f, 200f, 0f)
            val result = page.image()
            assertTrue(Color.alpha(result.getPixel(500, 200)) == 0)
            assertTrue(Color.alpha(result.getPixel(500, 800)) > 100)
            val saved = page.page.objects.single()
            assertTrue(line.objectId == saved.objectId && line.pointsBin.contentEquals(saved.pointsBin))
            assertTrue(saved.erasedSpans.size == 2 && saved.visible.single().span == Span(.6f, 1f))
            page.page.session.undo()
            assertTrue(page.page.objects.single().erasedSpans == line.erasedSpans)
            page.page.session.redo()
            assertTrue(page.page.objects.single().erasedSpans == saved.erasedSpans)
        }
    }

    @Test fun historyRepairsZoomedInkAndGroupsSweepsWithoutLosingRedo() = withPage { view ->
        val session = view.page.session
        fun tap(x: Float) {
            view.send(MotionEvent.ACTION_DOWN, x, 500f, .8f)
            view.send(MotionEvent.ACTION_UP, x, 500f, 0f)
        }
        fun checkDots(left: Boolean, right: Boolean) {
            val bitmap = view.image()
            assertTrue((Color.alpha(bitmap.getPixel(300, 500)) > 0) == left)
            assertTrue((Color.alpha(bitmap.getPixel(700, 500)) > 0) == right)
        }
        view.setViewport(4f, -1.5f, -1.5f)
        tap(300f)
        tap(700f)
        val ids = view.page.objects.map { it.objectId }
        checkDots(true, true)
        view.tools = InkTools(eraser = Eraser.Whole)
        view.send(MotionEvent.ACTION_DOWN, 300f, 500f, .5f)
        assertTrue(!session.canUndo && session.undo() == null)
        view.send(MotionEvent.ACTION_UP, 700f, 500f, 0f)
        checkDots(false, false)
        session.undo()
        checkDots(true, true)
        tap(100f)
        view.send(MotionEvent.ACTION_DOWN, 300f, 500f, .5f)
        view.send(MotionEvent.ACTION_CANCEL, 300f, 500f, .5f)
        assertTrue(session.canRedo)
        session.redo()
        checkDots(false, false)
        session.undo()
        session.undo()
        checkDots(true, false)
        assertTrue(view.page.objects.last().erasedSpans.keys == setOf("init"))
        session.redo()
        checkDots(true, true)
        assertTrue(view.page.objects.map { it.objectId } == ids)
        view.tools = InkTools()
        tap(500f)
        assertTrue(!session.canRedo && session.redo() == null)
        view.setViewport(1f, 0f, 0f)
        assertTrue(Color.alpha(view.image().getPixel(500, 500)) > 0)
    }

    @Test fun sideSweepKeepsThickInkAndRedoUntilTheCentrelineIsHit() {
        val line = Stroke(listOf(InkPoint(.5f, .3f, .5f), InkPoint(.5f, .7f, .5f)), width = .03f)
        withPage(mutableListOf(line)) { view ->
            val session = view.page.session
            view.tools = InkTools(eraser = Eraser.Partial, eraserDiameterDp = 4f)
            fun sweepTo(x: Float) {
                view.send(MotionEvent.ACTION_DOWN, 650f, 450f, .5f)
                view.send(MotionEvent.ACTION_UP, x, 500f, .5f)
            }
            fun inkAtCentre() = Color.alpha(view.image().getPixel(500, 500)) > 0
            val side = 500f + 2f * view.resources.displayMetrics.density + 5f
            assertTrue(inkAtCentre())
            sweepTo(side)
            assertTrue(inkAtCentre() && !session.canUndo)
            sweepTo(500f)
            assertTrue(!inkAtCentre() && session.canUndo)
            session.undo()
            sweepTo(side)
            assertTrue(inkAtCentre() && session.canRedo)
            session.redo()
            assertTrue(!inkAtCentre())
        }
    }

    @Test fun partialSweepRepairsZoomAndPreservesSeparateComponents() {
        val line = Stroke(listOf(InkPoint(.1f, .5f, .8f), InkPoint(.9f, .5f, .8f)))
        withPage(mutableListOf(line)) { view ->
            val session = view.page.session
            view.setViewport(4f, -1.5f, -1.5f)
            fun checkInk(left: Boolean, middle: Boolean, right: Boolean) {
                val pixels = view.image()
                assertTrue(listOf(250, 500, 750).map { Color.alpha(pixels.getPixel(it, 500)) > 0 } == listOf(left, middle, right))
            }
            fun sweep(x: Float) {
                view.send(MotionEvent.ACTION_DOWN, x, 100f, .5f)
                view.send(MotionEvent.ACTION_UP, x, 900f, .5f)
            }
            view.tools = InkTools(eraser = Eraser.Partial)
            checkInk(true, true, true)
            sweep(500f)
            checkInk(true, false, true)
            view.tools = InkTools(eraser = Eraser.Whole)
            sweep(250f)
            checkInk(false, false, true)
            session.undo()
            checkInk(true, false, true)
            session.undo()
            checkInk(true, true, true)
            session.redo()
            checkInk(true, false, true)
            view.setViewport(1f, 0f, 0f)
            checkInk(true, false, true)
        }
    }
}
