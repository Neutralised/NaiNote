package app.nainote.data.local

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import app.nainote.core.DirectoryCheckpoint
import app.nainote.core.DirectoryEntry
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.core.WorkspaceSession
import app.nainote.core.validNoteTitle
import app.nainote.core.versionAtMost
import app.nainote.data.account.AuthorizationRequired
import app.nainote.data.account.DocPurged
import app.nainote.data.account.ExportStatus
import app.nainote.data.account.ExportUnavailable
import app.nainote.data.account.InvalidUpload
import app.nainote.data.account.UploadResult
import app.nainote.data.account.QuotaExceeded
import app.nainote.data.account.ReplicaApi
import app.nainote.data.account.SyncError
import app.nainote.data.pdf.MAX_PDF_BYTES
import app.nainote.data.pdf.PDF_CHANGED
import app.nainote.data.pdf.fingerprint
import app.nainote.data.pdf.matchesPdfHash
import app.nainote.data.pdf.matchesDigest
import app.nainote.data.pdf.toPaper
import app.nainote.data.pdf.withPdf
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
import java.util.concurrent.Callable
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import kotlinx.coroutines.sync.withLock

data class LibraryEntry(val docId: String, val name: String, val modified: Long,
                        val pages: Int, val pdf: Boolean, val trashed: Boolean, val cached: Boolean = true,
                        val parent: String? = null, val folder: Boolean = false, val recovery: Boolean = false)

private fun NoteStats.toEntry(item: DirectoryEntry) =
    LibraryEntry(docId, item.name, modified, pages, pdf, item.trashed, parent = item.parent)

internal class OpenedNote(
    val entry: LibraryEntry,
    val file: File?,
    val local: LocalNote,
    val pdfHash: String?,
    private val releaseLease: () -> Unit,
) {
    fun release() = releaseLease()
}

internal enum class AssetMode { BACKGROUND, OPEN, MANUAL }

private const val WORKSPACE = "workspace"

/** One local catalog. The title belongs to the directory, never to the Loro body. */
class NoteLibrary private constructor(
    context: Context, private val database: String, private val files: File
) : AutoCloseable {
    constructor(context: Context, database: String = "preview.db") : this(context, database, context.filesDir)
    internal constructor(context: Context, user: java.util.UUID?) : this(context,
        if (user == null) "preview.db" else "account-$user.db",
        if (user == null) context.filesDir else File(context.filesDir, "accounts/$user"))

    private val app = context.applicationContext
    private val resolver = app.contentResolver

    private val handle = lazy { NoteDatabase.acquire(app, database, files) }
    private var closed = false
    override fun close() = synchronized(handle) {
        closed = true
        if (handle.isInitialized()) handle.value.close()
    }

    private suspend fun <T> access(block: suspend (NoteDatabase) -> T): T = withContext(Dispatchers.IO) {
        val db = synchronized(handle) {
            check(!closed) { "工作区已关闭" }
            handle.value.db
        }
        block(db)
    }

    private fun ensureIndex(db: NoteDatabase, id: String): Journal {
        val journal = db.journal()
        val head = checkNotNull(journal.head(id)) { "本地正文缺失" }
        if (!head.assetsIndexed) {
            LocalNote(db, id, journal.asset(id)).open { error("本地快照缺失") }.close()
        }
        return journal
    }

    internal suspend fun exports() = access { it.journal().exports() }
    internal suspend fun courseHash(id: String) = access { it.journal().asset(id)?.hash }

    internal suspend fun replaceExport(previous: String?, next: ExportRecord?) = access { db ->
        db.runInTransaction {
            if (previous != null && db.journal().removeExport(previous) != 1) throw SyncError("导出记录已变化，请重新打开")
            if (next?.version != null && db.journal().exports().any {
                    it.version != null && it.docId == next.docId && it.format == next.format
                }) throw SyncError("已有未确认的提交，请继续原请求")
            if (next != null) db.journal().insertExport(next)
        }
    }

    internal data class ExportHead(val title: String, val version: ByteArray)

    internal suspend fun exportHead(id: String, synced: Boolean): ExportHead {
        val release = acquireWriter(id, { true }) { throw SyncError("请先保存并关闭正在编辑的笔记") }
        try {
            return access { db ->
                val entry = db.entry(id)?.takeIf { it.cached && !it.trashed } ?: throw SyncError("笔记已删除或不可用")
                val journal = ensureIndex(db, id)
                val head = checkNotNull(journal.head(id))
                if (synced && (head.pendingSync || !journal.initialized(id))) throw SyncError("正文尚未同步，请稍后重试")
                ExportHead(entry.name, checkNotNull(head.version))
            }
        } finally { release() }
    }

    internal suspend fun clearExportParts(id: String) = access { cleanExportParts(files, id) }

    // Only this workspace writes the private file. A recreated library must verify it again.
    private var verified: Pair<File, Long>? = null
    internal suspend fun downloadExport(api: ReplicaApi, job: ExportRecord, product: ExportStatus.Completed) = access {
        val directory = File(files, "exports")
        check(directory.isDirectory || directory.mkdirs())
        verified = null
        val file = api.downloadExport(directory, job.id, product)
        verified = file to file.lastModified()
    }

    internal suspend fun saveExport(id: String, product: ExportStatus.Completed, uri: Uri) = access {
        val file = File(files, "exports/${product.partName(id)}.${product.size}.part")
        fun requireAvailable() {
            if (product.expired) {
                file.delete()
                throw ExportUnavailable()
            }
        }
        requireAvailable()
        val unchanged = verified == (file to file.lastModified()) && file.length() == product.size
        if (!unchanged && !file.matchesDigest(product.hash, product.size)) {
            file.delete()
            throw SyncError("文件校验失败，请重新下载")
        }
        currentCoroutineContext().ensureActive()
        requireAvailable()
        checkNotNull(resolver.openOutputStream(uri, "wt")).use { output ->
            file.inputStream().use { input ->
                val buffer = ByteArray(65536)
                var written = 0L
                while (true) {
                    currentCoroutineContext().ensureActive()
                    val count = input.read(buffer)
                    if (count < 0) break
                    output.write(buffer, 0, count)
                    written += count
                }
                check(written == product.size)
            }
        }
        verified = null
        file.delete()
        Unit
    }

    // Only called for the new document returned by ACTION_CREATE_DOCUMENT.
    internal suspend fun discardCreatedDocument(uri: Uri) = withContext(NonCancellable + Dispatchers.IO) {
        try {
            if (DocumentsContract.isDocumentUri(app, uri)) DocumentsContract.deleteDocument(resolver, uri)
        } catch (e: Exception) {
            android.util.Log.w("CloudExports", "Cannot remove incomplete document", e)
        }
    }

    internal suspend fun requiredBy(hash: String, active: String?) = access { it.journal().requiredBy(hash, active) }

    internal suspend fun clearAssets(api: ReplicaApi, id: String): Int = access { db ->
        val journal = db.journal()
        for (other in journal.unindexedNotes()) ensureIndex(db, other)
        val available = mutableSetOf<String>()
        for (keys in journal.cacheCandidates(id).chunked(2048)) {
            val missing = api.missing(keys)
            available.addAll(keys.filterNot { it in missing })
        }
        currentCoroutineContext().ensureActive()
        synchronized(writers) {
            check((database to id) !in writers) { "请先关闭正在阅读的笔记" }
            synchronized(publication) {
                db.runInTransaction(Callable {
                    if (db.entry(id)?.trashed != false) return@Callable 0
                    journal.cacheCandidates(id).count { key ->
                        if (key !in available) return@count false
                        val pdf = File(files, "$key.pdf")
                        val file = if (pdf.isFile) pdf else File(files, key)
                        file.isFile && file.delete()
                    }
                })
            }
        }
    }

    private val quotaBlocked = mutableSetOf<String>()
    internal suspend fun syncAssets(api: ReplicaApi, id: String, mode: AssetMode,
                                    repair: Set<String>? = null, restored: (String, File) -> Unit): Boolean = access { db ->
        if (db.journal().recovery(id) != null) return@access false
        val journal = ensureIndex(db, id)
        var complete = true
        var failure: Exception? = null
        val manual = mode == AssetMode.MANUAL
        val open = mode != AssetMode.BACKGROUND
        var capacity: Long? = null
        val course = journal.asset(id)
        val checked = mutableMapOf<String, Boolean>()
        for (keys in journal.required(id).filter { repair == null || it in repair }.chunked(2048)) {
            val missing = if (manual) emptySet() else api.missing(keys)
            val verifying = mutableListOf<String>()
            for (key in keys) {
                currentCoroutineContext().ensureActive()
                val state = journal.transfer(id, key) ?: continue
                val pdf = File(files, "$key.pdf")
                val local = if (pdf.isFile) pdf else File(files, key)
                try {
                    val available = if (!manual) local.isFile else try {
                        local.matchesPdfHash(key)
                    } catch (_: java.io.IOException) {
                        false
                    }
                    if (key in missing) {
                        fun track(session: String?) = journal.trackUpload(AssetUpload(key, false, session))
                        if (state.confirmed) track(null)
                        if (key in quotaBlocked && state.uploadId == null && local.isFile) {
                            // Another device may have reserved this very upload.
                            val remaining = capacity ?: api.quota().let {
                                maxOf(it.total - it.used - it.reserved, it.reserved)
                            }.also { capacity = it }
                            if (remaining < local.length()) throw QuotaExceeded(local.length())
                        }
                        val result = if (local.isFile) api.upload(key, local, state.uploadId,
                            { journal.transfer(id, key) != null }, ::track) else UploadResult.PENDING
                        quotaBlocked.remove(key)
                        when (result) {
                            UploadResult.STOPPED -> continue
                            UploadResult.PENDING -> {
                                if (repair != null && local.isFile) verifying.add(key) else complete = false
                                continue
                            }
                            UploadResult.READY -> Unit
                        }
                    } else if (open && !available) {
                        val (temp, isPdf) = api.downloadAsset(files, key)
                        val target = if (isPdf) pdf else local
                        val size = temp.length()
                        val pages = if (isPdf) temp.withPdf { it.count } else 0
                        val context = currentCoroutineContext()
                        synchronized(publication) {
                            context.ensureActive()
                            if (isPdf) journal.completeAsset(key, size, pages)
                            Files.move(temp.toPath(), target.toPath(), ATOMIC_MOVE, REPLACE_EXISTING)
                        }
                        withContext(Dispatchers.Main) { restored(key, target) }
                    }
                    // A shared layout may already exist when a course referencing it arrives.
                    if (open && available && local == pdf && course?.hash == key && course.length == 0L) {
                        if (!manual) check(pdf.matchesPdfHash(key))
                        journal.completeAsset(key, pdf.length(), pdf.withPdf { it.count })
                        withContext(Dispatchers.Main) { restored(key, pdf) }
                    }
                    if (manual) {
                        checked[key] = true
                        if (available) continue
                    }
                    quotaBlocked.remove(key)
                    if (!state.confirmed || key in missing) journal.trackUpload(AssetUpload(key, true))
                } catch (e: Exception) {
                    currentCoroutineContext().ensureActive()
                    if (e is AuthorizationRequired) throw e
                    if (e is InvalidUpload) failure = e
                    if (e is QuotaExceeded) {
                        quotaBlocked.add(key)
                        failure = e
                    }
                    if (manual) checked[key] = false else complete = false
                }
            }
            if (verifying.isNotEmpty()) {
                for (wait in listOf(500L, 1000L, 2000L, 4000L)) {
                    delay(wait)
                    val pending = api.missing(verifying)
                    for (key in verifying) if (key !in pending && journal.transfer(id, key) != null)
                        journal.trackUpload(AssetUpload(key, true))
                    verifying.retainAll(pending)
                    if (verifying.isEmpty()) break
                }
                if (verifying.isNotEmpty()) complete = false
            }
        }
        if (manual) {
            val current = journal.required(id)
            if (current.any { it !in checked }) throw SyncError("笔记已更新，请重新下载附件")
            return@access current.all { checked.getValue(it) }
        }
        failure?.let { throw it }
        complete
    }

    internal suspend fun pendingAssets(id: String): List<String> = access { db ->
        ensureIndex(db, id).pendingFiles(id)
    }

    private fun Journal.pendingFiles(id: String) = unconfirmed(id).filter {
        File(files, it).isFile || File(files, "$it.pdf").isFile
    }

    // Load, edit and checkpoint under the same database transaction. A failed write
    // discards the short-lived workspace, including its uncommitted peer counters.
    private fun Journal.workspace(): WorkspaceSession {
        val checkpoint = checkpoint(WORKSPACE)
        val head = head(WORKSPACE)
        if (checkpoint == null) {
            check(head == null && stats().isEmpty() && !initialized(WORKSPACE)) { "工作区快照缺失" }
            return WorkspaceSession()
        }
        check(head != null && head.position == checkpoint.position && head.docId == WORKSPACE) { "工作区记录不完整" }
        // -1 encodes the reserved Loro peer ID. Only an imported, unwritten checkpoint has no writer.
        val peer = head.peerId.toULong().takeUnless { it == ULong.MAX_VALUE && initialized(WORKSPACE) }
        return WorkspaceSession.recover(DirectoryCheckpoint(checkpoint.snapshot.read(), checkpoint.version, peer, head.nextCounter))
    }

    private fun Journal.persist(session: WorkspaceSession, pending: Boolean) {
        val saved = session.checkpoint()
        val position = (head(WORKSPACE)?.position ?: 0) + 1
        saveDirectory(Checkpoint(WORKSPACE, position, saved.version, Payload.of(saved.snapshot)),
            Head(WORKSPACE, position, WORKSPACE, saved.peerId?.toLong() ?: -1L, saved.nextCounter, pending))
    }

    private fun <T> NoteDatabase.directory(write: Boolean, block: (WorkspaceSession, Journal) -> T): T =
        runInTransaction(Callable {
            val journal = journal()
            journal.workspace().use { session ->
                val result = block(session, journal)
                if (write) journal.persist(session, true)
                result
            }
        })

    private fun DirectoryEntry.project(stats: NoteStats?) = stats?.toEntry(this)
        ?: LibraryEntry(docId, name, 0, 0, false, trashed, cached = false, parent = parent, folder = folder)

    private fun Recovery.project(stats: NoteStats) = LibraryEntry(docId, title, stats.modified, stats.pages,
        stats.pdf, trashed = true, recovery = true)

    private fun NoteDatabase.entries() = directory(false) { session, journal ->
        val stats = journal.stats().associateBy { it.docId }
        val removed = journal.recoveries().associateBy { it.docId }
        session.entries().filterNot { it.docId in removed }.map { it.project(stats[it.docId]) } +
            removed.values.filter { it.keep }.map { it.project(stats.getValue(it.docId)) }
    }

    private fun NoteDatabase.entry(id: String): LibraryEntry? = directory(false) { session, journal ->
        val removed = journal.recovery(id)
        if (removed != null) removed.takeIf { it.keep }?.project(checkNotNull(journal.stat(id)))
        else session.entry(id)?.takeUnless { it.folder }?.project(journal.stat(id))
    }

    private suspend fun <T> syncAccess(block: suspend (NoteDatabase) -> T) = access { db ->
        db.syncMutex.withLock { block(db) }
    }

    internal suspend fun preparePurge(api: ReplicaApi, id: String): PurgePreview = syncAccess { db ->
        // Record removed bodies, but leave unrelated final-version checks to the next poll.
        db.syncDirectory(api, emptySet(), null) {}
        val (version, entries) = db.directory(false) { session, journal ->
            check(journal.head(WORKSPACE)?.pendingSync == false) { "请先同步目录" }
            checkNotNull(journal.checkpointVersion(WORKSPACE)) to session.entries()
        }
        purgePreview(id, version, entries) { note ->
            try {
                api.noteVersion(note)
            } catch (deleted: DocPurged) {
                currentCoroutineContext().ensureActive()
                db.verifyPurge(note, deleted.finalVersion)
                throw deleted
            }
        }
    }

    private fun Journal.removeBody(id: String, retained: Boolean) {
        // An older cache can predate the recovery table. Only explicit discard may remove a kept copy.
        if (retained || recovery(id) != null) check(removeRecovery(id, retained) == 1) { "恢复副本不存在" }
        removeInitialized(id)
        prune(id, Long.MAX_VALUE)
        removeCheckpoint(id)
        removeWriter(id)
        clearRefs(id)
        removeStats(id)
    }

    internal suspend fun discardRecovery(id: String) = access { db ->
        synchronized(writers) {
            check((database to id) !in writers) { "请先关闭恢复副本" }
            db.directory(false) { session, journal ->
                journal.removeBody(id, true)
                // A body 410 may have arrived before the directory tombstone.
                if (session.entry(id) != null) journal.markRecovery(Recovery(id, "", false))
            }
        }
    }

    internal suspend fun saveRecovery(id: String): LibraryEntry = access { db ->
        val entry = checkNotNull(db.entry(id)?.takeIf { it.recovery }) { "恢复副本不存在" }
        val asset = db.journal().asset(id)
        val copy = LocalNote(db, id, asset).open { error("本地笔记快照缺失") }.use { it.duplicate() }
        copy.use { save(db, it, entry.name, entry.pages, asset) }
    }

    private fun NoteDatabase.verifyPurge(id: String, finalVersion: ByteArray) {
        val journal = journal()
        if (journal.recovery(id)?.keep == true) return
        if (journal.stat(id) != null) ensureIndex(this, id)
        // Publication of an original and closing a live writer must not interleave
        // with the final version/reference check and removal of the journal.
        synchronized(writers) {
            synchronized(publication) {
                directory(false) { session, records ->
                    val previous = records.recovery(id)
                    if (previous?.keep == true) return@directory
                    val live = session.entry(id)
                    val head = records.head(id)
                    if (head == null) {
                        if (live != null) records.markRecovery(Recovery(id, "", false))
                        return@directory
                    }
                    check(head.assetsIndexed)
                    val keep = !versionAtMost(checkNotNull(head.version), finalVersion) ||
                        (database to id) in writers || records.pendingFiles(id).isNotEmpty()
                    if (keep || live != null) {
                        records.markRecovery(Recovery(id, previous?.title ?: live?.name ?: "恢复的笔记", keep))
                    } else records.removeBody(id, false)
                }
            }
        }
    }

    private data class Outgoing(val ids: List<String>, val removed: List<String>, val position: Long, val directory: DirectoryCheckpoint?)

    // Network waits never hold a Room transaction. Reread the latest local checkpoint after pulling.
    private suspend fun NoteDatabase.syncDirectory(
        api: ReplicaApi, targets: Set<String>?, current: String?, refreshed: suspend () -> Unit,
    ): Outgoing {
        val journal = journal()
        val have = runInTransaction(Callable {
            if (journal.initialized(WORKSPACE)) checkNotNull(journal.checkpointVersion(WORKSPACE)) else null
        })
        val remote = api.workspace(have)
        currentCoroutineContext().ensureActive()
        val outgoing = runInTransaction(Callable {
            val pending = journal.head(WORKSPACE)?.pendingSync == true
            var titles = emptyMap<String, String>()
            if (remote != null) {
                if (journal.initialized(WORKSPACE)) journal.workspace().use { session ->
                    titles = session.entries().associate { it.docId to it.name }
                    if (session.mergeRemote(remote)) journal.persist(session, pending)
                } else journal.workspace().use { local -> WorkspaceSession.fromSnapshot(remote, local) }.use { session ->
                    journal.persist(session, pending)
                    journal.confirm(Initialized(WORKSPACE))
                }
            }
            check(journal.initialized(WORKSPACE))
            val head = checkNotNull(journal.head(WORKSPACE))
            journal.workspace().use { session ->
                val live = session.entries().filterNot { it.folder }.mapTo(mutableSetOf()) { it.docId }
                val withoutBody = journal.recoveries().associateByTo(mutableMapOf()) { it.docId }
                val removed = mutableListOf<String>()
                val ids = mutableListOf<String>()
                for (note in journal.stats()) {
                    val id = note.docId
                    val copy = withoutBody.remove(id)
                    if (copy?.keep == true) continue
                    if (id !in live || copy != null) {
                        if (copy == null) journal.markRecovery(Recovery(id, titles[id] ?: "恢复的笔记", false))
                        removed.add(id)
                    } else if (targets == null || id in targets) ids.add(id)
                }
                for (id in withoutBody.keys) if (id !in live) journal.removeRecovery(id, false)
                Outgoing(ids.sortedByDescending { it == current }, removed, head.position,
                    if (pending) session.checkpoint() else null)
            }
        })
        if (remote != null) withContext(Dispatchers.Main) { refreshed() }
        outgoing.directory?.let { sent ->
            val base = api.workspaceVersion()
            if (!versionAtMost(sent.version, base)) {
                val delta = WorkspaceSession.recover(sent).use { it.updatesSince(base) }
                api.push(WORKSPACE, delta, sent.version)
            }
            journal.acknowledge(WORKSPACE, outgoing.position)
        }
        return outgoing
    }

    internal suspend fun synchronize(
        api: ReplicaApi,
        receiveOpen: suspend (String, ByteArray) -> Boolean = { _, _ -> false },
        targets: Set<String>? = null,
        current: String? = null,
        currentSynced: (Boolean) -> Unit = {},
        assets: (String, Boolean) -> Unit = { _, _ -> },
        refreshed: suspend () -> Unit = {},
    ) = syncAccess { db ->
        val outgoing = db.syncDirectory(api, targets, current, refreshed)
        val journal = db.journal()
        var failure: Exception? = null
        for (id in outgoing.removed + outgoing.ids) {
            currentCoroutineContext().ensureActive()
            try {
                val update = try {
                    if (journal.recovery(id) != null) {
                        api.noteVersion(id)
                        throw SyncError("无法核对最终版本，已保留本机数据")
                    }
                    db.exchange(id, api)
                } catch (deleted: DocPurged) {
                    currentCoroutineContext().ensureActive()
                    db.verifyPurge(id, deleted.finalVersion)
                    withContext(Dispatchers.Main) { refreshed() }
                    continue
                }
                currentCoroutineContext().ensureActive()
                val complete = update == null || db.receive(id, update, receiveOpen)
                withContext(Dispatchers.Main) {
                    if (id == current) currentSynced(complete)
                    if (complete) assets(id, update != null)
                }
                if (update != null && complete) withContext(Dispatchers.Main) { refreshed() }
            } catch (e: Exception) {
                currentCoroutineContext().ensureActive()
                if (e is AuthorizationRequired) throw e
                failure = e
            }
        }
        failure?.let { throw it }
        Unit
    }

    // A closed note takes a short writer lease. An open note must go through
    // its own FIFO and keep its undo manager.
    private suspend fun NoteDatabase.receive(
        id: String, update: ByteArray, receiveOpen: suspend (String, ByteArray) -> Boolean,
    ): Boolean {
        val key = database to id
        val owner = WriterLease { true }
        if (synchronized(writers) { writers.putIfAbsent(key, owner) } != null) {
            return withContext(Dispatchers.Main) { receiveOpen(id, update) }
        }
        try {
            val local = LocalNote(this, id, journal().asset(id))
            local.open { error("本地笔记快照缺失") }.use { local.receive(update, it) }
            return true
        } finally { release(key, owner) }
    }

    private suspend fun NoteDatabase.exchange(id: String, api: ReplicaApi): ByteArray? {
        val path = "docs/$id"
        val base = api.noteVersion(id)
        var remote = base
        val journal = journal()
        val (head, confirmed) = runInTransaction(Callable {
            checkNotNull(journal.head(id)) to journal.initialized(id)
        })
        val version = head.version
        var position = head.position
        val have = if (version == null || !versionAtMost(version, base)) {
            // Only recover the log for outgoing edits or an upgraded v2 note.
            val local = LocalNote(this, id, journal.asset(id))
            val update = local.open { error("本地笔记快照缺失") }.use { core ->
                if (!versionAtMost(local.version, base)) core.updatesSince(base) else null
            }
            if (update != null) remote = api.push(path, update, local.version)
            position = local.position
            local.version
        } else version
        currentCoroutineContext().ensureActive()
        if (head.pendingSync || !confirmed) runInTransaction {
            journal.confirm(Initialized(id))
            journal.acknowledge(id, position)
        }
        return if (versionAtMost(remote, have)) null else api.pull(path, have)
    }

    internal suspend fun ensureCached(id: String, api: ReplicaApi?) = access { db ->
        val entry = checkNotNull(db.entry(id)) { "找不到这篇笔记" }
        if (entry.cached) return@access
        if (api == null) throw SyncError("正文尚未下载，请联网并登录后重试")
        val bytes = try { api.snapshot(id) } catch (deleted: DocPurged) {
            currentCoroutineContext().ensureActive()
            db.verifyPurge(id, deleted.finalVersion)
            throw deleted
        } catch (e: IOException) {
            throw SyncError("正文尚未下载，请检查网络后重试")
        }
        currentCoroutineContext().ensureActive()
        NoteSession.fromSnapshot(bytes).use { core ->
            val view = core.view()
            check(view.docId == id) { "下载的笔记标识不符" }
            val pdf = view.pages.mapNotNull { it.paper as? Paper.Pdf }
            val asset = pdf.firstOrNull()?.let { page ->
                check(pdf.all { it.hash == page.hash }) { "暂不支持多份 PDF" }
                // Referenced sheets can be a subset of the original. Only PDFium can supply its page count.
                PdfAsset(page.hash, 0, 0)
            }
            val count = view.pages.count { !it.creationUndone && it.hiddenBy.isEmpty() }
            db.directory(false) { session, journal ->
                check(session.entry(id)?.folder == false && journal.recovery(id) == null) { "目录条目已移除" }
                if (journal.stat(id) == null) {
                    LocalNote(db, id, asset).create(core, NoteStats(id, System.currentTimeMillis(), count, asset != null))
                    journal.confirm(Initialized(id))
                    journal.acknowledge(id, 0)
                }
            }
        }
    }

    internal fun openLocal() = NoteLibrary(app)

    // Report the source ID only after the copy and its directory entry commit together.
    internal suspend fun copyFrom(
        source: NoteLibrary, ids: Set<String>, copied: (String) -> Unit = {},
    ) = access { db ->
        check(source.files == app.filesDir && files != source.files)
        source.access { from ->
            val entries = from.entries().filter { it.cached && !it.trashed }.associateBy { it.docId }
            for (id in ids) {
                currentCoroutineContext().ensureActive()
                val entry = checkNotNull(entries[id]) { "本地笔记不存在" }
                val asset = from.journal().asset(id)
                val local = LocalNote(from, id, asset)
                val copy = local.open { error("本地笔记快照缺失") }.use { it.duplicate() }
                copy.use { note ->
                    for (hash in note.referencedAssets()) {
                        val path = if (File(from.files, "$hash.pdf").isFile) "$hash.pdf" else hash
                        copyFile(File(from.files, path), File(files, path), hash)
                    }
                    save(db, note, entry.name, entry.pages, asset)
                    copied(id)
                }
            }
        }
    }

    private suspend fun copyFile(original: File, output: File, hash: String) {
        if (!original.isFile || original.length() !in 1L..MAX_PDF_BYTES || output.matchesPdfHash(hash)) return
        val temp = File.createTempFile("copy-", ".tmp", files)
        try {
            original.inputStream().use { input ->
                temp.outputStream().use { out ->
                    if (fingerprint(input, out) != hash) return
                    out.fd.sync()
                }
            }
            output.parentFile!!.mkdirs()
            Files.move(temp.toPath(), output.toPath(), ATOMIC_MOVE, REPLACE_EXISTING)
        } finally { temp.delete() }
    }

    suspend fun list() = access { it.entries() }

    suspend fun createFolder(parent: String?, name: String) = access { db ->
        db.directory(true) { session, _ -> session.createFolder(parent, name) }
    }

    suspend fun move(id: String, parent: String?) = access { db ->
        db.directory(true) { session, _ -> session.moveEntry(id, parent) }
    }

    suspend fun rename(id: String, name: String) = edit(id) { it.rename(id, name) }
    suspend fun trash(id: String, trashed: Boolean) = edit(id) { it.setTrashed(id, trashed) }

    private suspend fun edit(id: String, change: (WorkspaceSession) -> Unit) = access { db ->
        db.directory(true) { session, journal ->
            change(session)
            journal.touch(id, System.currentTimeMillis())
        }
    }

    suspend fun create(name: String, pages: Int = 1, parent: String? = null): LibraryEntry = access { db ->
        require(pages in 1..100) { "请选择 1 至 100 页" }
        NoteSession().use { core ->
            repeat(pages) { core.addBlankPage() }
            save(db, core, name, pages, null, parent)
        }
    }

    suspend fun createMarkdown(name: String, parent: String? = null) = access { db ->
        NoteSession.fromMarkdown("").use { save(db, it, name, 0, null, parent) }
    }

    suspend fun importMarkdown(uri: Uri, parent: String? = null): LibraryEntry = access { db ->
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
        NoteSession.fromMarkdown(text).use { save(db, it, name, 0, null, parent) }
    }

    private fun save(db: NoteDatabase, core: NoteSession, name: String, pages: Int, asset: PdfAsset?, parent: String? = null): LibraryEntry {
        val id = core.writerState().docId
        val stats = NoteStats(id, System.currentTimeMillis(), pages, asset != null)
        return db.directory(true) { session, _ ->
            val item = session.addNote(id, name, parent)
            LocalNote(db, id, asset).create(core, stats)
            stats.toEntry(item)
        }
    }

    private fun displayName(uri: Uri) = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            val column = it.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (column >= 0 && it.moveToFirst()) it.getString(column) else null
        }

    suspend fun importPdf(uri: Uri, parent: String? = null): LibraryEntry = access { db ->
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
                        save(db, core, name, count, PdfAsset(hash, target.length(), count), parent)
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

    private fun PdfAsset.available(): File? = path().takeIf { length > 0 && it.isFile && it.length() == length }

    private suspend fun asset(id: String) = access { checkNotNull(it.journal().asset(id)) { "找不到 PDF 原件记录" } }

    suspend fun verifyPdf(id: String): File = withContext(Dispatchers.IO) {
        val asset = asset(id)
        val file = checkNotNull(asset.available()) { "PDF 原件缺失或大小异常，请打开笔记补回原件" }
        check(file.matchesPdfHash(asset.hash)) { PDF_CHANGED }
        file
    }

    /** Restore only the immutable resource shared by notes. Never edit a replica or its history. */
    suspend fun restorePdf(id: String, uri: Uri): File = access { db ->
        val asset = checkNotNull(db.journal().asset(id)) { "找不到 PDF 原件记录" }
        val target = asset.path()
        stagePdf(uri) { temp, hash ->
            require(hash == asset.hash) { "所选文件与 PDF 原件的 SHA-256 不一致" }
            val length = temp.length()
            check(asset.length == 0L || length == asset.length) { "PDF 原件记录大小异常" }
            val pages = if (asset.length == 0L) temp.withPdf { it.count } else asset.pageCount
            val context = currentCoroutineContext()
            synchronized(publication) {
                context.ensureActive()
                Files.move(temp.toPath(), target.toPath(), ATOMIC_MOVE, REPLACE_EXISTING)
                db.journal().completeAsset(hash, length, pages)
            }
            target
        }
    }

    private suspend fun acquireWriter(id: String, isClosing: () -> Boolean, busy: () -> Nothing): () -> Unit {
        // The editor drains accepted gestures before releasing the writer on close.
        val key = database to id
        val owner = WriterLease(isClosing)
        while (true) {
            val previous = synchronized(writers) { writers.putIfAbsent(key, owner) } ?: break
            if (!previous.isClosing()) busy()
            previous.released.await()
        }
        return { release(key, owner) }
    }

    internal suspend fun open(id: String, isClosing: () -> Boolean): OpenedNote {
        val release = acquireWriter(id, isClosing) { error("笔记正在其他窗口中编辑，请稍后重试") }
        try {
            return access { db ->
                val journal = db.journal()
                val entry = checkNotNull(db.entry(id)?.takeIf { it.cached && (!it.trashed || it.recovery) }) { "找不到这篇笔记" }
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

    private fun release(key: Pair<String, String>, owner: WriterLease) {
        if (synchronized(writers) { writers.remove(key, owner) }) owner.released.complete(Unit)
    }

    private class WriterLease(val isClosing: () -> Boolean) {
        val released = CompletableDeferred<Unit>()
    }

    private companion object {
        val writers = mutableMapOf<Pair<String, String>, WriterLease>()
        val publication = Any()
    }
}
