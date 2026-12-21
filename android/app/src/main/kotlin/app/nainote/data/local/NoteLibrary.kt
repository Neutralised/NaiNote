package app.nainote.data.local

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import app.nainote.core.NoteSession
import app.nainote.core.WorkspaceSession
import app.nainote.core.DirectoryCheckpoint
import java.util.concurrent.Callable
import app.nainote.data.core.ReaderSession
import app.nainote.data.core.toPaper
import app.nainote.feature.reader.MAX_PDF_BYTES
import app.nainote.feature.reader.NoteView
import app.nainote.feature.reader.withPdf
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
import java.security.MessageDigest
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext

data class LibraryEntry(val docId: String, val name: String, val modified: Long,
                        val pages: Int, val pdf: Boolean, val trashed: Boolean)

private const val WORKSPACE = "workspace"

/** One local catalog. The title belongs to the directory, never to the Loro body. */
class NoteLibrary(context: Context, private val database: String = "preview.db") {
    private val app = context.applicationContext
    private val resolver = app.contentResolver

    private suspend fun <T> access(block: suspend (NoteDatabase) -> T): T = withContext(Dispatchers.IO) {
        val db = NoteDatabase.open(app, database)
        try { block(db) } finally { db.close() }
    }

    // Load, edit and checkpoint under the same database transaction. A failed write
    // discards the short-lived workspace, including its uncommitted peer counters.
    private fun <T> NoteDatabase.directory(write: Boolean, block: (WorkspaceSession, Journal) -> T): T =
        runInTransaction(Callable {
            val journal = journal()
            val checkpoint = journal.checkpoint(WORKSPACE)
            val head = journal.head(WORKSPACE)
            val session = if (checkpoint == null) {
                check(head == null && journal.stats().isEmpty()) { "工作区快照缺失" }
                WorkspaceSession()
            } else {
                check(head != null && head.position == checkpoint.position && head.docId == WORKSPACE) { "工作区记录不完整" }
                WorkspaceSession.recover(DirectoryCheckpoint(checkpoint.snapshot.read(), checkpoint.version,
                    head.peerId.toULong(), head.nextCounter))
            }
            session.use {
                val result = block(session, journal)
                if (write) {
                    val saved = session.checkpoint()
                    val position = (head?.position ?: 0) + 1
                    journal.saveDirectory(Checkpoint(WORKSPACE, position, saved.version, Payload.of(saved.snapshot)),
                        Head(WORKSPACE, position, WORKSPACE, saved.peerId.toLong(), saved.nextCounter, true))
                }
                result
            }
        })

    private fun NoteDatabase.entries() = directory(false) { session, journal ->
        val directory = session.entries().associateBy { it.docId }
        val stats = journal.stats()
        check(directory.size == stats.size) { "目录与本地笔记不一致" }
        stats.map {
            val item = directory.getValue(it.docId)
            LibraryEntry(it.docId, item.name, it.modified, it.pages, it.pdf, item.trashed)
        }
    }

    suspend fun list() = access { it.entries() }

    suspend fun rename(id: String, name: String) = edit(id) { it.rename(id, name) }
    suspend fun trash(id: String, trashed: Boolean) = edit(id) { it.setTrashed(id, trashed) }

    private suspend fun edit(id: String, change: (WorkspaceSession) -> Unit) = access { db ->
        db.directory(true) { session, journal ->
            change(session)
            check(journal.touch(id, System.currentTimeMillis()) == 1)
        }
    }

    suspend fun create(name: String, pages: Int = 1): LibraryEntry = access { db ->
        require(pages in 1..100) { "请选择 1 至 100 页" }
        NoteSession().use { core ->
            repeat(pages) { core.addBlankPage() }
            save(db, core, name, pages, null)
        }
    }

    private fun save(db: NoteDatabase, core: NoteSession, name: String, pages: Int, asset: PdfAsset?): LibraryEntry {
        val id = core.writerState().docId
        val stats = NoteStats(id, System.currentTimeMillis(), pages, asset != null)
        return db.directory(true) { session, _ ->
            session.addNote(id, name)
            LocalNote(db, id, asset).create(core, stats)
            val item = session.entries().single { it.docId == id }
            LibraryEntry(id, item.name, stats.modified, pages, stats.pdf, item.trashed)
        }
    }

    suspend fun importPdf(uri: Uri): LibraryEntry = access { db ->
        val display = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            val column = it.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (column >= 0 && it.moveToFirst()) it.getString(column) else null
        }
        val name = display?.substringBeforeLast('.')?.trim().orEmpty().ifEmpty { "导入的 PDF" }
        val temp = File.createTempFile("import-", ".tmp", app.filesDir)
        try {
            val input = resolver.openInputStream(uri) ?: throw IOException("无法打开文件")
            val hash = input.use {
                temp.outputStream().use { out ->
                    val digest = fingerprint(input, out)
                    out.fd.sync()
                    digest
                }
            }
            val target = File(app.filesDir, "$hash.pdf")
            NoteSession().use { core ->
                val count = temp.withPdf { pdf ->
                    require(pdf.count > 0) { "PDF 没有可阅读的页面" }
                    for (index in 0 until pdf.count) {
                        core.addPage(pdf.source(hash, index).toPaper())
                    }
                    pdf.count
                }
                currentCoroutineContext().ensureActive()
                // Publish verified bytes first. Concurrent readers keep their original file descriptor.
                Files.move(temp.toPath(), target.toPath(), ATOMIC_MOVE, REPLACE_EXISTING)
                save(db, core, name, count, PdfAsset(hash, target.name, target.length(), count))
            }
        } finally {
            temp.delete()
        }
    }

    private suspend fun fingerprint(input: InputStream, copy: OutputStream? = null): String {
        val digest = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(64 * 1024)
        var length = 0L
        while (true) {
            currentCoroutineContext().ensureActive()
            val size = input.read(buffer)
            if (size < 0) break
            length += size
            require(length <= MAX_PDF_BYTES) { "PDF 超过 200 MiB" }
            digest.update(buffer, 0, size)
            copy?.write(buffer, 0, size)
        }
        return digest.digest().toHexString()
    }

    internal suspend fun read(id: String, reader: ReaderSession, ready: (LibraryEntry, File?, NoteView) -> Unit) {
        // The editor drains accepted gestures before releasing the writer on close.
        synchronized(writers) { check(writers.add(id)) { "笔记正在其他窗口中编辑，请稍后重试" } }
        try {
            access { db ->
                val journal = db.journal()
                val entry = checkNotNull(db.entries().find { it.docId == id && !it.trashed }) { "找不到这篇笔记" }
                val asset = journal.asset(id)
                check(entry.pdf == (asset != null) && journal.head(id)?.docId == id) { "笔记记录不完整" }
                val file = asset?.let { pdf ->
                    check(pdf.hash.matches(Regex("[0-9a-f]{64}")) && pdf.fileName == "${pdf.hash}.pdf")
                    File(app.filesDir, pdf.fileName).also { original ->
                        check(original.isFile && original.length() == pdf.length &&
                            original.inputStream().use { fingerprint(it) } == pdf.hash) {
                            "PDF 原件丢失或损坏，请重新导入原文件"
                        }
                    }
                }
                reader.run(LocalNote(db, id, asset)) { note ->
                    check(note.sheets.size == entry.pages && if (asset == null) note.pages.isEmpty() else
                        note.pages.size == entry.pages && note.pages.all { it.source.hash == asset.hash }) { "笔记页面与目录不符" }
                    ready(entry, file, note)
                }
            }
        } finally {
            synchronized(writers) { writers.remove(id) }
        }
    }

    private companion object { val writers = mutableSetOf<String>() }
}
