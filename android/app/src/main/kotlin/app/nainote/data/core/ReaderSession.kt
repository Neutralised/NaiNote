package app.nainote.data.core

import app.nainote.core.CoreException
import app.nainote.core.InkDelta
import app.nainote.core.LassoResult
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import android.database.sqlite.SQLiteException
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.nainote.data.local.LocalNote
import app.nainote.feature.ink.InkChange
import app.nainote.feature.ink.InkSession
import app.nainote.feature.reader.WritingPage
import app.nainote.feature.reader.BlankPage
import app.nainote.feature.reader.PageSpace
import app.nainote.data.pdf.PdfSource
import app.nainote.data.pdf.ViewBox
import app.nainote.feature.reader.MarkdownSection
import app.nainote.feature.reader.NoteView
import app.nainote.feature.reader.Page
import app.nainote.data.pdf.toPaper
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withContext

internal sealed interface PageOp {
    class Markdown(val version: ByteArray, val encode: () -> String) : PageOp {
        var patch: String? = null
    }
    class ClearOverflow(val unitId: String) : PageOp
    class Add(val after: String?, val markdown: Boolean) : PageOp { lateinit var id: String }
    class Rotate(val unitId: String, val degrees: Int) : PageOp
    class Move(val unitId: String, val to: Int) : PageOp
    class Delete(val unitId: String) : PageOp
    class Restore(val unitId: String) : PageOp
}

/** One FIFO per open note. No native calls or document copies on the input thread. */
internal class ReaderSession(private val saved: (Boolean) -> Unit = {}) {
    private sealed interface Command {
        class Edit(val change: InkChange, val accept: (InkDelta) -> Unit) : Command
        class Lasso(val unitId: String, val polygon: List<Double>, val accept: (LassoResult) -> Unit) : Command
        class PageAction(
            val op: PageOp,
            val accept: (NoteView) -> Unit,
            val onError: (String) -> Unit,
        ) : Command
        class Remote(val update: ByteArray, val result: CompletableDeferred<Boolean>) : Command
        class Snapshot(val result: CompletableDeferred<ByteArray>) : Command
    }

    private val commands = Channel<Command>(Channel.UNLIMITED, onUndeliveredElement = {
        if (it is Command.Snapshot) it.result.cancel()
        if (it is Command.Remote) it.result.complete(false)
    })
    private val retry = Channel<Unit>(Channel.CONFLATED)
    // Activity recreation disposes the WebView. Only the open chapter and its unsaved source survive.
    val restoredFiles = androidx.compose.runtime.mutableStateMapOf<String, Int>()
    var onImageRestored: ((String) -> Unit)? = null
    fun restored(hash: String) {
        restoredFiles[hash] = (restoredFiles[hash] ?: 0) + 1
        onImageRestored?.invoke(hash)
    }
    var activeChapter by mutableStateOf<String?>(null)
    var chapterDraft by mutableStateOf<String?>(null)
    var version by mutableStateOf(byteArrayOf())
        private set
    lateinit var files: java.io.File
        private set
    private var opened = false
    val closing get() = ink.closed
    var document by mutableStateOf<NoteView?>(null)
        private set
    var pageBusy by mutableStateOf(false)
        private set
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

    var ink by mutableStateOf(InkSession(::submit, ::queryLasso))
        private set

    val canEditPage get() = opened && !closing && !ink.paused && !ink.editing && !ink.busy &&
        !pageBusy && saveError == null
    val canMerge get() = canEditPage && chapterDraft == null

    suspend fun receive(update: ByteArray): Boolean {
        if (!canMerge) return false
        val result = CompletableDeferred<Boolean>()
        if (!commands.trySend(Command.Remote(update, result)).isSuccess) return false
        pageBusy = true
        ink.paused = true
        return result.await()
    }

    private fun submit(change: InkChange, accept: (InkDelta) -> Unit) {
        // History can remove or rotate the page. Resume input when the new layout is published.
        if (change is InkChange.History) ink.paused = true
        // A detached view may deliver a final gesture after the worker stops.
        val result = commands.trySend(Command.Edit(change, accept))
        if (!result.isClosed) result.getOrThrow()
    }

    private fun queryLasso(unitId: String, polygon: List<Double>, accept: (LassoResult) -> Unit) {
        val result = commands.trySend(Command.Lasso(unitId, polygon, accept))
        if (!result.isClosed) result.getOrThrow()
    }

    fun editPage(
        op: PageOp,
        onError: (String) -> Unit = {},
        onDone: (NoteView) -> Unit = {},
    ) {
        if (!canEditPage) { onError("请等待当前编辑保存后重试"); return }
        pageBusy = true
        ink.paused = true
        val result = commands.trySend(Command.PageAction(op, onDone, onError))
        if (result.isClosed) {
            pageBusy = false
            ink.paused = false
        }
    }

    /** Snapshot barrier for all committed edits. */
    fun pdfSnapshot(): Deferred<ByteArray> {
        check(opened && saveError == null) { "PDF session is not ready" }
        check(!ink.editing && !pageBusy) { "Unfinished edit" }
        val result = CompletableDeferred<ByteArray>()
        if (commands.trySend(Command.Snapshot(result)).isClosed) result.cancel()
        return result
    }

    suspend fun run(local: LocalNote, template: NoteView? = null, ready: suspend (NoteView) -> Unit) = withContext(Dispatchers.IO) {
        try {
            local.open { importPages(checkNotNull(template) { "本地快照缺失" }) }.use { core ->
                files = local.files
                val projection = core.project(template, loadInk = true)
                val initialVersion = local.version
                val initialUndo = core.canUndo()
                val initialRedo = core.canRedo()
                withContext(Dispatchers.Main) {
                    version = initialVersion
                    opened = true
                    document = projection
                    ink.syncHistory(initialUndo, initialRedo)
                    ready(projection)
                }
                for (command in commands) when (command) {
                    is Command.Edit -> {
                        val change = command.change
                        val delta = core.execute(change)
                        val nextView = if (change is InkChange.History && delta.updates.isEmpty()) {
                            core.project(template, loadInk = false)
                        } else null
                        if (change != InkChange.Cancel && (change !is InkChange.Erase || change.finish)) {
                            val commit = local.prepare(core, nextView?.sheets?.size)
                            if (commit != null && !save(commit, change is InkChange.History)) return@withContext
                        }
                        val changedVersion = local.version
                        withContext(Dispatchers.Main) {
                            version = changedVersion
                            if (nextView != null) document = nextView
                            if (!closing && !pageBusy) ink.paused = false
                            command.accept(delta)
                        }
                    }
                    is Command.Lasso -> {
                        val hit = try {
                            core.lassoSelect(command.unitId, command.polygon)
                        } catch (_: CoreException) {
                            LassoResult(emptyList(), null)
                        }
                        withContext(Dispatchers.Main) { command.accept(hit) }
                    }
                    is Command.PageAction -> {
                        try {
                            var added: org.json.JSONObject? = null
                            var cleared: InkDelta? = null
                            var patch: String? = null
                            when (val op = command.op) {
                                is PageOp.Markdown -> patch = core.editMarkdown(op.version, op.encode())
                                is PageOp.ClearOverflow -> cleared = core.clearOverflow(op.unitId)
                                is PageOp.Add -> op.id = if (op.markdown) {
                                    val section = org.json.JSONObject(core.insertMarkdownPage(op.after))
                                    added = section
                                    section.getString("id")
                                } else core.insertBlankPage(op.after)
                                is PageOp.Rotate -> core.setRotation(op.unitId, op.degrees)
                                is PageOp.Move -> core.moveUnit(op.unitId, op.to.toUInt())
                                is PageOp.Delete -> core.deletePage(op.unitId)
                                is PageOp.Restore -> core.restorePage(op.unitId)
                            }
                            val nextView = patch?.let { requireNotNull(document).applyPatch(org.json.JSONObject(it)) }
                                ?: core.project(template, loadInk = false, added = added, previous = document.takeUnless { command.op is PageOp.Markdown })
                            val commit = local.prepare(core, nextView.sheets.size)
                            if (commit != null && !save(commit)) return@withContext
                            val nextVersion = local.version
                            val canUndo = core.canUndo()
                            val canRedo = core.canRedo()
                            withContext(Dispatchers.Main) {
                                version = nextVersion
                                cleared?.updates?.groupBy { it.unitId }?.forEach { (id, updates) ->
                                    ink.page(id).applyUpdates(updates)
                                }
                                document = nextView
                                ink.syncHistory(canUndo, canRedo)
                                pageBusy = false
                                if (!closing) ink.paused = false
                                (command.op as? PageOp.Markdown)?.patch = patch
                                command.accept(nextView)
                            }
                        } catch (error: CoreException) {
                            withContext(Dispatchers.Main) {
                                pageBusy = false
                                if (!closing) ink.paused = false
                                command.onError(error.message ?: "页面操作失败")
                            }
                        }
                    }
                    is Command.Remote -> {
                        try {
                            val cache = InkSession(::submit, ::queryLasso)
                            val next = if (local.receive(command.update, core)) {
                                core.project(template, loadInk = true, cache = cache)
                            } else null
                            cache.syncHistory(core.canUndo(), core.canRedo())
                            withContext(Dispatchers.Main) {
                                if (next != null && !closing) {
                                    ink.close()
                                    ink = cache
                                    version = local.version
                                    document = next
                                }
                                command.result.complete(true)
                            }
                        } catch (error: Exception) {
                            command.result.completeExceptionally(error)
                        } finally {
                            withContext(Dispatchers.Main) {
                                pageBusy = false
                                if (!closing) ink.paused = false
                            }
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

    private suspend fun save(commit: () -> Unit, references: Boolean = true): Boolean {
        while (true) {
            try {
                commit()
                withContext(Dispatchers.Main) { saved(references) }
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

    private fun NoteView.applyPatch(delta: org.json.JSONObject) = NoteView(units.map { item ->
        if (item !is MarkdownSection || item.unitId != delta.getString("id")) return@map item
        val previous = requireNotNull(item.content)
        val start = delta.getInt("start")
        val changed = delta.getJSONArray("blocks")
        val next = org.json.JSONArray()
        repeat(start) { next.put(previous.getJSONObject(it)) }
        repeat(changed.length()) { next.put(changed.getJSONObject(it)) }
        for (i in start + delta.getInt("deleteCount") until previous.length()) next.put(previous.getJSONObject(i))
        val hash = delta.getString("sourceHash")
        item.copy(content = next, sourceHash = hash,
            stale = item.layoutSource != null && hash != item.layoutSource)
    })

    // Build the cache off-thread, before the UI can access any of its pages.
    private fun NoteSession.project(template: NoteView?, loadInk: Boolean, previous: NoteView? = null, added: org.json.JSONObject? = null, cache: InkSession = ink): NoteView {
        val source = if (loadInk) view().pages else pageLayout()
        fun projectSheet(sheet: app.nainote.core.Sheet): WritingPage {
            if (loadInk) {
                val page = cache.page(sheet.unitId)
                for (stroke in sheet.strokes) page.add(stroke.toStroke())
            }
            val hidden = sheet.hiddenBy.toSet()
            return when (val paper = sheet.paper) {
                is Paper.Blank -> BlankPage(sheet.unitId, PageSpace(paper.height.toFloat(), sheet.extraRotation), hidden)
                is Paper.Pdf -> {
                    val box = paper.viewBox.map { it.toFloat() }
                    Page(sheet.unitId, PdfSource(paper.hash, paper.pageIndex.toInt(),
                        ViewBox(box[0], box[1], box[2], box[3]), paper.rotation, paper.userUnit.toFloat()),
                        sheet.extraRotation, hidden)
                }
            }
        }
        // Redo can restore the page first and its strokes later. Keep their
        // object IDs in the cache even while the page is absent from the layout.
        val sheets = source.mapNotNull { sheet ->
            projectSheet(sheet).takeUnless { sheet.creationUndone }
        }
        fun chapter(s: org.json.JSONObject): MarkdownSection {
            val id = s.getString("id")
            val layout = s.optJSONObject("layout")
            val hash = s.getString("sourceHash")
            return MarkdownSection(id, emptyList(), if (s.getBoolean("deleted")) setOf("deleted") else emptySet(),
                s.getJSONArray("blocks"), hash,
                layout != null && hash != layout.getString("sourceHash"),
                if (layout == null) emptyList() else chapterPages(id, loadInk).map(::projectSheet), layout?.getString("sourceHash"),
                standalone = s.getBoolean("standalone"))
        }
        val chapters = if (previous != null) previous.units.filterIsInstance<MarkdownSection>() + listOfNotNull(added?.let(::chapter))
        else org.json.JSONArray(markdown()).let { data -> List(data.length()) { chapter(data.getJSONObject(it)) } }
        val byId = (sheets + chapters).associateBy { it.unitId }
        val order = org.json.JSONArray(readingOrder())
        val units = List(order.length()) { byId.getValue(order.getJSONObject(it).getString("id")) }
        if (template == null) return NoteView(units)
        // Fixture PDFs are imported in one batch. The core's monotonic UUIDv7s preserve
        // that import order even after a move, including copies of the same PDF page.
        val imported = sheets.filterIsInstance<Page>().sortedBy { it.unitId }
        check(imported.map { it.source } == template.pages.map { it.source }) { "本地页面与样本不符" }
        val pages = imported.iterator()
        val sections = mutableMapOf<String?, MutableList<MarkdownSection>>()
        var anchor: String? = null
        for (unit in template.visible) when (unit) {
            is Page -> anchor = pages.next().unitId
            is MarkdownSection -> sections.getOrPut(anchor) { mutableListOf() }.add(unit)
            is BlankPage -> Unit
        }
        return NoteView(buildList {
            addAll(sections[null].orEmpty())
            for (unit in units) {
                add(unit)
                if (unit.hiddenBy.isEmpty()) addAll(sections[unit.unitId].orEmpty())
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
