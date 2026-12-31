package app.nainote

import app.nainote.feature.reader.renderPage
import app.nainote.feature.reader.renderWindow
import app.nainote.feature.reader.linkAt
import android.graphics.Color
import androidx.activity.compose.setContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import app.nainote.feature.reader.NoteView
import app.nainote.feature.reader.Reader
import app.nainote.feature.reader.PdfLink
import org.junit.Rule
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.feature.reader.Page
import app.nainote.data.pdf.PdfSource
import app.nainote.feature.reader.PdfWindow
import app.nainote.data.pdf.ViewBox
import app.nainote.data.pdf.withPdf
import java.io.File
import java.security.MessageDigest
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertTrue
import org.junit.Test

class PdfReferenceTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @get:Rule(order = 1) val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    private fun reference(test: suspend (File, Page, Page) -> Unit) = runBlocking {
        val runner = InstrumentationRegistry.getInstrumentation()
        val bytes = runner.targetContext.assets.open("pdf_reference.pdf").use { it.readBytes() }
        val hash = MessageDigest.getInstance("SHA-256").digest(bytes).toHexString()
        val file = File.createTempFile("reference", ".pdf", runner.targetContext.cacheDir)
        try {
            file.writeBytes(bytes)
            test(file, Page("target", PdfSource(hash, 0, ViewBox(10f, 20f, 610f, 820f), 90)),
                Page("controls", PdfSource(hash, 1, ViewBox(0f, 0f, 800f, 600f), 0)))
        } finally {
            file.delete()
        }
        Unit
    }

    @Test fun unitDoesNotChangeNormalizedAlignment() = reference { file, page, _ ->
        // Preserve byte offsets in the fixture's cross-reference table.
        val bytes = file.readBytes().toString(Charsets.ISO_8859_1)
            .replace("/Rotate 90 ", "/UserUnit 2").toByteArray(Charsets.ISO_8859_1)
        file.writeBytes(bytes)
        val hash = MessageDigest.getInstance("SHA-256").digest(bytes).toHexString()
        file.withPdf { pdf ->
            val source = pdf.source(hash, 0)
            assertTrue(source.userUnit == 2f)
            val old = page.copy(source = source.copy(userUnit = 1f))
            assertTrue(pdf.renderPage(old, 320).aligned)
            assertTrue(!pdf.renderPage(old.copy(source = source.copy(rotation = 90)), 320).aligned)
        }
    }

    @Test fun canSwitchBetweenPreviewDocuments() {
        ui.onNodeWithText("PDF 组件").performClick()
        ui.waitUntil(10000) { ui.onAllNodesWithText("第 1 页   /   2").fetchSemanticsNodes().isNotEmpty() }
        ui.onNodeWithText("定位样本").performClick()
        ui.waitUntil(10000) { ui.onAllNodesWithText("第 1 页   /   4").fetchSemanticsNodes().isNotEmpty() }
    }

    @Test fun linkFollowsReorderedPagesAndSkipsHiddenCopies() = reference { file, page, controls ->
        val note = NoteView(listOf(controls, page.copy(unitId = "hidden", hiddenBy = setOf("delete")),
            page) + List(4) { page.copy(unitId = "copy$it") })
        ui.runOnIdle { ui.activity.setContent { Reader(file, note) } }
        ui.waitUntil(10000) { ui.onAllNodesWithText("缺少保存的外观", substring = true).fetchSemanticsNodes().isNotEmpty() }
        val top = ui.onNodeWithText("第 1 页   /   6").fetchSemanticsNode().boundsInRoot.top
        ui.onNodeWithContentDescription("课件第 1 页").performTouchInput {
            click(Offset(width * .16f, height * .91f))
        }
        ui.waitUntil(10000) {
            ui.onAllNodesWithText("第 2 页   /   6").fetchSemanticsNodes().singleOrNull()
                ?.boundsInRoot?.top?.let { it <= top + 1f } == true
        }
        ui.onNodeWithText("第 2 页   /   6").assertIsDisplayed()
    }

    @Test fun zoomKeepsTheRightSourceAcrossThumbnailAndPageSwitches() = reference { file, page, controls ->
        file.withPdf { pdf ->
            val crop = PdfWindow(3.75f, -.75f, -1.25f)
            val original = pdf.renderWindow(controls, 800, 600, crop)
            assertTrue(original.sameAs(pdf.renderWindow(controls, 800, 600, crop)))
            pdf.renderPage(page, 160, retain = false)
            assertTrue(original.sameAs(pdf.renderWindow(controls, 800, 600, crop)))
            assertTrue(pdf.renderPage(controls, 800).missingAppearance)
            assertTrue(!pdf.renderPage(page, 800).missingAppearance)
        }
    }

    @Test fun rendersReferenceTargetsAnnotationsAndForms() = reference { file, page, controls ->
        file.withPdf { pdf ->
            assertTrue(pdf.count == 2)
            fun blue(color: Int) = Color.blue(color) > 170 && Color.red(color) < 80
            val native = pdf.renderPage(page, 800)
            assertTrue(native.aligned && blue(native.bitmap.getPixel(200, 120)))
            val turned = page.copy(extraRotation = 90)
            assertTrue(blue(pdf.renderPage(turned, 600).bitmap.getPixel(480, 200)))
            val detail = pdf.renderWindow(turned, 600, 800, PdfWindow(2f, -1f, 0f))
            assertTrue(blue(detail.getPixel(360, 400)))
            assertTrue(pdf.linkAt(controls, .16f, .91f) == PdfLink.Destination(0))
            assertTrue(pdf.linkAt(controls.copy(extraRotation = 90), .09f, .16f) == PdfLink.Destination(0))
            assertTrue(pdf.linkAt(controls, .5f, .5f) == null)
            val rendered = pdf.renderPage(controls, 800)
            assertTrue(rendered.missingAppearance && !native.missingAppearance)
            val bitmap = rendered.bitmap
            val border = blue(bitmap.getPixel(496, 240))
            fun hasAnswer(image: android.graphics.Bitmap) = (501..748).any { x ->
                (316..357).any { y -> Color.red(image.getPixel(x, y)) < 90 }
            }
            assertTrue("Square appearance missing", border)
            assertTrue("Form appearance missing", hasAnswer(bitmap))
            val zoomed = pdf.renderWindow(controls, 800, 600, PdfWindow(2f, -1f, -.5f))
            assertTrue(blue(zoomed.getPixel(192, 180)))
            assertTrue((202..696).any { x -> (332..414).any { y -> Color.red(zoomed.getPixel(x, y)) < 90 } })
            assertTrue(pdf.renderPage(controls, 800).missingAppearance)
            // The 1 pt underline can straddle two pixel rows after antialiasing.
            val underline = (60..220 step 10).count { x ->
                (551..554).any { y ->
                    val pixel = bitmap.getPixel(x, y)
                    Color.blue(pixel) - Color.red(pixel) > 40
                }
            }
            assertTrue("Blue underline detected at $underline of 17 positions", underline >= 15)
        }
    }
}
