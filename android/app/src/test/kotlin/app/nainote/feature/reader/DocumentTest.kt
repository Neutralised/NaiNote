package app.nainote.feature.reader

import app.nainote.data.pdf.PdfSource
import app.nainote.data.pdf.ViewBox
import org.junit.Assert.*
import org.junit.Test

class DocumentTest {
    private val source = PdfSource("a".repeat(64), 7, ViewBox(10f, 20f, 610f, 820f), 90)
    private val first = Page("a", source)
    private val section = MarkdownSection("s", listOf(Block.Paragraph("p", "推导")))

    @Test fun usesVisibleUnitOrderAndAllowsRepeatedSources() {
        val copy = first.copy(unitId = "b")
        val hidden = first.copy(unitId = "c", hiddenBy = setOf("d1", "d2"))
        val view = NoteView(listOf(copy, hidden, section, first))
        assertEquals(listOf(copy, section, first), view.visible)
        assertEquals(listOf(copy, first), view.pages)
        assertEquals(4, view.units.size)
        assertEquals(listOf(section), NoteView(listOf(section)).visible)
    }

    @Test fun rejectsAmbiguousIdentity() {
        assertThrows(IllegalArgumentException::class.java) { NoteView(listOf(first, first)) }
        assertThrows(IllegalArgumentException::class.java) { NoteView(listOf(section, section.copy(unitId = "t"))) }
    }

    @Test fun distinguishesSourceAndExtraRotation() {
        assertEquals(.75f, first.space.height, 0f)
        val space = PageSpace(1.5f, 90)
        val (u, v) = space.inverse(720f / 600, 120f / 600)
        assertEquals(.2f, u, .0001f)
        assertEquals(.3f, v, .0001f)
        assertEquals(first.space, first.copy(source = source.copy(userUnit = 2f)).space)
    }

    @Test fun rejectsInvalidDimensions() {
        for (value in listOf(0f, -1f, Float.NaN, Float.POSITIVE_INFINITY)) {
            assertThrows(IllegalArgumentException::class.java) { source.copy(userUnit = value) }
            assertThrows(IllegalArgumentException::class.java) { ViewBox(0f, 0f, value, 10f) }
        }
        assertThrows(IllegalArgumentException::class.java) { first.copy(extraRotation = 45) }
        assertThrows(IllegalArgumentException::class.java) { source.copy(pageIndex = -1) }
    }
}
