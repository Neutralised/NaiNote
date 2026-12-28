package app.nainote.data.local

import app.nainote.core.DirectoryEntry
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import app.nainote.core.validNoteTitle
import app.nainote.core.NoteSession
import app.nainote.core.WorkspaceSession
import app.nainote.core.DirectoryCheckpoint
import java.util.concurrent.Callable
import app.nainote.data.pdf.PDF_CHANGED
import app.nainote.data.pdf.fingerprint
import app.nainote.data.pdf.matchesPdfHash
import app.nainote.data.pdf.toPaper
import app.nainote.data.pdf.withPdf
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

private fun NoteStats.toEntry(item: DirectoryEntry) =
    LibraryEntry(docId, item.name, modified, pages, pdf, item.trashed)

internal class OpenedNote(
    val entry: LibraryEntry,
    val file: File?,
    val local: LocalNote,
    val pdfHash: String?,
    private val releaseLease: () -> Unit,
) {
    fun release() = releaseLease()
}

private const val WORKSPACE = "workspace"

/** One local catalog. The title belongs to the directory, never to the Loro body. */
class NoteLibrary private constructor(
    context: Context, private val database: String, private val files: File, private val owned: Boolean
) : AutoCloseable {
    constructor(context: Context, database: String = "preview.db") : this(context, database, context.filesDir, false)
    internal constructor(context: Context, user: java.util.UUID?) : this(context,
        if (user == null) "preview.db" else "account-$user.db",
        if (user == null) context.filesDir else File(context.filesDir, "accounts/$user"), true)

    private val app = context.applicationContext
    private val resolver = app.contentResolver

    private val handle = lazy {
        if (owned) {
            check(files.isDirectory || files.mkdirs()) { "无法创建工作区目录" }
            NoteDatabase.open(app, database, files)
        } else NoteDatabase.shared(app, database)
    }
    override fun close() {
        if (owned && handle.isInitialized()) handle.value.close()
    }

    private suspend fun <T> access(block: suspend (NoteDatabase) -> T): T = withContext(Dispatchers.IO) {
        block(handle.value)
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
        stats.map { it.toEntry(directory.getValue(it.docId)) }
    }

    private fun NoteDatabase.entry(id: String): LibraryEntry? = directory(false) { session, journal ->
        val item = session.entry(id) ?: return@directory null
        val stat = checkNotNull(journal.stat(id)) { "目录与本地笔记不一致" }
        stat.toEntry(item)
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

    suspend fun createMarkdown(name: String) = access { db ->
        NoteSession.fromMarkdown("").use { save(db, it, name, 0, null) }
    }

    suspend fun importMarkdown(uri: Uri): LibraryEntry = access { db ->
        val display = displayName(uri) ?: uri.lastPathSegment.orEmpty()
        require(display.endsWith(".md", ignoreCase = true)) { "请选择 .md 文件" }
        val name = display.dropLast(3).trim().takeIf(::validNoteTitle) ?: "导入的 Markdown"
        val limit = 1024 * 1024
        val bytes = requireNotNull(resolver.openInputStream(uri)).use { stream ->
            val out = java.io.ByteArrayOutputStream()
            val buffer = ByteArray(8192)
            while (true) {
                val n = stream.read(buffer)
                if (n < 0) break
                require(out.size() + n <= limit) { "Markdown 文件超过 1 MiB，请拆分后导入" }
                out.write(buffer, 0, n)
            }
            out.toByteArray()
        }
        val text = try {
            bytes.decodeToString(throwOnInvalidSequence = true).removePrefix("\uFEFF")
        } catch (_: java.nio.charset.CharacterCodingException) {
            throw IllegalArgumentException("请选择 UTF-8 编码的 Markdown 文件")
        }
        NoteSession.fromMarkdown(text).use { save(db, it, name, 0, null) }
    }

    private fun save(db: NoteDatabase, core: NoteSession, name: String, pages: Int, asset: PdfAsset?): LibraryEntry {
        val id = core.writerState().docId
        val stats = NoteStats(id, System.currentTimeMillis(), pages, asset != null)
        return db.directory(true) { session, _ ->
            val item = session.addNote(id, name)
            LocalNote(db, id, asset).create(core, stats)
            stats.toEntry(item)
        }
    }

    private fun displayName(uri: Uri) = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            val column = it.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (column >= 0 && it.moveToFirst()) it.getString(column) else null
        }

    suspend fun importPdf(uri: Uri): LibraryEntry = access { db ->
        val name = displayName(uri)?.substringBeforeLast('.')?.trim()?.takeIf(::validNoteTitle) ?: "导入的 PDF"
        stagePdf(uri) { temp, hash ->
            val target = File(files, "$hash.pdf")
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
                        save(db, core, name, count, PdfAsset(hash, target.length(), count))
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
        }
    }

    private suspend fun <T> stagePdf(uri: Uri, publish: suspend (File, String) -> T): T {
        val temp = File.createTempFile("import-", ".tmp", files)
        try {
            val input = resolver.openInputStream(uri) ?: throw IOException("无法打开文件")
            val hash = input.use {
                temp.outputStream().use { out ->
                    val digest = fingerprint(input, out)
                    out.fd.sync()
                    digest
                }
            }
            return publish(temp, hash)
        } finally {
            temp.delete()
        }
    }

    private fun PdfAsset.path(): File {
        check(hash.matches(Regex("[0-9a-f]{64}"))) { "PDF 原件记录无效" }
        return File(files, "$hash.pdf")
    }

    private fun PdfAsset.available(): File? = path().takeIf { it.isFile && it.length() == length }

    private suspend fun asset(id: String) = access { checkNotNull(it.journal().asset(id)) { "找不到 PDF 原件记录" } }

    suspend fun verifyPdf(id: String): File = withContext(Dispatchers.IO) {
        val asset = asset(id)
        val file = checkNotNull(asset.available()) { "PDF 原件缺失或大小异常，请打开笔记补回原件" }
        check(file.matchesPdfHash(asset.hash)) { PDF_CHANGED }
        file
    }

    /** Restore only the immutable resource shared by notes. Never edit a replica or its history. */
    suspend fun restorePdf(id: String, uri: Uri): File = withContext(Dispatchers.IO) {
        val asset = asset(id)
        val target = asset.path()
        stagePdf(uri) { temp, hash ->
            require(hash == asset.hash) { "所选文件与 PDF 原件的 SHA-256 不一致" }
            check(temp.length() == asset.length) { "PDF 原件记录大小异常" }
            val context = currentCoroutineContext()
            synchronized(publication) {
                context.ensureActive()
                Files.move(temp.toPath(), target.toPath(), ATOMIC_MOVE, REPLACE_EXISTING)
            }
            target
        }
    }

    internal suspend fun open(id: String, isClosing: () -> Boolean): OpenedNote {
        // The editor drains accepted gestures before releasing the writer on close.
        val key = database to id
        val owner = WriterLease(isClosing)
        while (true) {
            val previous = synchronized(writers) { writers.putIfAbsent(key, owner) } ?: break
            check(previous.isClosing()) { "笔记正在其他窗口中编辑，请稍后重试" }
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
                val file = asset?.available()
                OpenedNote(entry, file, LocalNote(db, id, asset), asset?.hash, release)
            }
        } catch (error: Throwable) {
            release()
            throw error
        }
    }

    private class WriterLease(val isClosing: () -> Boolean) {
        val released = CompletableDeferred<Unit>()
    }

    private companion object {
        val writers = mutableMapOf<Pair<String, String>, WriterLease>()
        val publication = Any()
    }
}
