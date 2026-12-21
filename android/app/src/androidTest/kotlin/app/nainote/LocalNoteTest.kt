package app.nainote

import android.database.sqlite.SQLiteException
import app.nainote.core.InkPen
import app.nainote.core.Paper
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import kotlin.random.Random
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

    @Test fun failedCheckpointRollsBackThenRetryPreservesWriterAndSubsequentEdits() {
        val ids = mutableListOf<String>()
        database { db ->
            val store = LocalNote(db, "a", asset)
            val sql = db.openHelper.writableDatabase
            store.open { addPage(Paper.Blank(1.0)) }.use { core ->
                val page = core.view().pages.single().unitId
                repeat(129) { index ->
                    ids.add(core.appendStroke(page, stroke))
                    val save = checkNotNull(store.prepare(core))
                    if (index == 127) {
                        sql.execSQL("CREATE TRIGGER fail BEFORE UPDATE ON writers BEGIN SELECT RAISE(ABORT, 'test'); END")
                        assertThrows(SQLiteException::class.java) { save() }
                        sql.execSQL("DROP TRIGGER fail")
                        LocalNote(db, "a", asset).open { fail("Reimport") }.use { previous ->
                            assertEquals(ids.dropLast(1), previous.view().pages.single().strokes.map { it.objectId })
                        }
                    }
                    save()
                }
                assertEquals(1L, sql.query("SELECT COUNT(*) FROM updates").use { it.moveToFirst(); it.getLong(0) })
                LocalNote(db, "a", asset).open { fail("Reimport") }.use { restored ->
                    assertEquals(core.writerState(), restored.writerState())
                    assertEquals(ids, restored.view().pages.single().strokes.map { it.objectId })
                }
            }
        }
    }

    @Test fun legacyMultiMegabyteDeltaReopensAndBecomesASlicedCheckpoint() {
        database { db ->
            val random = Random(42)
            val ids = mutableListOf<String>()
            var page = ""
            LocalNote(db, "a", asset).open { addPage(Paper.Blank(1.0)) }.use { core ->
                val base = core.version()
                page = core.view().pages.single().unitId
                repeat(4) {
                    val points = ByteBuffer.allocate(80000 * 12).order(ByteOrder.LITTLE_ENDIAN)
                    repeat(80000 * 3) { points.putFloat(random.nextFloat()) }
                    ids.add(core.addStroke(page, points.array(), InkPen(0xff000000u, .002f, .5f)))
                }
                val delta = core.updatesSince(base)
                assertTrue(delta.size > 2 * 1024 * 1024)
                val sql = db.openHelper.writableDatabase
                sql.execSQL("INSERT INTO updates(replica,position,bytes,length,digest) VALUES ('a',1,?,?,?)",
                    arrayOf(delta, delta.size, MessageDigest.getInstance("SHA-256").digest(delta)))
                sql.execSQL("UPDATE writers SET position=1, nextCounter=?", arrayOf(core.writerState().nextCounter))
            }
            repeat(2) {
                val store = LocalNote(db, "a", asset)
                store.open { fail("Reimport") }.use { core ->
                    assertEquals(ids, core.view().pages.single().strokes.map { it.objectId })
                    ids.add(core.appendStroke(page, stroke))
                    checkNotNull(store.prepare(core))()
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
