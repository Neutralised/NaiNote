package app.nainote

import android.graphics.Color
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import app.nainote.feature.reader.PdfWindow
import app.nainote.feature.reader.renderWindow
import app.nainote.feature.reader.renderPage
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class ReaderTest {
    @get:Rule val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    private fun scrollTo(text: String) {
        ui.waitUntil(10_000) { ui.onAllNodes(hasScrollAction()).fetchSemanticsNodes().isNotEmpty() }
        ui.onNode(hasScrollAction()).performScrollToNode(hasText(text))
    }

    @Test fun opensAndClosesLongNote() {
        scrollTo("第 1 页批注")
        ui.onNodeWithText("第 1 页批注").performClick()
        ui.onNodeWithText("页间批注").performScrollTo().assertIsDisplayed()
        ui.onNodeWithText("第 1 页批注").performScrollTo().performClick()
        ui.onNodeWithText("页间批注").assertDoesNotExist()
    }

    @Test fun readsThroughUnannotatedPageToLastNote() {
        scrollTo("第 3 页   /   4")
        ui.onNodeWithText("第 3 页批注").assertDoesNotExist()
        scrollTo("第 4 页批注")
        ui.onNodeWithText("第 4 页批注").performClick()
        ui.onNodeWithText("末页批注").performScrollTo().assertIsDisplayed()
    }

    @Test fun magnifiedWindowsKeepRotatedTargetsAligned() = runBlocking {
        val document = ui.activity.loadFixture()
        for (sheet in document.sheets) {
            for (shift in listOf(0f, -1.5f, -3f)) {
                val window = PdfWindow(4f, shift, shift)
                val bitmap = document.file.renderWindow(sheet.page, 600, 540, window)
                val position = when (shift) { 0f -> .4f; -3f -> .6f; else -> .5f }
                val pixel = bitmap.getPixel((600 * position).toInt(), (540 * position).toInt())
                assertTrue("Page ${sheet.page.index + 1}, shift $shift: ${pixel.toHexString()}",
                    Color.red(pixel) > 200 && Color.green(pixel) in 50..180 && Color.blue(pixel) < 100)
            }
        }
    }

    @Test fun rendersOrangeCentersAfterCropAndRotation() = runBlocking {
        val document = ui.activity.loadFixture()
        val targets = JSONObject(ui.activity.assets.open("reader.json").bufferedReader().use { it.readText() })
            .getJSONObject("targets")
        for (sheet in document.sheets) {
            val bitmap = document.file.renderPage(sheet.page, 900)
            for (name in listOf("A", "B", "C", "D", "E")) {
                val target = targets.getJSONArray(name)
                val x = (bitmap.width * target.getDouble(0)).toInt()
                val y = (bitmap.height * target.getDouble(1)).toInt()
                val pixel = bitmap.getPixel(x, y)
                assertTrue("Page ${sheet.page.index + 1} $name: ${pixel.toHexString()}",
                    Color.red(pixel) > 200 && Color.green(pixel) in 50..180 && Color.blue(pixel) < 100)
            }
        }
    }
}
