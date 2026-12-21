package app.nainote.data.core

import app.nainote.core.CoreException
import app.nainote.core.InkDelta
import app.nainote.core.NoteSession
import android.database.sqlite.SQLiteException
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.nainote.data.local.LocalNote
import app.nainote.feature.ink.InkChange
import app.nainote.feature.ink.InkSession
import app.nainote.feature.reader.MarkdownSection
import app.nainote.feature.reader.NoteView
import app.nainote.feature.reader.Page
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withContext

/** One FIFO per open PDF. No native calls or document copies on the input thread. */
internal class ReaderSession {
    private sealed interface Command {
        class Edit(val change: InkChange, val accept: (InkDelta) -> Unit) : Command
        class Snapshot(val result: CompletableDeferred<ByteArray>) : Command
    }

    private val commands = Channel<Command>(Channel.UNLIMITED, onUndeliveredElement = {
        if (it is Command.Snapshot) it.result.cancel()
    })
    private val retry = Channel<Unit>(Channel.CONFLATED)
    private var opened = false
    var saveError by mutableStateOf<SQLiteException?>(null)
        private set

    fun retrySave() {
        if (saveError != null && retry.trySend(Unit).isSuccess) saveError = null
    }

    // Drain accepted pen-up events on normal close. Never retain a failed worker waiting for UI.
    fun close() {
        commands.close()
        retry.close()
    }

    val ink = InkSession { change, accept ->
        val result = commands.trySend(Command.Edit(change, accept))
        // Detaching a view can cancel a preview after its native session has closed.
        if (change != InkChange.Cancel || !result.isClosed) result.getOrThrow()
    }

    /** Main-thread barrier for PDF and ink only. Markdown is a separate fixture overlay. */
    fun pdfSnapshot(): Deferred<ByteArray> {
        check(opened && saveError == null) { "PDF session is not ready" }
        check(!ink.editing) { "Unfinished ink gesture" }
        val result = CompletableDeferred<ByteArray>()
        commands.trySend(Command.Snapshot(result)).getOrThrow()
        return result
    }

    suspend fun run(local: LocalNote, template: NoteView, ready: (NoteView) -> Unit) = withContext(Dispatchers.IO) {
        try {
            local.open { importPages(template) }.use { core ->
                val projection = core.project(template)
                withContext(Dispatchers.Main) {
                    opened = true
                    ready(projection)
                }
                for (command in commands) when (command) {
                    is Command.Edit -> {
                        val change = command.change
                        val delta = core.execute(change)
                        if (change != InkChange.Cancel && (change !is InkChange.Erase || change.finish)) {
                            val commit = local.prepare(core)
                            if (commit != null && !save(commit)) return@withContext
                        }
                        withContext(Dispatchers.Main) {
                            ink.paused = false
                            command.accept(delta)
                        }
                    }
                    is Command.Snapshot -> try {
                        command.result.complete(core.snapshot())
                    } catch (error: CoreException) {
                        command.result.completeExceptionally(error)
                    } finally {
                        if (!command.result.isCompleted) command.result.cancel()
                    }
                }
            }
        } finally {
            commands.cancel()
        }
    }

    private suspend fun save(commit: () -> Unit): Boolean {
        while (true) {
            try {
                commit()
                return true
            } catch (error: SQLiteException) {
                withContext(Dispatchers.Main) {
                    ink.paused = true
                    saveError = error
                }
                if (retry.receiveCatching().isClosed) return false
            }
        }
    }

    // Build the cache off-thread, before the UI can access any of its pages.
    private fun NoteSession.project(template: NoteView): NoteView {
        val pages = view().pages
        check(pages.size == template.pages.size) { "本地页数与样本不符" }
        val sheets = pages.iterator()
        return NoteView(template.visible.map { unit ->
            when (unit) {
                is MarkdownSection -> unit
                is Page -> {
                    val sheet = sheets.next()
                    check(sheet.paper == unit.source.toPaper() && sheet.extraRotation == unit.extraRotation) {
                        "本地页面与样本不符"
                    }
                    val page = ink.page(sheet.unitId)
                    for (stroke in sheet.strokes) page.add(stroke.toStroke())
                    unit.copy(unitId = sheet.unitId)
                }
            }
        })
    }
}

private fun NoteSession.importPages(template: NoteView) {
    for (page in template.pages) {
        val id = addPage(page.source.toPaper())
        if (page.extraRotation != 0) setRotation(id, page.extraRotation)
    }
}
