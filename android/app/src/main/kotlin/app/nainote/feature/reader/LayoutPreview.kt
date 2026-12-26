package app.nainote.feature.reader

import android.annotation.SuppressLint
import android.content.Context
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import org.json.JSONArray
import java.io.ByteArrayInputStream

private const val origin = "https://appassets.androidplatform.net"

// Only the selected chapter and its verified local images are visible to this WebView.
private class LayoutClient(private val app: Context, private val blocks: JSONArray) : WebViewClient() {
    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true

    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse {
        fun missing() = WebResourceResponse("text/plain", "utf-8", 404, "Not Found", emptyMap(), ByteArrayInputStream(byteArrayOf()))
        val path = request.url.encodedPath ?: return missing()
        if (request.url.toString() != origin + path || request.method != "GET") return missing()
        return try {
            when {
                path == "/chapter" -> WebResourceResponse("application/json", "utf-8", blocks.toString().byteInputStream())
                path.startsWith("/images/") -> {
                    val hash = path.removePrefix("/images/")
                    if ((0 until blocks.length()).none {
                        blocks.getJSONObject(it).optJSONObject("style")?.optJSONObject("source")?.optString("hash") == hash
                    }) return missing()
                    WebResourceResponse("application/octet-stream", null, readImage(app.filesDir, hash).first.inputStream())
                }
                path == "/layout.html" || path.matches(Regex("/assets/[a-zA-Z0-9_.-]+")) -> {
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

@SuppressLint("SetJavaScriptEnabled")
@Composable
internal fun LayoutPreview(blocks: JSONArray, dismiss: () -> Unit) {
    Dialog(onDismissRequest = dismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.fillMaxSize()) {
            Column {
                TextButton(onClick = dismiss) { Text("返回原稿") }
                AndroidView(modifier = Modifier.fillMaxWidth().weight(1f), factory = { context ->
                    WebView(context).apply {
                        settings.allowFileAccess = false
                        settings.allowContentAccess = false
                        settings.blockNetworkLoads = true
                        settings.javaScriptEnabled = true
                        webViewClient = LayoutClient(context.applicationContext, blocks)
                        loadUrl("$origin/layout.html")
                    }
                }, onRelease = { it.destroy() })
            }
        }
    }
}
