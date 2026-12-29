package app.nainote

import android.database.sqlite.SQLiteDatabase
import android.graphics.Bitmap
import android.net.Uri
import android.view.MotionEvent
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.webkit.WebView
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.compose.setContent
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.core.app.ActivityOptionsCompat
import androidx.core.view.descendants
import app.nainote.core.NoteSession
import app.nainote.core.imageSource
import kotlinx.coroutines.*
import app.nainote.feature.ink.InkView
import app.nainote.feature.ink.PenRouter
import app.nainote.feature.reader.MarkdownSection
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class ChapterDraftTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @get:Rule(order = 1) val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    private fun webView() = (ui.activity.window.decorView as ViewGroup).descendants
        .filterIsInstance<WebView>().firstOrNull()

    private fun editor(script: String = ""): String? {
        val done = CountDownLatch(1)
        var result: String? = null
        ui.runOnUiThread {
            val web = webView()
            if (web == null) done.countDown() else web.evaluateJavascript("""
                (() => {
                  const area = document.querySelector('[aria-label="即时编辑正文"]')
                  if (!area) return null
                  $script
                  return area.textContent
                })()
            """.trimIndent()) { result = it; done.countDown() }
        }
        done.await(3, TimeUnit.SECONDS)
        return result
    }

    private val model by lazy { ui.runOnIdle { LibraryModel(storage.library()) } }

    private fun show(results: ActivityResultRegistryOwner = ui.activity) {
        val library = model
        ui.runOnIdle {
            val router = PenRouter()
            ui.activity.setContent {
                CompositionLocalProvider(LocalActivityResultRegistryOwner provides results) { LibraryScreen(library, router) }
            }
        }
    }

    private fun leave() {
        ui.onNodeWithText("返回笔记库").performClick()
        ui.waitUntil(20_000) { model.editor == null && !model.busy }
    }

    private fun typeText(text: String) {
        assertEquals("\"$text\"", editor("""
            area.focus()
            area.dispatchEvent(new InputEvent('beforeinput', {
              inputType: 'insertText', data: '$text', bubbles: true, cancelable: true
            }))
        """))
    }

    @Test fun imageSelectionSurvivesScrollingTheChapterOffScreen() {
        val requests = LinkedBlockingQueue<Int>()
        val registry = object : ActivityResultRegistry() {
            override fun <I, O> onLaunch(requestCode: Int, contract: ActivityResultContract<I, O>, input: I, options: ActivityOptionsCompat?) {
                requests.add(requestCode)
            }
        }
        val results = object : ActivityResultRegistryOwner { override val activityResultRegistry = registry }
        fun choose(): Int {
            ui.waitUntil(20_000) { editor() == "\"\"" }
            editor("""document.querySelector('button[aria-label="插入"]').click()""")
            editor("""Array.from(document.querySelectorAll('button')).find(b => b.textContent === '图片').click()""")
            return requireNotNull(requests.poll(5, TimeUnit.SECONDS))
        }
        show(results)
        ui.waitUntil(10_000) { !model.busy }
        ui.runOnIdle { model.create("插图", 5) }
        ui.waitUntil(10_000) { model.editor != null }
        ui.onNodeWithText("篇首批注").performClick()
        val old = choose()
        ui.activityRule.scenario.recreate()
        show(results)
        val current = choose()
        // A late cancellation of the old picker must not consume the new request.
        ui.runOnIdle { registry.dispatchResult<Uri?>(old, null) }
        ui.runOnIdle { webView()!!.clearFocus() }
        val list = ui.onNode(hasScrollToIndexAction())
        list.performScrollToIndex(5)
        ui.waitUntil(5_000) { ui.runOnUiThread { webView() == null } }
        val image = File.createTempFile("pick", ".png", storage.context.cacheDir)
        image.outputStream().use {
            Bitmap.createBitmap(2, 2, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, it)
        }
        val hash = JSONObject(imageSource(image.readBytes())).getString("hash")
        val stored = File(storage.context.filesDir, hash)
        val existed = stored.exists()
        try {
            ui.runOnIdle { registry.dispatchResult(current, Uri.fromFile(image)) }
            ui.waitUntil(10_000) {
                val chapter = model.editor!!.reader.document!!.visible.first() as MarkdownSection
                chapter.content!!.toString().contains(hash)
            }
            list.performScrollToIndex(0)
            ui.waitUntil(10_000) { editor("return area.querySelectorAll('figure img').length") == "1" }
            leave()
        } finally {
            image.delete()
            if (!existed) stored.delete()
        }
    }

    @Test fun autosaveWaitsForRemotePageCommitThroughTheWebViewBridge() {
        show()
        ui.waitUntil(10_000) { !model.busy }
        ui.runOnIdle { model.create("并发保存", 1) }
        ui.waitUntil(10_000) { model.editor != null }
        ui.onNodeWithText("篇首批注").performClick()
        ui.waitUntil(20_000) { editor() == "\"\"" }
        val reader = ui.runOnIdle { model.editor!!.reader }
        val snapshot = ui.runOnIdle { reader.pdfSnapshot() }
        val update = NoteSession.fromSnapshot(runBlocking { snapshot.await() }).use { peer ->
            val base = peer.version()
            peer.addBlankPage()
            peer.updatesSince(base)
        }
        // Hold the writer past the WebView debounce, after the merge has been accepted.
        val file = storage.context.getDatabasePath(storage.name)
        runBlocking {
            val merge = SQLiteDatabase.openDatabase(file.path, null, SQLiteDatabase.OPEN_READWRITE).use { db ->
                db.beginTransaction()
                try {
                    val pending = async(Dispatchers.Main) { reader.receive(update) }
                    ui.waitUntil(5000) { reader.pageBusy }
                    typeText("并发输入")
                    delay(350)
                    pending
                } finally { db.endTransaction() }
            }
            assertEquals(true, merge.await())
        }
        ui.waitUntil(5000) { reader.chapterDraft == null && !reader.pageBusy }
        leave()
        ui.runOnIdle { model.open(model.entries.single()) }
        ui.waitUntil(10000) { model.editor != null }
        assertEquals(2, ui.runOnIdle { model.editor!!.reader.document!!.sheets.size })
        ui.onNodeWithText("编辑 Markdown").performClick()
        ui.waitUntil(20000) { editor() == "\"并发输入\"" }
        leave()
    }

    @Test fun autosaveWaitsForPenUpOnAnotherPage() {
        show()
        ui.waitUntil(10_000) { !model.busy }
        ui.runOnIdle { model.create("混合笔记", 1) }
        ui.waitUntil(10_000) { model.editor != null }
        ui.onNodeWithText("篇首批注").performClick()
        ui.waitUntil(20_000) { editor() == "\"\"" }
        val paper = ui.runOnIdle {
            val reader = model.editor!!.reader
            val page = reader.ink.page(reader.document!!.sheets.single().unitId)
            InkView(ui.activity, page) {}.apply {
                android.widget.FrameLayout(context).addView(this)
                layout(0, 0, 1000, 1000)
            }
        }
        // WebView can take longer to return the input result than the draft debounce.
        // Hold the pen before typing so autosave always encounters an active stroke.
        ui.runOnUiThread { paper.send(MotionEvent.ACTION_DOWN, 100f, 100f, .5f) }
        typeText("文字")
        Thread.sleep(350) // Keep the pen down through the draft debounce.
        ui.runOnUiThread { paper.send(MotionEvent.ACTION_UP, 150f, 150f, .5f) }
        ui.waitUntil(5_000) { ui.onAllNodesWithText("已保存到本机").fetchSemanticsNodes().isNotEmpty() }
        leave()
        ui.runOnIdle { model.open(model.entries.single()) }
        ui.waitUntil(20_000) { model.editor != null }
        ui.runOnIdle {
            val reader = model.editor!!.reader
            assertEquals(1, reader.ink.page(reader.document!!.sheets.single().unitId).objects.size)
        }
        ui.onNodeWithText("编辑 Markdown").performClick()
        ui.waitUntil(20_000) { editor() == "\"文字\"" }
        leave()
    }

    @Test fun pendingTextSurvivesRecreationExitAndReopen() {
        show()
        ui.waitUntil(10_000) { !model.busy }
        ui.runOnIdle { model.createMarkdown("重建测试") }
        ui.waitUntil(20_000) { editor() == "\"\"" }
        typeText("草稿abc")
        ui.activityRule.scenario.recreate()
        show()
        ui.waitUntil(20_000) { editor() == "\"草稿abc\"" }
        // Leave with an active IME composing span, without explicitly committing it.
        ui.runOnIdle {
            val input = requireNotNull(webView()!!.onCreateInputConnection(EditorInfo()))
            input.setComposingText("拼音", 1)
        }
        ui.waitUntil(10_000) { editor() == "\"草稿abc拼音\"" }
        leave()
        ui.runOnIdle { model.open(model.entries.single()) }
        ui.waitUntil(20_000) { ui.onAllNodesWithText("编辑 Markdown").fetchSemanticsNodes().isNotEmpty() }
        ui.onNodeWithText("编辑 Markdown").performClick()
        ui.waitUntil(20_000) { editor() == "\"草稿abc拼音\"" }
        leave()
    }
}
