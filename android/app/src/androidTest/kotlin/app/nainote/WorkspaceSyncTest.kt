package app.nainote

import android.database.sqlite.SQLiteDatabase
import android.net.Uri
import java.io.File
import androidx.compose.runtime.snapshots.Snapshot
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.core.NoteSession
import app.nainote.core.WorkspaceSession
import app.nainote.core.versionAtMost
import app.nainote.core.versionsEqual
import app.nainote.core.decodeVersionJson
import app.nainote.data.account.AccountApi
import app.nainote.data.account.DocPurged
import app.nainote.data.account.ExportStatus
import app.nainote.data.account.ExportFormat
import app.nainote.data.account.Submission
import app.nainote.data.local.ExportRecord
import kotlinx.coroutines.sync.Mutex
import org.json.JSONObject
import app.nainote.data.account.releaseBody
import app.nainote.data.account.Unused
import app.nainote.data.account.UploadResult
import app.nainote.data.account.ReplicaApi
import app.nainote.data.account.SyncError
import app.nainote.data.core.ReaderSession
import app.nainote.data.core.PageOp
import app.nainote.data.core.appendStroke
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.Stroke
import app.nainote.data.local.NoteDatabase
import app.nainote.data.local.AssetMode
import app.nainote.data.local.NoteLibrary
import app.nainote.feature.reader.MarkdownSection
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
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

    internal class Server : ReplicaApi, AutoCloseable {
        override suspend fun submitExport(docId: String, body: () -> String) = error("Unexpected export request")
        override suspend fun exportStatus(id: String, format: String) = error("Unexpected export request")
        override suspend fun downloadExport(root: File, id: String, product: ExportStatus.Completed) = error("Unexpected export request")
        override suspend fun purge(body: String) = error("Unexpected purge")
        override suspend fun quota() = error("Unexpected attachment request")
        override suspend fun unused() = error("Unexpected attachment request")
        override suspend fun releaseAssets(body: String) = error("Unexpected attachment request")
        override suspend fun missing(hashes: List<String>) = error("Unexpected attachment request")
        override suspend fun upload(hash: String, file: File, previous: String?, required: () -> Boolean, track: (String?) -> Unit) = error("Unexpected attachment request")
        override suspend fun downloadAsset(root: File, hash: String) = error("Unexpected attachment request")
        val directory = WorkspaceSession()
        val notes = mutableMapOf<String, ByteArray>()
        override suspend fun workspace(have: ByteArray?): ByteArray? = when {
            have == null -> directory.checkpoint().snapshot
            versionAtMost(workspaceVersion(), have) -> null
            else -> directory.updatesSince(have)
        }
        override suspend fun workspaceVersion() = directory.checkpoint().version
        override suspend fun noteVersion(id: String) = notes[id]?.let { bytes ->
            NoteSession.fromSnapshot(bytes).use { it.version() }
        } ?: decodeVersionJson("{}")
        override suspend fun pull(path: String, have: ByteArray) = NoteSession.fromSnapshot(snapshot(path.removePrefix("docs/"))).use {
            if (versionAtMost(it.version(), have)) null else it.updatesSince(have)
        }
        override suspend fun push(path: String, bytes: ByteArray, version: ByteArray): ByteArray {
            if (path == "workspace") directory.mergeRemote(bytes)
            else NoteSession.recover(notes[path.removePrefix("docs/")], listOf(bytes), null).use { note ->
                val id = note.writerState().docId
                check(path == "docs/$id" && directory.entry(id) != null)
                notes[id] = note.snapshot()
                return note.version()
            }
            return workspaceVersion()
        }
        override suspend fun snapshot(id: String) = notes[id] ?: throw SyncError("等待创建端")
        override fun close() = directory.close()
    }

    private fun useLegacySchema(version: Int) {
        SQLiteDatabase.openDatabase(context.getDatabasePath(a).path, null, SQLiteDatabase.OPEN_READWRITE).use { db ->
            db.execSQL("DROP TABLE recovery")
            db.execSQL("DROP TABLE exports")
            db.execSQL("DROP TABLE asset_uploads")
            db.execSQL("ALTER TABLE asset_refs RENAME TO refs")
            db.execSQL("CREATE TABLE asset_refs (replica TEXT NOT NULL PRIMARY KEY, hash TEXT NOT NULL)")
            db.execSQL("INSERT INTO asset_refs SELECT replica,hash FROM refs WHERE course=1")
            db.execSQL("DROP TABLE refs")
            if (version == 1) db.execSQL("DROP TABLE initialized")
            db.execSQL("ALTER TABLE writers RENAME TO legacy")
            val column = if (version == 3) ", version BLOB" else ""
            val fields = if (version == 3) ",version" else ""
            db.execSQL("CREATE TABLE writers (replica TEXT NOT NULL PRIMARY KEY, position INTEGER NOT NULL, docId TEXT NOT NULL, peerId INTEGER NOT NULL, nextCounter INTEGER NOT NULL, pendingSync INTEGER NOT NULL$column)")
            db.execSQL("INSERT INTO writers SELECT replica,position,docId,peerId,nextCounter,pendingSync$fields FROM legacy")
            db.execSQL("DROP TABLE legacy")
            db.version = version
        }
    }

    @Test fun v2UnsyncedEditsSurviveUpgradeAndContinueWithTheSameWriter() = runBlocking {
        try {
            Server().use { server ->
                val (id, writer) = NoteLibrary(context, a).use { device ->
                    val id = device.create("离线编辑").docId
                    device.synchronize(server)
                    id to device.editBody(id) { it.addBlankPage(); it.writerState() }
                }
                useLegacySchema(2)
                // Sync before opening the editor. The checkpoint lacks the offline page.
                NoteLibrary(context, a).use { it.synchronize(server) }
                NoteSession.fromSnapshot(server.snapshot(id)).use { assertEquals(2, it.pageLayout().size) }
                NoteDatabase.acquire(context, a).use { handle ->
                    val head = checkNotNull(handle.db.journal().head(id))
                    assertTrue(versionsEqual(server.noteVersion(id), checkNotNull(head.version)))
                }
                NoteLibrary(context, a).use { device ->
                    device.editBody(id) {
                        assertEquals(writer, it.writerState())
                        it.addBlankPage()
                    }
                    device.synchronize(server)
                }
                NoteSession.fromSnapshot(server.snapshot(id)).use { assertEquals(3, it.pageLayout().size) }
            }
        } finally { context.deleteDatabase(a) }
    }

    @Test fun movingAnUncachedNoteKeepsItsOriginalBodyAndInheritedTrash() = runBlocking {
        try {
            Server().use { server ->
                NoteLibrary(context, a).use { first ->
                    val course = first.createFolder(null, "课程")
                    val lesson = first.createFolder(course, "习题")
                    val note = first.create("数学", 2, lesson)
                    first.synchronize(server)
                    NoteLibrary(context, b).use { second ->
                        second.synchronize(server)
                        assertEquals(lesson, second.list().single { !it.folder }.parent)
                        second.move(note.docId, null)
                        assertFalse(second.list().single { !it.folder }.cached)
                        second.synchronize(server)
                        first.synchronize(server)
                        val moved = first.list().single { !it.folder }
                        assertNull(moved.parent)
                        assertTrue(moved.cached)
                        assertEquals(note.docId, moved.docId)
                        second.move(note.docId, lesson)
                        second.trash(course, true)
                        assertTrue(second.list().all { it.trashed })
                        second.trash(note.docId, false)
                        second.ensureCached(note.docId, server)
                        val restored = second.list().single { !it.folder }
                        assertNull(restored.parent)
                        assertEquals(2, restored.pages)
                        assertEquals(setOf(note.docId), server.notes.keys)
                    }
                }
            }
        } finally { context.deleteDatabase(a); context.deleteDatabase(b) }
    }

    @Test fun previousRoomSchemaPreservesNotesAndWriter() = runBlocking {
        try {
            val entry = NoteLibrary(context, a).use { it.create("升级之前", 2) }
            useLegacySchema(1)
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

    @Test fun v3IndexesSharedOriginalsBeforeOpeningAndPreservesConfirmation() = runBlocking {
        val pdf = File.createTempFile("legacy", ".pdf", context.cacheDir)
        try {
            context.assets.open("reader.pdf").use { input -> pdf.outputStream().use { input.copyTo(it) } }
            val uri = Uri.fromFile(pdf)
            val layout = UUID.randomUUID().toString().toByteArray()
            val key = java.security.MessageDigest.getInstance("SHA-256").digest(layout).toHexString()
            val id = NoteLibrary(context, a).use { device ->
                val id = device.importPdf(uri).docId
                device.editBody(id) { note ->
                    note.editMarkdown(note.version(), """{"op":"insert","after":null,"text":"排版"}""")
                    val section = org.json.JSONArray(note.markdown()).getJSONObject(0)
                    val publish = org.json.JSONObject().put("op", "publish").put("id", section.getString("id"))
                        .put("sourceHash", section.getString("sourceHash")).put("hash", key).put("count", 1)
                    note.editMarkdown(note.version(), publish.toString())
                }
                id
            }
            val legacy = File(context.filesDir, "layouts/$id/$key.pdf")
            val directory = legacy.parentFile!!
            directory.parentFile!!.mkdirs()
            directory.writeText("unavailable")
            useLegacySchema(3)
            NoteLibrary(context, a).use { device ->
                try { device.pendingAssets(id); fail("inaccessible directory must not complete migration") }
                catch (_: IOException) { }
                assertTrue(directory.delete())
                assertTrue(directory.mkdir())
                legacy.writeBytes(layout)
                val pending = device.pendingAssets(id)
                assertTrue(key in pending)
                assertFalse(legacy.exists())
                val migrated = File(context.filesDir, "$key.pdf")
                assertArrayEquals(layout, migrated.readBytes())
                migrated.delete()
                val hash = pending.single { it != key }
                val other = device.importPdf(uri).docId
                assertEquals(listOf(hash), device.pendingAssets(other))
                NoteDatabase.acquire(context, a).use { handle ->
                    handle.db.openHelper.writableDatabase.execSQL("UPDATE asset_uploads SET confirmed=1")
                }
                assertTrue(device.pendingAssets(device.importPdf(uri).docId).isEmpty())
                assertTrue(device.pendingAssets(id).isEmpty())
            }
        } finally {
            pdf.delete()
            context.deleteDatabase(a)
        }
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
                    assertEquals(source.pendingAssets(item.docId), target.pendingAssets(copy.docId))
                    assertTrue(target.verifyPdf(copy.docId).delete())
                    assertTrue(target.pendingAssets(copy.docId).isEmpty())
                    assertEquals(1, source.pendingAssets(item.docId).size)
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
                    server.directory.addNote(id, "章节", null)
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
                server.directory.addNote(id, "原名", null)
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

    private suspend fun <T> NoteLibrary.editBody(id: String, action: (NoteSession) -> T): T {
        val opened = open(id) { false }
        try {
            return opened.local.open { fail() }.use { core ->
                val result = action(core)
                opened.local.prepare(core, core.pageLayout().size)?.invoke()
                result
            }
        } finally { opened.release() }
    }

    @Test fun exportWaitsForAClosingWriterButRejectsAnActiveEditor() = runBlocking {
        try {
            NoteLibrary(context, a).use { library ->
                val id = library.create("课堂").docId
                val editor = library.open(id) { false }
                try {
                    library.exportHead(id, false)
                    fail("An open editor should prevent export")
                } catch (e: SyncError) {
                    assertEquals("请先保存并关闭正在编辑的笔记", e.message)
                } finally { editor.release() }
                val closing = library.open(id) { true }
                val head = async(start = CoroutineStart.UNDISPATCHED) { library.exportHead(id, false) }
                try { assertFalse(head.isCompleted) } finally { closing.release() }
                assertEquals("课堂", withTimeout(5000) { head.await() }.title)
            }
        } finally { context.deleteDatabase(a) }
    }

    @Test fun exportRequiresConsentWhenBackgroundSyncChangesTheNoteWhileWaiting() = runBlocking {
        try {
            Server().use { server ->
                NoteLibrary(context, a).use { library ->
                    val note = library.create("课堂")
                    val id = note.docId
                    library.synchronize(server)
                    NoteSession.fromSnapshot(server.snapshot(id)).use { peer ->
                        peer.addBlankPage()
                        server.notes[id] = peer.snapshot()
                    }
                    val waiting = CompletableDeferred<Unit>()
                    val gate = Mutex(locked = true)
                    val exchange = object : Mutex by gate {
                        override suspend fun lock(owner: Any?) {
                            waiting.complete(Unit)
                            // Simulate the pull finishing just before the exporter gets the lock.
                            gate.lock(owner)
                        }
                    }
                    val tasks = CloudExports(library, { server }, Mutex(), exchange) {}
                    val pending = async { tasks.start(ExportChoice(id, note.name, ExportFormat.PDF)) }
                    withTimeout(5000) { waiting.await() }
                    try { library.synchronize(server) } finally { exchange.unlock() }
                    val changed = checkNotNull(withTimeout(5000) { pending.await() })
                    assertTrue(versionsEqual(server.noteVersion(id), checkNotNull(changed.version)))
                    assertTrue(tasks.list().isEmpty())
                }
            }
        } finally { context.deleteDatabase(a) }
    }

    @Test fun exportRecoveryRetainsTheFirstVersionUntilAcceptanceThenOnlyQueriesTheJob() = runBlocking {
        try {
            Server().use { server ->
                val sends = mutableListOf<JSONObject>()
                val job = UUID.randomUUID().toString()
                val device = object : ReplicaApi by server {
                    override suspend fun submitExport(docId: String, body: () -> String): Submission {
                        val request = JSONObject(body())
                        sends.add(request)
                        if (sends.size == 1) {
                            assertTrue(versionsEqual(server.noteVersion(docId), decodeVersionJson(request.getJSONObject("version").toString())))
                            throw IOException("lost response")
                        }
                        return when (sends.size) {
                            2 -> Submission.Accepted(job)
                            3 -> Submission.Changed
                            else -> Submission.Accepted(UUID.randomUUID().toString())
                        }
                    }
                    override suspend fun exportStatus(id: String, format: String): ExportStatus {
                        assertEquals(job, id)
                        assertEquals("pdf", format)
                        return ExportStatus.Running
                    }
                }
                fun exports(library: NoteLibrary) = CloudExports(library, { device }, Mutex(), Mutex()) {}
                val id = NoteLibrary(context, a).use { library ->
                    val id = library.create("课堂").docId
                    library.editBody(id) { it.addBlankPage() }
                    try { exports(library).start(ExportChoice(id, "课堂", ExportFormat.PDF)); fail() }
                    catch (_: IOException) { }
                    library.editBody(id) { it.addBlankPage() }
                    id
                }
                NoteLibrary(context, b).use { assertTrue(exports(it).list().isEmpty()) }
                NoteLibrary(context, a).use { library ->
                    val tasks = exports(library)
                    val saved = tasks.list().single()
                    assertEquals(1, sends.size)
                    assertFalse(saved.replayable(saved.sentAt + 30L * 86400000))
                    assertTrue(saved.replayable(saved.sentAt + 30L * 86400000 - 1))
                    assertNull(tasks.submit(saved))
                    assertEquals(sends[0].toString(), sends[1].toString())
                }
                NoteLibrary(context, a).use { library ->
                    val tasks = exports(library)
                    val row = tasks.list().single()
                    assertNull(row.version)
                    assertEquals(ExportStatus.Running, tasks.status(row))
                    assertEquals(2, sends.size)
                    val choice = ExportChoice(id, "课堂", ExportFormat.MARKDOWN)
                    val old = ExportRecord("old", id, "课堂", "markdown_zip", 1, library.exportHead(id, false).version)
                    library.replaceExport(null, old)
                    try { tasks.submit(old); fail() } catch (_: SyncError) { }
                    assertEquals(2, sends.size)
                    library.trash(id, true)
                    try { tasks.start(choice.copy(previous = old.id)); fail() } catch (_: SyncError) { }
                    tasks.remove(old)
                    assertEquals(job, tasks.list().single().id)
                    library.trash(id, false)
                    library.rename(id, "改名后的课堂")
                    library.replaceExport(null, old)
                    val conflict = checkNotNull(tasks.start(choice.copy(previous = old.id)))
                    assertEquals("markdown_zip", sends.last().getString("format"))
                    assertNotEquals(old.id, sends.last().getString("requestId"))
                    assertEquals("改名后的课堂", conflict.title)
                    assertNull(tasks.start(conflict))
                    assertEquals(2, tasks.list().size)
                }
            }
        } finally { context.deleteDatabase(a); context.deleteDatabase(b) }
    }

    @Test fun repairUploadsTheMissingCourseAndWaitsForVerification() = runBlocking {
        val user = UUID.randomUUID()
        val pdf = File.createTempFile("repair", ".pdf", context.cacheDir)
        try {
            context.assets.open("reader.pdf").use { input -> pdf.outputStream().use { input.copyTo(it) } }
            Server().use { server ->
                NoteLibrary(context, user).use { library ->
                    val entry = library.importPdf(Uri.fromFile(pdf))
                    val key = library.pendingAssets(entry.docId).single()
                    var uploaded = false
                    var ready = false
                    val remote = object : ReplicaApi by server {
                        override suspend fun submitExport(docId: String, body: () -> String): Submission {
                            if (!ready) return Submission.Missing(listOf(key))
                            return Submission.Accepted(UUID.randomUUID().toString())
                        }
                        override suspend fun missing(hashes: List<String>): Set<String> {
                            assertEquals(listOf(key), hashes)
                            ready = uploaded
                            return if (ready) emptySet() else setOf(key)
                        }
                        override suspend fun upload(hash: String, file: File, previous: String?, required: () -> Boolean, track: (String?) -> Unit): UploadResult {
                            assertTrue(required())
                            assertEquals(key, hash)
                            assertArrayEquals(pdf.readBytes(), file.readBytes())
                            uploaded = true
                            track(UUID.randomUUID().toString())
                            return UploadResult.PENDING
                        }
                    }
                    val tasks = CloudExports(library, { remote }, Mutex(), Mutex()) {}
                    val missing = checkNotNull(tasks.start(ExportChoice(entry.docId, entry.name, ExportFormat.PDF)))
                    assertEquals(listOf(key), missing.missing)
                    assertEquals(key, missing.course)
                    assertNull(tasks.start(missing))
                    assertTrue(ready)
                    assertTrue(library.pendingAssets(entry.docId).isEmpty())
                    assertNull(tasks.list().single().version)
                }
            }
        } finally {
            pdf.delete()
            context.deleteDatabase("account-$user.db")
            File(context.filesDir, "accounts/$user").deleteRecursively()
        }
    }

    @Test fun redoRestoresBothThePageAndItsInkAfterReceivingRemoteChanges() = runBlocking {
        try {
            val library = NoteLibrary(context, a)
            val entry = library.create("重做")
            val update = library.editBody(entry.docId) { it.snapshot() }.let { snapshot ->
                NoteSession.fromSnapshot(snapshot).use { peer ->
                    val base = peer.version()
                    peer.addBlankPage()
                    peer.updatesSince(base)
                }
            }
            withContext(Dispatchers.Main) {
                val model = LibraryModel(library)
                try {
                    withTimeout(10000) {
                        while (model.busy) delay(10)
                        model.open(entry)
                        while (model.busy) delay(10)
                        val reader = checkNotNull(model.editor).reader
                        val add = PageOp.Add(null, false)
                        reader.editPage(add)
                        while (!reader.canEditPage) delay(10)
                        reader.ink.page(add.id).add(Stroke(listOf(InkPoint(.2f, .3f, .8f))))
                        while (reader.ink.busy) delay(10)
                        val stroke = reader.ink.page(add.id).objects.single().objectId
                        repeat(2) {
                            assertTrue(reader.ink.undo())
                            while (!reader.canEditPage) delay(10)
                        }
                        assertEquals(1, reader.document!!.sheets.size)
                        assertTrue(reader.receive(update))
                        while (!reader.canEditPage) delay(10)
                        assertEquals(2, reader.document!!.sheets.size)
                        repeat(2) {
                            assertTrue(reader.ink.redo())
                            while (!reader.canEditPage) delay(10)
                        }
                        assertEquals(3, reader.document!!.sheets.size)
                        val restored = reader.ink.page(add.id).objects.single()
                        assertEquals(stroke, restored.objectId)
                        assertTrue(restored.visible.isNotEmpty())
                    }
                } finally { model.shutdown().join() }
            }
        } finally { context.deleteDatabase(a) }
    }

    @Test fun liveReaderDefersRemoteEditsUntilTheDraftIsSavedAndUndoStaysLocal() = runBlocking {
        try {
            Server().use { server ->
                val library = NoteLibrary(context, a)
                val id = library.create("在线编辑").docId
                library.synchronize(server)
                val page = NoteSession.fromSnapshot(server.snapshot(id)).use { peer ->
                    val page = peer.pageLayout().single().unitId
                    peer.appendStroke(page, Stroke(listOf(InkPoint(.7f, .5f, .9f))))
                    peer.addBlankPage()
                    server.notes[id] = peer.snapshot()
                    page
                }
                val pulling = CompletableDeferred<Unit>()
                val resume = CompletableDeferred<Unit>()
                val delayed = object : ReplicaApi by server {
                    override suspend fun pull(path: String, have: ByteArray): ByteArray? {
                        pulling.complete(Unit)
                        resume.await()
                        return server.pull(path, have)
                    }
                }
                withContext(Dispatchers.Main) {
                    val model = LibraryModel(library)
                    try {
                        withTimeout(10000) {
                            while (model.busy) delay(10)
                            model.attach { delayed }
                            model.open(model.entries.single())
                            pulling.await()
                            val reader = checkNotNull(model.editor).reader
                            // The outstanding network request must not hold the pen or the writer.
                            reader.ink.page(page).add(Stroke(listOf(InkPoint(.2f, .3f, .8f))))
                            while (reader.ink.busy) delay(10)
                            assertTrue(reader.ink.canUndo)
                            reader.chapterDraft = "组词中"
                            resume.complete(Unit)
                            while (model.syncStatus != "刷新目录") delay(10)
                            assertEquals("云端待同步", model.cloud)
                            assertEquals(1, reader.document!!.sheets.size)
                            assertEquals(1, reader.ink.page(page).objects.size)
                            // No Activity is driving Compose frames in this model test.
                            Snapshot.withMutableSnapshot { reader.chapterDraft = null }
                            while (model.cloud != "云端已同步") delay(10)
                            assertEquals(2, reader.document!!.sheets.size)
                            assertEquals(2, reader.ink.page(page).objects.size)
                            assertTrue(reader.ink.undo())
                            while (reader.ink.busy || model.cloud != "云端已同步") delay(10)
                            assertEquals(2, reader.document!!.sheets.size)
                            assertEquals(1, reader.ink.page(page).objects.count { it.visible.isNotEmpty() })
                        }
                    } finally { model.shutdown().join() }
                }
            }
        } finally { context.deleteDatabase(a) }
    }

    @Test fun offlineBodiesAndRemoteTransactionRollback() = runBlocking {
        Server().use { mergeBodies(it) }
    }

    private suspend fun mergeBodies(api: ReplicaApi) {
        try {
            val first = NoteLibrary(context, a).use { creator ->
                val id = creator.create("共同书写").docId
                creator.synchronize(api)
                val stroke = creator.editBody(id) { note ->
                    note.appendStroke(note.pageLayout().single().unitId, Stroke(listOf(InkPoint(.2f, .3f, .8f))))
                }
                id to stroke
            }
            val id = first.first
            val second = NoteLibrary(context, b).use { device ->
                device.synchronize(api)
                device.ensureCached(id, api)
                val stroke = device.editBody(id) { note ->
                    val page = note.pageLayout().single().unitId
                    val ink = note.appendStroke(page, Stroke(listOf(InkPoint(.7f, .5f, .9f))))
                    note.addBlankPage()
                    note.editMarkdown(note.version(), """{"op":"insert","after":"$page","text":"另一端的原稿"}""")
                    ink
                }
                device.synchronize(api)
                stroke
            }
            NoteLibrary(context, a).use { device ->
                val lost = object : ReplicaApi by api {
                    override suspend fun push(path: String, bytes: ByteArray, version: ByteArray): ByteArray {
                        api.push(path, bytes, version)
                        throw IOException("lost response")
                    }
                }
                try { device.synchronize(lost); fail() } catch (_: IOException) { }
                SQLiteDatabase.openDatabase(context.getDatabasePath(a).path, null, SQLiteDatabase.OPEN_READWRITE).use { sql ->
                    sql.execSQL("CREATE TRIGGER fail BEFORE UPDATE OF version ON writers BEGIN SELECT RAISE(ABORT, 'remote'); END")
                    try { device.synchronize(api); fail() } catch (_: android.database.sqlite.SQLiteException) { }
                    sql.execSQL("DROP TRIGGER fail")
                }
                assertEquals(1, device.list().single().pages)
                device.editBody(id) { assertEquals(first.second, it.view().pages.single().strokes.single().objectId) }
            }
            for (name in listOf(a, b)) NoteLibrary(context, name).use { device ->
                device.synchronize(api)
                device.synchronize(api)
                assertEquals(2, device.list().single().pages)
                device.editBody(id) { note ->
                    val strokes = note.view().pages.flatMap { it.strokes }.map { it.objectId }
                    assertEquals(2, strokes.size)
                    assertEquals(setOf(first.second, second), strokes.toSet())
                    assertTrue(note.markdown().contains("另一端的原稿"))
                }
            }
        } finally {
            context.deleteDatabase(a)
            context.deleteDatabase(b)
        }
    }

    @Test fun reopeningCollectsUnusedFilesBeforeTheFirstImport() = runBlocking {
        val user = UUID.randomUUID()
        val root = File(context.filesDir, "accounts/$user")
        val name = "account-$user.db"
        try {
            val key = "ab".repeat(32)
            val original = context.assets.open("reader.pdf").use { it.readBytes() }
            val hash = original.inputStream().use { app.nainote.data.pdf.fingerprint(it) }
            NoteDatabase.acquire(context, name, root).use {
                it.db.openHelper.writableDatabase.execSQL("INSERT INTO asset_uploads VALUES (?,0,NULL),(?,0,NULL)", arrayOf(key, hash))
            }
            val files = listOf(key, "$key.pdf", "$key.100.part").map { File(root, it) }
            files.forEach { it.writeText("orphan") }
            val sample = File(root, "cd".repeat(32) + ".pdf").apply { writeBytes(original) }
            // A superseded layout has the same digest as the incoming course.
            sample.copyTo(File(root, "$hash.pdf"))
            NoteLibrary(context, user).use { library ->
                val imported = library.importPdf(Uri.fromFile(sample))
                assertArrayEquals(original, library.verifyPdf(imported.docId).readBytes())
            }
            assertTrue(files.none { it.exists() })
            assertArrayEquals(original, sample.readBytes())
        } finally {
            context.deleteDatabase(name)
            root.deleteRecursively()
        }
    }

    @Test fun offlineDiscardHidesTheOldDirectoryUntilItCatchesUp() = runBlocking {
        try {
            Server().use { server ->
                val deleted = object : ReplicaApi by server {
                    override suspend fun noteVersion(id: String): ByteArray = throw DocPurged(server.noteVersion(id))
                    override suspend fun snapshot(id: String): ByteArray = throw DocPurged(server.noteVersion(id))
                }
                val id = NoteLibrary(context, a).use { device ->
                    val id = device.create("习题").docId
                    device.synchronize(server)
                    val open = device.open(id) { false }
                    try {
                        device.synchronize(deleted)
                        assertTrue(device.list().single().recovery)
                    } finally { open.release() }
                    device.discardRecovery(id)
                    assertTrue(device.list().isEmpty())
                    assertTrue(runCatching { device.pendingAssets(id) }.isFailure)
                    id
                }
                // A fresh device can also get a 410 on its first snapshot download.
                NoteLibrary(context, b).use { other ->
                    other.synchronize(server)
                    assertFalse(other.list().single().cached)
                    assertTrue(runCatching { other.ensureCached(id, deleted) }.exceptionOrNull() is DocPurged)
                    assertTrue(other.list().isEmpty())
                }
                for (name in listOf(a, b)) NoteLibrary(context, name).use { device ->
                    assertTrue(device.list().isEmpty())
                    device.synchronize(object : ReplicaApi by server {
                        override suspend fun noteVersion(id: String): ByteArray = error("No body left to verify")
                    })
                    assertTrue(device.list().isEmpty())
                    assertTrue(runCatching { device.discardRecovery(id) }.isFailure)
                }
            }
        } finally { context.deleteDatabase(a); context.deleteDatabase(b) }
    }

    @Test fun openingEditorConsumesARecoveryRefreshEvenIfTheDirectoryNeverChanges() = runBlocking {
        try {
            Server().use { server ->
                val library = NoteLibrary(context, a)
                val entry = library.create("正在打开")
                library.synchronize(server)
                val deleted = object : ReplicaApi by server {
                    override suspend fun noteVersion(id: String): ByteArray = throw DocPurged(server.noteVersion(id))
                }
                // Hold the previous writer until sync has delivered its only refresh during open.
                val waiting = CompletableDeferred<Unit>()
                val previous = library.open(entry.docId) { waiting.complete(Unit); true }
                withContext(Dispatchers.Main) {
                    val model = LibraryModel(library)
                    try {
                        withTimeout(10000) {
                            while (model.busy) delay(10)
                            model.attach { deleted }
                            model.open(entry)
                            waiting.await()
                            model.sync()
                            while (model.syncStatus != "刷新目录") delay(10)
                            assertTrue(model.busy)
                            previous.release()
                            while (model.busy) delay(10)
                            assertTrue(model.entries.single().recovery)
                            assertTrue(model.recovering)
                        }
                    } finally {
                        previous.release()
                        model.shutdown().join()
                    }
                }
            }
        } finally { context.deleteDatabase(a) }
    }

    @Test fun purgePreviewWaitsForSyncAndSkipsUnrelatedFinalVersions() = runBlocking {
        try {
            Server().use { server ->
                NoteLibrary(context, a).use { library ->
                    val old = library.create("已删除").docId
                    val target = library.create("待确认").docId
                    library.trash(target, true)
                    library.synchronize(server)
                    // A body request can return 410 before the directory has the tombstone.
                    val entered = CompletableDeferred<Unit>()
                    val resume = CompletableDeferred<Unit>()
                    val deleted = object : ReplicaApi by server {
                        override suspend fun noteVersion(id: String): ByteArray {
                            if (id != old) return server.noteVersion(id)
                            entered.complete(Unit)
                            resume.await()
                            throw DocPurged(server.noteVersion(id))
                        }
                    }
                    val syncing = async { library.synchronize(deleted) }
                    withTimeout(10000) { entered.await() }
                    val unavailable = object : ReplicaApi by server {
                        override suspend fun noteVersion(id: String): ByteArray {
                            if (id == old) throw IOException("finalVersion unavailable")
                            return server.noteVersion(id)
                        }
                    }
                    withContext(Dispatchers.IO) {
                        // Start on the library's dispatcher so the first suspension is the shared lock.
                        val preview = async(start = CoroutineStart.UNDISPATCHED) {
                            library.preparePurge(unavailable, target)
                        }
                        try { assertFalse(preview.isCompleted) } finally { resume.complete(Unit) }
                        syncing.await()
                        assertEquals(listOf("笔记 · 待确认"), preview.await().rows)
                    }
                    assertTrue(runCatching { library.synchronize(unavailable) }.exceptionOrNull() is IOException)
                    assertEquals(listOf("笔记 · 待确认"), library.preparePurge(unavailable, target).rows)
                }
            }
        } finally { context.deleteDatabase(a) }
    }

    @Test fun purgeRecoversClosedOfflineEditsAndAnUnsentOriginalAfterRestart() = runBlocking {
        val origin = InstrumentationRegistry.getArguments().getString("syncOrigin")
        assumeTrue(origin != null)
        val user = UUID.randomUUID()
        val pdf = File.createTempFile("local-only", ".pdf", context.cacheDir)
        try {
            context.assets.open("reader.pdf").use { input -> pdf.outputStream().use { input.copyTo(it) } }
            AccountApi(checkNotNull(origin)).use { api ->
                val grant = api.login("${UUID.randomUUID()}@example.org", "test password", true).grant
                val remote = api.replicas(grant) { _, _ -> null }
                val ids = NoteLibrary(context, user).use { device ->
                    val folder = device.createFolder(null, "课程")
                    val clean = device.create("已同步", 1, folder).docId
                    val edited = device.create("离线编辑", 1, folder).docId
                    val course = device.importPdf(Uri.fromFile(pdf), folder).docId
                    device.synchronize(remote)
                    NoteLibrary(context, b).use { other ->
                        other.synchronize(remote)
                        other.trash(folder, true)
                        val stale = other.preparePurge(remote, folder)
                        assertEquals(4, stale.rows.size)
                        assertTrue(stale.rows.contains("笔记 · 课程 / 离线编辑"))
                        other.trash(edited, false)
                        other.synchronize(remote)
                        assertFalse(remote.purge(stale.body))
                        other.trash(folder, false)
                        other.move(edited, folder)
                        other.trash(folder, true)
                        val confirmed = other.preparePurge(remote, folder)
                        device.editBody(edited) { it.addBlankPage() }
                        assertTrue(remote.purge(confirmed.body))
                        assertTrue(remote.purge(confirmed.body))
                        other.synchronize(remote)
                        assertTrue(other.list().isEmpty())
                    }
                    val unavailable = object : ReplicaApi by remote {
                        override suspend fun noteVersion(id: String): ByteArray = throw IOException("offline")
                    }
                    assertTrue(runCatching { device.synchronize(unavailable) }.exceptionOrNull() is IOException)
                    assertArrayEquals(pdf.readBytes(), device.verifyPdf(course).readBytes())
                    Triple(clean, edited, course)
                }
                val (clean, edited, course) = ids
                val saved = NoteLibrary(context, user).use { device ->
                    device.synchronize(remote, targets = emptySet())
                    val copies = device.list()
                    assertEquals(setOf(edited, course), copies.map { it.docId }.toSet())
                    assertTrue(copies.all { it.recovery })
                    assertTrue(runCatching { device.pendingAssets(clean) }.isFailure)
                    assertEquals(1, device.pendingAssets(course).size)
                    device.editBody(edited) { assertEquals(2, it.pageLayout().size) }
                    val copy = device.saveRecovery(course)
                    assertNotEquals(course, copy.docId)
                    device.discardRecovery(course)
                    device.synchronize(remote)
                    copy.docId
                }
                NoteLibrary(context, user).use { device ->
                    assertArrayEquals(pdf.readBytes(), device.verifyPdf(saved).readBytes())
                    val copy = device.saveRecovery(edited)
                    assertEquals(2, copy.pages)
                    assertNotEquals(edited, copy.docId)
                    device.discardRecovery(edited)
                    assertTrue(device.list().none { it.recovery })
                }
                NoteLibrary(context, b).use { other ->
                    other.synchronize(remote)
                    assertEquals(saved, other.list().single().docId)
                }
            }
        } finally {
            context.deleteDatabase("account-$user.db")
            context.deleteDatabase(b)
            File(context.filesDir, "accounts/$user").deleteRecursively()
            pdf.delete()
        }
    }

    @Test fun realOriginalTransfer() = runBlocking {
        val origin = InstrumentationRegistry.getArguments().getString("syncOrigin")
        assumeTrue(origin != null)
        val source = UUID.randomUUID()
        val target = UUID.randomUUID()
        val pdf = File.createTempFile("asset", ".pdf", context.cacheDir)
        try {
            context.assets.open("reader.pdf").use { input -> pdf.outputStream().use { input.copyTo(it) } }
            AccountApi(checkNotNull(origin)).use { api ->
                val grant = api.login("${UUID.randomUUID()}@example.org", "test password", true).grant
                val remote = api.replicas(grant) { _, _ -> null }
                val id = NoteLibrary(context, source).use { creator ->
                    val id = creator.importPdf(Uri.fromFile(pdf)).docId
                    creator.synchronize(remote)
                    val key = creator.pendingAssets(id).single()
                    val local = creator.verifyPdf(id)
                    local.writeBytes(pdf.readBytes().copyOf(pdf.length().toInt() - 100))
                    assertFalse(creator.syncAssets(remote, id, AssetMode.BACKGROUND) { _, _ -> fail() })
                    assertEquals(0L, remote.quota().reserved)
                    local.writeBytes(pdf.readBytes())
                    var session: String? = null
                    assertEquals(UploadResult.STOPPED, remote.upload(key, pdf, null, { false }) { session = it })
                    assertEquals(0L, remote.quota().reserved)
                    assertEquals(UploadResult.STOPPED, remote.upload(key, pdf, null, { session == null }) { session = it })
                    assertNotNull(session)
                    assertEquals(id, creator.requiredBy(key, null))
                    assertEquals(listOf(key), creator.pendingAssets(id))
                    kotlinx.coroutines.withTimeout(20000) {
                        while (!creator.syncAssets(remote, id, AssetMode.BACKGROUND) { _, _ -> fail() }) kotlinx.coroutines.delay(350)
                    }
                    assertTrue(creator.pendingAssets(id).isEmpty())
                    creator.importPdf(Uri.fromFile(pdf))
                    assertEquals(0, creator.clearAssets(remote, id))
                    assertEquals(pdf.length(), creator.verifyPdf(id).length())
                    id
                }
                NoteLibrary(context, target).use { reader ->
                    reader.synchronize(remote)
                    reader.ensureCached(id, remote)
                    assertTrue(reader.syncAssets(remote, id, AssetMode.BACKGROUND) { _, _ -> fail() })
                    val hash = pdf.inputStream().use { app.nainote.data.pdf.fingerprint(it) }
                    val temp = File(context.filesDir, "accounts/$target/$hash.${pdf.length()}.part")
                    temp.writeBytes(pdf.readBytes().copyOf(300))
                    assertTrue(reader.syncAssets(remote, id, AssetMode.OPEN) { key, _ -> assertEquals(hash, key) })
                    assertFalse(temp.exists())
                    reader.verifyPdf(id).writeBytes(byteArrayOf(1, 2, 3))
                    assertTrue(reader.syncAssets(remote, id, AssetMode.MANUAL) { key, _ -> assertEquals(hash, key) })
                    assertArrayEquals(pdf.readBytes(), reader.verifyPdf(id).readBytes())
                    assertTrue(remote.quota().used >= pdf.length())
                    assertTrue(remote.unused().isEmpty())
                    assertFalse(remote.releaseAssets(releaseBody(listOf(Unused(hash, pdf.length(), emptyList())))))
                    val lease = reader.open(id) { false }
                    try { assertTrue(runCatching { reader.clearAssets(remote, id) }.exceptionOrNull() is IllegalStateException) }
                    finally { lease.release() }
                    assertEquals(1, reader.clearAssets(remote, id))
                    assertTrue(runCatching { reader.verifyPdf(id) }.isFailure)
                    assertTrue(reader.syncAssets(remote, id, AssetMode.OPEN) { key, _ -> assertEquals(hash, key) })
                    assertEquals(pdf.length(), reader.verifyPdf(id).length())
                    NoteDatabase.acquire(context, "account-$target.db", File(context.filesDir, "accounts/$target")).use {
                        it.db.openHelper.writableDatabase.execSQL("UPDATE assets SET length=0, pageCount=0")
                    }
                    assertTrue(reader.syncAssets(remote, id, AssetMode.OPEN) { key, _ -> assertEquals(hash, key) })
                    assertEquals(pdf.length(), reader.verifyPdf(id).length())
                }
            }
        } finally {
            pdf.delete()
            for (user in listOf(source, target)) {
                context.deleteDatabase("account-$user.db")
                File(context.filesDir, "accounts/$user").deleteRecursively()
            }
        }
    }

    @Test fun realServer() = runBlocking {
        val origin = InstrumentationRegistry.getArguments().getString("syncOrigin")
        assumeTrue(origin != null)
        AccountApi(checkNotNull(origin)).use { api ->
            val grant = api.login("${UUID.randomUUID()}@example.org", "test password", true).grant
            exercise(api.replicas(grant) { _, _ -> null })
            val another = api.login("${UUID.randomUUID()}@example.org", "test password", true).grant
            mergeBodies(api.replicas(another) { _, _ -> null })
        }
    }

    private suspend fun exercise(api: ReplicaApi) {
        var stage = 0
        val flaky = object : ReplicaApi by api {
            override suspend fun push(path: String, bytes: ByteArray, version: ByteArray): ByteArray {
                if (path == "workspace") return api.push(path, bytes, version)
                if (stage == 0) throw IOException("offline")
                val committed = api.push(path, bytes, version)
                if (stage == 1) throw IOException("lost acknowledgement")
                return committed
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
