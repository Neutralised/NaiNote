package app.nainote.data.local

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import app.nainote.core.validNoteTitle
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.core.WorkspaceSession
import app.nainote.core.DirectoryCheckpoint
import java.util.concurrent.Callable
import app.nainote.feature.reader.PDF_CHANGED
import app.nainote.feature.reader.PdfSource
import app.nainote.feature.reader.fingerprint
import app.nainote.feature.reader.matchesPdfHash
import app.nainote.feature.reader.withPdf
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext

data class LibraryEntry(val docId: String, val name: String, val modified: Long,
                        val pages: Int, val pdf: Boolean, val trashed: Boolean)

internal class OpenedNote(
    val entry: LibraryEntry,
    val file: File?,
    val local: LocalNote,
    val pdfHash: String?,
    private val markClosing: () -> Unit,
    private val releaseLease: () -> Unit,
) {
    fun beginClose() = markClosing()
    fun release() = releaseLease()
}

private const val WORKSPACE = "workspace"

private fun PdfSource.toPaper() = Paper.Pdf(hash, pageIndex.toUInt(),
    listOf(viewBox.x0, viewBox.y0, viewBox.x1, viewBox.y1).map { it.toDouble() },
    userUnit.toDouble(), rotation)

/** One local catalog. The title belongs to the directory, never to the Loro body. */
class NoteLibrary(context: Context, private val database: String = "preview.db") {
    private val app = context.applicationContext
    private val resolver = app.contentResolver

    private suspend fun <T> access(block: suspend (NoteDatabase) -> T): T = withContext(Dispatchers.IO) {
        block(NoteDatabase.shared(app, database))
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

    private fun NoteDatabase.entry(id: String): LibraryEntry? = directory(false) { session, journal ->
        val item = session.entry(id) ?: return@directory null
        val stat = checkNotNull(journal.stat(id)) { "目录与本地笔记不一致" }
        LibraryEntry(stat.docId, item.name, stat.modified, stat.pages, stat.pdf, item.trashed)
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
            val item = session.addNote(id, name)
            LocalNote(db, id, asset).create(core, stats)
            LibraryEntry(id, item.name, stats.modified, pages, stats.pdf, item.trashed)
        }
    }

    suspend fun importPdf(uri: Uri): LibraryEntry = access { db ->
        val display = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            val column = it.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (column >= 0 && it.moveToFirst()) it.getString(column) else null
        }
        val name = display?.substringBeforeLast('.')?.trim()?.takeIf(::validNoteTitle) ?: "导入的 PDF"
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
                    // Each page is materialized in the local editor, regardless of compressed file size.
                    require(pdf.count <= 2000) { "本机单次最多导入 2000 页，请拆分 PDF 后重试" }
                    for (index in 0 until pdf.count) {
                        currentCoroutineContext().ensureActive()
                        core.addPage(pdf.source(hash, index).toPaper())
                    }
                    pdf.count
                }
                val context = currentCoroutineContext()
                // Serialize only publication and rollback, never copy or parse under this lock.
                synchronized(publication) {
                    context.ensureActive()
                    val fresh = !target.exists() && !db.journal().referenced(hash)
                    Files.move(temp.toPath(), target.toPath(), ATOMIC_MOVE, REPLACE_EXISTING)
                    try {
                        save(db, core, name, count, PdfAsset(hash, target.name, target.length(), count))
                    } catch (failure: Exception) {
                        try {
                            if (fresh && !db.journal().referenced(hash)) Files.deleteIfExists(target.toPath())
                        } catch (cleanup: Exception) {
                            failure.addSuppressed(cleanup)
                        }
                        throw failure
                    }
                }
            }
        } finally {
            temp.delete()
        }
    }

    private fun PdfAsset.original(): File {
        check(hash.matches(Regex("[0-9a-f]{64}")) && fileName == "$hash.pdf") { "PDF 原件记录无效" }
        return File(app.filesDir, fileName).also {
            check(it.isFile && it.length() == length) { "PDF 原件丢失或大小异常，请重新导入原文件" }
        }
    }

    suspend fun verifyPdf(id: String) {
        val asset = access { checkNotNull(it.journal().asset(id)) { "找不到 PDF 原件记录" } }
        withContext(Dispatchers.IO) {
            check(asset.original().matchesPdfHash(asset.hash)) { PDF_CHANGED }
        }
    }

    internal suspend fun open(id: String): OpenedNote {
        // The editor drains accepted gestures before releasing the writer on close.
        val key = database to id
        val owner = WriterLease()
        while (true) {
            val previous = synchronized(writers) { writers.putIfAbsent(key, owner) } ?: break
            check(previous.closing) { "笔记正在其他窗口中编辑，请稍后重试" }
            previous.released.await()
        }
        val release = {
            val removed = synchronized(writers) {
                if (writers[key] === owner) {
                    writers.remove(key)
                    true
                } else false
            }
            if (removed) owner.released.complete(Unit)
        }
        try {
            return access { db ->
                val journal = db.journal()
                val entry = checkNotNull(db.entry(id)?.takeIf { !it.trashed }) { "找不到这篇笔记" }
                val asset = journal.asset(id)
                check(entry.pdf == (asset != null) && journal.head(id)?.docId == id) { "笔记记录不完整" }
                val file = asset?.original()
                OpenedNote(entry, file, LocalNote(db, id, asset), asset?.hash, { owner.closing = true }, release)
            }
        } catch (error: Throwable) {
            release()
            throw error
        }
    }

    private class WriterLease {
        @Volatile var closing = false
        val released = CompletableDeferred<Unit>()
    }

    private companion object {
        val writers = mutableMapOf<Pair<String, String>, WriterLease>()
        val publication = Any()
    }
}
