package app.nainote

import android.database.sqlite.SQLiteDatabase
import android.net.Uri
import java.io.File
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.core.NoteSession
import app.nainote.core.WorkspaceSession
import app.nainote.core.versionAtMost
import app.nainote.data.account.AccountApi
import app.nainote.data.account.ReplicaApi
import app.nainote.data.account.SyncError
import app.nainote.data.core.ReaderSession
import app.nainote.data.local.NoteLibrary
import app.nainote.feature.reader.MarkdownSection
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test

class WorkspaceSyncTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val a = "a-${UUID.randomUUID()}.db"
    private val b = "b-${UUID.randomUUID()}.db"

    private class Server : ReplicaApi, AutoCloseable {
        val directory = WorkspaceSession()
        val notes = mutableMapOf<String, ByteArray>()
        override suspend fun workspace(have: ByteArray?): ByteArray? = when {
            have == null -> directory.checkpoint().snapshot
            versionAtMost(workspaceVersion(), have) -> null
            else -> directory.updatesSince(have)
        }
        override suspend fun workspaceVersion() = directory.checkpoint().version
        override suspend fun push(path: String, bytes: ByteArray, version: ByteArray) {
            if (path == "workspace") directory.mergeRemote(bytes)
            else NoteSession.recover(null, listOf(bytes), null).use { note ->
                val id = note.writerState().docId
                check(path == "docs/$id" && directory.entry(id) != null)
                notes[id] = note.snapshot()
            }
        }
        override suspend fun snapshot(id: String) = notes[id] ?: throw SyncError("等待创建端")
        override fun close() = directory.close()
    }

    @Test fun previousRoomSchemaPreservesNotesAndWriter() = runBlocking {
        try {
            val entry = NoteLibrary(context, a).use { it.create("升级之前", 2) }
            // The only addition in v2 is the initialization marker table.
            SQLiteDatabase.openDatabase(context.getDatabasePath(a).path, null, SQLiteDatabase.OPEN_READWRITE).use {
                it.execSQL("DROP TABLE initialized")
                it.version = 1
            }
            NoteLibrary(context, a).use { device ->
                assertEquals(entry, device.list().single())
                device.rename(entry.docId, "升级之后")
                Server().use { server ->
                    device.synchronize(server)
                    assertEquals("升级之后", server.directory.entry(entry.docId)?.name)
                    assertEquals(setOf(entry.docId), server.notes.keys)
                }
            }
        } finally { context.deleteDatabase(a) }
    }

    @Test fun selectedPdfCopyHasAnIndependentFileAndHistory() = runBlocking {
        val user = UUID.randomUUID()
        val pdf = File.createTempFile("original", ".pdf", context.cacheDir)
        try {
            context.assets.open("reader.pdf").use { input -> pdf.outputStream().use { input.copyTo(it) } }
            NoteLibrary(context, a).use { source ->
                source.create("保留在本地")
                val item = source.importPdf(Uri.fromFile(pdf))
                NoteLibrary(context, user).use { target ->
                    target.copyFrom(source, setOf(item.docId))
                    val copy = target.list().single()
                    assertNotEquals(item.docId, copy.docId)
                    assertEquals(item.name, copy.name)
                    target.rename(copy.docId, "另一个标题")
                    assertTrue(target.verifyPdf(copy.docId).delete())
                }
                assertTrue(source.verifyPdf(item.docId).isFile)
                assertEquals(item, source.list().single { it.docId == item.docId })
            }
        } finally {
            pdf.delete()
            context.deleteDatabase(a)
            context.deleteDatabase("account-$user.db")
            File(context.filesDir, "accounts/$user").deleteRecursively()
        }
    }

    @Test fun restoredDownloadRejectsATruncatedOriginalOnOpen() = runBlocking {
        val user = UUID.randomUUID()
        val pdf = File.createTempFile("download", ".pdf", context.cacheDir)
        try {
            context.assets.open("reader.pdf").use { input -> pdf.outputStream().use { input.copyTo(it) } }
            val uri = Uri.fromFile(pdf)
            Server().use { server ->
                val id = NoteLibrary(context, a).use { source ->
                    val item = source.importPdf(uri)
                    source.synchronize(server)
                    item.docId
                }
                NoteLibrary(context, user).use { device ->
                    device.synchronize(server)
                    device.ensureCached(id, server)
                    val file = device.restorePdf(id, uri)
                    assertEquals(file, device.verifyPdf(id))
                    file.writeBytes(byteArrayOf(1))
                }
                NoteLibrary(context, user).use { device ->
                    val opened = device.open(id) { false }
                    try { assertNull(opened.file) } finally { opened.release() }
                }
            }
        } finally {
            pdf.delete()
            context.deleteDatabase(a)
            context.deleteDatabase("account-$user.db")
            File(context.filesDir, "accounts/$user").deleteRecursively()
        }
    }

    @Test fun downloadedPageCountMatchesTheEditorWithAPaginatedChapter() = runBlocking {
        try {
            Server().use { server ->
                val id = NoteSession.fromMarkdown("# 标题").use { note ->
                    val section = org.json.JSONArray(note.markdown()).getJSONObject(0)
                    val publish = org.json.JSONObject().put("op", "publish").put("id", section.getString("id"))
                        .put("sourceHash", section.getString("sourceHash")).put("hash", "ab".repeat(32)).put("count", 2)
                    note.editMarkdown(note.version(), publish.toString())
                    val id = note.writerState().docId
                    server.directory.addNote(id, "章节")
                    server.notes[id] = note.snapshot()
                    id
                }
                NoteLibrary(context, b).use { device ->
                    device.synchronize(server)
                    device.ensureCached(id, server)
                    val entry = device.list().single()
                    val opened = device.open(id) { false }
                    try {
                        val reader = ReaderSession()
                        reader.run(opened.local) { view ->
                            assertEquals(2, (view.visible.single() as MarkdownSection).sheets.size)
                            assertEquals(view.sheets.size, entry.pages)
                            reader.close()
                        }
                    } finally { opened.release() }
                }
            }
        } finally { context.deleteDatabase(b) }
    }

    @Test fun failedOpenShowsTheConcurrentRenameAndKeepsTheDownloadError() = runBlocking {
        try {
            Server().use { server ->
                val id = NoteSession().use { it.writerState().docId }
                server.directory.addNote(id, "原名")
                val library = NoteLibrary(context, b)
                library.synchronize(server)
                val downloading = CompletableDeferred<Unit>()
                val release = CompletableDeferred<Unit>()
                val unchanged = CompletableDeferred<Unit>()
                val delayed = object : ReplicaApi by server {
                    override suspend fun workspace(have: ByteArray?) = server.workspace(have).also {
                        if (it == null) unchanged.complete(Unit)
                    }
                    override suspend fun snapshot(id: String): ByteArray {
                        downloading.complete(Unit)
                        release.await()
                        return server.snapshot(id)
                    }
                }
                withContext(Dispatchers.Main) {
                    val model = LibraryModel(library)
                    try {
                        withTimeout(10000) {
                            while (model.busy) delay(10)
                            model.attach { delayed }
                            model.open(model.entries.single())
                            downloading.await()
                            server.directory.rename(id, "远端改名")
                            model.sync()
                            while (model.syncStatus != "刷新目录") delay(10)
                            release.complete(Unit)
                            while (model.busy) delay(10)
                            assertEquals("远端改名", model.entries.single().name)
                            assertEquals("等待创建端", model.error)
                            model.sync()
                            unchanged.await()
                            while (model.syncStatus != "刷新目录") delay(10)
                        }
                        assertEquals("等待创建端", model.error)
                        assertEquals("远端改名", model.entries.single().name)
                        assertFalse(model.entries.single().cached)
                    } finally { model.shutdown().join() }
                }
            }
        } finally { context.deleteDatabase(b) }
    }

    @Test fun offlineRestartAndLostAcknowledgement() = runBlocking {
        Server().use { exercise(it) }
    }

    @Test fun realServer() = runBlocking {
        val origin = InstrumentationRegistry.getArguments().getString("syncOrigin")
        assumeTrue(origin != null)
        AccountApi(checkNotNull(origin)).use { api ->
            val grant = api.login("${UUID.randomUUID()}@example.org", "test password", true).grant
            exercise(api.replicas(grant) { _, _ -> null })
        }
    }

    private suspend fun exercise(api: ReplicaApi) {
        var stage = 0
        val flaky = object : ReplicaApi by api {
            override suspend fun push(path: String, bytes: ByteArray, version: ByteArray) {
                if (path == "workspace") return api.push(path, bytes, version)
                if (stage == 0) throw IOException("offline")
                api.push(path, bytes, version)
                if (stage == 1) throw IOException("lost acknowledgement")
            }
        }
        try {
            val id = NoteLibrary(context, a).use { creator ->
                val id = creator.create("离线新建").docId
                try { creator.synchronize(flaky); fail() } catch (_: IOException) { }
                id
            }
            NoteLibrary(context, b).use { device ->
                device.synchronize(api)
                assertFalse(device.list().single().cached)
            }
            NoteLibrary(context, b).use { device ->
                assertEquals(id, device.list().single().docId)
                try { device.ensureCached(id, api); fail() } catch (e: SyncError) {
                    assertTrue(e.message!!.contains("等待创建端"))
                }
                assertFalse(device.list().single().cached)
                device.rename(id, "离线 B")
            }
            stage = 1
            NoteLibrary(context, a).use { creator ->
                creator.rename(id, "离线 A")
                try { creator.synchronize(flaky); fail() } catch (_: IOException) { }
            }
            stage = 2
            NoteLibrary(context, a).use { creator ->
                creator.synchronize(flaky)
                NoteLibrary(context, b).use { device ->
                    device.synchronize(api)
                    creator.synchronize(api)
                    assertEquals(creator.list().single().name, device.list().single().name)
                    device.ensureCached(id, api)
                }
            }
            NoteLibrary(context, b).use { device ->
                device.ensureCached(id, null)
                assertTrue(device.list().single().cached)
                val opened = device.open(id) { false }
                try {
                    opened.local.open { fail() }.use { note ->
                        assertEquals(id, note.view().docId)
                        assertEquals(1, note.view().pages.size)
                        note.addBlankPage()
                        checkNotNull(opened.local.prepare(note, 2)).invoke()
                    }
                } finally { opened.release() }
                assertEquals(2, device.list().single().pages)
            }
        } finally {
            context.deleteDatabase(a)
            context.deleteDatabase(b)
        }
    }
}
