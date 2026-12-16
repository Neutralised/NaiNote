package app.nainote.feature.reader

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class DocumentTest {
    private val first = Page("a", 0, 0.75f)
    private val last = Page("b", 1, 1.5f)
    private val note = PageNote("b", listOf(Block.Paragraph("末页")))

    @Test fun attachesNotesByIdentityInPdfOrder() {
        assertEquals(listOf(Sheet(first, null), Sheet(last, note)),
            assembleSheets(listOf(last, first), listOf(note)))
    }

    @Test fun rejectsAmbiguousOrMissingPages() {
        for (pages in listOf(emptyList(), listOf(last), listOf(first, last.copy(id = "a")),
            listOf(first, last.copy(index = 0)))) {
            assertThrows(IllegalArgumentException::class.java) { assembleSheets(pages, emptyList()) }
        }
    }

    @Test fun rejectsOrphanAndDuplicateNotes() {
        assertThrows(IllegalArgumentException::class.java) { assembleSheets(listOf(first), listOf(note)) }
        assertThrows(IllegalArgumentException::class.java) { assembleSheets(listOf(first, last), listOf(note, note)) }
    }

    @Test fun rejectsInvalidDimensions() {
        for (ratio in listOf(0f, -1f, .0001f, Float.MAX_VALUE, Float.NaN, Float.POSITIVE_INFINITY)) {
            assertThrows(IllegalArgumentException::class.java) { Page("a", 0, ratio) }
        }
    }
}
