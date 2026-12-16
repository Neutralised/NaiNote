package app.nainote

import android.os.SystemClock
import android.view.InputDevice
import android.view.MotionEvent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class StylusTest {
    @get:Rule val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    private fun write(end: Int, number: Int = 1) {
        val page = hasContentDescription("课件第 $number 页")
        ui.waitUntil(10000) { ui.onAllNodes(page).fetchSemanticsNodes().isNotEmpty() }
        val bounds = ui.onNode(page).fetchSemanticsNode().boundsInRoot
        val start = SystemClock.uptimeMillis()
        ui.runOnIdle {
            val pen = MotionEvent.PointerProperties().apply { id = 0; toolType = MotionEvent.TOOL_TYPE_STYLUS }
            val coords = MotionEvent.PointerCoords().apply {
                x = bounds.center.x
                y = bounds.center.y
                pressure = .5f
            }
            for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_MOVE, end)) {
                val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, 1, arrayOf(pen),
                    arrayOf(coords), 0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_STYLUS, 0)
                if (action == MotionEvent.ACTION_MOVE) {
                    coords.x += 60f
                    event.addBatch(SystemClock.uptimeMillis(), arrayOf(coords), 0)
                }
                ui.activity.dispatchTouchEvent(event)
                event.recycle()
            }
        }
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
            ui.waitUntil(10000) { ui.onAllNodes(hasScrollAction()).fetchSemanticsNodes().isNotEmpty() }
            ui.onNode(hasScrollAction()).performScrollToNode(hasText("第 2 页   /   4"))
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
        ui.onNode(hasScrollAction()).performScrollToNode(hasText("第 1 页批注"))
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

    @Test fun palmBeforeAndDuringWritingAndPenLeavingPageKeepInk() {
        val page = hasContentDescription("课件第 1 页")
        ui.waitUntil(10000) { ui.onAllNodes(page).fetchSemanticsNodes().isNotEmpty() }
        val bounds = ui.onNode(page).fetchSemanticsNode().boundsInRoot
        ui.runOnIdle {
            val start = SystemClock.uptimeMillis()
            val finger = MotionEvent.PointerProperties().apply { id = 3; toolType = MotionEvent.TOOL_TYPE_FINGER }
            val pen = MotionEvent.PointerProperties().apply { id = 7; toolType = MotionEvent.TOOL_TYPE_STYLUS }
            var penX = bounds.center.x
            fun send(action: Int, vararg tools: MotionEvent.PointerProperties) {
                val coords = tools.map { tool -> MotionEvent.PointerCoords().apply {
                    x = if (tool === pen) penX else bounds.center.x - 100f
                    y = bounds.center.y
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
            send(MotionEvent.ACTION_MOVE, finger, pen)
            send(MotionEvent.ACTION_POINTER_UP or second, finger, pen)
            send(MotionEvent.ACTION_UP, finger)
            send(MotionEvent.ACTION_DOWN, pen)
            send(MotionEvent.ACTION_POINTER_DOWN or second, pen, finger)
            penX += 60f
            send(MotionEvent.ACTION_MOVE, pen, finger)
            send(MotionEvent.ACTION_POINTER_UP or second, pen, finger)
            penX = bounds.right + 2f
            send(MotionEvent.ACTION_UP, pen)
        }
        ui.onNodeWithText("本页 2 笔", substring = true).assertIsDisplayed()
        val pixels = ui.onNode(page).captureToImage().toPixelMap()
        for (x in listOf(pixels.width / 2 + 30, pixels.width - 5)) {
            val color = pixels[x, pixels.height / 2]
            assertTrue("Missing ink at $x: $color", color.blue > color.red + .3f)
        }
    }
}
