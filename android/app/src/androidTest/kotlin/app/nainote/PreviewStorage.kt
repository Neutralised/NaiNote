package app.nainote

import app.nainote.data.local.NoteDatabase
import app.nainote.data.local.NoteLibrary
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeout
import org.junit.rules.ExternalResource

/** Keep Activity recreations in one test on the same database, away from user notes. */
class PreviewStorage : ExternalResource() {
    private val previous = PreviewInk.databaseName
    private val previousPrefix = PreviewInk.preferencePrefix
    val name = "test-${System.nanoTime()}.db"
    val context = InstrumentationRegistry.getInstrumentation().targetContext

    private val resources = mutableListOf<AutoCloseable>()
    fun library() = NoteLibrary(context, name).also { resources.add(it) }
    internal fun database() = NoteDatabase.acquire(context, name).also { resources.add(it) }.db

    override fun before() {
        PreviewInk.databaseName = name
        PreviewInk.preferencePrefix = name
    }

    override fun after() {
        PreviewInk.databaseName = previous
        PreviewInk.preferencePrefix = previousPrefix
        context.deleteSharedPreferences("${name}ink_presets")
        context.deleteSharedPreferences("${name}ink_palette")
        runBlocking {
            withTimeout(10000) {
                for (lock in PreviewInk.locks.values) lock.withLock { /* wait for the last commit */ }
            }
        }
        resources.forEach { it.close() }
        context.deleteDatabase(name)
    }
}
