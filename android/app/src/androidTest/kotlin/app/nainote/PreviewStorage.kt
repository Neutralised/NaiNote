package app.nainote

import app.nainote.data.local.NoteDatabase
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeout
import org.junit.rules.ExternalResource

/** Keep Activity recreations in one test on the same database, away from user notes. */
class PreviewStorage : ExternalResource() {
    private val previous = PreviewInk.databaseName
    val name = "test-${System.nanoTime()}.db"
    val context = InstrumentationRegistry.getInstrumentation().targetContext

    override fun before() { PreviewInk.databaseName = name }

    override fun after() {
        PreviewInk.databaseName = previous
        runBlocking {
            withTimeout(10000) {
                for (lock in PreviewInk.locks.values) lock.withLock { /* wait for the last commit */ }
            }
        }
        NoteDatabase.release(context, name)
        context.deleteDatabase(name)
    }
}
