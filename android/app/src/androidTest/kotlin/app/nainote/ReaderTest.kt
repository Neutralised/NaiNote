package app.nainote

import android.graphics.Color
import androidx.activity.compose.setContent
import androidx.compose.material3.Text
import app.nainote.feature.reader.Reader
import java.io.File
import java.io.IOException
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import app.nainote.feature.reader.PdfWindow
import app.nainote.feature.reader.withPdf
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
        document.file.withPdf { pdf ->
            for (sheet in document.sheets) {
                for (shift in listOf(0f, -1.5f, -3f)) {
                    val window = PdfWindow(4f, shift, shift)
                    val bitmap = pdf.renderWindow(sheet.page, 600, 540, window)
                    val position = when (shift) { 0f -> .4f; -3f -> .6f; else -> .5f }
                    val pixel = bitmap.getPixel((600 * position).toInt(), (540 * position).toInt())
                    assertTrue("Page ${sheet.page.index + 1}, shift $shift: ${pixel.toHexString()}",
                        Color.red(pixel) > 200 && Color.green(pixel) in 50..180 && Color.blue(pixel) < 100)
                }
            }
        }
    }

    @Test fun rendersOrangeCentersAfterCropAndRotation() = runBlocking {
        val document = ui.activity.loadFixture()
        val targets = JSONObject(ui.activity.assets.open("reader.json").bufferedReader().use { it.readText() })
            .getJSONObject("targets")
        document.file.withPdf { pdf ->
            for (sheet in document.sheets) {
                val rendered = pdf.renderPage(sheet.page, 900)
                assertTrue(rendered.aligned)
                val bitmap = rendered.bitmap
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

    @Test fun mismatchedPageUsesNativeGeometryWithoutInk() = runBlocking {
        val document = ui.activity.loadFixture()
        val sheets = document.sheets.map { it.copy(page = it.page.copy(ratio = 2f)) }
        ui.runOnIdle {
            ui.activity.setContent { Reader(document.file, sheets) { _, _ -> Text("可书写") } }
        }
        ui.waitUntil(10000) { ui.onAllNodesWithText("本页只读", substring = true).fetchSemanticsNodes().isNotEmpty() }
        ui.onNodeWithContentDescription("课件第 1 页").assertIsDisplayed()
        ui.onNodeWithText("可书写").assertDoesNotExist()
    }

    @Test fun malformedPdfReportsErrorAndReleasesDescriptors() = runBlocking {
        val file = File.createTempFile("broken", ".pdf", ui.activity.cacheDir)
        try {
            file.writeText("invalid PDF")
            val sheets = ui.activity.loadFixture().sheets
            repeat(8) {
                try {
                    file.withPdf { error("Invalid PDF accepted") }
                } catch (_: IOException) {
                    // The UI below must turn this into a visible error.
                }
            }
            ui.runOnIdle { ui.activity.setContent { Reader(file, sheets) } }
            ui.waitUntil(10000) { ui.onAllNodesWithText("无法读取 PDF", substring = true).fetchSemanticsNodes().isNotEmpty() }
            val descriptors = checkNotNull(File("/proc/self/fd").listFiles())
            assertTrue(descriptors.none { it.canonicalPath == file.canonicalPath })
        } finally {
            file.delete()
        }
        Unit
    }
}
