package app.nainote

import org.junit.Rule
import android.graphics.Canvas
import android.graphics.Color
import android.view.MotionEvent
import android.view.ViewGroup
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ActivityScenario
import app.nainote.core.EraseFilter as CoreEraseFilter
import app.nainote.core.NoteSession
import app.nainote.core.InkRange
import app.nainote.core.InkWindow
import app.nainote.feature.ink.Brush
import app.nainote.feature.ink.BrushPresetId
import app.nainote.feature.ink.ColorSlot
import app.nainote.feature.ink.EraseFilter
import app.nainote.feature.ink.Eraser
import app.nainote.feature.ink.Freehand
import app.nainote.feature.ink.InkPresetStore
import app.nainote.feature.ink.InkTools
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.InkPage
import app.nainote.feature.reader.PageSpace
import app.nainote.feature.ink.InkView
import app.nainote.feature.ink.PointCodec
import app.nainote.feature.ink.Stroke
import org.junit.Assert.assertTrue
import org.junit.Test

class InkInputTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    private fun withPage(strokes: List<Stroke> = emptyList(), gap: InkRange? = null, test: (InkView) -> Unit) {
        NoteSession().use { withPage(it.testPage(strokes, gap), test) }
    }

    private fun withPage(layer: InkPage, test: (InkView) -> Unit) {
        ActivityScenario.launch(ReaderPreviewActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val view = InkView(activity, layer) {}
                activity.setContentView(view, ViewGroup.LayoutParams(1000, 1000))
                view.layout(0, 0, 1000, 1000)
                test(view)
            }
        }
    }

    private fun InkView.image(background: Int = Color.TRANSPARENT) = createBitmap(width, height).also {
        it.eraseColor(background)
        draw(Canvas(it))
    }

    @Test fun highlighterPreviewAndHistoryMultiplyOncePerObject() = withPage { view ->
        val bitmap = createBitmap(1000, 1000)
        val paper = Color.rgb(80, 150, 200)
        fun checkInk(green: Int, blue: Int) {
            bitmap.eraseColor(paper)
            val canvas = Canvas(bitmap)
            canvas.drawRect(490f, 450f, 510f, 550f, android.graphics.Paint().apply { color = Color.BLACK })
            view.draw(canvas)
            assertTrue(bitmap.getPixel(500, 500) == Color.BLACK)
            for (x in listOf(250, 750)) {
                val pixel = bitmap.getPixel(x, 510)
                assertTrue("Unexpected ink ${Integer.toHexString(pixel)}", Color.alpha(pixel) == 255 &&
                    Color.red(pixel) == 80 && Color.green(pixel) in green - 2..green + 2 &&
                    Color.blue(pixel) in blue - 2..blue + 2)
                assertTrue(bitmap.getPixel(x, 515) == paper)
            }
        }
        view.tools = InkTools(activePreset = BrushPresetId.Highlighter)
        view.inkColor = 0x80FFEB3B.toInt()
        view.send(MotionEvent.ACTION_DOWN, 100f, 500f, 0f)
        view.send(MotionEvent.ACTION_MOVE, 900f, 500f, 1f)
        checkInk(144, 123)
        view.tools = InkTools()
        view.inkColor = Color.BLUE
        view.send(MotionEvent.ACTION_MOVE, 100f, 500f, 0f, extra = 70)
        checkInk(144, 123)
        view.send(MotionEvent.ACTION_UP, 900f, 500f, 1f)
        checkInk(144, 123)
        view.tools = InkTools(activePreset = BrushPresetId.Highlighter)
        view.inkColor = 0x80FFEB3B.toInt()
        view.send(MotionEvent.ACTION_DOWN, 100f, 500f, 1f)
        view.send(MotionEvent.ACTION_UP, 900f, 500f, 0f)
        checkInk(138, 76)
        assertTrue(view.page.session.undo())
        checkInk(144, 123)
        assertTrue(view.page.session.redo())
        checkInk(138, 76)
        view.setViewport(2f, -.5f, -.5f)
        view.send(MotionEvent.ACTION_DOWN, 100f, 500f, .5f)
        view.send(MotionEvent.ACTION_MOVE, 900f, 500f, .5f, extra = 70)
        view.send(MotionEvent.ACTION_CANCEL, 900f, 500f, .5f)
        view.setViewport(1f, 0f, 0f)
        checkInk(138, 76)
    }

    @Test fun translucentInkKeepsItsAlphaUnderRepeatedMarkerSegments() {
        val a = InkPoint(.1f, .5f, .5f)
        val b = InkPoint(.9f, .5f, .5f)
        val blue = Stroke(listOf(a, b), width = .04f, color = 0x800000ff.toInt())
        val marker = Stroke(listOf(a, b, a), brush = Freehand(0f, multiply = true),
            width = .04f, color = 0x80ff0000.toInt())
        withPage(listOf(blue, marker)) { view ->
            val image = createBitmap(1000, 1000)
            image.eraseColor(Color.WHITE)
            view.draw(Canvas(image))
            val pixel = image.getPixel(500, 500)
            assertTrue(Color.red(pixel) in 126..128 && Color.green(pixel) in 62..65 && Color.blue(pixel) in 126..128)
        }
    }

    @Test fun zoomedHighlighterRepairsBothCachesAcrossUndoAndReuse() = withPage { view ->
        val pixels = createBitmap(1000, 1000)
        fun checkBlue(center: Int) {
            pixels.eraseColor(Color.BLUE)
            view.draw(Canvas(pixels))
            assertTrue(Color.blue(pixels.getPixel(500, 500)) in center - 1..center + 1)
            assertTrue(Color.blue(pixels.getPixel(350, 500)) in 155..158)
        }
        view.setViewport(2f, -.5f, -.5f)
        view.tools = InkTools(activePreset = BrushPresetId.Highlighter)
        view.inkColor = 0x80FFEB3B.toInt()
        view.send(MotionEvent.ACTION_DOWN, 100f, 500f, .2f)
        view.send(MotionEvent.ACTION_UP, 900f, 500f, 1f)
        checkBlue(157)
        view.setViewport(2f, -.55f, -.5f)
        checkBlue(157)
        view.setViewport(2f, -.5f, -.5f)
        view.tools = InkTools(eraser = Eraser.Partial, eraseFilter = EraseFilter.MultiplyOnly)
        view.send(MotionEvent.ACTION_DOWN, 500f, 400f, .5f)
        view.send(MotionEvent.ACTION_UP, 500f, 600f, .5f)
        checkBlue(255)
        view.setViewport(1f, 0f, 0f)
        checkBlue(255)
        view.resetForReuse()
        checkBlue(255)
        assertTrue(view.page.session.undo())
        checkBlue(157)
        assertTrue(view.page.session.redo())
        checkBlue(255)
    }

    @Test fun bothErasersFilterByBlendAndRepairOverlappingInk() {
        val points = listOf(InkPoint(.1f, .5f, .5f), InkPoint(.9f, .5f, .5f))
        val normal = Stroke(points, width = .06f, color = Color.BLUE)
        val marker = Stroke(points, brush = Freehand(0f, multiply = true), width = .05f, color = 0x80ff0000.toInt())
        val top = Stroke(listOf(InkPoint(.2f, .5f, .5f)), width = .05f, color = Color.GREEN)
        for (mode in Eraser.entries) withPage(listOf(normal, marker, top)) { view ->
            view.setPageSpace(PageSpace(1f, 90))
            fun checkPixels(center: Int, side: Int) {
                val image = view.image()
                assertTrue(image.getPixel(500, 200) == Color.GREEN)
                for ((y, expected) in listOf(500 to center, 750 to side)) {
                    val pixel = image.getPixel(500, y)
                    assertTrue("Unexpected pixel ${Integer.toHexString(pixel)} at $y", Color.alpha(pixel) == 255 &&
                        Color.red(pixel) == 0 && Color.blue(pixel) in expected - 1..expected + 1)
                }
            }
            checkPixels(127, 127)
            view.tools = InkTools(eraser = mode, eraseFilter = EraseFilter.MultiplyOnly)
            view.send(MotionEvent.ACTION_DOWN, 400f, 500f, .5f)
            view.tools = InkTools(eraser = mode)
            view.send(MotionEvent.ACTION_UP, 600f, 500f, .5f)
            val side = if (mode == Eraser.Partial) 127 else 255
            checkPixels(255, side)
            assertTrue(view.page.session.undo())
            checkPixels(127, 127)
            assertTrue(view.page.session.redo())
            checkPixels(255, side)
            view.send(MotionEvent.ACTION_DOWN, 400f, 500f, .5f)
            view.send(MotionEvent.ACTION_UP, 600f, 500f, .5f)
            assertTrue(view.image().getPixel(500, 500) == Color.TRANSPARENT)
        }
    }

    @Test fun normalOnlyEraserPreservesMultiplyAndBallpointUsesUniformWidth() {
        val points = listOf(InkPoint(.1f, .5f, .5f), InkPoint(.9f, .5f, .5f))
        val normal = Stroke(points, width = .06f, color = Color.BLUE)
        val marker = Stroke(points, brush = Freehand(0f, multiply = true), width = .05f, color = 0x80ff0000.toInt())
        for (mode in Eraser.entries) withPage(listOf(normal, marker)) { view ->
            view.tools = InkTools(eraser = mode, eraseFilter = EraseFilter.NormalOnly)
            view.send(MotionEvent.ACTION_DOWN, 500f, 400f, .5f)
            view.send(MotionEvent.ACTION_UP, 500f, 600f, .5f)
            // API 26–28 modulates the destination, so draw on opaque paper as the reader does.
            val paper = Color.rgb(80, 150, 200)
            val center = view.image(paper).getPixel(500, 500)
            assertTrue("Expected surviving marker, got ${Integer.toHexString(center)}",
                Color.alpha(center) == 255 && Color.red(center) == 80 &&
                    Color.green(center) in 74..76 && Color.blue(center) in 99..101)
            assertTrue(view.page.session.undo())
            val restored = view.image(paper).getPixel(500, 500)
            assertTrue(Color.alpha(restored) == 255 && Color.red(restored) == 0 &&
                Color.green(restored) == 0 && Color.blue(restored) in 126..129)
        }
        withPage { view ->
            view.tools = InkTools(activePreset = BrushPresetId.Ballpoint)
            view.inkColor = Color.BLACK
            view.send(MotionEvent.ACTION_DOWN, 100f, 500f, 0f)
            view.send(MotionEvent.ACTION_UP, 900f, 500f, 1f)
            val stroke = view.page.objects.single()
            assertTrue(!stroke.brush.multiply && stroke.brush.thinning == 0f)
            assertTrue(stroke.brush.diameter(stroke.width, 0f) == stroke.brush.diameter(stroke.width, 1f))
        }
    }

    @Test fun presetStorePersistsChangesAndRecoversFromCorruption() {
        val prefs = storage.context.getSharedPreferences("${storage.name}ink_presets", android.content.Context.MODE_PRIVATE)
        val id = BrushPresetId.Ballpoint
        val custom = Brush(slot = ColorSlot.Green, width = 4.5f, pressure = true, multiply = true)
        InkPresetStore(prefs).update(id) { custom }
        val loaded = InkPresetStore(prefs).presets
        assertTrue(loaded[id] == custom)
        assertTrue(loaded[BrushPresetId.Pressure] == Brush.defaultFor(BrushPresetId.Pressure))
        assertTrue(prefs.edit().putFloat("Ballpoint_width", 999f).putString("Ballpoint_slot", "UNKNOWN_SLOT").commit())
        assertTrue(InkPresetStore(prefs).presets[id] == Brush.defaultFor(id).copy(pressure = true, multiply = true))
    }

    @Test fun lassoSelectsTranslatesAndUndoesMixedStrokes() {
        val normal = Stroke(listOf(InkPoint(.2f, .2f, .5f), InkPoint(.4f, .2f, .5f)), width = .04f, color = Color.BLUE)
        val marker = Stroke(listOf(InkPoint(.2f, .25f, .5f), InkPoint(.4f, .25f, .5f)),
            brush = Freehand(0f, multiply = true), width = .04f, color = 0x80ff0000.toInt())
        withPage(listOf(normal, marker)) { view ->
            assertTrue(Color.alpha(view.image().getPixel(300, 200)) == 255)
            view.tools = InkTools(lasso = true)
            // Encircle both strokes [0.15..0.45, 0.15..0.30].
            view.send(MotionEvent.ACTION_DOWN, 150f, 150f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 450f, 150f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 450f, 300f, .5f)
            view.send(MotionEvent.ACTION_UP, 150f, 300f, .5f)
            // Drag selection right by +0.30 and down by +0.40 -> now around (0.60, 0.60).
            view.send(MotionEvent.ACTION_DOWN, 300f, 220f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 600f, 620f, .5f)
            view.send(MotionEvent.ACTION_UP, 600f, 620f, .5f)
            val moved = view.image()
            assertTrue(Color.alpha(moved.getPixel(300, 200)) == 0)
            assertTrue(Color.alpha(moved.getPixel(600, 600)) == 255)
            // Undo restores strokes to original position.
            assertTrue(view.page.session.undo())
            val undone = view.image()
            assertTrue(Color.alpha(undone.getPixel(300, 200)) == 255)
            assertTrue(Color.alpha(undone.getPixel(600, 600)) == 0)
            // Redo moves them back.
            assertTrue(view.page.session.redo())
            assertTrue(Color.alpha(view.image().getPixel(600, 600)) == 255)
        }
    }

    @Test fun lassoSplitsPartiallyErasedStrokeByComponentAndUndoesAtomically() {
        val line = Stroke(
            listOf(InkPoint(.15f, .25f, .5f), InkPoint(.50f, .25f, .5f), InkPoint(.85f, .25f, .5f)),
            width = .04f,
            color = Color.BLUE,
        )
        withPage(listOf(line)) { view ->
            // Partially erase the middle around x=0.50 -> 2 surviving components.
            view.tools = InkTools(eraser = Eraser.Partial)
            view.send(MotionEvent.ACTION_DOWN, 500f, 150f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 500f, 350f, .5f)
            view.send(MotionEvent.ACTION_UP, 500f, 350f, .5f)
            assertTrue(view.page.objects.first().visible.size == 2)
            assertTrue(Color.alpha(view.image().getPixel(250, 250)) == 255)
            assertTrue(Color.alpha(view.image().getPixel(500, 250)) == 0)
            assertTrue(Color.alpha(view.image().getPixel(750, 250)) == 255)

            // Lasso ONLY the right component (index 1, [0.58..0.90, 0.15..0.35]) and drag down to y=0.60.
            // Using index 1 specifically guards against pre-rebind refreshSelectionBounds dropping non-leading indices.
            view.tools = InkTools(lasso = true)
            view.send(MotionEvent.ACTION_DOWN, 580f, 150f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 900f, 150f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 900f, 350f, .5f)
            view.send(MotionEvent.ACTION_UP, 580f, 350f, .5f)

            view.send(MotionEvent.ACTION_DOWN, 750f, 250f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 750f, 600f, .5f)
            view.send(MotionEvent.ACTION_UP, 750f, 600f, .5f)

            val moved = view.image()
            assertTrue(view.page.objects.size == 2)
            assertTrue(Color.alpha(moved.getPixel(750, 250)) == 0)
            assertTrue(Color.alpha(moved.getPixel(750, 600)) == 255)
            assertTrue(Color.alpha(moved.getPixel(250, 250)) == 255)

            // Drag the rebound selection a second time down to y=0.75 without re-lassoing.
            view.send(MotionEvent.ACTION_DOWN, 750f, 600f, .5f)
            view.send(MotionEvent.ACTION_MOVE, 750f, 750f, .5f)
            view.send(MotionEvent.ACTION_UP, 750f, 750f, .5f)
            assertTrue(view.page.objects.size == 2)
            assertTrue(Color.alpha(view.image().getPixel(750, 750)) == 255)
            assertTrue(Color.alpha(view.image().getPixel(750, 600)) == 0)

            // Undo drag 2, then undo drag 1 in ONE step -> restores original right component!
            assertTrue(view.page.session.undo())
            assertTrue(view.page.session.undo())
            val undone = view.image()
            assertTrue(Color.alpha(undone.getPixel(750, 250)) == 255)
            assertTrue(Color.alpha(undone.getPixel(750, 600)) == 0)
            assertTrue(Color.alpha(undone.getPixel(250, 250)) == 255)

            // Redo drag 1 moves it back.
            assertTrue(view.page.session.redo())
            assertTrue(Color.alpha(view.image().getPixel(750, 600)) == 255)
        }
    }

    @Test fun readerHistoryStopsAtCoreLimitAndRestoresCanonicalIds() = withPage { view ->
        val session = view.page.session
        repeat(101) {
            view.send(MotionEvent.ACTION_DOWN, 100f, 500f, .5f)
            view.send(MotionEvent.ACTION_UP, 900f, 500f, .5f)
        }
        fun visibleIds() = view.page.objects.filter { it.visible.isNotEmpty() }.map { requireNotNull(it.objectId) }
        val ids = visibleIds()
        assertTrue(ids.distinct().size == 101)
        repeat(100) { assertTrue(session.canUndo && session.undo()) }
        assertTrue(!session.canUndo && !session.undo() && visibleIds() == ids.take(1))
        repeat(100) { assertTrue(session.canRedo && session.redo()) }
        assertTrue(!session.canRedo && !session.redo() && visibleIds() == ids)
    }

    @Test fun variableWidthSidesMatchWholeEraserInBothDirections() {
        // Radii 50 and 200 px, centres 250 px apart. At x=350 the tangent is
        // 100 px from the axis. The old perpendicular strip reached only 80 px
        // and neither endpoint disk reaches this column outside the axis.
        val points = listOf(InkPoint(.3f, .5f, .25f), InkPoint(.55f, .5f, 1f))
        for (samples in listOf(points, points.reversed())) NoteSession().use { core ->
            val page = core.testPage(listOf(Stroke(samples, brush = Freehand(1f), width = .2f)))
            withPage(page) { view ->
                val image = view.image()
                for (y in listOf(390, 410, 590, 610)) {
                    val tap = PointCodec.encode(listOf(InkPoint(.35f, y / 1000f, .5f)))
                    val hit = core.eraseBatch(page.unitId, false, .0001, InkWindow(0f, 0f, 1f, 1f), tap, false, CoreEraseFilter.ALL).touched > 0u
                    core.cancelErase()
                    assertTrue("Unexpected core hit at $y", hit == (y in 400..600))
                    assertTrue("Incorrect side at $y", (Color.alpha(image.getPixel(350, y)) > 100) == hit)
                }
            }
        }
    }

    @Test fun fractionalCapPixelsMatchCoreHitTesting() {
        val line = Stroke(listOf(InkPoint(0f, .5f, 0f), InkPoint(1f, .5f, 1f)),
            brush = Freehand(1f), width = .2f)
        NoteSession().use { core ->
            val page = core.testPage(listOf(line), InkRange(.5, 1.0))
            val window = InkWindow(0f, 0f, 1f, 1f)
            withPage(page) { view ->
                // The midpoint radius is (8 + 200) / 2 = 104 px. Mean pressure would give 100 px.
                val image = view.image()
                for (y in listOf(602, 606)) {
                    val tap = PointCodec.encode(listOf(InkPoint(.5f, y / 1000f, .5f)))
                    val hit = core.eraseBatch(page.unitId, false, .0001, window, tap, false, CoreEraseFilter.ALL).touched > 0u
                    core.cancelErase()
                    assertTrue(hit == (y == 602))
                    assertTrue((Color.alpha(image.getPixel(500, y)) > 100) == hit)
                }
            }
        }
    }

    @Test fun repeatedPartialGesturePreservesRedoAndTheOriginalGap() = withPage { view ->
        view.send(MotionEvent.ACTION_DOWN, 100f, 500f, .5f)
        view.send(MotionEvent.ACTION_UP, 900f, 500f, .5f)
        fun cut() {
            view.tools = InkTools(eraser = Eraser.Partial)
            view.send(MotionEvent.ACTION_DOWN, 500f, 300f, .5f)
            view.send(MotionEvent.ACTION_UP, 500f, 700f, .5f)
        }
        cut()
        val gap = view.page.objects.first().visible.map { it.span }
        assertTrue(gap.size == 2)
        view.tools = InkTools()
        view.send(MotionEvent.ACTION_DOWN, 500f, 500f, .5f)
        view.send(MotionEvent.ACTION_UP, 500f, 500f, .5f)
        val session = view.page.session
        assertTrue(session.undo())
        cut()
        assertTrue(gap == view.page.objects.first().visible.map { it.span })
        assertTrue(session.canRedo && session.redo())
        assertTrue(Color.alpha(view.image().getPixel(500, 500)) > 0)
    }

    @Test fun stylusInputSurvivesCoreSnapshotAndRedraw() {
        val (bytes, original) = NoteSession().use { note ->
            val layer = note.testPage()
            withPage(layer) { view ->
                view.send(MotionEvent.ACTION_DOWN, 200f, 500f, .8f)
                view.send(MotionEvent.ACTION_MOVE, 500f, 500f, .6f)
                view.send(MotionEvent.ACTION_UP, 800f, 500f, 0f)
            }
            note.snapshot() to layer.objects.single()
        }
        NoteSession.fromSnapshot(bytes).use { note ->
            withPage(note.loadTestPage()) { view ->
                val restored = view.page.objects.single()
                assertTrue(original.objectId == restored.objectId && original.points == restored.points)
                assertTrue(Color.alpha(view.image().getPixel(500, 500)) > 100)
            }
        }
    }

    @Test fun tapsRetainPressureWhenLiftHasZeroPressure() = withPage { page ->
        page.send(MotionEvent.ACTION_DOWN, 300f, 500f, 1f)
        page.send(MotionEvent.ACTION_UP, 300f, 500f, 0f)
        page.send(MotionEvent.ACTION_DOWN, 700f, 500f, 0f)
        page.send(MotionEvent.ACTION_UP, 700f, 500f, 0f)
        page.send(MotionEvent.ACTION_DOWN, 500f, 500f, 0f)
        page.send(MotionEvent.ACTION_MOVE, 500f, 500f, 1f)
        page.send(MotionEvent.ACTION_UP, 500f, 500f, 0f)
        val bitmap = page.image()
        fun diameter(x: Int) = (490..510).count { Color.alpha(bitmap.getPixel(x, it)) > 100 }
        assertTrue(diameter(700) > 0 && diameter(500) == diameter(300) && diameter(300) >= diameter(700) + 3)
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
        session.undo()
        assertTrue(!session.canUndo && view.page.objects.single().visible.isEmpty())
        session.redo()
        checkClipped()
    }

    @Test fun bothErasersReenterWithoutSweepingTheEdgeAndCancelAsOneGesture() {
        for (mode in Eraser.entries) {
            val dots = listOf(.2f, .5f, .8f).map { y -> Stroke(listOf(InkPoint(.995f, y, .5f))) }
            withPage(dots) { view ->
                view.tools = InkTools(eraser = mode)
                val session = view.page.session
                fun visible() = view.page.objects.map { it.visible.isNotEmpty() }
                fun sweep(end: Int) {
                    view.send(MotionEvent.ACTION_DOWN, 700f, 200f, .5f)
                    view.send(MotionEvent.ACTION_MOVE, 1100f, 200f, .5f)
                    view.send(MotionEvent.ACTION_MOVE, 1100f, 800f, .5f)
                    view.send(MotionEvent.ACTION_MOVE, 700f, 800f, .5f)
                    view.send(end, 600f, 800f, .5f)
                }
                sweep(MotionEvent.ACTION_CANCEL)
                assertTrue(visible().all { it } && !session.canUndo)
                sweep(MotionEvent.ACTION_UP)
                assertTrue(visible() == listOf(false, true, false))
                session.undo()
                assertTrue(visible().all { it } && !session.canUndo)
                session.redo()
                assertTrue(visible() == listOf(false, true, false))
            }
        }
    }

    @Test fun zoomedEraserSkipsHiddenInkAndKeepsFastCrossingsBetweenOutsideSamples() {
        val dots = listOf(.5f, .85f).map { x -> Stroke(listOf(InkPoint(x, .5f, .5f))) }
        withPage(dots) { view ->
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
        page.send(MotionEvent.ACTION_DOWN, 100f, 100f, .5f)
        repeat(PointCodec.MAX_POINTS / 128 + 1) { page.send(MotionEvent.ACTION_MOVE, 100f, 100f, .5f, 127) }
        page.send(MotionEvent.ACTION_UP, 500f, 500f, 0f)
        assertTrue(Color.alpha(page.image().getPixel(500, 500)) == 0)
    }

    @Test fun rotatedInputStaysInIntrinsicSpace() {
        withPage { page ->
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
        val line = Stroke(listOf(InkPoint(.1f, .5f, .5f), InkPoint(.9f, .5f, .5f)))
        withPage(listOf(line), InkRange(.4, .6)) { page ->
            val original = page.page.objects.single()
            page.setPageSpace(PageSpace(1f, 90))
            assertTrue(Color.alpha(page.image().getPixel(500, 200)) > 100)
            page.tools = InkTools(eraser = Eraser.Whole)
            page.send(MotionEvent.ACTION_DOWN, 500f, 200f, .5f)
            page.send(MotionEvent.ACTION_UP, 500f, 200f, 0f)
            val result = page.image()
            assertTrue(Color.alpha(result.getPixel(500, 200)) == 0)
            assertTrue(Color.alpha(result.getPixel(500, 800)) > 100)
            val saved = page.page.objects.single()
            assertTrue(original.objectId == saved.objectId && line.pointsBin.contentEquals(saved.pointsBin))
            assertTrue(saved.visible.single().span == InkRange(.6, 1.0))
            page.page.session.undo()
            assertTrue(page.page.objects.single().visible.map { it.span } == original.visible.map { it.span })
            page.page.session.redo()
            assertTrue(page.page.objects.single().visible.map { it.span } == saved.visible.map { it.span })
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
        assertTrue(!session.canUndo && !session.undo())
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
        assertTrue(view.page.objects.last().visible.isEmpty())
        session.redo()
        checkDots(true, true)
        assertTrue(view.page.objects.map { it.objectId } == ids)
        view.tools = InkTools()
        tap(500f)
        assertTrue(!session.canRedo && !session.redo())
        view.setViewport(1f, 0f, 0f)
        assertTrue(Color.alpha(view.image().getPixel(500, 500)) > 0)
    }

    @Test fun sideSweepKeepsThickInkAndRedoUntilTheCentrelineIsHit() {
        val line = Stroke(listOf(InkPoint(.5f, .3f, .5f), InkPoint(.5f, .7f, .5f)), width = .03f)
        withPage(listOf(line)) { view ->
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

    @Test fun localRepairRestoresOverlappingInkInDrawingOrder() {
        // Both long lines cross the dirty rectangle with their endpoints outside it.
        val line = listOf(InkPoint(.1f, .516f, .5f), InkPoint(.9f, .516f, .5f))
        val red = Stroke(line, width = .02f, color = 0xffff0000.toInt())
        val blue = Stroke(line, width = .02f, color = 0x800000ff.toInt())
        val dot = Stroke(listOf(InkPoint(.5f, .5f, .5f)), width = .02f)
        withPage(listOf(red, blue, dot)) { view ->
            val before = view.image()
            val blend = before.getPixel(500, 516)
            assertTrue(Color.blue(blend) > Color.red(blend) && Color.red(blend) > 0)
            view.tools = InkTools(eraser = Eraser.Partial, eraserDiameterDp = 4f)
            view.send(MotionEvent.ACTION_DOWN, 500f, 500f, .5f)
            view.send(MotionEvent.ACTION_UP, 500f, 500f, .5f)
            val after = view.image()
            assertTrue(Color.alpha(after.getPixel(500, 500)) == 0)
            for (x in 465..535) assertTrue(after.getPixel(x, 516) == blend)
        }
    }

    @Test fun partialSweepRepairsZoomAndPreservesSeparateComponents() {
        val line = Stroke(listOf(InkPoint(.1f, .5f, .8f), InkPoint(.9f, .5f, .8f)))
        withPage(listOf(line)) { view ->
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
