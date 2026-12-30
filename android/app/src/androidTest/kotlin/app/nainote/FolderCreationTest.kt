package app.nainote

import androidx.activity.compose.setContent
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import app.nainote.feature.ink.PenRouter
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class FolderCreationTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @get:Rule(order = 1) val ui = createAndroidComposeRule<ReaderPreviewActivity>()

    @Test fun losingTheParentKeepsTheTitleAndOffersRoot() {
        val library = storage.library()
        val parent = runBlocking { library.createFolder(null, "课程") }
        val model = ui.runOnIdle {
            val model = LibraryModel(library)
            val router = PenRouter()
            ui.activity.setContent { LibraryScreen(model, router) }
            model
        }
        try {
            ui.waitUntil(10000) { !model.busy }
            ui.onNodeWithText("课程").performClick()
            ui.onNodeWithText("新建文件夹").performClick()
            ui.onNode(hasSetTextAction() and hasAnyAncestor(isDialog())).performTextInput("作业")
            runBlocking { library.trash(parent, true) }
            ui.runOnIdle { model.refresh() }
            ui.waitUntil(10000) { !model.busy && model.folderId == null }
            ui.onNodeWithText("作业").assertExists()
            ui.onNodeWithText("创建").assertDoesNotExist()
            assertEquals(listOf(parent), runBlocking { library.list() }.map { it.docId })
            ui.onNodeWithText("在根目录创建").performClick()
            ui.waitUntil(10000) { !model.busy }
            val created = runBlocking { library.list() }.single { !it.trashed }
            assertEquals("作业", created.name)
            assertEquals(null, created.parent)
        } finally {
            val shutdown = ui.runOnIdle { model.shutdown() }
            runBlocking { shutdown.join() }
        }
    }
}
