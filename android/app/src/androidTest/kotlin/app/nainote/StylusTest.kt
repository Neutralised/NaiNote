package app.nainote

import android.database.sqlite.SQLiteDatabase
import android.os.SystemClock
import androidx.activity.compose.setContent
import app.nainote.feature.ink.PenRouter
import androidx.compose.ui.semantics.SemanticsActions
import android.view.InputDevice
import android.view.MotionEvent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.lifecycle.ViewModelProvider
import app.nainote.core.NoteSession
import app.nainote.data.pdf.toPaper
import app.nainote.data.core.toStroke
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class StylusTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @get:Rule(order = 1) val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    private fun write(end: Int, number: Int = 1, wide: Boolean = false,
                      router: PenRouter? = null, missing: Boolean = false, beforeLift: (() -> Unit)? = null) {
        val page = hasContentDescription(if (missing) "底图暂缺第 $number 页" else "课件第 $number 页")
        ui.waitUntil(10000) { ui.onAllNodes(page).fetchSemanticsNodes().isNotEmpty() }
        val bounds = ui.onNode(page).fetchSemanticsNode().boundsInRoot
        val start = SystemClock.uptimeMillis()
        val pen = MotionEvent.PointerProperties().apply { id = 0; toolType = MotionEvent.TOOL_TYPE_STYLUS }
        val coords = MotionEvent.PointerCoords().apply {
            x = if (wide) bounds.center.x - bounds.width / 3 else bounds.center.x
            y = bounds.center.y
            pressure = .5f
        }
        for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_MOVE, end)) {
            if (action == end) beforeLift?.invoke()
            ui.runOnUiThread {
                val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, 1, arrayOf(pen),
                    arrayOf(coords), 0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_STYLUS, 0)
                if (action == MotionEvent.ACTION_MOVE) {
                    coords.x += if (wide) bounds.width * 2 / 3 else 60f
                    event.addBatch(SystemClock.uptimeMillis(), arrayOf(coords), 0)
                }
                if (router == null) ui.activity.dispatchTouchEvent(event)
                else router.dispatch(event) { false }
                event.recycle()
            }
        }
    }

    private fun currentNote() = ui.runOnIdle {
        ViewModelProvider(ui.activity)[PreviewInk::class.java].open(ui.activity, false)
    }

    private fun snapshot(): ByteArray {
        val note = currentNote()
        val result = ui.runOnIdle { note.pdfSnapshot() }
        return runBlocking { withTimeout(10000) { result.await() } }
    }

    private fun firstStroke() = NoteSession.fromSnapshot(snapshot()).use { it.view().pages.first().strokes.single() }
    private fun click(text: String) {
        ui.waitUntil(5000) { ui.onAllNodes(hasText(text) and isEnabled()).fetchSemanticsNodes().isNotEmpty() }
        ui.onNodeWithText(text).performScrollTo().performClick()
    }

    @Test fun ballpointSettingsAndResetSurviveActivityRecreation() {
        val pressure = ui.onNodeWithContentDescription("启用压感")
        val multiply = ui.onNodeWithContentDescription("正片叠底")
        fun reopen() {
            ui.onNodeWithText("完成").performClick()
            ui.activityRule.scenario.recreate()
            click("圆珠笔")
        }
        click("圆珠笔")
        click("圆珠笔")
        pressure.assertIsOff().performClick()
        multiply.assertIsOff().performClick()
        ui.onNodeWithContentDescription("笔刷粗细").performSemanticsAction(SemanticsActions.SetProgress) {
            assertTrue(it(3f))
        }
        reopen()
        pressure.assertIsOn()
        multiply.assertIsOn()
        ui.onNodeWithText("%.2f×".format(3f)).assertIsDisplayed()
        ui.onNodeWithText("恢复默认").performClick()
        reopen()
        pressure.assertIsOff()
        multiply.assertIsOff()
        ui.onNodeWithText("%.2f×".format(1f)).assertIsDisplayed()
    }

    @Test fun resetBeforeRecompositionPersistsDefaultWidth() {
        click("压感笔")
        val resize = ui.onNodeWithContentDescription("笔刷粗细").fetchSemanticsNode()
            .config[SemanticsActions.SetProgress].action!!
        val reset = ui.onNodeWithText("恢复默认").fetchSemanticsNode().config[SemanticsActions.OnClick].action!!
        // Both callbacks must run before Compose can deliver another frame.
        ui.runOnUiThread {
            assertTrue(resize(2f))
            assertTrue(reset())
        }
        ui.onNodeWithText("%.2f×".format(1f)).assertIsDisplayed()
        ui.onNodeWithText("完成").performClick()
        ui.activityRule.scenario.recreate()
        click("压感笔")
        ui.onNodeWithText("%.2f×".format(1f)).assertIsDisplayed()
    }

    @Test fun highlighterMultipliesPdfAndFilterSurvivesModeSwitch() {
        val pdf = hasContentDescription("课件第 1 页")
        ui.waitUntil(10000) { ui.onAllNodes(pdf).fetchSemanticsNodes().isNotEmpty() }
        // The visible midpoint can differ from the physical page center on short screens.
        fun pixels() = ui.onNode(pdf).captureToImage().toPixelMap()
        val before = pixels()
        val y = before.height / 2
        val x = (before.width / 5..before.width * 4 / 5).minBy { before[it, y].red }
        val paper = before[x, y]
        click("荧光笔")
        write(MotionEvent.ACTION_UP, wide = true)
        val marker = firstStroke().pen
        assertTrue(marker.multiply && marker.color == 0x80FFEB3Bu && marker.width == .025f && marker.thinning == 0f)
        val ink = pixels()[x, y]
        assertTrue("Expected colored PDF, found $paper", paper.red < .95f || paper.green < .9f)
        assertEquals(paper.red, ink.red, .015f)
        assertEquals(paper.green * .961f, ink.green, .015f)
        assertEquals(paper.blue * .614f, ink.blue, .015f)
        click("压感笔")
        write(MotionEvent.ACTION_UP, wide = true)
        click("整笔擦除")
        click("仅正片叠底")
        click("局部擦除")
        ui.onNodeWithText("仅正片叠底").assertIsSelected()
        val note = currentNote()
        val page = ui.runOnIdle { note.session.page(checkNotNull(note.reader.document).pages.first().unitId) }
        fun awaitParts(count: Int) {
            ui.waitUntil(5000) {
                ui.runOnUiThread {
                    page.objects.single { it.brush.multiply }.visible.size == count &&
                        page.objects.single { !it.brush.multiply }.visible.size == 1
                }
            }
        }
        write(MotionEvent.ACTION_CANCEL, beforeLift = { awaitParts(2) })
        awaitParts(1)
        write(MotionEvent.ACTION_UP)
        NoteSession.fromSnapshot(snapshot()).use { saved ->
            val strokes = saved.view().pages.first().strokes
            assertEquals(2, strokes.single { it.pen.multiply }.toStroke().visible.size)
            assertTrue(strokes.single { !it.pen.multiply }.partialErases.isEmpty())
        }
    }

    @Test fun writingWithoutThePdfSurvivesRestorationUndoAndReopen() {
        val library = storage.library()
        val source = java.io.File.createTempFile("missing", ".pdf", storage.context.cacheDir)
        val uri = android.net.Uri.fromFile(source)
        val router = PenRouter()
        val model = ui.runOnIdle {
            LibraryModel(library).also { model ->
                ui.activity.setContent { LibraryScreen(model, router) }
            }
        }
        val bytes = storage.context.assets.open("reader.pdf").use { it.readBytes() } + "\n% ${source.name}\n".toByteArray()
        val hash = java.security.MessageDigest.getInstance("SHA-256").digest(bytes).toHexString()
        val original = java.io.File(storage.context.filesDir, "$hash.pdf")
        fun awaitPage(description: String) = ui.waitUntil(10000) {
            ui.onAllNodesWithContentDescription(description).fetchSemanticsNodes().isNotEmpty()
        }
        try {
            source.writeBytes(bytes)
            val entry = runBlocking { library.importPdf(uri) }
            assertTrue(original.delete())
            ui.waitUntil(10000) { !model.busy }
            ui.runOnIdle { model.open(entry) }
            awaitPage("底图暂缺第 1 页")
            ui.onNodeWithText("底图暂缺 · 补回原件").performClick()
            ui.onNodeWithText(hash, substring = true).assertExists()
            ui.onNodeWithText("关联页码　1、2、3、4").assertExists()
            ui.onNodeWithText("重试加载").performClick()
            ui.waitUntil(10000) { ui.onAllNodesWithText("大小异常", substring = true).fetchSemanticsNodes().isNotEmpty() }
            write(MotionEvent.ACTION_UP, router = router, missing = true)
            ui.waitUntil(10000) { ui.onAllNodes(hasText("撤销") and isEnabled()).fetchSemanticsNodes().isNotEmpty() }
            ui.runOnIdle { model.recoverPdf(entry.docId, uri) }
            awaitPage("课件第 1 页")
            click("撤销")
            click("重做")
            ui.waitUntil(10000) { ui.onAllNodes(hasText("撤销") and isEnabled()).fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText("返回笔记库").performClick()
            ui.waitUntil(10000) { !model.busy }
            assertEquals(entry.docId, runBlocking { library.list() }.single().docId)
            ui.runOnIdle { model.open(entry) }
            awaitPage("课件第 1 页")
            click("页面")
            ui.onNodeWithText("PDF P.1 · 1 笔").assertExists()
        } finally {
            ui.runOnIdle { model.close() }
            ui.waitUntil(10000) { !model.busy }
            source.delete()
            original.delete()
        }
    }

    @Test fun failedSaveRequiresConfirmationAndReleasesTheNoteForReopen() {
        val library = storage.library()
        val source = java.io.File.createTempFile("lesson", ".pdf", storage.context.cacheDir)
        val entry = try {
            storage.context.assets.open("reader.pdf").use { input -> source.outputStream().use { input.copyTo(it) } }
            runBlocking { library.importPdf(android.net.Uri.fromFile(source)) }
        } finally { source.delete() }
        val router = PenRouter()
        val model = ui.runOnIdle {
            val model = LibraryModel(library)
            ui.activity.setContent { LibraryScreen(model, router) }
            model
        }
        fun open() {
            ui.waitUntil(10000) { !model.busy }
            ui.runOnIdle { model.open(entry) }
            ui.waitUntil(10000) { ui.onAllNodesWithContentDescription("课件第 1 页").fetchSemanticsNodes().isNotEmpty() }
        }
        open()
        write(MotionEvent.ACTION_UP, router = router)
        ui.waitUntil(5000) { ui.onAllNodes(hasText("撤销") and isEnabled()).fetchSemanticsNodes().isNotEmpty() }
        SQLiteDatabase.openDatabase(storage.context.getDatabasePath(storage.name).path, null,
            SQLiteDatabase.OPEN_READWRITE or SQLiteDatabase.ENABLE_WRITE_AHEAD_LOGGING).use { db ->
            db.execSQL("CREATE TRIGGER fail BEFORE UPDATE ON writers BEGIN SELECT RAISE(ABORT, 'test'); END")
            write(MotionEvent.ACTION_UP, router = router)
            ui.waitUntil(5000) { ui.onAllNodesWithText("保存失败，点击重试").fetchSemanticsNodes().isNotEmpty() }
            ui.runOnIdle { ui.activity.onBackPressedDispatcher.onBackPressed() }
            ui.onNodeWithText("继续编辑").assertIsDisplayed().performClick()
            ui.onNodeWithText("保存失败，点击重试").assertIsDisplayed()
            ui.onNodeWithText("返回笔记库").assertIsDisplayed().performClick()
            ui.onNodeWithText("放弃并返回").assertIsDisplayed().performClick()
            db.execSQL("DROP TRIGGER fail")
        }
        open()
        ui.onNodeWithText("已保存到本机").assertIsDisplayed()
        ui.runOnIdle {
            val opened = checkNotNull(model.editor)
            val pageId = checkNotNull(opened.reader.document).pages.first().unitId
            assertEquals(1, opened.reader.ink.page(pageId).objects.size)
        }
        ui.onNodeWithText("返回笔记库").assertIsDisplayed().performClick()
        ui.waitUntil(10000) { !model.busy }
    }

    @Test fun latePenUpAndUndoAfterViewModelClearsAreIgnored() {
        write(MotionEvent.ACTION_UP)
        val note = currentNote()
        firstStroke()
        ui.runOnIdle { assertTrue(note.session.canUndo) }
        write(MotionEvent.ACTION_UP) { ui.runOnIdle { ui.activity.viewModelStore.clear() } }
        ui.runOnIdle {
            assertTrue(!note.session.undo())
            assertTrue(!note.session.redo())
            val id = checkNotNull(note.reader.document).pages.first().unitId
            assertEquals(1, note.session.page(id).objects.size)
        }
    }

    @Test fun failedTransactionRollsBackAndRetriesOriginalStroke() {
        ui.waitUntil(10000) { ui.onAllNodesWithText("已保存到本机").fetchSemanticsNodes().isNotEmpty() }
        SQLiteDatabase.openDatabase(storage.context.getDatabasePath(storage.name).path, null,
            SQLiteDatabase.OPEN_READWRITE or SQLiteDatabase.ENABLE_WRITE_AHEAD_LOGGING).use { db ->
            db.execSQL("CREATE TRIGGER fail BEFORE UPDATE ON writers BEGIN SELECT RAISE(ABORT, 'test'); END")
            write(MotionEvent.ACTION_UP)
            ui.waitUntil(5000) { ui.onAllNodesWithText("保存失败，点击重试").fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText("撤销").assertIsNotEnabled()
            write(MotionEvent.ACTION_UP)
            db.execSQL("DROP TRIGGER fail")
            ui.onNodeWithText("保存失败，点击重试").performClick()
            val id = firstStroke().objectId
            ui.onNodeWithText("已保存到本机").assertIsDisplayed()
            click("整笔擦除")
            write(MotionEvent.ACTION_CANCEL)
            assertEquals(id, firstStroke().objectId)
            assertTrue(firstStroke().erasedBy.isEmpty())
            write(MotionEvent.ACTION_UP)
            assertTrue(firstStroke().erasedBy.isNotEmpty())
            write(MotionEvent.ACTION_UP)
            assertEquals(id, firstStroke().objectId)
        }
    }

    @Test fun newSessionRestoresPartialEraseAndDrainsQueuedRedo() {
        write(MotionEvent.ACTION_UP, wide = true)
        click("局部擦除")
        write(MotionEvent.ACTION_UP)
        val cut = firstStroke()
        val note = currentNote()
        val id = ui.runOnIdle { checkNotNull(note.reader.document).pages.first().unitId }
        click("撤销")
        assertTrue(firstStroke().partialErases.isEmpty())
        val reopened = ui.runOnIdle {
            assertTrue(note.session.redo())
            note.reader.close()
            PreviewInk().open(storage.context, false)
        }
        try {
            ui.waitUntil(10000) { reopened.reader.document != null || reopened.failure != null }
            ui.runOnIdle {
                reopened.failure?.let { throw it }
                assertEquals(id, checkNotNull(reopened.reader.document).pages.first().unitId)
                val stroke = reopened.session.page(id).objects.single()
                assertEquals(cut.objectId, stroke.objectId)
                assertEquals(cut.toStroke().visible.map { it.span }, stroke.visible.map { it.span })
                assertTrue(!reopened.session.canUndo && !reopened.session.canRedo)
            }
        } finally {
            ui.runOnIdle { reopened.reader.close() }
        }
    }

    @Test fun partialEraseRoundTripsThroughReaderSnapshot() {
        write(MotionEvent.ACTION_UP, wide = true)
        val original = firstStroke()
        click("局部擦除")
        write(MotionEvent.ACTION_UP)
        val cut = firstStroke()
        assertEquals(1, cut.partialErases.size)
        assertEquals(2, cut.toStroke().visible.size)
        val note = currentNote()
        val preview = ui.runOnIdle {
            val page = checkNotNull(note.reader.document).pages.first()
            note.session.page(page.unitId).objects.single().visible.map { it.span }
        }
        assertEquals(preview, cut.toStroke().visible.map { it.span })
        click("撤销")
        val restored = firstStroke()
        assertEquals(original.objectId, restored.objectId)
        assertTrue(restored.partialErases.isEmpty() && restored.erasedBy.isEmpty())
        assertTrue(original.pointsBin.contentEquals(restored.pointsBin))
        click("重做")
        assertEquals(cut.partialErases, firstStroke().partialErases)
    }

    @Test fun newStrokeAfterUndoKeepsOriginalHiddenInSnapshot() {
        write(MotionEvent.ACTION_UP)
        val id = firstStroke().objectId
        click("撤销")
        write(MotionEvent.ACTION_UP, wide = true)
        NoteSession.fromSnapshot(snapshot()).use { core ->
            val strokes = core.view().pages.first().strokes
            assertEquals(2, strokes.size)
            assertTrue(strokes.single { it.objectId == id }.creationUndone)
            assertTrue(strokes.single { it.objectId != id }.toStroke().visible.isNotEmpty())
            assertTrue(!core.canUndo() && !core.canRedo())
        }
    }

    @Test fun readerCommitsOnlyCompletedGesturesAndReplaysWholeErases() {
        val note = currentNote()
        write(MotionEvent.ACTION_CANCEL)
        val original = NoteSession.fromSnapshot(snapshot()).use { it.view() }
        val pages = ui.runOnIdle { checkNotNull(note.reader.document).pages }
        assertEquals(4, original.pages.size)
        assertEquals(pages.map { it.unitId }, original.pages.map { it.unitId })
        assertEquals(pages.map { it.source.toPaper() }, original.pages.map { it.paper })
        assertTrue(original.pages.all { it.strokes.isEmpty() })
        write(MotionEvent.ACTION_UP)
        val line = firstStroke()
        assertEquals(4, line.toStroke().points.size)
        click("整笔擦除")
        val layer = ui.runOnIdle { note.session.page(pages.first().unitId) }
        write(MotionEvent.ACTION_CANCEL) {
            // Wait for at least one real frame and native preview before cancelling.
            ui.waitUntil(5000) { ui.runOnUiThread { layer.objects.single().visible.isEmpty() } }
        }
        assertTrue(firstStroke().erasedBy.isEmpty())
        assertTrue(ui.runOnIdle { layer.objects.single().visible.isNotEmpty() })
        write(MotionEvent.ACTION_UP)
        val firstErase = firstStroke().erasedBy.single()
        click("撤销")
        assertTrue(firstStroke().erasedBy.isEmpty())
        click("重做")
        assertEquals(firstErase, firstStroke().erasedBy.single())
        click("撤销")
        click("撤销")
        assertTrue(firstStroke().creationUndone)
        assertTrue(firstStroke().toStroke().visible.isEmpty())
        click("重做")
        assertEquals(line.objectId, firstStroke().objectId)
        ui.activityRule.scenario.recreate()
        NoteSession.fromSnapshot(snapshot()).use { assertEquals(original.docId, it.view().docId) }
    }

    @Test fun cancelDiscardsPreviewAndPenCapturesHistory() {
        write(MotionEvent.ACTION_CANCEL)
        ui.onNodeWithText("已取消", substring = true).assertIsDisplayed()
        write(MotionEvent.ACTION_UP)
        ui.onNodeWithText("本页 1 笔 · 4 点（历史 1）", substring = true).assertIsDisplayed()
        val first = ui.onNodeWithContentDescription("课件第 1 页")
        val top = first.fetchSemanticsNode().boundsInRoot.top
        first.performTouchInput { swipeUp(startY = height * .7f, endY = height * .4f, durationMillis = 650) }
        assertTrue(first.fetchSemanticsNode().boundsInRoot.top < top)
        ui.onNodeWithText("本页 1 笔", substring = true).assertIsDisplayed()
    }

    @Test fun secondPageInkSurvivesLongNoteAndActivityRecreation() {
        val second = hasContentDescription("课件第 2 页")
        fun showPage() {
            ui.waitUntil(10000) { ui.onAllNodes(hasScrollToIndexAction()).fetchSemanticsNodes().isNotEmpty() }
            ui.onNode(hasScrollToIndexAction()).performScrollToNode(hasText("第 2 页   /   4"))
            ui.waitUntil(10000) { ui.onAllNodes(second).fetchSemanticsNodes().isNotEmpty() }
            ui.onNode(second).performScrollTo()
        }
        fun checkCenter() {
            val pixels = ui.onNode(second).captureToImage().toPixelMap()
            val color = pixels[pixels.width / 2, pixels.height / 2]
            assertTrue("Expected blue ink over orange center, found $color", color.blue > color.red + .3f)
        }
        showPage()
        write(MotionEvent.ACTION_UP, 2)
        checkCenter()
        ui.onNode(hasScrollToIndexAction()).performScrollToNode(hasText("第 1 页批注"))
        ui.onNodeWithText("第 1 页批注").performClick()
        showPage()
        checkCenter()
        ui.activityRule.scenario.recreate()
        showPage()
        checkCenter()
    }

    @Test fun pinchPanAndResetPreserveStrokeCoordinates() {
        val page = ui.onNodeWithContentDescription("课件第 1 页")
        ui.waitUntil(10000) { ui.onAllNodesWithContentDescription("课件第 1 页").fetchSemanticsNodes().isNotEmpty() }
        page.performTouchInput {
            down(0, centerLeft + Offset(width * .35f, 0f))
            down(1, centerRight - Offset(width * .35f, 0f))
            updatePointerBy(0, Offset(-width * .15f, 0f))
            updatePointerBy(1, Offset(width * .15f, 0f))
            move()
            up(1)
            up(0)
        }
        val reset = ui.onNodeWithText("复位", substring = true)
        reset.assertIsDisplayed()
        page.performTouchInput { swipe(center, center + Offset(width * .2f, 0f), 400) }
        write(MotionEvent.ACTION_UP)
        fun checkInk(x: Float) {
            val pixels = page.captureToImage().toPixelMap()
            val color = pixels[(pixels.width * x).toInt(), pixels.height / 2]
            assertTrue("Expected ink at $x, got $color", color.blue > color.red + .3f)
        }
        checkInk(.51f)
        reset.performClick()
        reset.assertDoesNotExist()
        checkInk(.41f)
    }

    @Test fun verticalSwipeAfterTinyJitterScrollsPastZoomedPage() {
        val page = ui.onNodeWithContentDescription("课件第 1 页")
        ui.waitUntil(10000) { ui.onAllNodesWithContentDescription("课件第 1 页").fetchSemanticsNodes().isNotEmpty() }
        page.performTouchInput {
            down(0, centerLeft + Offset(width * .35f, 0f))
            down(1, centerRight - Offset(width * .35f, 0f))
            updatePointerBy(0, Offset(-width * .15f, 0f))
            updatePointerBy(1, Offset(width * .15f, 0f))
            move()
            up(1)
            up(0)
        }
        // In landscape the visible bounds can be much shorter than the PDF page.
        val fullHeight = page.fetchSemanticsNode().size.height.toFloat()
        page.performTouchInput { swipe(center, center - Offset(0f, fullHeight), 500) }
        val before = page.fetchSemanticsNode().boundsInRoot.top
        page.performTouchInput {
            down(center)
            moveBy(Offset(1f, .2f))
            repeat(15) { moveBy(Offset(0f, -fullHeight * .055f), 48) }
            up()
        }
        ui.waitForIdle()
        val remaining = ui.onAllNodesWithContentDescription("课件第 1 页").fetchSemanticsNodes()
        assertTrue(remaining.isEmpty() || remaining.first().boundsInRoot.top < before - 10f)
        ui.waitUntil(5000) { ui.onAllNodesWithContentDescription("课件第 2 页").fetchSemanticsNodes().isNotEmpty() }
        ui.onNodeWithContentDescription("课件第 2 页").assertIsDisplayed()
    }

    @Test fun batchedExcursionsReturnToOriginalPageAndUndoTogether() {
        val page = hasContentDescription("课件第 1 页")
        ui.waitUntil(10000) { ui.onAllNodes(page).fetchSemanticsNodes().isNotEmpty() }
        val bounds = ui.onNode(page).fetchSemanticsNode().boundsInRoot
        ui.runOnIdle {
            val start = SystemClock.uptimeMillis()
            val pen = MotionEvent.PointerProperties().apply { id = 0; toolType = MotionEvent.TOOL_TYPE_STYLUS }
            val tip = MotionEvent.PointerCoords().apply { x = bounds.center.x; y = bounds.center.y; pressure = .5f }
            fun send(action: Int, vararg xs: Float) {
                val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, 1, arrayOf(pen),
                    arrayOf(tip), 0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_STYLUS, 0)
                try {
                    for (x in xs) {
                        tip.x = x
                        event.addBatch(SystemClock.uptimeMillis(), arrayOf(tip), 0)
                    }
                    ui.activity.dispatchTouchEvent(event)
                } finally {
                    event.recycle()
                }
            }
            send(MotionEvent.ACTION_DOWN)
            send(MotionEvent.ACTION_MOVE, bounds.right + 50f, bounds.center.x, bounds.left - 50f, bounds.center.x)
            send(MotionEvent.ACTION_UP)
        }
        val doc = NoteSession.fromSnapshot(snapshot()).use { it.view() }
        assertTrue(doc.pages.drop(1).all { it.strokes.isEmpty() })
        val stroke = doc.pages.first().strokes.single()
        val points = stroke.toStroke().points
        assertEquals(7, points.size)
        assertTrue(points[2].x > 1f && points[4].x < 0f && points.last().x in 0f..1f)
        click("撤销")
        assertTrue(firstStroke().creationUndone)
        click("重做")
        assertTrue(firstStroke().pointsBin.contentEquals(stroke.pointsBin))
    }

    @Test fun palmBeforeAndDuringWritingAndPenLeavingPageKeepInk() {
        val page = hasContentDescription("课件第 1 页")
        ui.waitUntil(10000) { ui.onAllNodes(page).fetchSemanticsNodes().isNotEmpty() }
        val bounds = ui.onNode(page).fetchSemanticsNode().boundsInRoot
        ui.runOnIdle {
            val start = SystemClock.uptimeMillis()
            val finger = MotionEvent.PointerProperties().apply { id = 3; toolType = MotionEvent.TOOL_TYPE_FINGER }
            val pen = MotionEvent.PointerProperties().apply { id = 7; toolType = MotionEvent.TOOL_TYPE_STYLUS }
            var palmY = bounds.top - 40f
            var penX = bounds.center.x
            fun send(action: Int, vararg tools: MotionEvent.PointerProperties) {
                val coords = tools.map { tool -> MotionEvent.PointerCoords().apply {
                    x = if (tool === pen) penX else bounds.center.x - 100f
                    y = if (tool === pen) bounds.center.y else palmY
                    pressure = .5f
                } }.toTypedArray()
                val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, tools.size,
                    tools, coords, 0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_STYLUS, 0)
                ui.activity.dispatchTouchEvent(event)
                event.recycle()
            }
            val second = 1 shl MotionEvent.ACTION_POINTER_INDEX_SHIFT
            send(MotionEvent.ACTION_DOWN, finger)
            send(MotionEvent.ACTION_POINTER_DOWN or second, finger, pen)
            penX += 60f
            palmY -= 80f
            send(MotionEvent.ACTION_MOVE, finger, pen)
            send(MotionEvent.ACTION_POINTER_UP or second, finger, pen)
            send(MotionEvent.ACTION_UP, finger)
            palmY = bounds.center.y
            send(MotionEvent.ACTION_DOWN, pen)
            send(MotionEvent.ACTION_POINTER_DOWN or second, pen, finger)
            penX += 60f
            palmY -= 100f
            send(MotionEvent.ACTION_MOVE, pen, finger)
            send(MotionEvent.ACTION_POINTER_UP or second, pen, finger)
            penX = bounds.right + 2f
            send(MotionEvent.ACTION_UP, pen)
        }
        assertTrue(ui.onNode(page).fetchSemanticsNode().boundsInRoot.top == bounds.top)
        ui.onNodeWithText("本页 2 笔", substring = true).assertIsDisplayed()
        val pixels = ui.onNode(page).captureToImage().toPixelMap()
        for (x in listOf(pixels.width / 2 + 30, pixels.width - 5)) {
            val color = pixels[x, pixels.height / 2]
            assertTrue("Missing ink at $x: $color", color.blue > color.red + .3f)
        }
    }

    @Test fun customColorIsSharedAndExistingInkKeepsItsOriginalArgb() {
        fun field(index: Int) = ui.onAllNodes(hasSetTextAction())[index]
        val slot = ui.onNodeWithContentDescription("橙黄")
        slot.performScrollTo().performClick().assertIsSelected()
        ui.onNodeWithText("调色板").assertDoesNotExist()
        write(MotionEvent.ACTION_UP)
        val original = firstStroke().pen.color
        slot.performClick()
        ui.onNodeWithContentDescription("色相").performTouchInput { click(center) }
        ui.onNodeWithContentDescription("饱和度与明度").performTouchInput { swipe(center, topRight) }
        ui.onNodeWithContentDescription("不透明度").performTouchInput { click(center) }
        field(0).performTextReplacement("FF00")
        ui.onNodeWithText("确定").assertIsNotEnabled()
        field(0).performTextReplacement(" #00ffaa ")
        field(1).performTextReplacement("0")
        ui.onNodeWithText("确定").assertIsNotEnabled()
        field(1).performTextReplacement("50")
        ui.activityRule.scenario.recreate()
        ui.waitUntil(5000) { ui.onAllNodesWithText("调色板").fetchSemanticsNodes().isNotEmpty() }
        field(0).assertTextContains("00FFAA")
        field(1).assertTextContains("50")
        ui.onNodeWithText("确定").performClick()
        val custom = ui.onNodeWithContentDescription("色位 5 · #8000FFAA")
        custom.assertIsSelected()
        write(MotionEvent.ACTION_UP)
        NoteSession.fromSnapshot(snapshot()).use { core ->
            assertEquals(listOf(original, 0x8000ffaau), core.view().pages.first().strokes.map { it.pen.color })
        }
        ui.onNodeWithText("PDF 组件").performClick()
        ui.activityRule.scenario.recreate()
        custom.performScrollTo().assertIsSelected().performClick()
        field(0).performTextReplacement("FFFFFF")
        ui.onNodeWithText("取消").performClick()
        custom.assertIsSelected()
        custom.performClick()
        field(1).performTextReplacement("1")
        ui.onNodeWithText("确定").performClick()
        ui.onNodeWithText("定位样本").performClick()
        ui.activityRule.scenario.recreate()
        ui.onNodeWithContentDescription("色位 5 · #0300FFAA").performScrollTo().assertIsSelected().performClick()
        field(1).assertTextContains("1")
        ui.onNodeWithText("确定").performClick()
        write(MotionEvent.ACTION_UP)
        NoteSession.fromSnapshot(snapshot()).use { core ->
            assertEquals(0x0300ffaau, core.view().pages.first().strokes.last().pen.color)
        }
    }

    @Test fun toolbarStyleSurvivesZoomAndCancelledErase() {
        ui.onNodeWithContentDescription("朱红").performScrollTo().performClick()
        ui.onNodeWithText("压感笔").performScrollTo().performClick()
        ui.onNodeWithContentDescription("笔刷粗细").performSemanticsAction(SemanticsActions.SetProgress) { assertTrue(it(1.8f)) }
        ui.onNodeWithText("完成").performClick()
        write(MotionEvent.ACTION_UP)
        val page = ui.onNodeWithContentDescription("课件第 1 页")
        fun red(): Boolean {
            val image = page.captureToImage().toPixelMap()
            val pixel = image[image.width / 2 + 15, image.height / 2]
            return pixel.red > .7f && pixel.green < .32f && pixel.blue < .4f
        }
        assertTrue(red())
        ui.onNodeWithContentDescription("墨黑").performScrollTo().performClick()
        page.performTouchInput {
            down(0, center - Offset(width * .15f, 0f))
            down(1, center + Offset(width * .15f, 0f))
            updatePointerBy(0, Offset(-width * .15f, 0f))
            updatePointerBy(1, Offset(width * .15f, 0f))
            move()
            up(1)
            up(0)
        }
        ui.onNodeWithText("整笔擦除").performScrollTo().performClick()
        write(MotionEvent.ACTION_CANCEL)
        assertTrue(red())
        write(MotionEvent.ACTION_UP)
        ui.onNodeWithText("已擦除 1 笔 · 本页 0 笔", substring = true).assertIsDisplayed()
        assertTrue(!red())
        ui.onNodeWithText("复位", substring = true).performClick()
        assertTrue(!red())
        ui.onNodeWithContentDescription("靛蓝").performScrollTo().performClick()
        ui.onNodeWithText("压感笔").performScrollTo().assertIsSelected()
    }

    @Test fun switchingPdfKeepsInkAndErasureLocalToEachDocument() {
        fun switch(label: String, pages: Int) {
            ui.onNodeWithText(label).performClick()
            ui.waitUntil(10000) {
                ui.onAllNodesWithText("第 1 页   /   $pages").fetchSemanticsNodes().isNotEmpty()
            }
        }
        fun writeOne() {
            write(MotionEvent.ACTION_UP)
            ui.onNodeWithText("本页 1 笔 · 4 点", substring = true).assertIsDisplayed()
        }
        writeOne()
        switch("PDF 组件", 2)
        writeOne()
        ui.onNodeWithText("整笔擦除").performScrollTo().performClick()
        write(MotionEvent.ACTION_UP)
        ui.onNodeWithText("已擦除 1 笔 · 本页 0 笔", substring = true).assertIsDisplayed()
        switch("定位样本", 4)
        ui.onNodeWithText("压感笔").performScrollTo().performClick()
        write(MotionEvent.ACTION_UP)
        ui.onNodeWithText("本页 2 笔 · 4 点", substring = true).assertIsDisplayed()
    }

    @Test fun historySurvivesRotationAndFollowsNoteAcrossPages() {
        fun action(text: String) = ui.onNodeWithText(text).performScrollTo()
        action("撤销").assertIsNotEnabled()
        action("重做").assertIsNotEnabled()
        write(MotionEvent.ACTION_UP)
        ui.onNode(hasScrollToIndexAction()).performScrollToNode(hasText("第 2 页   /   4"))
        ui.onNodeWithContentDescription("课件第 2 页").performScrollTo().assertIsDisplayed()
        write(MotionEvent.ACTION_UP, 2)
        ui.onNodeWithText("第 2 页 · 本页 1 笔", substring = true).assertIsDisplayed()
        action("撤销").performClick()
        ui.onNodeWithText("第 2 页 · 已撤销").assertIsDisplayed()
        ui.activityRule.scenario.recreate()
        action("撤销").performClick()
        ui.onNodeWithText("第 1 页 · 已撤销").assertIsDisplayed()
        action("撤销").assertIsNotEnabled()
        ui.onNodeWithText("PDF 组件").performClick()
        ui.onNodeWithText("第 1 页 · 已撤销").assertDoesNotExist()
        action("重做").assertIsNotEnabled()
        action("撤销").assertIsNotEnabled()
        ui.onNodeWithText("定位样本").performClick()
        ui.waitUntil(10000) { ui.onAllNodes(hasScrollToIndexAction()).fetchSemanticsNodes().isNotEmpty() }
        action("重做").performClick()
        ui.onNodeWithText("第 1 页 · 已重做").assertIsDisplayed()
        action("重做").performClick()
        ui.onNodeWithText("第 2 页 · 已重做").assertIsDisplayed()
        action("重做").assertIsNotEnabled()
    }

    @Test fun slidersResizePreviewsAndKeepIndependentSettings() {
        fun adjust(label: String, preview: String, value: Float) {
            val slider = ui.onNodeWithContentDescription(label)
            fun thickness(): Int {
                val pixels = ui.onNodeWithContentDescription(preview).captureToImage().toPixelMap()
                val background = pixels[0, 0]
                return (0 until pixels.height).count { pixels[pixels.width / 2, it] != background }
            }
            val initial = thickness()
            slider.performTouchInput { swipe(centerLeft + Offset(width * .25f, 0f), centerRight - Offset(8f, 0f), 400) }
            assertTrue("$label preview did not grow", thickness() > initial)
            slider.performSemanticsAction(SemanticsActions.SetProgress) { assertTrue(it(value)) }
            ui.onNodeWithText("完成").performClick()
        }
        ui.onNodeWithText("压感笔").performScrollTo().performClick()
        adjust("笔刷粗细", "原比例压感预览", 1.37f)
        ui.onNodeWithText("整笔擦除").performScrollTo().performClick()
        ui.onNodeWithContentDescription("橡皮擦直径").assertDoesNotExist()
        ui.onNodeWithText("整笔擦除").performScrollTo().performClick()
        adjust("橡皮擦直径", "擦除范围预览", 31.5f)
        ui.onNodeWithContentDescription("朱红").performScrollTo().performClick()
        ui.onNodeWithText("压感笔").performScrollTo().performClick()
        ui.onNodeWithText("%.2f×".format(1.37f)).assertIsDisplayed()
        ui.onNodeWithText("完成").performClick()
        ui.onNodeWithText("局部擦除").performScrollTo().performClick().performClick()
        ui.onNodeWithText("%.1f dp".format(31.5f)).assertIsDisplayed()
    }
}
