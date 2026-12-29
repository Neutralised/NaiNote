package app.nainote

import android.database.sqlite.SQLiteException
import app.nainote.core.InkPen
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.random.Random
import app.nainote.data.core.PageOp
import app.nainote.data.core.ReaderSession
import app.nainote.data.core.appendStroke
import app.nainote.feature.reader.MarkdownSection
import app.nainote.feature.reader.NoteView
import app.nainote.data.local.LocalNote
import app.nainote.data.local.NoteDatabase
import app.nainote.data.local.PdfAsset
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.Stroke
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class LocalNoteTest {
    @get:Rule val storage = PreviewStorage()
    private val asset = PdfAsset("ab".repeat(32), 100, 1)
    private val stroke = Stroke(listOf(InkPoint(.25f, .5f, .8f)))

    private fun database(block: (NoteDatabase) -> Unit) {
        NoteDatabase.acquire(storage.context, storage.name).use { block(it.db) }
    }

    @Test fun repeatedPdfReferencesKeepTheirOwnAnnotations() = runBlocking {
        val fixture = storage.context.loadFixture()
        val page = fixture.note.pages.first()
        val section = fixture.note.visible.filterIsInstance<MarkdownSection>().first()
        val template = NoteView(listOf(page, section, page.copy(unitId = "copy")))
        val db = storage.database()
        val pdf = PdfAsset(page.source.hash, fixture.file.length(), fixture.note.pages.size)
        val reader = ReaderSession()
        withTimeout(10_000) {
            reader.run(LocalNote(db, "repeat", pdf), template) { note ->
                val (first, second) = note.pages
                assertEquals(listOf(first, section, second), note.visible)
                reader.editPage(PageOp.Move(first.unitId, 1)) { moved ->
                    reader.close()
                    assertEquals(listOf(second, first, section), moved.visible)
                }
            }
            val reopened = ReaderSession()
            reopened.run(LocalNote(db, "repeat", pdf), template) { note ->
                reopened.close()
                assertEquals(section, note.visible.last())
            }
        }
        Unit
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
                }
                LocalNote(db, "b", asset).open { fail("Reimport") }.use { core ->
                    assertTrue(core.view().pages.single().strokes.isEmpty())
                }
            }
        }
    }

    @Test fun failedSaveAndCheckpointRollBackThenRetryPreservesWriterAndSubsequentEdits() {
        val ids = mutableListOf<String>()
        database { db ->
            val store = LocalNote(db, "a", asset)
            val sql = db.openHelper.writableDatabase
            fun verifyFailureRecovery(failed: () -> Unit) {
                LocalNote(db, "a", asset).open { fail("Reimport") }.use { previous ->
                    assertEquals(ids.dropLast(1), previous.view().pages.single().strokes.map { it.objectId })
                }
                failed()
            }
            store.open { addPage(Paper.Blank(1.0)) }.use { core ->
                val page = core.view().pages.single().unitId
                ids.add(core.appendStroke(page, stroke))
                val first = checkNotNull(store.prepare(core))
                sql.execSQL("CREATE TRIGGER fail BEFORE UPDATE ON writers BEGIN SELECT RAISE(ABORT, 'fail_delta_writer'); END")
                try {
                    val error = assertThrows(SQLiteException::class.java) { first() }
                    if (error.message?.contains("fail_delta_writer") != true) throw error
                } finally {
                    sql.execSQL("DROP TRIGGER fail")
                }
                verifyFailureRecovery(first)

                var failedCheckpoint: (() -> Unit)? = null
                // Fail after checkpoint replacement and log pruning, before advancing the writer.
                val marker = "fail_checkpoint_writer"
                sql.execSQL("""
                    CREATE TRIGGER fail BEFORE UPDATE ON writers
                    WHEN EXISTS (SELECT 1 FROM checkpoints
                                 WHERE replica = NEW.replica AND position = NEW.position)
                    BEGIN SELECT RAISE(ABORT, '$marker'); END
                """.trimIndent())
                try {
                    for (attempt in 1..512) {
                        ids.add(core.appendStroke(page, stroke))
                        val save = checkNotNull(store.prepare(core))
                        try {
                            save()
                        } catch (error: SQLiteException) {
                            if (error.message?.contains(marker) != true) throw error
                            failedCheckpoint = save
                            break
                        }
                    }
                } finally {
                    sql.execSQL("DROP TRIGGER fail")
                }
                verifyFailureRecovery(checkNotNull(failedCheckpoint) { "Checkpoint trigger never fired" })

                ids.add(core.appendStroke(page, stroke))
                checkNotNull(store.prepare(core))()
                LocalNote(db, "a", asset).open { fail("Reimport") }.use { restored ->
                    assertEquals(core.writerState(), restored.writerState())
                    assertEquals(ids, restored.view().pages.single().strokes.map { it.objectId })
                }
            }
        }
    }

    @Test fun largeRemoteUpdateReopensAsASlicedCheckpointAndKeepsLocalEdits() {
        database { db ->
            val random = Random(42)
            val ids = mutableListOf<String>()
            val local = LocalNote(db, "a", asset)
            local.open { addPage(Paper.Blank(1.0)) }.use { core ->
                val page = core.view().pages.single().unitId
                val delta = NoteSession.fromSnapshot(core.snapshot()).use { peer ->
                    val base = peer.version()
                    repeat(5) {
                        val points = ByteBuffer.allocate(50000 * 12).order(ByteOrder.LITTLE_ENDIAN)
                        repeat(50000 * 3) { points.putFloat(random.nextFloat()) }
                        ids.add(peer.addStroke(page, points.array(), InkPen(0xff000000u, .002f, .5f)))
                    }
                    peer.updatesSince(base)
                }
                assertTrue(delta.size > 2 * 1024 * 1024)
                assertTrue(local.receive(delta, core))
                assertFalse(local.receive(delta, core))
                assertNull(local.prepare(core))
                assertEquals(ids, core.view().pages.single().strokes.map { it.objectId })
            }
            val store = LocalNote(db, "a", asset)
            store.open { fail("Reimport") }.use { core ->
                val page = core.view().pages.single()
                assertEquals(ids, page.strokes.map { it.objectId })
                ids.add(core.appendStroke(page.unitId, stroke))
                checkNotNull(store.prepare(core))()
            }
            LocalNote(db, "a", asset).open { fail("Reimport") }.use { restored ->
                assertEquals(ids, restored.view().pages.single().strokes.map { it.objectId })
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
