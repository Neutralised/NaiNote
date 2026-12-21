package app.nainote

import app.nainote.core.Paper
import app.nainote.data.core.appendStroke
import app.nainote.data.local.LocalNote
import app.nainote.data.local.NoteDatabase
import app.nainote.data.local.PdfAsset
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.Stroke
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class LocalNoteTest {
    @get:Rule val storage = PreviewStorage()
    private val asset = PdfAsset("ab".repeat(32), "test.pdf", 100, 1)
    private val stroke = Stroke(listOf(InkPoint(.25f, .5f, .8f)))

    private fun database(block: (NoteDatabase) -> Unit) {
        val db = NoteDatabase.open(storage.context, storage.name)
        try { block(db) } finally { db.close() }
    }

    @Test fun reopenContinuesWriterAndKeepsReplicasSeparate() {
        val ids = mutableListOf<String>()
        var page = ""
        database { db ->
            for (id in listOf("a", "b")) {
                val store = LocalNote(db, id, asset)
                store.open { addPage(Paper.Blank(1.0)) }.use { core ->
                    assertNull(store.prepare(core))
                    if (id == "a") {
                        page = core.view().pages.single().unitId
                        ids.add(core.appendStroke(page, stroke))
                        checkNotNull(store.prepare(core))()
                    }
                }
            }
        }
        repeat(2) {
            database { db ->
                val head = db.journal().head("a")!!
                val store = LocalNote(db, "a", asset)
                store.open { fail("Reimport") }.use { core ->
                    assertEquals(head.writer(), core.writerState())
                    assertEquals(ids, core.view().pages.single().strokes.map { it.objectId })
                    ids.add(core.appendStroke(page, stroke))
                    checkNotNull(store.prepare(core))()
                    val next = db.journal().head("a")!!
                    assertEquals(head.peerId, next.peerId)
                    assertTrue(next.nextCounter > head.nextCounter && next.pendingSync)
                    assertEquals(ids.size.toLong(), next.position)
                }
                LocalNote(db, "b", asset).open { fail("Reimport") }.use { core ->
                    assertTrue(core.view().pages.single().strokes.isEmpty())
                }
            }
        }
    }

    @Test fun damagedPayloadOrMissingTailCannotReinitializeNote() {
        database { db ->
            val store = LocalNote(db, "a", asset)
            store.open { addPage(Paper.Blank(1.0)) }.use { core ->
                core.appendStroke(core.view().pages.single().unitId, stroke)
                checkNotNull(store.prepare(core))()
            }
            val original = db.journal().head("a")!!.writer()
            for (sql in listOf("UPDATE updates SET bytes = zeroblob(length)", "DELETE FROM updates")) {
                db.openHelper.writableDatabase.execSQL(sql)
                assertThrows(IllegalStateException::class.java) {
                    LocalNote(db, "a", asset).open { fail("Reimport") }.close()
                }
                assertEquals(original, db.journal().head("a")!!.writer())
            }
        }
    }
}
