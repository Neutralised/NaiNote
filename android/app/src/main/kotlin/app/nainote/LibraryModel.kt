package app.nainote

import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import app.nainote.data.account.DocPurged
import app.nainote.data.account.InvalidUpload
import app.nainote.data.account.QuotaExceeded
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import app.nainote.data.account.ReplicaApi
import app.nainote.data.account.SyncError
import app.nainote.data.core.ReaderSession
import app.nainote.data.local.LibraryEntry
import app.nainote.data.local.AssetMode
import app.nainote.data.local.NoteLibrary
import app.nainote.data.local.OpenedNote
import app.nainote.data.local.PurgePreview
import app.nainote.feature.ink.InkTools
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

internal class OpenNote(val entry: LibraryEntry, file: File?, val reader: ReaderSession,
                        val pdfHash: String?) {
    var editOnOpen = false
    var file by mutableStateOf(file)
    var pdfRevision by mutableIntStateOf(0)
    var pdfIssue by mutableStateOf<String?>(null)
    var checkingPdf by mutableStateOf(false)
    var status by mutableStateOf("手写笔书写 · 手指滚动")
}

internal data class CopySelection(val notes: List<LibraryEntry>, val selected: Set<String> = emptySet())

internal const val SIGN_IN_PROMPT = "请联网并登录后重试"

class LibraryModel(
    private val library: NoteLibrary,
    private val openLocal: () -> NoteLibrary = library::openLocal,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var writer: Job? = null
    private var current: ReaderSession? = null
    internal var editor by mutableStateOf<OpenNote?>(null)
        private set
    var tools by mutableStateOf(InkTools())
    var inTrash by mutableStateOf(false)
    var folderId by mutableStateOf<String?>(null)
    var entries by mutableStateOf(emptyList<LibraryEntry>())
        private set
    var busy by mutableStateOf(false)
        private set
    var error by mutableStateOf<String?>(null)
        private set

    var verifiedName by mutableStateOf<String?>(null)
        private set

    private val initialRefresh: Job? = change { null }
    private var refreshPending = false
    private val requests = Channel<Unit>(Channel.CONFLATED)
    private val requested = mutableSetOf<String>()
    private var checkAll = false
    private var replicas: (() -> ReplicaApi?)? = null
    private var bodyStatus by mutableStateOf("")
    private var pendingFiles by mutableStateOf<String?>(null)
    private var attachmentMessage by mutableStateOf<String?>(null)
    internal val recovering get() = editor?.let { note ->
        note.entry.recovery || entries.any { it.docId == note.entry.docId && it.recovery }
    } == true
    val cloud get() = if (bodyStatus == "云端已同步" && pendingFiles != null && pendingFiles == editor?.entry?.docId)
        attachmentMessage ?: "正文已同步，附件待同步" else bodyStatus
    private var revision = 0L
    private var deferred: Job? = null
    private suspend fun receive(id: String, bytes: ByteArray): Boolean {
        val reader = editor?.takeIf { it.entry.docId == id }?.reader ?: return false
        if (reader.receive(bytes)) return true
        deferred?.cancel()
        deferred = scope.launch {
            snapshotFlow { reader.canMerge || editor?.reader !== reader }.first { it }
            syncNote(id)
        }
        return false
    }

    var syncStatus by mutableStateOf("")
        private set
    internal var selection by mutableStateOf<CopySelection?>(null)
        private set

    private val references = mutableSetOf<String>()
    private val transfers = mutableSetOf<String>()
    private var transferring = false
    internal fun assetReady(hash: String) {
        scope.launch {
            try {
                library.requiredBy(hash, editor?.entry?.docId)?.let(::enqueue)
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                // A notification is only a hint. The next poll retries the durable index.
            }
        }
    }

    private val transfer = Mutex()
    private val exchange = Mutex()
    internal val lifetime get() = scope.coroutineContext.job
    internal val exports = CloudExports(library, ::remote, transfer, exchange) { reloadWhenIdle() }
    internal fun remote() = replicas?.invoke() ?: throw SyncError(SIGN_IN_PROMPT)
    internal suspend fun releaseAssets(body: String): Boolean {
        if (!remote().releaseAssets(body)) return false
        sync()
        return true
    }
    internal suspend fun manageAssets(id: String, clear: Boolean): String = transfer.withLock {
        if (clear) {
            val count = library.clearAssets(remote(), id)
            if (count > 0) "已清理 $count 个本机附件" else "没有可清理的独占缓存。共用、使用中和待同步的附件会保留。"
        } else if (library.syncAssets(remote(), id, AssetMode.MANUAL) { hash, file ->
            editor?.let { restore(it, hash, file) }
        }) "本篇所需附件已在本机"
        else "部分附件尚未就绪，请稍后重试"
    }

    private fun restore(note: OpenNote, hash: String, file: File) = scope.launch {
        // Replacing a placeholder detaches its ink view. Let the pen lift first.
        if (note.reader.ink.editing) {
            snapshotFlow { !note.reader.ink.editing || editor !== note }.first { it }
            if (editor !== note) return@launch
        }
        if (note.pdfHash == hash) {
            note.file = file
            note.pdfIssue = null
            note.pdfRevision++
        }
        note.reader.restored(hash)
    }

    private fun enqueue(id: String) {
        transfers.add(id)
        if (transferring) return
        transferring = true
        scope.launch {
            try {
                while (transfers.isNotEmpty() && isActive) {
                    val api = replicas?.invoke() ?: break
                    val active = editor?.entry?.docId
                    val next = active?.takeIf { it in transfers } ?: transfers.first()
                    transfers.remove(next)
                    var problem: String? = null
                    val complete = try {
                        transfer.withLock {
                            library.syncAssets(api, next, if (editor?.entry?.docId == next) AssetMode.OPEN else AssetMode.BACKGROUND) { hash, file ->
                                editor?.let { restore(it, hash, file) }
                            }
                        }
                    } catch (e: Exception) {
                        if (e is CancellationException) throw e
                        if (e is QuotaExceeded || e is InvalidUpload) problem = e.message
                        false
                    }
                    if (editor?.entry?.docId == next && next !in transfers) {
                        attachmentMessage = problem
                        pendingFiles = if (complete) null else next
                    }
                }
            } finally { transferring = false }
        }
    }

    internal fun attach(provider: () -> ReplicaApi?) {
        replicas = provider
        syncStatus = "等待登录"
        bodyStatus = "云端待同步"
        scope.launch {
            initialRefresh?.join()
            var cursor = 0
            var nextPoll = android.os.SystemClock.elapsedRealtime() + 15000
            while (isActive) {
                val triggered = withTimeoutOrNull(nextPoll - android.os.SystemClock.elapsedRealtime()) { requests.receive() }
                // Bound periodic recovery to the active note and one rotating
                // cached note. Startup, foreground and reconnection still check all.
                if (triggered == null) {
                    nextPoll = android.os.SystemClock.elapsedRealtime() + 15000
                    editor?.let { requested.add(it.entry.docId) }
                    val cached = entries.filter { it.cached && !it.recovery && it.docId != editor?.entry?.docId }
                    if (cached.isNotEmpty()) {
                        cursor %= cached.size
                        requested.add(cached[cursor++].docId)
                    }
                }
                val targets = if (checkAll) null else requested.toSet()
                requested.clear()
                checkAll = false
                val api = provider()
                if (api == null) {
                    syncStatus = "目录同步已暂停"
                    bodyStatus = "云端待同步"
                    continue
                }
                syncStatus = "同步中…"
                val active = editor?.takeIf { targets == null || it.entry.docId in targets }
                var checking = active != null
                if (checking) bodyStatus = "云端同步中…"
                val beforeSync = revision
                try {
                    exchange.withLock {
                        library.synchronize(api, ::receive, targets, active?.entry?.docId, assets = { id, updated ->
                            val changed = references.remove(id)
                            if ((changed || updated) && editor?.entry?.docId == id) {
                                pendingFiles = id
                                attachmentMessage = null
                            }
                            if (changed || updated || targets == null || triggered == null) enqueue(id)
                        }, currentSynced = { complete ->
                            checking = false
                            if (editor === active && beforeSync == revision) {
                                bodyStatus = if (complete) "云端已同步" else "云端待同步"
                            }
                        }) {
                            // A background read must not disable local actions or replace a newer list.
                            if (busy) {
                                refreshPending = true
                                return@synchronize
                            }
                            val before = entries
                            val next = library.list()
                            if (busy || before !== entries) reloadWhenIdle() else entries = next
                        }
                    }
                    if (checking && editor === active && beforeSync == revision) bodyStatus = "云端待同步"
                    syncStatus = "刷新目录"
                } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    android.util.Log.w("NoteLibrary", "Sync pending", e)
                    if (checking && editor === active && beforeSync == revision) bodyStatus = "云端同步失败"
                    syncStatus = "同步失败，点击重试"
                }
            }
        }
    }

    internal fun syncDirectory() {
        if (replicas != null) requests.trySend(Unit)
    }

    fun sync() {
        if (replicas == null) return
        checkAll = true
        requests.trySend(Unit)
    }

    internal fun syncNote(id: String) {
        if (replicas == null) return
        requested.add(id)
        requests.trySend(Unit)
    }

    fun chooseLocal() {
        operation {
            val notes = openLocal().use { it.list() }
            selection = CopySelection(notes.filterNot { it.folder || it.trashed })
        }
    }

    fun dismissLocal() {
        if (busy) return
        selection = null
        error = null
    }

    fun toggleLocal(id: String) {
        val choice = selection ?: return
        if (busy) return
        val ids = choice.selected
        selection = choice.copy(selected = if (id in ids) ids - id else ids + id)
    }

    fun copyLocal() {
        val choice = selection ?: return
        operation {
            val copied = mutableSetOf<String>()
            try {
                openLocal().use { local -> library.copyFrom(local, choice.selected) { copied.add(it) } }
            } finally {
                if (copied.isNotEmpty()) {
                    val remaining = choice.selected - copied
                    selection = if (remaining.isEmpty()) null
                        else CopySelection(choice.notes.filterNot { it.docId in copied }, remaining)
                    refreshPending = true
                    sync()
                }
            }
        }
    }

    private fun message(e: Exception): String {
        if (e is CancellationException) throw e
        android.util.Log.e("NoteLibrary", "Local operation failed", e)
        return when (e) {
            is SecurityException -> "无法读取文件，请检查授权或选择无需密码的 PDF。"
            is IOException -> "无法读取或保存文件，请检查 PDF 是否完整及本机剩余空间。"
            is android.database.sqlite.SQLiteException -> "无法读写本地笔记库，请检查剩余空间后重试。"
            else -> e.message ?: "笔记操作失败，请重试。"
        }
    }

    // The merge is already on disk. A later pull may have no changes to deliver.
    private fun reloadWhenIdle() {
        refreshPending = busy || current != null
        if (!refreshPending) operation(keepFeedback = true) { entries = library.list() }
    }

    private fun operation(keepFeedback: Boolean = false, block: suspend () -> Unit): Job? {
        if (!scope.isActive || busy || current != null) return null
        busy = true
        if (!keepFeedback) {
            error = null
            verifiedName = null
        }
        return scope.launch {
            try {
                block()
            } catch (e: Exception) {
                val failure = message(e)
                error = error?.let { "$it\n$failure" } ?: failure
            } finally {
                if (current == null) {
                    busy = false
                    if (refreshPending) reloadWhenIdle()
                }
            }
        }
    }

    private fun change(markdown: Boolean = false, block: suspend () -> LibraryEntry?): Job? = operation {
        val created = block()
        if (created != null) {
            sync()
            entries = listOf(created) + entries.filterNot { it.docId == created.docId }
            startEditor(created, markdown)
        } else {
            entries = library.list()
        }
    }

    internal suspend fun preparePurge(id: String): PurgePreview = try {
        library.preparePurge(remote(), id)
    } catch (deleted: DocPurged) {
        syncDirectory()
        throw app.nainote.data.account.SyncError("目标已变化，请刷新删除范围")
    } finally { reloadWhenIdle() }

    internal suspend fun purge(preview: PurgePreview): Boolean = try {
        remote().purge(preview.body)
    } finally { syncDirectory() }

    fun saveRecovery(id: String) {
        change {
            val copy = library.saveRecovery(id)
            folderId = null
            inTrash = false
            copy
        }
    }

    fun discardRecovery(id: String) { change { library.discardRecovery(id); null } }

    fun verify(entry: LibraryEntry) {
        operation {
            library.verifyPdf(entry.docId)
            verifiedName = entry.name
        }
    }

    /** A file picker result belongs to the note that launched it. Keep its writer and undo stack. */
    fun recoverPdf(id: String, uri: Uri? = null) {
        val note = editor ?: return
        if (id != note.entry.docId || !note.entry.pdf || note.checkingPdf) return
        note.checkingPdf = true
        scope.launch {
            try {
                note.file = if (uri == null) library.verifyPdf(id) else library.restorePdf(id, uri)
                note.pdfRevision++ // Replacement can keep the same path but change the open file descriptor.
                note.pdfIssue = null
                note.status = if (uri == null) "PDF 原件校验通过" else "已补回 PDF 原件"
            } catch (e: Exception) {
                if (uri == null) note.file = null
                note.status = message(e)
                note.pdfIssue = note.status
            } finally {
                note.checkingPdf = false
            }
        }
    }

    fun refresh() { change { null } }
    private fun directoryChange(block: suspend () -> Unit) {
        change {
            block()
            syncDirectory()
            null
        }
    }

    private fun destination(parent: String?): String? {
        require(parent == null || entries.any { it.docId == parent && it.folder && !it.trashed }) {
            "目标文件夹不可用，请重新选择"
        }
        return parent
    }

    fun createFolder(name: String, parent: String? = folderId) = directoryChange {
        library.createFolder(destination(parent), name)
    }
    fun move(id: String, parent: String?) = directoryChange { library.move(id, destination(parent)) }
    fun rename(id: String, name: String) = directoryChange { library.rename(id, name) }
    fun trash(entry: LibraryEntry) = directoryChange { library.trash(entry.docId, !entry.trashed) }

    fun create(name: String, pages: Int, parent: String? = folderId) {
        change { library.create(name, pages, destination(parent)) }
    }
    fun createMarkdown(name: String, parent: String? = folderId) {
        change(markdown = true) { library.createMarkdown(name, destination(parent)) }
    }
    fun importMarkdown(uri: Uri, parent: String? = folderId) { scope.launch {
        initialRefresh?.join()
        change(markdown = true) { library.importMarkdown(uri, destination(parent)) }
    } }

    fun importPdf(uri: Uri, parent: String? = folderId) {
        if (!scope.isActive) return
        scope.launch {
            initialRefresh?.join()
            change { library.importPdf(uri, destination(parent)) }
        }
    }

    fun open(entry: LibraryEntry) {
        operation {
            try {
                if (!entry.cached) library.ensureCached(entry.docId, replicas?.invoke())
            } catch (deleted: DocPurged) {
                refreshPending = true
                syncDirectory()
                throw deleted
            }
            startEditor(entry)
        }
    }

    private fun startEditor(entry: LibraryEntry, markdown: Boolean = false) {
        val reader = ReaderSession { changed ->
            if (replicas != null && !entry.recovery && !recovering) {
                if (changed) references.add(entry.docId)
                revision++
                bodyStatus = "云端待同步"
                syncNote(entry.docId)
            }
        }
        current = reader
        // Appending already accepted edits must survive workspace shutdown.
        writer = CoroutineScope(Dispatchers.Main.immediate).launch {
            var opened: OpenedNote? = null
            try {
                val handle = library.open(entry.docId) { reader.closing }
                opened = handle
                if (reader.closing) return@launch
                reader.run(handle.local) { note ->
                    // A PDF note may also contain appended blank pages or soft-deleted pages;
                    // verify every PDF page belongs to the note's recorded asset hash.
                    check(
                        if (handle.pdfHash == null) note.allPages.isEmpty()
                        else note.allPages.all { it.source.hash == handle.pdfHash }
                    ) { "笔记页面与目录不符" }
                    // A 410 can turn the writer's original handle into a recovery copy
                    // while the reader is loading. A later directory pull may be empty.
                    while (scope.isActive && refreshPending) {
                        refreshPending = false
                        entries = library.list()
                    }
                    if (!scope.isActive) return@run
                    editor = OpenNote(handle.entry.copy(pages = note.sheets.size), handle.file, reader, handle.pdfHash).also { it.editOnOpen = markdown }
                    busy = false
                    if (replicas != null) bodyStatus = "云端待同步"
                    if (!recovering) {
                        references.add(entry.docId)
                        syncNote(entry.docId)
                    }
                }
            } catch (e: Exception) {
                error = message(e)
            } finally {
                opened?.release()
                editor = null
                current = null
                busy = false
                reloadWhenIdle()
            }
        }
    }

    fun close(discardUnsaved: Boolean = false) {
        val note = editor ?: return
        if (note.reader.saveError != null) {
            if (!discardUnsaved) return
        } else if (note.reader.ink.busy || note.reader.ink.editing || note.reader.chapterDraft != null || note.reader.pageBusy) return
        busy = true
        editor = null
        note.reader.close()
    }

    // Shutdown can race Activity destruction. Both callers wait on the same drain.
    private val drain by lazy {
        scope.cancel()
        current?.close()
        CoroutineScope(Dispatchers.IO).launch {
            scope.coroutineContext.job.join()
            writer?.join()
            library.close()
        }
    }
    internal fun shutdown(): Job = drain
}
