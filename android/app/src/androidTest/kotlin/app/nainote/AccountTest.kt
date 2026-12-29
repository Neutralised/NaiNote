package app.nainote

import android.app.Application
import android.net.Uri
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.data.account.AccountApi
import app.nainote.data.account.AccountStore
import app.nainote.data.account.Grant
import app.nainote.data.account.Profile
import app.nainote.data.local.NoteDatabase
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

    @Test fun readersOfTheSameDatabaseShareItUntilTheLastOwnerCloses() {
        val name = "test-${user()}.db"
        try {
            val db = NoteDatabase.acquire(app, name).use { first ->
                first.db.openHelper.writableDatabase
                NoteDatabase.acquire(app, name).use { second -> assertSame(first.db, second.db) }
                assertTrue(first.db.isOpen)
                first.db
            }
            assertFalse(db.isOpen)
        } finally { app.deleteDatabase(name) }
    }

    private fun ServerSocket.respond(action: String, expected: String, reply: String? = null) {
        soTimeout = 15000
        while (true) accept().use { socket ->
            socket.soTimeout = 10000
            val reader = socket.getInputStream().bufferedReader()
            // A workspace switch may cancel a background pull before it sends any headers.
            val request = reader.readLine() ?: return@use
            if (request.startsWith("GET /api/v1/workspace/") || request.startsWith("GET /ws/v1 ")) return@use
            assertTrue(request.startsWith("POST /api/v1/auth/$action "))
            val headers = generateSequence { reader.readLine() }.takeWhile { it.isNotEmpty() }.toList()
            val size = headers.first { it.startsWith("content-length:", true) }.substringAfter(':').trim().toInt()
            val body = CharArray(size) { reader.read().toChar() }.concatToString()
            assertTrue(body.contains(expected))
            val status = when {
                reply == null -> "401 Unauthorized"
                action == "register" -> "201 Created"
                else -> "200 OK"
            }
            socket.getOutputStream().write(("HTTP/1.1 $status\r\nContent-Length: ${reply.orEmpty().length}\r\n" +
                "Connection: close\r\n\r\n${reply.orEmpty()}").toByteArray())
            return
        }
    }

    @Test fun rejectedReplicaRenewsOnceThenSuspendsOnAnotherRejection() = runBlocking {
        val a = Profile(user(), "a@example.com")
        val server = ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        val api = AccountApi("http://127.0.0.1:${server.localPort}")
        val accounts = AccountStore(app, api.origin)
        fun rejectSnapshot(token: String) {
            server.soTimeout = 10000
            while (true) server.accept().use { socket ->
                socket.soTimeout = 10000
                val reader = socket.getInputStream().bufferedReader()
                val request = reader.readLine() ?: return@use
                if (request.startsWith("GET /ws/v1 ")) return@use
                assertTrue(request.startsWith("GET /api/v1/workspace/snapshot "))
                val headers = generateSequence { reader.readLine() }.takeWhile { it.isNotEmpty() }.toList()
                assertTrue(headers.any { it.equals("Authorization: Bearer $token", true) })
                socket.getOutputStream().write("HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".toByteArray())
                return
            }
        }
        try {
            accounts.select(a, "test-refresh")
            val responses = async(Dispatchers.IO) {
                rejectSnapshot("first")
                server.respond("refresh", "test-refresh", """{"userId":"${a.id}","accessToken":"second","expiresAt":4102444800000}""")
                rejectSnapshot("second")
            }
            withContext(Dispatchers.Main) {
                val session = Workspace(app, a, accounts, api, Grant(a.id, "first", 4102444800000))
                try {
                    withTimeout(10000) { while (session.library.syncStatus != "目录同步已暂停") delay(10) }
                    assertEquals("会话已失效，请重新登录", session.status)
                    assertNull(session.accessToken)
                } finally { session.close().join() }
            }
            responses.await()
        } finally {
            api.close()
            server.close()
            accounts.logout(a.id)
            remove(a.id)
        }
    }

    @Test fun expiredLoginAndRegistrationKeepTheSelectedAccountAndItsCredentials() = runBlocking {
        val a = Profile(user(), "a@example.com")
        val b = Profile(user(), "b@example.com")
        val server = ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        val api = AccountApi("http://127.0.0.1:${server.localPort}")
        val accounts = AccountStore(app, api.origin)
        fun expired(profile: Profile) = """{"userId":"${profile.id}","accessToken":"expired","expiresAt":1,"refreshToken":"new-secret"}"""
        try {
            accounts.select(a, "original-secret")
            val replies = async(Dispatchers.IO) {
                server.respond("refresh", "original-secret")
                server.respond("login", a.email, expired(a))
                server.respond("register", b.email, expired(b))
            }
            withContext(Dispatchers.Main) {
                val owner = ViewModelStore()
                val factory = viewModelFactory { initializer { AccountModel(app, api) } }
                val model = ViewModelProvider(owner, factory)[AccountModel::class.java]
                try {
                    val original = model.active
                    withTimeout(10000) {
                        while (original.library.busy || !original.status.contains("重新登录")) delay(10)
                    }
                    for (profile in listOf(a, b)) {
                        model.login(profile.email, "password", register = profile == b)
                        withTimeout(10000) { while (model.busy) delay(10) }
                        assertEquals("访问令牌已过期，请检查系统时间", model.error)
                        assertSame(original, model.active)
                    }
                } finally {
                    owner.clear()
                    model.active.close().join()
                }
            }
            replies.await()
            assertEquals(a, accounts.selected)
            assertEquals("original-secret", accounts.secret(a.id))
            assertNull(accounts.secret(b.id))
        } finally {
            server.close()
            accounts.logout(a.id)
            accounts.logout(b.id)
            remove(a.id)
            remove(b.id)
        }
    }

    @Test fun reauthenticationAndRapidSwitchesPreserveEachLibraryAndRejectOldActions() = runBlocking {
        val a = Profile(user(), "a@example.com")
        val b = Profile(user(), "b@example.com")
        val server = ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        val api = AccountApi("http://127.0.0.1:${server.localPort}")
        val accounts = AccountStore(app, api.origin)
        fun grant(profile: Profile) = """{"userId":"${profile.id}","accessToken":"access","expiresAt":4102444800000,"refreshToken":"new-secret"}"""
        try {
            accounts.select(b, "b-secret")
            accounts.select(a, "expired-secret")
            NoteLibrary(app, a.id).use { it.create("A offline") }
            NoteLibrary(app, b.id).use { it.create("B offline") }
            val replies = async(Dispatchers.IO) {
                server.respond("refresh", "expired-secret")
                server.respond("login", a.email, grant(a))
                server.respond("refresh", "b-secret", grant(b))
                server.respond("refresh", "new-secret", grant(a))
            }
            withContext(Dispatchers.Main) {
                val owner = ViewModelStore()
                val factory = viewModelFactory { initializer { AccountModel(app, api) } }
                val model = ViewModelProvider(owner, factory)[AccountModel::class.java]
                suspend fun ready(label: String, status: String = "已登录") = withTimeout(10000) {
                    while (model.busy || model.active.library.busy || model.active.status != status) delay(10)
                    assertNull(model.error)
                    assertEquals(listOf(label), model.active.library.entries.map { it.name })
                }
                try {
                    ready("A offline", "会话已失效，请重新登录")
                    val stale = model.active.library
                    model.login(a.email, "password", false)
                    ready("A offline")
                    model.open(b)
                    ready("B offline")
                    stale.rename(stale.entries.single().docId, "late edit")
                    model.open(a)
                    ready("A offline")
                    assertEquals(a, model.active.profile)
                } finally {
                    owner.clear()
                    model.active.close().join()
                }
            }
            replies.await()
        } finally {
            server.close()
            accounts.logout(a.id)
            accounts.logout(b.id)
            remove(a.id)
            remove(b.id)
        }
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
                server.respond("refresh", "first-secret", """{"userId":"${b.id}","accessToken":"wrong","expiresAt":4102444800000}""")
            }
            withContext(Dispatchers.Main) {
                val session = Workspace(app, a, reopened, api)
                try {
                    withTimeout(15000) { while (session.library.busy || !session.status.contains("重新登录")) delay(20) }
                    assertNull(session.accessToken)
                    assertEquals(a, session.profile)
                } finally { session.close().join() }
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
