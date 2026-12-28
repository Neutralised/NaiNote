package app.nainote

import android.app.Application
import android.net.Uri
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.data.account.AccountApi
import app.nainote.data.account.AccountStore
import app.nainote.data.account.Profile
import app.nainote.data.local.NoteLibrary
import java.io.File
import java.net.ServerSocket
import java.util.UUID
import kotlinx.coroutines.*
import org.junit.Assert.*
import org.junit.Test

class AccountTest {
    private val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as Application
    private fun user() = UUID.fromString(UUID.randomUUID().toString().replaceRange(14, 15, "7"))
    private fun remove(id: UUID) {
        app.deleteDatabase("account-$id.db")
        File(app.filesDir, "accounts/$id").deleteRecursively()
    }

    @Test fun accountsKeepIndependentCopiesEvenWhenThePdfDigestIsIdentical() = runBlocking {
        val a = user()
        val b = user()
        val source = File.createTempFile("account", ".pdf", app.cacheDir)
        try {
            app.assets.open("reader.pdf").use { input -> source.outputStream().use { input.copyTo(it) } }
            val uri = Uri.fromFile(source)
            val (id, file) = NoteLibrary(app, a).use { library ->
                val entry = library.importPdf(uri)
                library.rename(entry.docId, "A 的离线修改")
                entry.docId to library.verifyPdf(entry.docId)
            }
            NoteLibrary(app, b).use { library ->
                assertTrue(library.list().isEmpty())
                assertThrows(IllegalStateException::class.java) { runBlocking { library.verifyPdf(id) } }
                val copy = library.importPdf(uri)
                val other = library.verifyPdf(copy.docId)
                assertNotEquals(file, other)
                assertTrue(other.delete())
            }
            NoteLibrary(app, a).use { library ->
                assertEquals("A 的离线修改", library.list().single().name)
                assertEquals(file, library.verifyPdf(id))
            }
        } finally {
            source.delete()
            remove(a)
            remove(b)
        }
        Unit
    }

    @Test fun cachedCredentialsAreIsolatedAndRenewalCannotChangeTheWorkspaceOwner() = runBlocking {
        val a = Profile(user(), "a@example.com")
        val b = Profile(user(), "b@example.com")
        val server = ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        val api = AccountApi("http://127.0.0.1:${server.localPort}")
        val accounts = AccountStore(app, api.origin)
        try {
            accounts.select(a, "first-secret")
            accounts.select(b, "second-secret")
            accounts.select(a)
            val reopened = AccountStore(app, api.origin)
            assertEquals(a, reopened.selected)
            assertEquals("first-secret", reopened.secret(a.id))
            val response = async(Dispatchers.IO) {
                server.soTimeout = 10000
                server.accept().use { socket ->
                    socket.soTimeout = 10000
                    val reader = socket.getInputStream().bufferedReader()
                    val headers = generateSequence { reader.readLine() }.takeWhile { it.isNotEmpty() }.toList()
                    assertTrue(headers.first().startsWith("POST /api/v1/auth/refresh "))
                    val size = headers.first { it.startsWith("content-length:", true) }.substringAfter(':').trim().toInt()
                    val body = CharArray(size) { reader.read().toChar() }.concatToString()
                    assertTrue(body.contains("first-secret"))
                    val reply = """{"userId":"${b.id}","accessToken":"wrong","expiresAt":4102444800000}"""
                    socket.getOutputStream().write(("HTTP/1.1 200 OK\r\nContent-Length: ${reply.length}\r\n" +
                        "Connection: close\r\n\r\n$reply").toByteArray())
                }
            }
            withContext(Dispatchers.Main) {
                val session = Workspace(app, a, reopened, api)
                try {
                    withTimeout(15000) { while (session.library.busy || !session.status.contains("重新登录")) delay(20) }
                    assertNull(session.accessToken)
                    assertEquals(a, session.profile)
                } finally { session.close() }
            }
            response.await()
            accounts.logout(a.id)
            assertNull(reopened.secret(a.id))
            assertEquals("second-secret", reopened.secret(b.id))
        } finally {
            api.close()
            server.close()
            accounts.logout(a.id)
            accounts.logout(b.id)
            remove(a.id)
        }
    }
}
