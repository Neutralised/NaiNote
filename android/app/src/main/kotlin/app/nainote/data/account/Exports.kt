package app.nainote.data.account

import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import java.io.File
import java.util.UUID
import org.json.JSONObject

internal enum class ExportFormat(val wire: String, val label: String, val media: String, val extension: String) {
    PDF("pdf", "PDF", "application/pdf", "pdf"),
    MARKDOWN("markdown_zip", "Markdown ZIP", "application/zip", "zip");

    companion object {
        fun parse(value: String) = entries.single { it.wire == value }
    }
}

internal sealed interface Submission {
    class Accepted(val jobId: String) : Submission
    class Missing(val hashes: List<String>) : Submission
    data object Changed : Submission
    data object Deleted : Submission
}
internal sealed interface ExportStatus {
    data object Queued : ExportStatus
    data object Running : ExportStatus
    data object Cancelled : ExportStatus
    data object Unavailable : ExportStatus
    class Failed(val code: String) : ExportStatus
    data class Completed(val hash: String, val size: Long, val mediaType: String, val expiresAt: Long) : ExportStatus {
        val expired get() = System.currentTimeMillis() >= expiresAt
        fun partName(id: String) = "${UUID.fromString(id)}_${expiresAt}_$hash"
    }
}
internal class ExportUnavailable : Exception("导出文件已过期或不可用")
internal interface ExportApi {
    suspend fun submitExport(docId: String, body: () -> String): Submission
    suspend fun exportStatus(id: String, format: String): ExportStatus
    suspend fun downloadExport(root: File, id: String, product: ExportStatus.Completed): File
}

private val digest = Regex("[0-9a-f]{64}")
internal suspend fun RemoteReplicas.remoteSubmit(docId: String, body: () -> String): Submission {
    val response = try {
        request("docs/$docId/exports") {
            method = HttpMethod.Post
            contentType(ContentType.Application.Json)
            setBody(body())
        }
    } catch (_: DocPurged) {
        return Submission.Deleted
    }
    when (response.status.value) {
        202 -> {
            val id = UUID.fromString(JSONObject(response.bodyAsText()).getString("jobId"))
            require(id.version() == 7 && id.variant() == 2)
            return Submission.Accepted(id.toString())
        }
        404 -> return Submission.Deleted
        409 -> {
            val result = JSONObject(response.bodyAsText())
            when (result.getString("code")) {
                "VERSION_CHANGED" -> return Submission.Changed
                "MISSING_ASSETS" -> {
                    val missing = result.getJSONArray("missing")
                    require(missing.length() > 0)
                    return Submission.Missing(List(missing.length()) { missing.getString(it).also { require(digest.matches(it)) } })
                }
            }
        }
    }
    throw SyncError("未能确认导出结果，请继续原请求")
}

internal suspend fun RemoteReplicas.remoteStatus(id: String, format: String): ExportStatus {
    val response = request("exports/$id")
    if (response.status.value in listOf(404, 410)) return ExportStatus.Unavailable
    if (response.status.value != 200) throw SyncError("查询失败，请稍后重试")
    val job = JSONObject(response.bodyAsText())
    require(job.getString("jobId") == id && job.getString("format") == format)
    return when (job.getString("status")) {
        "queued" -> ExportStatus.Queued
        "running" -> ExportStatus.Running
        "failed" -> ExportStatus.Failed(job.getString("errorCode"))
        "cancelled" -> ExportStatus.Cancelled
        "completed" -> ExportStatus.Completed(job.getString("hash"), job.getLong("size"),
            job.getString("mediaType"), job.getLong("expiresAt")).also {
            require(digest.matches(it.hash) && it.size > 0 && it.mediaType == ExportFormat.parse(format).media)
        }
        else -> throw SyncError("导出任务信息无效")
    }
}

internal suspend fun RemoteReplicas.remoteDownloadExport(root: File, id: String, product: ExportStatus.Completed) =
    downloadFile(root, product.hash, product.partName(id), checkTarget = { size, media ->
        if (product.expired) throw ExportUnavailable()
        if (product.size != size || product.mediaType != media) throw SyncError("成品信息不一致")
    }) {
        val response = request("exports/$id/file")
        if (response.status.value in listOf(404, 410)) throw ExportUnavailable()
        if (response.status.value != 200) throw SyncError("成品暂不可用，请刷新进度")
        response.bodyAsText()
    }.first
