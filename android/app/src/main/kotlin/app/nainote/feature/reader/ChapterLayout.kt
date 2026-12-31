package app.nainote.feature.reader

import android.annotation.SuppressLint
import android.content.Context
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.webkit.JavascriptInterface
import android.util.Base64
import app.nainote.data.pdf.MAX_PDF_BYTES
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.getValue
import androidx.compose.ui.unit.dp
import android.os.Handler
import android.os.Looper
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.window.Dialog
import org.json.JSONArray
import java.io.ByteArrayInputStream

internal const val origin = "https://appassets.androidplatform.net"

// Only the selected chapter and its verified local images are visible to this WebView.
internal class LayoutClient(private val app: Context, private val files: File, @Volatile var blocks: JSONArray) : WebViewClient() {
    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true

    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse {
        fun missing() = WebResourceResponse("text/plain", "utf-8", 404, "Not Found", emptyMap(), ByteArrayInputStream(byteArrayOf()))
        val path = request.url.encodedPath ?: return missing()
        if (request.url.toString() != origin + path || request.method != "GET") return missing()
        val blocks = this.blocks
        return try {
            when {
                path == "/chapter" -> WebResourceResponse("application/json", "utf-8", blocks.toString().byteInputStream())
                path.startsWith("/images/") -> {
                    val hash = path.removePrefix("/images/")
                    val current = blocks
                    val sources = (0 until current.length()).mapNotNull {
                        current.getJSONObject(it).optJSONObject("style")?.optJSONObject("source")?.takeIf { s -> s.optString("hash") == hash }
                    }
                    if (sources.isEmpty()) return missing()
                    val (data, actual) = readImage(files, hash)
                    if (sources.none { it.getInt("width") == actual.getInt("width") && it.getInt("height") == actual.getInt("height") }) return missing()
                    WebResourceResponse("application/octet-stream", null, data.inputStream())
                }
                path == "/editor.html" || path == "/layout.html" || path.matches(Regex("/assets/[a-zA-Z0-9_.-]+")) -> {
                    val mime = when (path.substringAfterLast('.')) {
                        "html" -> "text/html"
                        "js", "mjs" -> "text/javascript"
                        "css" -> "text/css"
                        "ttf" -> "font/ttf"
                        else -> return missing()
                    }
                    WebResourceResponse(mime, null, app.assets.open("layout$path"))
                }
                else -> return missing()
            }.apply { responseHeaders = mapOf("Cache-Control" to "no-store") }
        } catch (_: Exception) { missing() }
    }
}

// The WebView has no external navigation or file access. Stream bounded chunks
// on its bridge thread instead of holding a second base64 PDF in the UI process.
private class PdfSink(private val root: File, private val done: (String, Int, Int) -> Unit,
                      private val error: (String) -> Unit) {
    private val main = Handler(Looper.getMainLooper())
    private val digest = MessageDigest.getInstance("SHA-256")
    private var temp: File? = null
    private var stream: java.io.FileOutputStream? = null
    private var length = 0L
    @Volatile private var closed = false

    @JavascriptInterface @Synchronized fun append(chunk: String): Boolean {
        if (closed || chunk.length > 44000) return false

        return try {
            val data = Base64.decode(chunk, Base64.NO_WRAP)
            length += data.size
            if (length > MAX_PDF_BYTES) return false
            if (temp == null) {
                root.mkdirs()
                temp = File.createTempFile("layout-", ".tmp", root)
                stream = temp!!.outputStream()
            }
            stream!!.write(data)
            digest.update(data)
            true
        } catch (_: IOException) { false }
    }
    @JavascriptInterface @Synchronized fun finish(count: Int, warnings: Int) {
        if (closed) return
        val file = temp ?: return fail("排版结果为空")
        try {
            stream!!.fd.sync()
            stream!!.close()
            val key = digest.digest().toHexString()
            if (!file.renameTo(File(root, "$key.pdf"))) throw IOException("无法存储排版文件")
            temp = null
            main.post { if (!closed) done(key, count, warnings) }
        } catch (e: IOException) { fail(e.message ?: "无法保存 PDF") }
    }
    @JavascriptInterface fun fail(message: String) { main.post { if (!closed) error(message) } }
    @Synchronized fun close() {
        closed = true
        try { stream?.close() } finally { temp?.delete() }
    }
}

@SuppressLint("SetJavaScriptEnabled")
@Composable
internal fun ChapterLayout(root: File, blocks: JSONArray, done: (String, Int, Int) -> Unit, error: (String) -> Unit,
                           cancel: (() -> Unit)?) {
    val onDone by rememberUpdatedState(done)
    val onError by rememberUpdatedState(error)
    val context = LocalContext.current
    // Pagination only needs JavaScript and local assets. Keep it out of the
    // dialog's view tree so it cannot take input focus or cover the controls.
    DisposableEffect(root, blocks) {
        val sink = PdfSink(root, { hash, count, warnings -> onDone(hash, count, warnings) }, { onError(it) })
        val layout = WebView(context).apply {
            settings.allowFileAccess = false
            settings.allowContentAccess = false
            settings.blockNetworkLoads = true
            settings.javaScriptEnabled = true
            webViewClient = LayoutClient(context.applicationContext, root, blocks)
            addJavascriptInterface(sink, "NativeLayout")
            loadUrl("$origin/layout.html")
        }
        onDispose {
            sink.close()
            layout.destroy()
        }
    }
    if (cancel != null) Dialog(onDismissRequest = cancel) {
        Surface {
            Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically, modifier = Modifier.padding(16.dp)) {
                Text("正在保存 Markdown 修改…", Modifier.weight(1f))
                TextButton(onClick = cancel) { Text("取消") }
            }
        }
    }
}
