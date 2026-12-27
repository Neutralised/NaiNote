package app.nainote

import android.view.MotionEvent
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.webkit.WebView
import androidx.activity.compose.setContent
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.core.view.descendants
import app.nainote.data.local.NoteLibrary
import app.nainote.feature.ink.InkView
import app.nainote.feature.ink.PenRouter
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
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

    private val model by lazy { ui.runOnIdle { LibraryModel(ui.activity.application, NoteLibrary(storage.context, storage.name)) } }

    private fun show() {
        val library = model
        ui.runOnIdle {
            val router = PenRouter()
            ui.activity.setContent { LibraryScreen(library, router) }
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
        typeText("文字")
        ui.runOnUiThread { paper.send(MotionEvent.ACTION_DOWN, 100f, 100f, .5f) }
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
