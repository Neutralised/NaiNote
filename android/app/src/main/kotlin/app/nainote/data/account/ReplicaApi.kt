package app.nainote.data.account

import app.nainote.core.decodeVersionJson
import app.nainote.core.encodeVersionJson
import app.nainote.core.versionAtMost
import io.ktor.client.HttpClient
import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import java.security.MessageDigest
import java.util.Base64
import org.json.JSONObject

internal interface ReplicaApi {
    suspend fun workspace(have: ByteArray?): ByteArray?
    suspend fun workspaceVersion(): ByteArray
    suspend fun push(path: String, bytes: ByteArray, version: ByteArray)
    suspend fun snapshot(id: String): ByteArray
}

internal class SyncError(message: String) : Exception(message)

internal class RemoteReplicas(private val http: HttpClient, private val origin: String, private val token: String) : ReplicaApi {
    private fun digest(bytes: ByteArray): String {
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
        if (have == null) return http.get("$origin/api/v1/workspace/snapshot") { bearerAuth(token) }.binary()
        val response = http.post("$origin/api/v1/workspace/pull") {
            bearerAuth(token)
            contentType(ContentType.Application.Json)
            setBody("""{"have":${encodeVersionJson(have)}}""")
        }
        return if (response.status.value == 204) null else response.binary()
    }

    override suspend fun workspaceVersion() = http.get("$origin/api/v1/workspace/version") { bearerAuth(token) }.version()

    override suspend fun push(path: String, bytes: ByteArray, version: ByteArray) {
        val committed = http.post("$origin/api/v1/$path/push") {
            bearerAuth(token)
            contentType(ContentType.Application.OctetStream)
            header("Content-Digest", digest(bytes))
            setBody(bytes)
        }.version()
        if (!versionAtMost(version, committed)) throw SyncError("上传版本尚未确认")
    }

    override suspend fun snapshot(id: String) = http.get("$origin/api/v1/docs/$id/snapshot") { bearerAuth(token) }.binary()
}
