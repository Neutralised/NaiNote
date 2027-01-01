package app.nainote.data.account

import app.nainote.core.decodeVersionJson
import app.nainote.core.encodeVersionJson
import app.nainote.core.versionAtMost
import io.ktor.client.HttpClient
import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import java.io.File
import java.security.MessageDigest
import java.util.Base64
import org.json.JSONObject

internal interface ReplicaApi : ExportApi {
    suspend fun purge(body: String): Boolean
    suspend fun quota(): Quota
    suspend fun unused(): List<Unused>
    suspend fun releaseAssets(body: String): Boolean
    suspend fun missing(hashes: List<String>): Set<String>
    suspend fun upload(hash: String, file: File, previous: String?, required: () -> Boolean, track: (String?) -> Unit): UploadResult
    suspend fun downloadAsset(root: File, hash: String): Pair<File, Boolean>
    suspend fun workspace(have: ByteArray?): ByteArray?
    suspend fun workspaceVersion(): ByteArray
    suspend fun noteVersion(id: String): ByteArray
    suspend fun pull(path: String, have: ByteArray): ByteArray?
    suspend fun push(path: String, bytes: ByteArray, version: ByteArray): ByteArray
    suspend fun snapshot(id: String): ByteArray
}

internal class DocPurged(val finalVersion: ByteArray) : Exception("云端已永久删除，请刷新目录")

internal class SyncError(message: String) : Exception(message)

internal class AuthorizationRequired : Exception("无法续期，请检查网络和登录状态")

internal class RemoteReplicas(
    internal val http: HttpClient, private val origin: String, private var grant: Grant,
    private val rejected: suspend (Grant, Boolean) -> Grant?,
) : ReplicaApi {
    override suspend fun submitExport(docId: String, body: () -> String) = remoteSubmit(docId, body)
    override suspend fun exportStatus(id: String, format: String) = remoteStatus(id, format)
    override suspend fun downloadExport(root: File, id: String, product: ExportStatus.Completed) = remoteDownloadExport(root, id, product)

    override suspend fun purge(body: String): Boolean {
        val response = request("workspace/purge") {
            method = HttpMethod.Post
            contentType(ContentType.Application.Json)
            setBody(body)
        }
        if (response.status == HttpStatusCode.Conflict) return false
        if (response.status != HttpStatusCode.OK) throw SyncError("未确认删除结果")
        JSONObject(response.bodyAsText()).getJSONArray("purgedIds")
        return true
    }

    override suspend fun quota() = remoteQuota()
    override suspend fun unused() = remoteUnused()
    override suspend fun releaseAssets(body: String) = remoteReleaseAssets(body)
    override suspend fun missing(hashes: List<String>) = remoteMissing(hashes)
    override suspend fun upload(hash: String, file: File, previous: String?, required: () -> Boolean, track: (String?) -> Unit) = remoteUpload(hash, file, previous, required, track)
    override suspend fun downloadAsset(root: File, hash: String) = remoteDownloadAsset(root, hash)

    internal suspend fun request(path: String, configure: HttpRequestBuilder.() -> Unit = {}): HttpResponse {
        repeat(2) { attempt ->
            val sent = grant
            val response = http.request("$origin/api/v1/$path") {
                bearerAuth(sent.accessToken)
                configure()
            }
            if (response.status == HttpStatusCode.Gone && path.startsWith("docs/")) {
                val error = JSONObject(response.bodyAsText())
                if (error.optString("code") != "DOC_PURGED") throw SyncError("暂时无法核对最终版本")
                throw DocPurged(decodeVersionJson(error.getJSONObject("finalVersion").toString()))
            }
            if (response.status != HttpStatusCode.Unauthorized) return response
            grant = rejected(sent, attempt != 0) ?: throw AuthorizationRequired()
        }
        throw AuthorizationRequired()
    }

    internal fun digest(bytes: ByteArray): String {
        val sha = MessageDigest.getInstance("SHA-256").digest(bytes)
        return "sha-256=:${Base64.getEncoder().encodeToString(sha)}:"
    }

    private suspend fun HttpResponse.binary(): ByteArray {
        if (status.value == 409 && JSONObject(bodyAsText()).optString("code") == "DOC_NOT_INITIALIZED")
            throw SyncError("等待创建端上传首份正文，请稍后重新打开")
        if (status.value != 200) throw SyncError("下载失败，请检查网络和登录状态后重试")
        val bytes = bodyAsBytes()
        if (headers["Content-Digest"] != digest(bytes)) throw SyncError("下载数据校验失败")
        return bytes
    }

    private suspend fun HttpResponse.version(): ByteArray {
        if (status.value != 200) throw SyncError("同步失败，请稍后重试")
        return decodeVersionJson(JSONObject(bodyAsText()).getJSONObject("version").toString())
    }

    override suspend fun workspace(have: ByteArray?): ByteArray? {
        if (have == null) return request("workspace/snapshot").binary()
        return pull("workspace", have)
    }

    override suspend fun noteVersion(id: String) = request("docs/$id/version").version()

    override suspend fun pull(path: String, have: ByteArray): ByteArray? {
        val response = request("$path/pull") {
            method = HttpMethod.Post
            contentType(ContentType.Application.Json)
            setBody("""{"have":${encodeVersionJson(have)}}""")
        }
        return if (response.status.value == 204) null else response.binary()
    }

    override suspend fun workspaceVersion() = request("workspace/version").version()

    override suspend fun push(path: String, bytes: ByteArray, version: ByteArray): ByteArray {
        val committed = request("$path/push") {
            method = HttpMethod.Post
            contentType(ContentType.Application.OctetStream)
            header("Content-Digest", digest(bytes))
            setBody(bytes)
        }.version()
        if (!versionAtMost(version, committed)) throw SyncError("上传版本尚未确认")
        return committed
    }

    override suspend fun snapshot(id: String) = request("docs/$id/snapshot").binary()
}
