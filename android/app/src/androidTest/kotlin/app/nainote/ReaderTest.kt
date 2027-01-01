package app.nainote

import app.nainote.feature.reader.renderPage
import app.nainote.feature.reader.renderWindow
import android.graphics.Color
import androidx.activity.compose.setContent
import androidx.compose.material3.Text
import app.nainote.feature.reader.Reader
import app.nainote.feature.reader.NoteView
import java.io.File
import java.io.IOException
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import app.nainote.feature.reader.PdfWindow
import app.nainote.data.pdf.withPdf
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class ReaderTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @get:Rule(order = 1) val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    private fun scrollTo(text: String) {
        ui.waitUntil(10_000) { ui.onAllNodes(hasScrollToIndexAction()).fetchSemanticsNodes().isNotEmpty() }
        ui.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(text))
    }

    @Test fun addingAndUndoingAPageKeepsFixtureAnnotations() {
        scrollTo("第 1 页批注")
        ui.onNodeWithText("添加页面").performScrollTo().performClick()
        ui.onNodeWithText("纯手写页").performClick()
        ui.waitUntil(10_000) { ui.onAllNodesWithText("第 5 页   /   5").fetchSemanticsNodes().isNotEmpty() }
        ui.onNodeWithText("撤销").performScrollTo().performClick()
        ui.waitUntil(10_000) { ui.onAllNodes(hasText("重做") and isEnabled()).fetchSemanticsNodes().isNotEmpty() }
        ui.onNodeWithText("已撤销").assertExists()
        scrollTo("第 4 页批注")
        ui.onNodeWithText("第 4 页批注").performClick()
        ui.onNodeWithText("末页批注").performScrollTo().assertIsDisplayed()
    }

    @Test fun pageManagerRestoresTheMovedPageWithItsRotation() {
        fun awaitNode(matcher: SemanticsMatcher) {
            ui.waitUntil(10_000) { ui.onAllNodes(matcher).fetchSemanticsNodes().isNotEmpty() }
        }
        awaitNode(hasText("页面"))
        ui.onNodeWithText("页面").performScrollTo().performClick()
        val original = hasText("PDF P.1")
        val rotated = hasText("PDF P.1 · 90°")
        val moved = rotated and hasText("第 2 页")
        ui.onNode(hasText("旋转") and hasAnyAncestor(original)).performClick()
        awaitNode(rotated)
        ui.onNode(hasText("下移") and hasAnyAncestor(rotated)).performClick()
        awaitNode(moved)
        ui.onNode(hasText("删除") and hasAnyAncestor(moved)).performClick()
        awaitNode(hasText("页面管理（3）"))
        val panel = ui.onNode(hasScrollToIndexAction() and hasAnyDescendant(hasText("上移")))
        panel.performScrollToNode(hasText("恢复"))
        ui.onNodeWithText("PDF 原件第 1 页").assertIsDisplayed()
        ui.onNodeWithText("恢复").performClick()
        awaitNode(hasText("页面管理（4）"))
        panel.performScrollToNode(moved)
        ui.onNode(moved).assertIsDisplayed()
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
            for (page in document.note.pages) {
                for (shift in listOf(0f, -1.5f, -3f)) {
                    val window = PdfWindow(4f, shift, shift)
                    val bitmap = pdf.renderWindow(page, 600, 540, window)
                    val position = when (shift) { 0f -> .4f; -3f -> .6f; else -> .5f }
                    val pixel = bitmap.getPixel((600 * position).toInt(), (540 * position).toInt())
                    assertTrue("Page ${page.source.pageIndex + 1}, shift $shift: ${pixel.toHexString()}",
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
            for (page in document.note.pages) {
                val rendered = pdf.renderPage(page, 900)
                assertTrue(rendered.aligned)
                val bitmap = rendered.bitmap
                for (name in listOf("A", "B", "C", "D", "E")) {
                    val target = targets.getJSONArray(name)
                    val x = (bitmap.width * target.getDouble(0)).toInt()
                    val y = (bitmap.height * target.getDouble(1)).toInt()
                    val pixel = bitmap.getPixel(x, y)
                    assertTrue("Page ${page.source.pageIndex + 1} $name: ${pixel.toHexString()}",
                        Color.red(pixel) > 200 && Color.green(pixel) in 50..180 && Color.blue(pixel) < 100)
                }
            }
        }
    }

    @Test fun extraRotationMatchesQuarterTurnOfNativePage() = runBlocking {
        val document = ui.activity.loadFixture()
        document.file.withPdf { pdf ->
            val page = document.note.pages[1]
            val original = pdf.renderPage(page, 756).bitmap
            val rotated = pdf.renderPage(page.copy(extraRotation = 90), 560).bitmap
            assertTrue(rotated.height == original.width && rotated.width == original.height)
            var compared = 0
            var matched = 0
            for (x in 2 until original.width step 3) for (y in 2 until original.height step 3) {
                val color = original.getPixel(x, y)
                if (Color.red(color) < 180) {
                    compared++
                    if (Color.red(rotated.getPixel(original.height - 1 - y, x)) < 205) matched++
                }
            }
            assertTrue("Matched $matched of $compared", compared > 20 && matched > .85 * compared)
        }
    }

    @Test fun mismatchedPageKeepsInkOnPlaceholder() = runBlocking<Unit> {
        val document = ui.activity.loadFixture()
        val sheets = NoteView(document.note.pages.map { it.copy(source = it.source.copy(rotation = (it.source.rotation + 90) % 360)) })
        ui.runOnIdle {
            ui.activity.setContent { Reader(document.file, sheets) { _, ordinal, _ -> Text("可书写 $ordinal") } }
        }
        ui.waitUntil(10000) { ui.onAllNodesWithText("PDF 页面与记录不符，请补回正确原件").fetchSemanticsNodes().isNotEmpty() }
        ui.onNodeWithContentDescription("课件第 1 页").assertDoesNotExist()
        ui.onNodeWithContentDescription("底图暂缺第 1 页").assertIsDisplayed()
        ui.onNodeWithText("可书写 1").assertIsDisplayed()
    }

    @Test fun malformedPdfReportsErrorAndReleasesDescriptors() = runBlocking {
        val file = File.createTempFile("broken", ".pdf", ui.activity.cacheDir)
        try {
            file.writeText("invalid PDF")
            val sheets = ui.activity.loadFixture().note
            repeat(8) {
                try {
                    file.withPdf { error("Invalid PDF accepted") }
                } catch (_: IOException) {
                    // The UI below must turn this into a visible error.
                }
            }
            ui.runOnIdle { ui.activity.setContent { Reader(file, sheets) } }
            ui.waitUntil(10000) { ui.onAllNodesWithText("无法读取 PDF", substring = true).fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText("原件与导入时不一致", substring = true).assertIsDisplayed()
            val descriptors = checkNotNull(File("/proc/self/fd").listFiles())
            assertTrue(descriptors.none { it.canonicalPath == file.canonicalPath })
        } finally {
            file.delete()
        }
        Unit
    }
}
