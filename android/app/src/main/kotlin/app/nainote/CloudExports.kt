package app.nainote

import android.net.Uri
import app.nainote.core.encodeVersionJson
import app.nainote.core.versionsEqual
import app.nainote.data.account.*
import app.nainote.data.local.AssetMode
import app.nainote.data.local.ExportRecord
import app.nainote.data.local.NoteLibrary
import java.util.UUID
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.json.JSONObject

internal data class ExportChoice(val docId: String, val title: String, val format: ExportFormat,
                                val version: ByteArray? = null, val missing: List<String>? = null,
                                val course: String? = null, val previous: String? = null)

internal class CloudExports(
    private val library: NoteLibrary, private val remote: () -> ReplicaApi,
    private val transfer: Mutex, private val exchange: Mutex,
    private val now: () -> Long = System::currentTimeMillis, private val refreshed: () -> Unit,
) {
    suspend fun list() = library.exports()

    suspend fun remove(record: ExportRecord) = transfer.withLock {
        library.replaceExport(record.id, null)
        if (record.version == null) library.clearExportParts(record.id)
    }

    private suspend fun syncHead(id: String): NoteLibrary.ExportHead {
        var synced = false
        library.synchronize(remote(), targets = setOf(id), current = id,
            currentSynced = { synced = it }, refreshed = { refreshed() })
        if (!synced) throw SyncError("正文尚未同步或笔记已删除，请刷新后重试")
        return library.exportHead(id, true)
    }

    suspend fun start(choice: ExportChoice): ExportChoice? {
        val id = choice.docId
        if (choice.missing != null) transfer.withLock {
            val complete = library.syncAssets(remote(), id, AssetMode.BACKGROUND, choice.missing.toSet()) { _, _ -> }
            if (!complete) throw SyncError("部分原件不在本机或仍在上传校验，请补齐后重试")
        }
        // A background exchange may merge another version while this export waits.
        val before = choice.version ?: library.exportHead(id, false).version
        val saved = exchange.withLock {
            val head = syncHead(id)
            if (!versionsEqual(before, head.version)) return choice.copy(title = head.title, version = head.version, missing = null)
            ExportRecord(UUID.randomUUID().toString(), id, head.title, choice.format.wire,
                now(), head.version).also { library.replaceExport(choice.previous, it) }
        }
        return send(saved, firstSend = true)
    }

    suspend fun submit(saved: ExportRecord) = send(saved, firstSend = false)

    private suspend fun send(saved: ExportRecord, firstSend: Boolean): ExportChoice? {
        val body = JSONObject().put("requestId", saved.id).put("format", saved.format)
            .put("version", JSONObject(encodeVersionJson(requireNotNull(saved.version)))).toString()
        var replay = !firstSend
        val response = remote().submitExport(saved.docId) {
            // The request builder runs again after a 401, possibly outside the original window.
            if (replay && !saved.replayable(now())) throw SyncError("已超出原请求的确认期限，请重新导出")
            replay = true
            body
        }
        val job = (response as? Submission.Accepted)?.let {
            ExportRecord(it.jobId, saved.docId, saved.title, saved.format, saved.sentAt)
        }
        library.replaceExport(saved.id, job)
        val format = ExportFormat.parse(saved.format)
        return when (response) {
            is Submission.Accepted -> null
            Submission.Deleted -> throw SyncError("笔记已彻底删除或不可用")
            Submission.Changed -> exchange.withLock {
                val head = syncHead(saved.docId)
                ExportChoice(saved.docId, head.title, format, head.version)
            }
            is Submission.Missing -> ExportChoice(saved.docId, saved.title, format, saved.version,
                response.hashes, library.courseHash(saved.docId))
        }
    }

    suspend fun status(job: ExportRecord): ExportStatus {
        require(job.version == null)
        val state = remote().exportStatus(job.id, job.format)
        if (state == ExportStatus.Cancelled || state == ExportStatus.Unavailable || state is ExportStatus.Failed ||
            (state is ExportStatus.Completed && state.expired)) library.clearExportParts(job.id)
        return state
    }

    suspend fun download(job: ExportRecord) = transfer.withLock {
        val product = status(job) as? ExportStatus.Completed ?: throw ExportUnavailable()
        if (product.expired) throw ExportUnavailable()
        try {
            library.downloadExport(remote(), job, product)
        } catch (e: ExportUnavailable) {
            library.clearExportParts(job.id)
            throw e
        }
    }

    suspend fun deliver(id: String, uri: Uri?) {
        try {
            transfer.withLock {
                if (uri == null) return library.clearExportParts(id)
                val job = list().singleOrNull { it.id == id && it.version == null } ?: throw ExportUnavailable()
                val product = status(job) as? ExportStatus.Completed ?: throw ExportUnavailable()
                library.saveExport(id, product, uri)
            }
        } catch (e: Exception) {
            if (uri != null) library.discardCreatedDocument(uri)
            throw e
        }
    }
}
