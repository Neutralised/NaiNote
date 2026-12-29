package app.nainote.data.account

import app.nainote.core.assetMedia
import app.nainote.core.uploadPlan
import app.nainote.data.pdf.matchesPdfHash
import io.ktor.client.plugins.timeout
import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import io.ktor.utils.io.readAvailable
import java.io.File
import java.io.FileOutputStream
import java.io.RandomAccessFile
import org.json.JSONArray
import org.json.JSONObject

private suspend fun HttpResponse.checked(): String {
    if (!status.isSuccess()) throw SyncError("附件请求失败 (${status.value})")
    return bodyAsText()
}

private suspend fun RemoteReplicas.postJson(path: String, body: JSONObject) = request(path) {
    method = HttpMethod.Post
    contentType(ContentType.Application.Json)
    setBody(body.toString())
}.checked()

internal suspend fun RemoteReplicas.missing(hashes: List<String>): Set<String> {
    val result = JSONObject(postJson("assets/missing", JSONObject().put("hashes", JSONArray(hashes))))
        .getJSONArray("missing")
    return (0 until result.length()).mapTo(mutableSetOf()) { result.getString(it) }
}

private fun File.media(): String = inputStream().use { input ->
    val prefix = ByteArray(12)
    check(input.read(prefix) == prefix.size)
    assetMedia(prefix, length().toULong())
}

internal enum class UploadResult { READY, PENDING, STOPPED }

internal suspend fun RemoteReplicas.upload(
    hash: String, file: File, previous: String?, required: () -> Boolean, track: (String?) -> Unit,
): UploadResult {
    val size = file.length()
    val media = file.media()
    fun parse(text: String) = JSONObject(uploadPlan(text, hash, size.toULong(), media))
    val old = previous?.let { request("uploads/$it") }?.takeUnless { it.status.value == 404 }?.let { parse(it.checked()) }
    var plan = if (old == null || old.getString("action") in listOf("ready", "restart")) {
        parse(postJson("uploads", JSONObject().put("hash", hash).put("size", size).put("mediaType", media)))
    } else old
    if (plan.getString("action") == "send") {
        val session = plan.getString("id")
        track(session)
        check(file.matchesPdfHash(hash))
        val parts = plan.getJSONArray("parts")
        RandomAccessFile(file, "r").use { input ->
            for (i in 0 until parts.length()) {
                if (!required()) return UploadResult.STOPPED
                val part = parts.getJSONObject(i)
                val bytes = ByteArray(part.getInt("length"))
                input.seek(part.getLong("offset"))
                input.readFully(bytes)
                val checksum = digest(bytes)
                request("uploads/$session/parts/${part.getInt("number")}") {
                    method = HttpMethod.Put
                    timeout { requestTimeoutMillis = 120000 }
                    contentType(ContentType.Application.OctetStream)
                    header("Content-Digest", checksum)
                    setBody(bytes)
                }.checked()
            }
        }
        if (!required()) return UploadResult.STOPPED
        plan = parse(request("uploads/$session/complete") { method = HttpMethod.Post }.checked())
    }
    if (plan.getString("action") == "ready") return UploadResult.READY
    track(if (plan.getString("action") == "wait") plan.getString("id") else null)
    return UploadResult.PENDING
}

// The storage request has no account credentials. Keep a prefix across network failures.
internal suspend fun RemoteReplicas.downloadFile(root: File, hash: String, metadata: suspend () -> String): Pair<File, Boolean> {
    repeat(2) {
        val info = JSONObject(metadata())
        val size = info.getLong("size")
        val media = info.getString("mediaType")
        val pdf = media == "application/pdf"
        check(info.getString("hash") == hash && size in 1L..(if (pdf) 200L else 20L) * 1024 * 1024)
        val address = Url(info.getString("url"))
        check(address.protocol == URLProtocol.HTTPS || address.protocol == URLProtocol.HTTP &&
            address.host in listOf("127.0.0.1", "localhost", "10.0.2.2"))
        val temp = File(root, "$hash.$size.part")
        if (temp.length() > size) check(temp.delete())
        var offset = temp.length()
        if (offset < size) {
            val received = http.prepareGet(address) {
                timeout { requestTimeoutMillis = 300000 }
                if (offset > 0) header(HttpHeaders.Range, "bytes=$offset-")
            }.execute { response ->
                when (response.status.value) {
                    401, 403 -> return@execute false
                    200 -> offset = 0
                    206 -> check(response.headers[HttpHeaders.ContentRange] == "bytes $offset-${size-1}/$size")
                    else -> throw SyncError("附件下载失败")
                }
                val channel = response.bodyAsChannel()
                val buffer = ByteArray(65536)
                FileOutputStream(temp, offset != 0L).use { out ->
                    while (true) {
                        val n = channel.readAvailable(buffer, 0, buffer.size)
                        if (n < 0) break
                        offset += n
                        check(offset <= size)
                        out.write(buffer, 0, n)
                    }
                    out.fd.sync()
                }
                true
            }
            if (!received) return@repeat
        }
        check(offset == size)
        if (!temp.matchesPdfHash(hash) || temp.media() != media) {
            temp.delete()
            throw SyncError("附件校验失败")
        }
        return temp to pdf
    }
    throw SyncError("下载地址已过期")
}

internal suspend fun RemoteReplicas.downloadAsset(root: File, hash: String) =
    downloadFile(root, hash) { request("assets/$hash").checked() }
