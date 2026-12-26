package app.nainote.feature.reader

import android.annotation.SuppressLint
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebView
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.core.view.doOnDetach
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import app.nainote.data.core.PageOp
import kotlinx.coroutines.*
import org.json.JSONArray
import org.json.JSONObject

// The reader retains a detached WebView only until the last in-flight input is saved.
@SuppressLint("SetJavaScriptEnabled")
internal class ChapterEditor(context: Context, private val actions: Chapters, initial: MarkdownSection) {
    private val id = initial.unitId
    private val reader = actions.reader
    private val client = LayoutClient(context.applicationContext, requireNotNull(initial.content))
    private val main = Handler(Looper.getMainLooper())
    private var ready by mutableStateOf(false)
    private var closed = false
    private var attached = true
    private var detachTicket = 0
    private var history: Pair<Boolean, Boolean>? = null
    private var brush: BlockBrush? = null
    private var authorizedImage: JSONObject? = null
    private var choose: (() -> Unit)? = null
    private var sentVersion: ByteArray? = null
    val view = WebView(context).apply {
        settings.allowFileAccess = false
        settings.allowContentAccess = false
        settings.blockNetworkLoads = true
        settings.javaScriptEnabled = true
        webViewClient = client
        webChromeClient = WebChromeClient()
        addJavascriptInterface(Bridge(), "NativeEditor")
        loadUrl("$origin/editor.html")
    }
    private fun js(script: String) { if (!closed && ready) view.evaluateJavascript(script, null) }
    private fun fail(message: String) { js("failed(${JSONObject.quote(message)})") }
    fun close() {
        if (closed) return
        closed = true
        view.removeJavascriptInterface("NativeEditor")
        if (view.isAttachedToWindow) view.doOnDetach { view.destroy() } else view.destroy()
    }
    fun attach(): WebView {
        attached = true
        return view
    }
    fun detach() {
        if (closed || !attached) return
        attached = false
        choose = null
        if (!ready) return actions.release(id)
        actions.pending[id] = true
        js("flush(${++detachTicket})")
    }
    fun update(tools: BlockBrush, pick: () -> Unit) {
        choose = pick
        if (!ready) return
        val current = reader.ink.canUndo to reader.ink.canRedo
        if (history != current) {
            history = current
            js("noteHistory(${current.first},${current.second})")
        }
        if (brush != tools) {
            brush = tools
            js("brush(${!tools.tools.erasing},${tools.color.toLong() and 0xffffffffL},${tools.tools.brush.baseWidth})")
        }
        // AndroidView may still hold the previous composition when the save callback
        // acknowledges a patch. Never pair that stale section with the new version.
        if (!reader.version.contentEquals(sentVersion)) {
            val currentSection = reader.document?.units?.find { it.unitId == id } as? MarkdownSection ?: return
            publish(currentSection, false)
        }
    }
    private fun publish(section: MarkdownSection, ack: Boolean, patch: String? = null) {
        val reload = client.blocks !== section.content || sentVersion == null
        client.blocks = requireNotNull(section.content)
        sentVersion = reader.version
        val focus = actions.focus == id
        if (focus) { view.requestFocus(); actions.focus = null }
        val delta = patch?.let { "JSON.parse(${JSONObject.quote(it)})" } ?: "null"
        js("chapter(${reader.version.contentToString()},$reload,$ack,$focus,$delta)")
    }
    fun picked(source: JSONObject?) {
        authorizedImage = source
        js("imagePicked($source)")
    }
    private inner class Bridge {
        private fun ui(block: () -> Unit) { main.post { if (!closed) block() } }
        @JavascriptInterface fun ready() = ui {
            this@ChapterEditor.ready = true
            val section = reader.document?.units?.find { it.unitId == id } as? MarkdownSection ?: return@ui
            publish(section, false)
        }
        @JavascriptInterface fun dirty(value: Boolean) = ui {
            if (value) actions.pending[id] = true else {
                actions.pending.remove(id)
                if (!attached) actions.release(id)
            }
        }
        @JavascriptInterface fun flushed(ticket: Int) = ui {
            if (ticket == detachTicket) {
                actions.pending.remove(id)
                if (!attached) actions.release(id)
            }
        }
        @JavascriptInterface fun pick() = ui { choose?.invoke() ?: picked(null) }
        @JavascriptInterface fun send(version: String, json: String) {
            val action = JSONObject(json).put("id", id)
            val op = action.getString("op")
            val bytes = JSONArray(version).let { a -> ByteArray(a.length()) { a.getInt(it).toByte() } }
            ui {
                if (!reader.version.contentEquals(bytes)) return@ui fail("笔记已变化，请重新定位选区")
                if (op == "undo" || op == "redo") {
                    val redo = op == "redo"
                    if (!(if (redo) reader.ink.canRedo else reader.ink.canUndo)) return@ui fail("暂无可执行的历史操作")
                    reader.ink.send(app.nainote.feature.ink.InkChange.History(redo)) {
                        val section = reader.document?.units?.find { it.unitId == id } as? MarkdownSection
                        if (section != null) publish(section, true) else fail("批注已移除")
                    }
                    return@ui
                }
                if (op !in setOf("replace", "check", "embed", "draw", "removeBlock", "moveBlock", "resize", "write")) return@ui fail("不支持的编辑操作")
                if (op == "embed" && action.getJSONObject("content").getString("kind") == "imageBlock") {
                    val source = authorizedImage ?: return@ui fail("请重新选择图片")
                    action.getJSONObject("content").put("source", source)
                    authorizedImage = null
                }
                val edit = PageOp.Markdown(bytes) { action.toString() }
                reader.editPage(edit, onError = ::fail) { doc ->
                    val chapter = doc.units.first { it.unitId == id } as MarkdownSection
                    publish(chapter, true, edit.patch)
                }
            }
        }
    }
}

@Composable
internal fun EditorSurface(actions: Chapters, section: MarkdownSection) {
    val context = LocalContext.current
    val id = section.unitId
    val scope = rememberCoroutineScope()
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val editor = actions.editors[id] ?: return@rememberLauncherForActivityResult
        if (uri == null) editor.picked(null) else scope.launch {
            try {
                editor.picked(withContext(Dispatchers.IO) { importImage(context.applicationContext, uri) })
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { editor.picked(null); actions.report(e.message ?: "图片无法导入") }
        }
    }
    val brush = LocalBlockBrush.current
    // LazyColumn may retain a composition after releasing its AndroidView. Acquire
    // the editor in factory, never remember a WebView past its owner's lifetime.
    AndroidView(
        factory = { actions.editors.getOrPut(id) { ChapterEditor(it, actions, section) }.attach() },
        modifier = Modifier.fillMaxWidth().imePadding().height(420.dp),
        onRelease = { view -> actions.editors[id]?.takeIf { it.view === view }?.detach() },
        update = { view ->
            actions.editors[id]?.takeIf { it.view === view }?.update(brush) {
                picker.launch(arrayOf("image/png", "image/jpeg", "image/webp"))
            }
        },
    )
}
