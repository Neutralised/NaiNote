package app.nainote.data.account

import app.nainote.core.assetMedia
import app.nainote.core.uploadPlan
import app.nainote.data.pdf.matchesPdfHash
import app.nainote.data.pdf.matchesDigest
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

internal class InvalidUpload(message: String) : Exception(message)
internal class QuotaExceeded(size: Long) : Exception("云端空间不足，附件需要 $size 字节")
internal data class Quota(val used: Long, val reserved: Long, val total: Long)
internal data class HiddenRef(val docId: String, val unitId: String, val blockId: String?)
internal data class Unused(val hash: String, val size: Long, val refs: List<HiddenRef>)

internal suspend fun RemoteReplicas.remoteQuota(): Quota {
    val q = JSONObject(request("users/me/quota").checked())
    return Quota(q.getLong("usedBytes"), q.getLong("reservedBytes"), q.getLong("quotaBytes"))
}

internal suspend fun RemoteReplicas.remoteUnused(): List<Unused> {
    val assets = JSONObject(request("assets/unused").checked()).getJSONArray("assets")
    return List(assets.length()) { index ->
        val asset = assets.getJSONObject(index)
        val refs = asset.getJSONArray("hiddenRefs")
        Unused(asset.getString("hash"), asset.getLong("size"), List(refs.length()) {
            val ref = refs.getJSONObject(it)
            HiddenRef(ref.getString("docId"), ref.getString("unitId"), ref.optString("blockId").takeIf(String::isNotEmpty))
        })
    }
}

internal fun releaseBody(assets: List<Unused>): String {
    val items = JSONArray()
    for (asset in assets) {
        val refs = JSONArray()
        for (ref in asset.refs) refs.put(JSONObject().put("docId", ref.docId).put("unitId", ref.unitId).put("blockId", ref.blockId))
        items.put(JSONObject().put("hash", asset.hash).put("hiddenRefs", refs))
    }
    return JSONObject().put("requestId", java.util.UUID.randomUUID().toString()).put("assets", items).toString()
}

internal suspend fun RemoteReplicas.remoteReleaseAssets(body: String): Boolean {
    val response = request("assets/release") {
        method = HttpMethod.Post
        contentType(ContentType.Application.Json)
        setBody(body)
    }
    if (response.status == HttpStatusCode.Conflict) return false
    JSONObject(response.checked()).getJSONArray("released")
    return true
}

private suspend fun HttpResponse.checked(): String {
    if (!status.isSuccess()) throw SyncError("附件请求失败 (${status.value})")
    return bodyAsText()
}

private suspend fun RemoteReplicas.postJson(path: String, body: JSONObject) = request(path) {
    method = HttpMethod.Post
    contentType(ContentType.Application.Json)
    setBody(body.toString())
}.checked()

internal suspend fun RemoteReplicas.remoteMissing(hashes: List<String>): Set<String> {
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

internal suspend fun RemoteReplicas.remoteUpload(
    hash: String, file: File, previous: String?, required: () -> Boolean, track: (String?) -> Unit,
): UploadResult {
    val size = file.length()
    val media = file.media()
    fun parse(text: String, resuming: Boolean = false) = JSONObject(uploadPlan(text, hash, size.toULong(), media, resuming))
    val old = previous?.let { request("uploads/$it") }?.takeUnless { it.status.value == 404 }?.let { parse(it.checked(), true) }
    val create = old == null || old.getString("action") == "restart"
    if (create || (old.getString("action") == "send" && old.getJSONArray("parts").length() > 0)) {
        check(file.matchesPdfHash(hash) && file.length() == size && file.media() == media)
    }
    var plan = if (create) {
        if (!required()) return UploadResult.STOPPED
        val response = request("uploads") {
            method = HttpMethod.Post
            contentType(ContentType.Application.Json)
            setBody(JSONObject().put("hash", hash).put("size", size).put("mediaType", media).toString())
        }
        if (response.status.value == 413 && JSONObject(response.bodyAsText()).optString("code") == "QUOTA_EXCEEDED") {
            if (previous != null) track(null)
            throw QuotaExceeded(size)
        }
        parse(response.checked())
    } else old
    if (plan.getString("action") == "send") {
        val session = plan.getString("id")
        track(session)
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
    when (plan.getString("action")) {
        "ready" -> return UploadResult.READY
        "invalid" -> throw InvalidUpload("附件格式无效，无法上传")
    }
    track(if (plan.getString("action") == "wait") plan.getString("id") else null)
    return UploadResult.PENDING
}

// The storage request has no account credentials. Keep a prefix across network failures.
internal suspend fun RemoteReplicas.downloadFile(root: File, hash: String, product: ExportStatus.Completed? = null, metadata: suspend () -> String): Pair<File, Boolean> {
    repeat(2) {
        val info = JSONObject(metadata())
        val size = info.getLong("size")
        val media = info.getString("mediaType")
        val pdf = media == "application/pdf"
        check(info.getString("hash") == hash)
        if (product == null) check(size in 1L..(if (pdf) 200L else 20L) * 1024 * 1024)
        else {
            if (product.expired) throw ExportUnavailable()
            check(product.size == size && product.mediaType == media)
        }
        if (info.optLong("expiresAt", Long.MAX_VALUE) <= System.currentTimeMillis()) return@repeat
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
                    else -> throw SyncError("文件下载失败")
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
        if (!temp.matchesDigest(hash, size) || (product == null && temp.media() != media)) {
            temp.delete()
            throw SyncError("文件校验失败")
        }
        return temp to pdf
    }
    throw SyncError("下载地址已过期")
}

internal suspend fun RemoteReplicas.remoteDownloadAsset(root: File, hash: String) =
    downloadFile(root, hash) { request("assets/$hash").checked() }
