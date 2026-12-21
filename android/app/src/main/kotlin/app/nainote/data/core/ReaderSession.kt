package app.nainote.data.core

import app.nainote.core.CoreException
import app.nainote.core.InkDelta
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.feature.ink.InkChange
import app.nainote.feature.ink.InkSession
import app.nainote.feature.reader.MarkdownSection
import app.nainote.feature.reader.NoteView
import app.nainote.feature.reader.Page
import app.nainote.feature.reader.PdfSource
import app.nainote.feature.reader.ViewBox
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
    private var opened = false
    val ink = InkSession { change, accept ->
        val result = commands.trySend(Command.Edit(change, accept))
        // Detaching a view can cancel a preview after its native session has closed.
        if (change != InkChange.Cancel || !result.isClosed) result.getOrThrow()
    }

    /** Main-thread barrier for PDF and ink only. Markdown is a separate fixture overlay. */
    fun pdfSnapshot(): Deferred<ByteArray> {
        check(opened) { "PDF session is not ready" }
        check(!ink.editing) { "Unfinished ink gesture" }
        val result = CompletableDeferred<ByteArray>()
        commands.trySend(Command.Snapshot(result)).getOrThrow()
        return result
    }

    suspend fun run(template: NoteView, ready: (NoteView) -> Unit) = withContext(Dispatchers.IO) {
        try {
            NoteSession().use { core ->
                val projection = core.importPages(template)
                core.clearHistory()
                withContext(Dispatchers.Main) {
                    opened = true
                    ready(projection)
                }
                for (command in commands) when (command) {
                    is Command.Edit -> {
                        val delta = core.execute(command.change)
                        withContext(Dispatchers.Main) { command.accept(delta) }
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
}

/** Import visible PDF occurrences, not source page numbers. Keep read-only sections in their slots. */
private fun NoteSession.importPages(template: NoteView): NoteView {
    for (page in template.pages) {
        val id = addPage(page.source.toPaper())
        if (page.extraRotation != 0) setRotation(id, page.extraRotation)
    }
    val sheets = view().pages.iterator()
    return NoteView(template.visible.map { unit ->
        when (unit) {
            is MarkdownSection -> unit
            is Page -> {
                val sheet = sheets.next()
                val pdf = sheet.paper as Paper.Pdf
                val box = pdf.viewBox.map { it.toFloat() }
                Page(sheet.unitId, PdfSource(pdf.hash, pdf.pageIndex.toInt(),
                    ViewBox(box[0], box[1], box[2], box[3]), pdf.rotation, pdf.userUnit.toFloat()), sheet.extraRotation)
            }
        }
    })
}
