package app.nainote

import android.app.Application
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteException
import android.net.Uri
import app.nainote.core.CoreException
import app.nainote.data.core.ReaderSession
import app.nainote.data.local.NoteDatabase
import app.nainote.data.local.NoteLibrary
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class NoteLibraryTest {
    @get:Rule val storage = PreviewStorage()
    private fun library() = NoteLibrary(storage.context, storage.name)

    @Test fun markdownImportHasNoCanvasAndRejectsBrokenUtf8() = runBlocking {
        val file = File.createTempFile("lecture", ".md", storage.context.cacheDir)
        try {
            val library = library()
            val uri = Uri.fromFile(file)
            file.writeBytes(byteArrayOf(-1))
            assertThrows(IllegalArgumentException::class.java) { runBlocking { library.importMarkdown(uri) } }
            assertTrue(library.list().isEmpty())
            file.writeText("\uFEFF# 数学\r\n正文")
            val entry = library.importMarkdown(uri)
            assertEquals(0, entry.pages)
            val reader = ReaderSession()
            val handle = library.open(entry.docId) { reader.closing }
            try {
                reader.run(handle.local) { note ->
                    reader.close()
                    val section = note.visible.single() as app.nainote.feature.reader.MarkdownSection
                    assertTrue(section.standalone)
                    assertEquals("数学", section.content!!.getJSONObject(0).getString("text"))
                }
            } finally { handle.release() }
        } finally { file.delete() }
        Unit
    }

    @Test fun readingAnExistingNoteDoesNotRequireAStatsWrite() = runBlocking {
        val library = library()
        val entry = library.create("两页", 2)
        val reader = ReaderSession()
        val handle = library.open(entry.docId) { reader.closing }
        try {
            val db = NoteDatabase.shared(storage.context, storage.name).openHelper.writableDatabase
            db.execSQL("CREATE TRIGGER fail BEFORE UPDATE ON note_stats BEGIN SELECT RAISE(ABORT, 'read only'); END")
            reader.run(handle.local) { note ->
                reader.close()
                assertEquals(2, note.sheets.size)
            }
        } finally {
            handle.release()
        }
        Unit
    }

    @Test fun offlineNotesRetainIdentityThroughRenameTrashAndRecovery() = runBlocking {
        val first = library().create("  代数  ", 3)
        val second = library().create("代数")
        assertNotEquals(first.docId, second.docId)
        assertEquals("代数", first.name)
        assertEquals(3, first.pages)
        library().trash(first.docId, true)
        library().rename(second.docId, "分析")
        val notes = library().list()
        assertEquals(first.docId, notes.single { it.trashed }.docId)
        assertEquals("分析", notes.single { !it.trashed }.name)
        library().trash(first.docId, false)
        assertTrue(library().list().all { !it.trashed })
        assertThrows(CoreException.Invalid::class.java) { runBlocking { library().rename(first.docId, " ") } }
        assertEquals("代数", library().list().single { it.docId == first.docId }.name)
    }

    @Test fun duplicateImportsHaveSeparateBodiesAndRejectInvalidPdf() = runBlocking {
        val file = File.createTempFile("lecture", ".pdf", storage.context.cacheDir)
        try {
            storage.context.assets.open("reader.pdf").use { input -> file.outputStream().use { input.copyTo(it) } }
            val uri = Uri.fromFile(file)
            val a = library().importPdf(uri)
            val b = library().importPdf(uri)
            assertTrue(a.pdf && a.pages == 4 && b.docId != a.docId)
            file.writeText("not a pdf")
            assertThrows(IOException::class.java) { runBlocking { library().importPdf(uri) } }
            assertEquals(setOf(a.docId, b.docId), library().list().map { it.docId }.toSet())
        } finally { file.delete() }
    }

    @Test fun normalOpenChecksSizeWhileExplicitVerificationDetectsSameSizeChanges() = runBlocking {
        val source = File.createTempFile("integrity", ".pdf", storage.context.cacheDir)
        val bytes = storage.context.assets.open("reader.pdf").use { it.readBytes() } +
            "\n% ${source.name} A\n".toByteArray()
        val hash = MessageDigest.getInstance("SHA-256").digest(bytes).toHexString()
        val original = File(storage.context.filesDir, "$hash.pdf")
        try {
            source.writeBytes(bytes)
            val entry = library().importPdf(Uri.fromFile(source))
            library().verifyPdf(entry.docId)
            bytes[bytes.lastIndex - 1] = 'B'.code.toByte()
            original.writeBytes(bytes)
            withContext(Dispatchers.Main) {
                val model = LibraryModel(storage.context.applicationContext as Application, library())
                suspend fun idle() = withTimeout(10000) { while (model.busy) delay(10) }
                idle()
                model.open(entry)
                idle()
                try { assertNull(model.error) } finally { model.close(); idle() }
                model.verify(entry)
                idle()
                assertTrue(model.error.orEmpty().contains("原件与导入时不一致"))
            }
            original.writeText("truncated")
            assertThrows(IllegalStateException::class.java) { runBlocking { library().verifyPdf(entry.docId) } }
            assertTrue(original.delete())
            assertThrows(IllegalStateException::class.java) { runBlocking { library().verifyPdf(entry.docId) } }
            val other = library().importPdf(Uri.fromFile(source))
            library().verifyPdf(entry.docId)
            val before = library().list()
            assertTrue(entry in before)
            original.writeText("truncated")
            source.writeBytes(bytes)
            val mismatch = assertThrows(IllegalArgumentException::class.java) {
                runBlocking { library().restorePdf(entry.docId, Uri.fromFile(source)) }
            }
            assertTrue(mismatch.message.orEmpty().contains("SHA-256"))
            assertEquals("truncated", original.readText())
            bytes[bytes.lastIndex - 1] = 'A'.code.toByte()
            source.writeBytes(bytes)
            library().restorePdf(entry.docId, Uri.fromFile(source))
            library().verifyPdf(entry.docId)
            library().verifyPdf(other.docId)
            assertEquals(before, library().list())
        } finally {
            original.delete()
            source.delete()
        }
        Unit
    }

    @Test fun excessivePageCountRejectsSmallPdfBeforePublishing() = runBlocking {
        val source = File.createTempFile("pages", ".pdf", storage.context.cacheDir)
        try {
            val pdf = android.graphics.pdf.PdfDocument()
            try {
                repeat(2001) { index ->
                    val info = android.graphics.pdf.PdfDocument.PageInfo.Builder(10, 10, index).create()
                    pdf.finishPage(pdf.startPage(info))
                }
                source.outputStream().use(pdf::writeTo)
            } finally { pdf.close() }
            val before = storage.context.filesDir.list()!!.toSet()
            val error = assertThrows(IllegalArgumentException::class.java) {
                runBlocking { library().importPdf(Uri.fromFile(source)) }
            }
            assertTrue(error.message.orEmpty().contains("2000"))
            assertEquals(before, storage.context.filesDir.list()!!.toSet())
            assertTrue(library().list().isEmpty())
        } finally { source.delete() }
    }

    @Test fun failedImportRemovesOnlyNewUnreferencedOriginals() = runBlocking {
        val source = File.createTempFile("rollback", ".pdf", storage.context.cacheDir)
        val bytes = storage.context.assets.open("reader.pdf").use { it.readBytes() } +
            "\n% ${source.name}\n".toByteArray()
        val hash = MessageDigest.getInstance("SHA-256").digest(bytes).toHexString()
        val original = File(storage.context.filesDir, "$hash.pdf")
        try {
            source.writeBytes(bytes)
            val uri = Uri.fromFile(source)
            library().list()
            SQLiteDatabase.openDatabase(storage.context.getDatabasePath(storage.name).path, null,
                SQLiteDatabase.OPEN_READWRITE or SQLiteDatabase.ENABLE_WRITE_AHEAD_LOGGING).use { db ->
                fun failImport() {
                    db.execSQL("CREATE TRIGGER fail BEFORE INSERT ON note_stats BEGIN SELECT RAISE(ABORT, 'test'); END")
                    assertThrows(SQLiteException::class.java) { runBlocking { library().importPdf(uri) } }
                    db.execSQL("DROP TRIGGER fail")
                }
                failImport()
                assertFalse(original.exists())
                val saved = library().importPdf(uri)
                failImport()
                library().verifyPdf(saved.docId)
                assertTrue(original.delete())
                failImport()
                library().verifyPdf(saved.docId)
                assertEquals(listOf(saved), library().list())
            }
        } finally {
            original.delete()
            source.delete()
        }
    }

    @Test fun activeWriterIsExclusiveAndClosingWriterCanHandOffImmediately() = runBlocking {
        val entry = library().create("handoff")
        withContext(Dispatchers.Main) {
            val app = storage.context.applicationContext as Application
            val first = LibraryModel(app, library())
            val second = LibraryModel(app, library())
            suspend fun idle() = withTimeout(10000) { while (first.busy || second.busy) delay(10) }
            idle()
            first.open(entry)
            idle()
            try {
                second.open(entry)
                idle()
                assertTrue(second.error.orEmpty().contains("其他窗口"))
                first.close()
                second.open(entry)
                idle()
                assertNull(second.error)
                first.open(entry)
                idle()
                assertTrue(first.error.orEmpty().contains("其他窗口"))
            } finally {
                first.close()
                second.close()
                idle()
            }
        }
    }

    @Test fun clearingViewModelDuringOpenHandsOffImmediatelyToNextWriter() = runBlocking {
        val entry = library().create("early-close")
        withContext(Dispatchers.Main) {
            val app = storage.context.applicationContext as Application
            val store = ViewModelStore()
            val first = ViewModelProvider(store, object : ViewModelProvider.Factory {
                @Suppress("UNCHECKED_CAST")
                override fun <T : ViewModel> create(modelClass: Class<T>): T = LibraryModel(app, library()) as T
            })[LibraryModel::class.java]
            val second = LibraryModel(app, library())
            withTimeout(10000) { while (first.busy || second.busy) delay(10) }
            try {
                first.open(entry)
                store.clear()
                second.open(entry)
                withTimeout(10000) { while (second.busy) delay(10) }
                assertNull(second.error)
                assertEquals(entry.docId, second.editor?.entry?.docId)
            } finally {
                second.close()
                withTimeout(10000) { while (second.busy) delay(10) }
            }
        }
    }

    @Test fun importImmediatelyAfterCreationWaitsForInitialRefresh() = runBlocking {
        val file = File.createTempFile("startup-import", ".pdf", storage.context.cacheDir)
        try {
            storage.context.assets.open("reader.pdf").use { input -> file.outputStream().use { input.copyTo(it) } }
            withContext(Dispatchers.Main) {
                val model = LibraryModel(storage.context.applicationContext as Application, library())
                assertTrue(model.busy)
                model.importPdf(Uri.fromFile(file))
                withTimeout(10000) { while (model.busy || model.editor == null) delay(10) }
                try {
                    assertNull(model.error)
                    assertEquals(1, model.entries.size)
                    assertEquals(model.entries.single().docId, model.editor?.entry?.docId)
                } finally {
                    model.close()
                    withTimeout(10000) { while (model.busy) delay(10) }
                }
            }
        } finally { file.delete() }
    }

    @Test fun directoryWriteFailureRollsBackNoteAndAllowsRetry() = runBlocking {
        val original = library().create("first")
        SQLiteDatabase.openDatabase(storage.context.getDatabasePath(storage.name).path, null,
            SQLiteDatabase.OPEN_READWRITE or SQLiteDatabase.ENABLE_WRITE_AHEAD_LOGGING).use { db ->
            fun replicas() = db.rawQuery("SELECT replica FROM writers", null).use { cursor ->
                buildSet { while (cursor.moveToNext()) add(cursor.getString(0)) }
            }
            val before = replicas()
            db.execSQL("CREATE TRIGGER fail BEFORE UPDATE ON checkpoints WHEN NEW.replica='workspace' BEGIN SELECT RAISE(ABORT, 'test'); END")
            assertThrows(SQLiteException::class.java) { runBlocking { library().create("second") } }
            assertEquals(listOf(original), library().list())
            assertEquals(before, replicas())
            db.execSQL("DROP TRIGGER fail")
        }
        library().create("second")
        assertEquals(2, library().list().size)
    }
}
