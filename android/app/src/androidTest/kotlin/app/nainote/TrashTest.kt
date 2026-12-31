package app.nainote

import androidx.activity.compose.setContent
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.data.account.AccountApi
import app.nainote.data.account.ReplicaApi
import app.nainote.feature.ink.PenRouter
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test

class TrashTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @get:Rule(order = 1) val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    @Test fun offlinePurgeIsDisabledAndRetryKeepsTheOriginalConfirmation() {
        val origin = InstrumentationRegistry.getArguments().getString("syncOrigin")
        assumeTrue(origin != null)
        AccountApi(checkNotNull(origin)).use { api ->
            val library = storage.library()
            val remote = runBlocking {
                val grant = api.login("${UUID.randomUUID()}@example.org", "test password", true).grant
                val remote = api.replicas(grant) { _, _ -> null }
                val id = library.create("习题").docId
                library.synchronize(remote)
                val lease = library.open(id) { false }
                try {
                    lease.local.open { error("missing note") }.use { note ->
                        note.addBlankPage()
                        checkNotNull(lease.local.prepare(note, 2)).invoke()
                    }
                } finally { lease.release() }
                library.trash(id, true)
                remote
            }
            val requests = mutableListOf<String>()
            val server = object : ReplicaApi by remote {
                override suspend fun purge(body: String): Boolean {
                    requests.add(body)
                    val result = remote.purge(body)
                    if (requests.size == 1) throw IOException("lost response")
                    return result
                }
            }
            val online = mutableStateOf(false)
            val model = ui.runOnIdle {
                val model = LibraryModel(library)
                model.attach { server }
                val router = PenRouter()
                ui.activity.setContent { LibraryScreen(model, router, online = online.value) }
                model
            }
            fun waitFor(label: String) {
                ui.waitUntil(10000) { ui.onAllNodesWithText(label).fetchSemanticsNodes().isNotEmpty() }
            }
            try {
                ui.waitUntil(10000) { !model.busy }
                ui.onNodeWithText("回收站").performClick()
                ui.onNodeWithText("彻底删除").assertIsNotEnabled()
                ui.runOnIdle { online.value = true }
                ui.onNodeWithText("彻底删除").performClick()
                waitFor("笔记 · 习题")
                ui.onNodeWithText("确认彻底删除").performClick()
                waitFor("重试同一请求")
                ui.onNodeWithText("重试同一请求").performClick()
                waitFor("本机恢复副本 · 点击阅读")
                assertEquals(2, requests.size)
                assertEquals(requests.first(), requests.last())
                ui.onNodeWithText("更多").performClick()
                ui.onNodeWithText("丢弃副本").performClick()
                ui.onNodeWithText("取消").performClick()
                ui.onNodeWithText("习题").performClick()
                waitFor("恢复副本 · 修改仅存本机")
                assertEquals(2, model.editor?.entry?.pages)
            } finally {
                val shutdown = ui.runOnIdle { model.shutdown() }
                runBlocking { shutdown.join() }
            }
        }
    }
}
