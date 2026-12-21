package app.nainote

import app.nainote.core.CoreException
import app.nainote.core.InkPen
import app.nainote.core.InkRange
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.data.core.appendStroke
import app.nainote.data.core.toPaper
import app.nainote.data.core.toStroke
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.Stroke
import app.nainote.feature.reader.PdfSource
import app.nainote.feature.reader.ViewBox
import org.junit.Assert.*
import org.junit.Test

class CoreBindingsTest {
    private val paper = Paper.Blank(1.5)
    private val line = Stroke(listOf(InkPoint(.25f, .75f, .5f), InkPoint(.7f, 1.2f, .9f)),
        width = .008f, color = 0xffce3843.toInt())

    @Test fun readerHistoryStopsAtCoreLimitAndRestoresCanonicalIds() {
        NoteSession().use { note ->
            val page = note.testPage()
            val session = page.session
            repeat(101) { page.add(Stroke(line.points)) }
            val ids = page.objects.map { requireNotNull(it.objectId) }
            assertEquals(101, ids.distinct().size)
            repeat(100) { assertTrue(session.canUndo && session.undo()) }
            assertFalse(session.canUndo || session.undo() || note.canUndo())
            assertEquals(listOf(ids.first()), page.objects.filter { it.visible.isNotEmpty() }.map { it.objectId })
            repeat(100) { assertTrue(session.canRedo && session.redo()) }
            assertFalse(session.canRedo || session.redo() || note.canRedo())
            assertEquals(ids, page.objects.filter { it.visible.isNotEmpty() }.map { it.objectId })
            assertEquals(ids, note.view().pages.single().strokes.filter { !it.creationUndone }.map { it.objectId })
        }
    }

    @Test fun snapshotRestoresPagesAndOriginalInkAfterClose() {
        val pdf = PdfSource("ab".repeat(32), 3, ViewBox(10f, 20f, 610f, 820f), 90, 2f).toPaper()
        val (snapshot, objectId) = NoteSession().use { note ->
            val blank = note.addPage(paper)
            val page = note.addPage(pdf)
            note.movePage(page, 0u)
            note.setRotation(page, 270)
            val deletion = note.deletePage(blank)
            assertEquals(listOf(deletion), note.view().pages.last().hiddenBy)
            note.undoDelete(blank, deletion)
            val id = note.appendStroke(page, line)
            note.snapshot() to id
        }
        NoteSession.fromSnapshot(snapshot).use { note ->
            val pages = note.view().pages
            assertEquals(listOf(pdf, paper), pages.map { it.paper })
            assertTrue(pages.last().hiddenBy.isEmpty())
            assertEquals(270, pages.first().extraRotation)
            val restored = pages.first().strokes.single().toStroke()
            assertEquals(objectId, restored.objectId)
            assertArrayEquals(line.pointsBin, restored.pointsBin)
            assertEquals(line.brush, restored.brush)
            assertEquals(line.color, restored.color)
            assertEquals(line.width, restored.width, 0f)
        }
    }

    @Test fun independentReplicasExchangeDeltasAndUndoWholeErase() {
        NoteSession().use { a ->
            val page = a.addPage(paper)
            NoteSession.fromSnapshot(a.snapshot()).use { b ->
                val base = a.version()
                val first = a.appendStroke(page, line)
                val second = b.appendStroke(page, line)
                val delta = b.updatesSince(base)
                b.merge(a.updatesSince(base))
                a.merge(delta)
                a.merge(delta)
                assertEquals(setOf(first, second), a.view().pages.single().strokes.map { it.objectId }.toSet())
                val gesture = a.eraseStrokes(page, listOf(first, second))
                b.merge(a.updatesSince(b.version()))
                assertTrue(b.view().pages.single().strokes.all { it.toStroke().visible.isEmpty() })
                a.undoErase(page, gesture)
                b.merge(a.updatesSince(b.version()))
                assertEquals(2, b.view().pages.single().strokes.count { it.toStroke().visible.isNotEmpty() })
            }
        }
    }

    @Test fun rangeHistoryIsLocalAcrossPagesAndSurvivesRemoteEdits() {
        NoteSession().use { note ->
            val first = note.addPage(paper)
            val second = note.addPage(paper)
            val id = note.appendStroke(first, line)
            note.clearHistory()
            assertFalse(note.canUndo())
            NoteSession.fromSnapshot(note.snapshot()).use { remote ->
                val gesture = note.eraseRanges(first, mapOf(id to listOf(InkRange(.25, .5))))
                note.appendStroke(second, line)
                val other = remote.eraseRanges(first, mapOf(id to listOf(InkRange(.4, .75))))
                note.merge(remote.updatesSince(note.version()))
                assertTrue(note.undo())
                assertTrue(note.view().pages.last().strokes.single().creationUndone)
                assertTrue(note.undo())
                assertEquals(setOf(other), note.view().pages.first().strokes.single().partialErases.keys)
                assertFalse(note.canUndo())
                assertTrue(note.canRedo() && note.redo())
                val restored = note.view().pages.first().strokes.single()
                assertEquals(setOf(other, gesture), restored.partialErases.keys)
                assertEquals(listOf(InkRange(0.0, .25), InkRange(.75, 1.0)), restored.toStroke().visible.map { it.span })
            }
        }
    }

    @Test fun replayContinuesWriterButCopiesUseIndependentIdentity() {
        val (checkpoint, update, writer) = NoteSession().use { note ->
            val snapshot = note.snapshot()
            val base = note.version()
            note.addPage(paper)
            Triple(snapshot, note.updatesSince(base), note.writerState())
        }
        NoteSession.recover(checkpoint, listOf(update), writer).use { note ->
            assertEquals(writer, note.writerState())
            assertEquals(paper, note.view().pages.single().paper)
            NoteSession.recover(null, listOf(note.updatesSince(null)), null).use { copy ->
                assertEquals(writer.docId, copy.view().docId)
                assertNotEquals(writer.peerId, copy.writerState().peerId)
            }
        }
    }

    @Test fun errorsDoNotPublishEdits() {
        NoteSession().use { note ->
            val page = note.addPage(paper)
            val before = note.version()
            assertThrows(CoreException.Invalid::class.java) { note.setRotation(page, 45) }
            assertThrows(CoreException.Invalid::class.java) { note.deletePage("bad-id") }
            assertThrows(CoreException.Invalid::class.java) { note.addStroke(page, byteArrayOf(1), InkPen(0u, .01f, .5f)) }
            NoteSession().use { other ->
                assertThrows(CoreException.WrongDocument::class.java) { note.merge(other.snapshot()) }
            }
            assertArrayEquals(before, note.version())
            assertTrue(note.view().pages.single().strokes.isEmpty())
        }
    }
}
