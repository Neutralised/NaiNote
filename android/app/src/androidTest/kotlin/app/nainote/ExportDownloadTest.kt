package app.nainote

import android.net.Uri
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.core.encodeVersionJson
import app.nainote.data.account.*
import app.nainote.data.local.ExportRecord
import app.nainote.data.local.NoteLibrary
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.security.MessageDigest
import java.util.UUID
import kotlinx.coroutines.*
import kotlinx.coroutines.sync.Mutex
import org.junit.Assert.*
import org.junit.Test

class ExportDownloadTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private fun ServerSocket.respond(path: String, body: String, code: Int = 200, range: String? = null, post: String? = null) {
        soTimeout = 10000
        accept().use { socket ->
            socket.soTimeout = 10000
            val reader = socket.getInputStream().bufferedReader()
            val method = if (post == null) "GET" else "POST"
            assertEquals("$method $path HTTP/1.1", reader.readLine())
            val headers = generateSequence { reader.readLine() }.takeWhile { it.isNotEmpty() }.map { it.lowercase() }.toList()
            assertEquals(path.startsWith("/api/"), headers.any { it.startsWith("authorization:") })
            if (post != null) {
                assertTrue(headers.any { it.startsWith("content-type: application/json") })
                assertEquals(post, CharArray(post.length) { reader.read().toChar() }.concatToString())
            }
            if (range != null) assertTrue("range: bytes=4-" in headers)
            val extra = if (code == 206) "Content-Range: $range\r\n" else ""
            socket.getOutputStream().write(("HTTP/1.1 $code Result\r\nContent-Length: ${body.length}\r\n" +
                "${extra}Connection: close\r\n\r\n$body").toByteArray())
        }
    }

    @Test fun purgeDuringExportEndsThePendingRequest() = runBlocking {
        val name = "purged-${UUID.randomUUID()}.db"
        try {
            NoteLibrary(context, name).use { library ->
                ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { server ->
                    AccountApi("http://127.0.0.1:${server.localPort}").use { account ->
                        val note = library.create("课堂")
                        val version = library.exportHead(note.docId, false).version
                        val row = ExportRecord(UUID.randomUUID().toString(), note.docId, note.name,
                            "pdf", System.currentTimeMillis(), version)
                        library.replaceExport(null, row)
                        val api = account.replicas(Grant(UUID.randomUUID(), "token", 4102444800000)) { _, _ -> null }
                        val tasks = CloudExports(library, { api }, Mutex(), Mutex()) {}
                        val worker = async(Dispatchers.IO) {
                            val body = """{"requestId":"${row.id}","format":"pdf","version":${encodeVersionJson(version)}}"""
                            server.respond("/api/v1/docs/${note.docId}/exports",
                                """{"code":"DOC_PURGED","finalVersion":${encodeVersionJson(version)}}""", 410, post = body)
                        }
                        try { tasks.submit(row); fail() } catch (e: SyncError) {
                            assertEquals("笔记已彻底删除或不可用", e.message)
                        }
                        worker.await()
                        assertTrue(tasks.list().isEmpty())
                    }
                }
            }
        } finally { context.deleteDatabase(name) }
    }

    @Test fun expiredExportIsNotReplayedAfterGrantRenewal() = runBlocking {
        val user = UUID.randomUUID()
        try {
            NoteLibrary(context, user).use { library ->
                ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { server ->
                    AccountApi("http://127.0.0.1:${server.localPort}").use { account ->
                        val note = library.create("课堂")
                        val version = library.exportHead(note.docId, false).version
                        val request = UUID.randomUUID().toString()
                        val body = """{"requestId":"$request","format":"pdf","version":${encodeVersionJson(version)}}"""
                        val path = "/api/v1/docs/${note.docId}/exports"
                        val sentAt = System.currentTimeMillis()
                        val cutoff = sentAt + 30L * 86400000
                        val row = ExportRecord(request, note.docId, note.name, "pdf", sentAt, version)
                        library.replaceExport(null, row)
                        var now = cutoff - 1
                        val api = account.replicas(Grant(user, "first", 4102444800000)) { _, _ ->
                            now = cutoff
                            Grant(user, "second", 4102444800000)
                        }
                        val tasks = CloudExports(library, { api }, Mutex(), Mutex(), now = { now }) {}
                        val worker = async(Dispatchers.IO) {
                            server.respond(path, "", 401, post = body)
                            server.close() // Any retry would fail with a connection error.
                        }
                        try { tasks.submit(row); fail() } catch (e: SyncError) {
                            assertEquals("已超出原请求的确认期限，请重新导出", e.message)
                        }
                        worker.await()
                        assertEquals(cutoff, now)
                        assertEquals(request, tasks.list().single().id)
                    }
                }
            }
        } finally {
            context.deleteDatabase("account-$user.db")
            File(context.filesDir, "accounts/$user").deleteRecursively()
        }
    }

    @Test fun bothFormatsResumeExpiredLinksAndRecheckAvailabilityBeforeDelivery() = runBlocking {
        val user = UUID.randomUUID()
        val output = File(context.cacheDir, "export-$user")
        try {
            ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { server ->
                val origin = "http://127.0.0.1:${server.localPort}"
                AccountApi(origin).use { account ->
                    val api = account.replicas(Grant(user, "token", 4102444800000)) { _, _ -> null }
                    for (format in ExportFormat.entries) {
                        val bytes = if (format == ExportFormat.PDF) "%PDF-content" else "PK-sample"
                        val hash = MessageDigest.getInstance("SHA-256").digest(bytes.toByteArray()).toHexString()
                        val job = ExportRecord("01946770-c000-7000-8000-00000000000${format.ordinal}", "doc", "title", format.wire, 1)
                        val post = """{"requestId":"request","format":"${format.wire}","version":{"42":"11"}}"""
                        val path = "/api/v1/exports/${job.id}"
                        val meta = """"hash":"$hash","size":${bytes.length},"mediaType":"${format.media}","expiresAt":4102444800000"""
                        val status = """{"jobId":"${job.id}","status":"completed","format":"${format.wire}",$meta}"""
                        val worker = async(Dispatchers.IO) {
                            server.respond("/api/v1/docs/doc/exports", """{"jobId":"${job.id}"}""", 202, post = post)
                            server.respond(path, """{"jobId":"${job.id}","status":"queued","format":"${format.wire}"}""")
                            server.respond(path, status)
                            server.respond("$path/file", """{$meta,"url":"$origin/bad"}""")
                            server.respond("/bad", "x".repeat(bytes.length))
                            server.respond(path, status)
                            server.respond("$path/file", """{$meta,"url":"$origin/first"}""")
                            server.respond("/first", bytes.take(4))
                            server.respond(path, status)
                            server.respond("$path/file", """{$meta,"url":"$origin/second"}""")
                            server.respond("/second", "", 403, "expired")
                            server.respond("$path/file", """{$meta,"url":"$origin/third"}""")
                            server.respond("/third", bytes.drop(4), 206, "bytes 4-${bytes.length - 1}/${bytes.length}")
                            server.respond(path, status)
                            server.respond(path, status)
                            server.respond("$path/file", "", 410)
                            for (part in listOf("dismiss", "cancelled")) {
                                server.respond(path, status)
                                server.respond("$path/file", """{$meta,"url":"$origin/$part"}""")
                                server.respond("/$part", bytes)
                            }
                            server.respond(path, """{"jobId":"${job.id}","status":"cancelled","format":"${format.wire}"}""")
                        }
                        assertEquals(job.id, (api.submitExport("doc") { post } as Submission.Accepted).jobId)
                        assertEquals(ExportStatus.Queued, api.exportStatus(job.id, job.format))
                        fun client(library: NoteLibrary) = CloudExports(library, { api }, Mutex(), Mutex()) {}
                        val parts = File(context.filesDir, "accounts/$user/exports")
                        NoteLibrary(context, user).use { library ->
                            library.replaceExport(null, job)
                            try { client(library).download(job); fail() } catch (e: SyncError) { assertEquals("文件校验失败", e.message) }
                            assertTrue(parts.list().orEmpty().isEmpty())
                            try { client(library).download(job); fail() } catch (_: IllegalStateException) { }
                        }
                        NoteLibrary(context, user).use { library ->
                            val exports = client(library)
                            exports.download(job)
                            exports.deliver(job.id, Uri.fromFile(output))
                            assertEquals(bytes, output.readText())
                            try { exports.download(job); fail() } catch (_: ExportUnavailable) { }
                            exports.download(job)
                            exports.deliver(job.id, null)
                            assertTrue(parts.list().orEmpty().isEmpty())
                            assertTrue(output.delete())
                            exports.download(job)
                            try { exports.deliver(job.id, Uri.fromFile(output)); fail() } catch (_: ExportUnavailable) { }
                            assertFalse(output.exists())
                            assertTrue(parts.list().orEmpty().isEmpty())
                        }
                        worker.await()
                    }
                }
            }
        } finally {
            output.delete()
            context.deleteDatabase("account-$user.db")
            File(context.filesDir, "accounts/$user").deleteRecursively()
        }
    }
}
