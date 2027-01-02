package app.nainote.feature.reader

import android.annotation.SuppressLint
import android.content.Context
import android.net.Uri
import android.view.MotionEvent
import android.widget.FrameLayout
import android.os.Handler
import android.os.Looper
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebView
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.core.view.doOnDetach
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import app.nainote.data.core.PageOp
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.first
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

// The note owns the WebView. Lazy list rows own only its temporary container.
@SuppressLint("SetJavaScriptEnabled")
internal class ChapterEditor(
    context: Context, private val actions: Chapters, initial: MarkdownSection,
    private val results: ActivityResultRegistry,
) {
    var id = initial.unitId
        private set
    private val reader = actions.reader
    private val client = LayoutClient(context.applicationContext, reader.files, requireNotNull(initial.content))
    private val main = Handler(Looper.getMainLooper())
    private val scope = MainScope()
    private var ready by mutableStateOf(false)
    private var closed = false
    private var focusWhenReady = true
    private var onFlush: ((Boolean) -> Unit)? = null
    private var history: Pair<Boolean, Boolean>? = null
    private var brush: BlockBrush? = null
    private var imagePick: Job? = null
    private var authorizedImage: JSONObject? = null
    private var sentVersion: ByteArray? = null
    val view = object : WebView(context) {
        override fun onTouchEvent(event: MotionEvent): Boolean {
            if (event.getToolType(0) == MotionEvent.TOOL_TYPE_STYLUS) {
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN -> parent?.requestDisallowInterceptTouchEvent(true)
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> parent?.requestDisallowInterceptTouchEvent(false)
                }
            }
            return super.onTouchEvent(event)
        }
    }.apply {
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
    private fun fail(message: String) { js("failed(${JSONObject.quote(id)},${JSONObject.quote(message)})") }
    init {
        actions.reader.onImageRestored = { hash ->
            js("window.dispatchEvent(new CustomEvent('asset-restored',{detail:${JSONObject.quote(hash)}}))")
        }
    }
    fun close() {
        actions.reader.onImageRestored = null
        if (closed) return
        closed = true
        scope.cancel()
        view.removeJavascriptInterface("NativeEditor")
        if (view.isAttachedToWindow) view.doOnDetach { view.destroy() } else view.destroy()
    }
    fun bind(section: MarkdownSection) {
        if (section.unitId == id) return
        imagePick?.cancel()
        authorizedImage = null
        id = section.unitId
        focusWhenReady = true
        sentVersion = null
        if (ready) publish(section, false)
    }
    fun flush(done: (Boolean) -> Unit) {
        view.clearFocus()
        if (!ready) return done(reader.chapterDraft == null)
        onFlush = done
        js("flush()")
    }
    fun resume() { js("document.body.inert = false") }
    fun update(tools: BlockBrush) {
        if (!ready) return
        val current = reader.ink.canUndo to reader.ink.canRedo
        if (history != current) {
            history = current
            js("noteHistory(${current.first},${current.second})")
        }
        if (brush != tools) {
            brush = tools
            val selected = tools.tools
            // Inline blocks accept pressure-pen edits only, just like the web editor.
            js("brush(${selected.pressurePen},${tools.color.toUInt()},${selected.brush.baseWidth})")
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
        val focus = focusWhenReady
        focusWhenReady = false
        if (focus) view.post {
            if (!closed && section.unitId == id && view.isAttachedToWindow) {
                view.requestFocus()
            }
        }
        val delta = patch?.let { "JSON.parse(${JSONObject.quote(it)})" } ?: "null"
        val draft = if (focus) reader.chapterDraft?.let { "JSON.parse(${JSONObject.quote(it)})" } else null
        js("chapter(${JSONObject.quote(id)},${reader.version.contentToString()},${JSONObject.quote(section.sourceHash)},$reload,$ack,$focus,$delta,$draft)")
    }
    private suspend fun pickImage(expected: String?) {
        // A result belongs to this request, even if the row scrolls away. A recreated
        // WebView must never receive a previous editor's selection as a new image.
        val selection = CompletableDeferred<Uri?>()
        val picker = results.register(UUID.randomUUID().toString(), ActivityResultContracts.OpenDocument()) {
            selection.complete(it)
        }
        val image = try {
            picker.launch(arrayOf("image/png", "image/jpeg", "image/webp"))
            selection.await()?.let { uri ->
                val app = view.context.applicationContext
                withContext(Dispatchers.IO) { importImage(app, reader.files, uri, expected) }
            }
        } catch (e: Exception) {
            currentCoroutineContext().ensureActive()
            actions.report(e.message ?: "图片无法导入")
            null
        } finally { picker.unregister() }
        authorizedImage = image.takeIf { expected == null }
        js("imagePicked($image)")
    }
    private inner class Bridge {
        private fun ui(block: () -> Unit) { main.post { if (!closed) block() } }
        @JavascriptInterface fun ready() = ui {
            this@ChapterEditor.ready = true
            val section = reader.document?.units?.find { it.unitId == id } as? MarkdownSection ?: return@ui
            publish(section, false)
        }
        @JavascriptInterface fun remember(owner: String, draft: String?) {
            // A final input event can arrive while the old Activity is being detached.
            main.post { if (reader.activeChapter == owner) reader.chapterDraft = draft }
        }
        @JavascriptInterface fun flushed(saved: Boolean) = ui {
            val done = onFlush
            onFlush = null
            done?.invoke(saved)
        }
        @JavascriptInterface fun pick(owner: String, expected: String) = ui {
            if (owner == id) imagePick = scope.launch { pickImage(expected.ifEmpty { null }) }
        }
        @JavascriptInterface fun launch(owner: String, url: String) = ui {
            if (owner == id && view.isAttachedToWindow) externalUri(url)?.let { openExternal(view.context, it) }
        }
        @JavascriptInterface fun send(owner: String, version: String, sourceHash: String, json: String) {
            val action = JSONObject(json).put("id", owner)
            val op = action.getString("op")
            val bytes = JSONArray(version).let { a -> ByteArray(a.length()) { a.getInt(it).toByte() } }
            scope.launch {
                if (owner != id) return@launch
                // A pen gesture on another page can advance the note version while the
                // draft debounce expires. Only rebase text if its chapter is unchanged.
                if (op == "replace") {
                    snapshotFlow { reader.canEditPage || reader.saveError != null || reader.closing }.first { it }
                    if (owner != id) return@launch
                    val section = reader.document?.visible?.find { it.unitId == owner } as? MarkdownSection
                    if (section?.sourceHash != sourceHash) return@launch fail("章节已变化，请重新定位选区")
                } else if (!reader.version.contentEquals(bytes)) return@launch fail("笔记已变化，请重新定位选区")
                if (op == "undo" || op == "redo") {
                    val redo = op == "redo"
                    if (!(if (redo) reader.ink.canRedo else reader.ink.canUndo)) return@launch fail("暂无可执行的历史操作")
                    reader.ink.send(app.nainote.feature.ink.InkChange.History(redo)) {
                        val section = reader.document?.units?.find { it.unitId == id } as? MarkdownSection
                        if (section != null) publish(section, true) else fail("当前内容已移除")
                    }
                    return@launch
                }
                if (op !in setOf("replace", "check", "embed", "draw", "removeBlock", "moveBlock", "resize", "caption")) return@launch fail("不支持的编辑操作")
                if (op == "embed" && action.getJSONObject("content").getString("kind") == "imageBlock") {
                    val source = authorizedImage ?: return@launch fail("请重新选择图片")
                    action.getJSONObject("content").put("source", source)
                    authorizedImage = null
                }
                val edit = PageOp.Markdown(reader.version) { action.toString() }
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
    val results = checkNotNull(LocalActivityResultRegistryOwner.current).activityResultRegistry
    val brush = LocalBlockBrush.current
    AndroidView(
        factory = { FrameLayout(it) },
        modifier = Modifier.fillMaxWidth().height(420.dp),
        onRelease = { it.removeAllViews() },
        update = { host ->
            if (!actions.fixed(section) && (actions.editor != null || !actions.reader.pageBusy)) {
                val editor = actions.editor ?: ChapterEditor(host.context, actions, section, results).also { actions.editor = it }
                if (editor.view.parent !== host) {
                    (editor.view.parent as? FrameLayout)?.removeView(editor.view)
                    host.addView(editor.view)
                }
                editor.bind(section)
                editor.update(brush)
            }
        },
    )
}
