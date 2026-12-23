package app.nainote.data.core

import app.nainote.core.CoreException
import app.nainote.core.InkDelta
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import android.database.sqlite.SQLiteException
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.nainote.data.local.LocalNote
import app.nainote.feature.ink.InkChange
import app.nainote.feature.ink.InkSession
import app.nainote.feature.reader.BlankPage
import app.nainote.feature.reader.PageSpace
import app.nainote.feature.reader.PdfSource
import app.nainote.feature.reader.ViewBox
import app.nainote.feature.reader.MarkdownSection
import app.nainote.feature.reader.NoteView
import app.nainote.feature.reader.Page
import app.nainote.feature.reader.toPaper
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withContext

/** One FIFO per open note. No native calls or document copies on the input thread. */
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
    val closing get() = ink.closed
    var saveError by mutableStateOf<SQLiteException?>(null)
        private set

    fun retrySave() {
        if (saveError != null && retry.trySend(Unit).isSuccess) saveError = null
    }

    // Drain accepted pen-up events on normal close. Never retain a failed worker waiting for UI.
    fun close() {
        ink.close()
        commands.close()
        retry.close()
    }

    val ink = InkSession { change, accept ->
        // A detached view may deliver a final gesture after the worker stops.
        val result = commands.trySend(Command.Edit(change, accept))
        if (!result.isClosed) result.getOrThrow()
    }

    /** Main-thread barrier for PDF and ink only. Markdown is a separate fixture overlay. */
    fun pdfSnapshot(): Deferred<ByteArray> {
        check(opened && saveError == null) { "PDF session is not ready" }
        check(!ink.editing) { "Unfinished ink gesture" }
        val result = CompletableDeferred<ByteArray>()
        if (commands.trySend(Command.Snapshot(result)).isClosed) result.cancel()
        return result
    }

    suspend fun run(local: LocalNote, template: NoteView? = null, ready: (NoteView) -> Unit) = withContext(Dispatchers.IO) {
        try {
            local.open { importPages(checkNotNull(template) { "本地快照缺失" }) }.use { core ->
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
                            if (!closing) ink.paused = false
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
            ink.close()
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
    private fun NoteSession.project(template: NoteView?): NoteView {
        val sheets = view().pages.filter { !it.creationUndone && it.hiddenBy.isEmpty() }.map { sheet ->
            val page = ink.page(sheet.unitId)
            for (stroke in sheet.strokes) page.add(stroke.toStroke())
            when (val paper = sheet.paper) {
                is Paper.Blank -> BlankPage(sheet.unitId, PageSpace(paper.height.toFloat(), sheet.extraRotation))
                is Paper.Pdf -> {
                    val box = paper.viewBox.map { it.toFloat() }
                    Page(sheet.unitId, PdfSource(paper.hash, paper.pageIndex.toInt(),
                        ViewBox(box[0], box[1], box[2], box[3]), paper.rotation, paper.userUnit.toFloat()),
                        sheet.extraRotation)
                }
            }
        }
        if (template == null) return NoteView(sheets)
        // Debug fixtures interleave read-only Markdown sections with their PDF pages.
        check(sheets.size == template.pages.size) { "本地页数与样本不符" }
        val pages = sheets.iterator()
        return NoteView(template.visible.map { unit ->
            if (unit is MarkdownSection) unit else pages.next().also {
                check(unit is Page && unit.copy(unitId = it.unitId) == it) { "本地页面与样本不符" }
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
