package app.nainote

import androidx.activity.compose.setContent
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import app.nainote.data.account.ExportStatus
import app.nainote.data.account.ReplicaApi
import app.nainote.data.local.ExportRecord
import app.nainote.data.local.NoteLibrary
import app.nainote.feature.ink.PenRouter
import java.io.File
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class CopyLocalTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @get:Rule(order = 1) val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    @Test fun offlineCloudToolsKeepLocalNotesAvailable() {
        val target = storage.library()
        runBlocking {
            val note = target.create("离线课件")
            target.replaceExport(null, ExportRecord(UUID.randomUUID().toString(), note.docId, note.name,
                "markdown_zip", 1, target.exportHead(note.docId, false).version))
        }
        val model = ui.runOnIdle {
            LibraryModel(target).also { library ->
                library.attach { null }
                val router = PenRouter()
                ui.activity.setContent { LibraryScreen(library, router) }
            }
        }
        try {
            ui.waitUntil(10000) { !model.busy }
            ui.onNodeWithText("云端导出").performClick()
            ui.waitUntil(10000) { ui.onAllNodes(hasText("导出 PDF") and isEnabled()).fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText("导出 PDF").performClick()
            ui.waitUntil(10000) { ui.onAllNodesWithText("请联网并登录后重试").fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText("导出 Markdown ZIP").assertIsNotEnabled()
            ui.onNodeWithText("放弃请求").performScrollTo().performClick()
            ui.onNodeWithText("确认").performClick()
            ui.waitUntil(10000) { ui.onAllNodes(hasText("导出 Markdown ZIP") and isEnabled()).fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText("还没有导出记录").performScrollTo().assertIsDisplayed()
            ui.onNodeWithText("关闭").performClick()
            ui.onNodeWithText("附件管理").performClick()
            ui.onNodeWithText("下载全部附件").performClick()
            ui.onNodeWithText("请联网并登录后重试").performScrollTo().assertIsDisplayed()
            ui.onNodeWithText("关闭").performClick()
            ui.onNodeWithText("离线课件").assertIsDisplayed()
        } finally {
            val shutdown = ui.runOnIdle { model.shutdown() }
            runBlocking { shutdown.join() }
        }
    }

    @Test fun refreshingExportsClearsTheOfflineWarningOnlyAfterAStatusArrives() {
        val target = storage.library()
        runBlocking {
            val note = target.create("离线课件")
            target.replaceExport(null, ExportRecord(UUID.randomUUID().toString(), note.docId, note.name, "pdf", 1))
        }
        val server = WorkspaceSyncTest.Server()
        val response = CompletableDeferred<ExportStatus>()
        var remote: ReplicaApi? = null
        val model = ui.runOnIdle {
            LibraryModel(target).also { library ->
                library.attach { remote }
                ui.activity.setContent { ExportManager(library) }
            }
        }
        try {
            ui.waitUntil(10000) { !model.busy }
            ui.onNodeWithText("云端导出").performClick()
            ui.waitUntil(10000) { ui.onAllNodes(hasText("导出 PDF") and isEnabled()).fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText("导出 PDF").performClick()
            val warning = "请联网并登录后重试"
            ui.waitUntil(10000) { ui.onAllNodesWithText(warning).fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText("刷新进度").performClick()
            ui.onNodeWithText(warning).assertIsDisplayed()
            ui.runOnIdle {
                remote = object : ReplicaApi by server {
                    override suspend fun exportStatus(id: String, format: String) = response.await()
                }
            }
            ui.onNodeWithText("刷新进度").performClick()
            ui.onNodeWithText(warning).assertIsDisplayed()
            response.complete(ExportStatus.Completed("a".repeat(64), 100, "application/pdf", 4102444800000))
            ui.waitUntil(10000) { ui.onAllNodesWithText("下载文件").fetchSemanticsNodes().isNotEmpty() }
            ui.onNodeWithText(warning).assertDoesNotExist()
        } finally {
            val shutdown = ui.runOnIdle { model.shutdown() }
            runBlocking { shutdown.join() }
            server.close()
        }
    }

    @Test fun retryOnlyCopiesTheFailedAndRemainingSelections() {
        val local = storage.library()
        val middle = runBlocking {
            val folder = local.createFolder(null, "课程")
            local.create("甲", parent = folder)
            val middle = local.create("乙")
            local.create("丙")
            middle.docId
        }
        val user = UUID.randomUUID()
        val target = NoteLibrary(storage.context, user)
        val model = ui.runOnIdle {
            val model = LibraryModel(target) { NoteLibrary(storage.context, storage.name) }
            model.attach { null }
            val router = PenRouter()
            ui.activity.setContent { LibraryScreen(model, router) }
            model
        }
        fun idle() = ui.waitUntil(10000) { !model.busy }
        try {
            idle()
            ui.onNodeWithText("复制本地笔记").performClick()
            idle()
            ui.onNodeWithText("课程").assertDoesNotExist()
            for (title in listOf("甲", "乙", "丙")) ui.onNodeWithText(title).performClick()
            // Another window trashes the second selection while the dialog is open.
            runBlocking { local.trash(middle, true) }
            ui.onNodeWithText("复制所选 (3)").performClick()
            idle()
            assertEquals(listOf("甲"), model.entries.map { it.name })
            val inDialog = hasAnyAncestor(isDialog())
            ui.onNode(hasText("本地笔记不存在") and inDialog).assertIsDisplayed()
            ui.onNode(hasText("甲") and inDialog).assertDoesNotExist()
            ui.onNodeWithText("复制所选 (2)").assertIsEnabled().performClick()
            idle()
            ui.onNode(hasText("本地笔记不存在") and inDialog).assertIsDisplayed()
            runBlocking { local.trash(middle, false) }
            ui.onNodeWithText("复制所选 (2)").assertIsEnabled().performClick()
            idle()
            ui.onNode(isDialog()).assertDoesNotExist()
            val names = runBlocking { target.list() }.map { it.name }
            assertEquals(3, names.size)
            assertEquals(setOf("甲", "乙", "丙"), names.toSet())
        } finally {
            val shutdown = ui.runOnIdle { model.shutdown() }
            runBlocking { shutdown.join() }
            storage.context.deleteDatabase("account-$user.db")
            File(storage.context.filesDir, "accounts/$user").deleteRecursively()
        }
    }
}
