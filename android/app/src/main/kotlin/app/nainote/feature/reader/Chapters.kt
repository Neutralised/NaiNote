package app.nainote.feature.reader

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyListState
import kotlinx.coroutines.delay
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.nainote.data.core.PageOp
import app.nainote.data.core.ReaderSession
import org.json.JSONObject

internal val LocalChapters = staticCompositionLocalOf<Chapters?> { null }
internal class Chapters(val reader: ReaderSession, val report: (String) -> Unit) {
    val directory get() = reader.layoutDirectory
    private var active by reader::activeChapter
    private var confirmed = false
    var switching by mutableStateOf(false)
        private set
    var editor: ChapterEditor? = null
    private val failures = mutableStateMapOf<String, String>()
    private data class Layout(val section: MarkdownSection, val inkAccepted: Boolean, val next: (() -> Unit)?)
    private data class Result(val hash: String, val count: Int, val warnings: Int)
    private var result by mutableStateOf<Result?>(null)
    private var job by mutableStateOf<Layout?>(null)
    private var leaveAfterFailure by mutableStateOf<(() -> Unit)?>(null)
    val refreshed = mutableStateMapOf<String, Int>()
    private data class Confirmation(val proceed: () -> Unit, val cancel: () -> Unit = {})
    private var confirm by mutableStateOf<Confirmation?>(null)
    val locked get() = switching || job != null
    private fun find(id: String?) = reader.document?.visible?.find { it.unitId == id } as? MarkdownSection
    fun needsLayout(s: MarkdownSection) = s.layoutSource != s.sourceHash
    fun failed(s: MarkdownSection) = failures[s.unitId] == s.sourceHash
    fun generating(s: MarkdownSection) = job?.section?.unitId == s.unitId
    private fun hasInk(s: MarkdownSection) = s.sheets.any { page ->
        reader.ink.page(page.unitId).objects.any { it.visible.isNotEmpty() }
    }
    private val collapsed = mutableStateMapOf<String, Boolean>()
    fun clearOverflow(page: BlankPage) {
        reader.editPage(PageOp.ClearOverflow(page.unitId), onError = report) { report("已删除余页，可撤销") }
    }
    private fun checked(section: MarkdownSection, action: (Boolean) -> Unit) {
        if (locked) return
        if (hasInk(section)) confirm = Confirmation({ action(true) }) else action(false)
    }
    fun start(section: MarkdownSection) = checked(section) { accepted ->
        finish { find(section.unitId)?.let { job = Layout(it, accepted) {} } }
    }
    fun expanded(section: MarkdownSection) = section.standalone || collapsed[section.unitId] != true
    fun toggle(section: MarkdownSection) {
        if (section.standalone) return
        if (fixed(section)) collapsed[section.unitId] = expanded(section)
        else finish { collapsed[section.unitId] = true }
    }
    fun fixed(section: MarkdownSection) = active != section.unitId
    private fun activate(id: String, accepted: Boolean = false) {
        confirmed = accepted
        collapsed.remove(id)
        active = id
        focus = id
        find(id)?.let { editor?.bind(it) }
    }
    fun edit(section: MarkdownSection) = checked(section) { accepted ->
        finish(reuse = true) { find(section.unitId)?.let { activate(it.unitId, accepted) } ?: reset() }
    }
    private fun reset() {
        active = null
        reader.chapterDraft = null
        focus = null
        close()
    }
    fun remove(section: MarkdownSection) {
        if (locked) return
        val id = section.unitId
        val action = JSONObject().put("op", "delete").put("id", id)
        if (active != id) return finish { send(action) }
        finish(deleting = true) {
            reader.editPage(PageOp.Markdown(reader.version) { action.toString() }, onError = {
                switching = false
                editor?.resume()
                report(it)
            }) {
                reset()
                switching = false
            }
        }
    }
    fun finish(reuse: Boolean = false, deleting: Boolean = false, next: () -> Unit) {
        if (switching || leaveAfterFailure != null) return
        // An automatic layout has no unsaved input. Leaving can cancel it.
        if (job != null) {
            if (job?.next != null || reader.pageBusy) return
            job = null
            result = null
        }
        val id = active ?: return next()
        switching = true
        val complete = {
            if (!reuse) reset()
            switching = false
            next()
        }
        val flushed: (Boolean) -> Unit = { saved ->
            val current = find(id)
            when {
                !saved || reader.chapterDraft != null -> { switching = false; editor?.resume(); report("原稿尚未保存，请重试") }
                deleting -> next() // Keep the session until the deletion is durable.
                current != null && needsLayout(current) -> {
                    if (!confirmed && hasInk(current)) {
                        confirm = Confirmation({ job = Layout(current, true, complete) }, complete)
                    } else job = Layout(current, confirmed, complete)
                }
                else -> complete()
            }
        }
        editor?.takeIf { it.id == id }?.flush(flushed) ?: flushed(true)
    }
    fun jump(note: NoteView, id: String) {
        val owner = note.visible.filterIsInstance<MarkdownSection>().find { s ->
            s.unitId == id || s.sheets.any { it.unitId == id }
        }
        if (owner != null) collapsed.remove(owner.unitId)
        focus = if (owner != null && !fixed(owner)) owner.unitId else id
    }
    fun display(note: NoteView, reading: Boolean = false) = buildList {

        for (unit in note.visible) {
            add(unit)
            if (unit is MarkdownSection && (reading || (expanded(unit) && fixed(unit)))) {
                for (page in unit.sheets) {
                    if (page is BlankPage) {
                        val ink = reader.ink.page(page.unitId)
                        if (ink.revision == 0 || ink.objects.none { it.visible.isNotEmpty() }) continue
                    }
                    add(page)
                }
            }
        }
    }
    var focus by mutableStateOf(active)
    fun addPage(after: String?, markdown: Boolean) = finish(reuse = markdown) {
        val op = PageOp.Add(after, markdown)
        reader.editPage(op, onError = { editor?.resume(); report(it) }) { updated ->
            if (markdown) activate(op.id) else jump(updated, op.id)
        }
    }
    fun open(after: String?) = finish(reuse = true) {
        val known = reader.document?.units?.map { it.unitId }.orEmpty().toSet()
        val action = JSONObject().put("op", "insert").put("after", after).put("text", "")
        reader.editPage(PageOp.Markdown(reader.version) { action.toString() }, onError = {
            editor?.resume()
            report(it)
        }) { updated ->
            updated.units.firstOrNull { it.unitId !in known }?.let { activate(it.unitId) }
        }
    }
    fun send(action: JSONObject) {
        if (reader.chapterDraft != null) {
            report("请等待原稿保存后重试")
            return
        }
        reader.editPage(PageOp.Markdown(reader.version) { action.toString() }, onError = report) { report("原稿已保存") }
    }
    fun close() { editor?.close(); editor = null }
    private fun stop(message: String? = null) {
        job?.section?.let {
            failures[it.unitId] = it.sourceHash
            if (message != null && active == it.unitId && find(active)?.sourceHash == it.sourceHash) {
                leaveAfterFailure = job?.next
            }
        }
        job = null
        result = null
        switching = false
        if (leaveAfterFailure == null) editor?.resume()
        if (message != null) report(message)
    }
    @Composable
    fun Controls(note: NoteView, locked: Boolean, list: LazyListState) {
        val sections = remember(note) { note.visible.filterIsInstance<MarkdownSection>().associateBy { it.unitId } }
        val visible by remember(list) { derivedStateOf { list.layoutInfo.visibleItemsInfo.map { it.key } } }
        val candidate = if (active == null && !locked && job == null && !list.isScrollInProgress) {
            visible.firstNotNullOfOrNull { key -> sections[key as? String]?.takeIf {
                it.content != null && expanded(it) && needsLayout(it) && !failed(it) && !hasInk(it)
            } }
        } else null
        LaunchedEffect(candidate) {
            if (candidate != null) {
                delay(150)
                if (!this@Chapters.locked && active == null) job = Layout(candidate, false, null)
            }
        }
        LaunchedEffect(note, active) { if (active != null && find(active) == null) reset() }
        leaveAfterFailure?.let { leave ->
            val stay = { leaveAfterFailure = null; editor?.resume(); Unit }
            AlertDialog(onDismissRequest = stay, title = { Text("排版未完成") },
                text = { Text("原稿已保存，保留已有手写页并退出编辑？") },
                confirmButton = { TextButton(onClick = { leaveAfterFailure = null; leave() }) { Text("退出编辑") } },
                dismissButton = { TextButton(onClick = stay) { Text("继续编辑") } })
        }
        confirm?.let { action ->
            val cancel = { confirm = null; action.cancel() }
            AlertDialog(onDismissRequest = cancel, title = { Text("重新排版可能导致笔迹错位") },
                text = { Text("此 Markdown 已有手写笔迹。重排后将保留原页码和笔迹坐标，文字位置可能变化。") },
                confirmButton = { TextButton(onClick = { confirm = null; action.proceed() }) { Text("继续") } },
                dismissButton = { TextButton(onClick = cancel) { Text("取消") } })
        }
        if (note.visible.isNotEmpty()) {
            TextButton(enabled = !locked, onClick = { open(null) }) { Text("篇首批注") }
        }
        job?.let { task ->
            val section = task.section
            val output = result
            if (output == null) key(task) {
                ChapterLayout(directory, reader.files, requireNotNull(section.content), done = { hash, count, warnings ->
                    result = Result(hash, count, warnings)
                }, error = { stop(it) }, cancel = if (task.next == null) null else ({ stop() }))
            } else {
                val ready = !reader.pageBusy && !reader.ink.busy && !reader.ink.editing && !reader.ink.paused && reader.saveError == null
                LaunchedEffect(task, ready) {
                    if (!ready) return@LaunchedEffect
                    val current = find(section.unitId)
                    if (current == null || current.sourceHash != section.sourceHash || (!task.inkAccepted && hasInk(current))) {
                        stop("原稿已变化，请重新排版")
                        return@LaunchedEffect
                    }
                    val action = JSONObject().put("op", "publish").put("id", section.unitId)
                        .put("hash", output.hash).put("sourceHash", section.sourceHash).put("count", output.count)
                    reader.editPage(PageOp.Markdown(reader.version) { action.toString() }, onError = { stop(it) }) {
                        job = null
                        result = null
                        failures.remove(section.unitId)
                        if ((current.sheets.firstOrNull() as? Page)?.source?.hash == output.hash) {
                            refreshed[section.unitId] = (refreshed[section.unitId] ?: 0) + 1
                        }
                        if (output.warnings > 0) report("${output.warnings} 处公式无法排版，已显示源码")
                        task.next?.invoke()
                    }
                }
            }
        }
    }
}

@Composable
internal fun ChapterCard(number: Int, section: MarkdownSection, busy: Boolean, editorHeight: Dp) {
    val actions = LocalChapters.current ?: return
    val locked = busy || actions.locked
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    // Release native focus before removing an AndroidView. Otherwise the system
    // searches the LazyColumn for another focus target during applyChanges.
    fun leaveEditor() {
        keyboard?.hide()
        focus.clearFocus(force = true)
    }
    val expanded = actions.expanded(section)
    val fixed = actions.fixed(section)
    Surface(Modifier.widthIn(max = 760.dp).fillMaxWidth(), shape = MaterialTheme.shapes.medium) {
        val bounds = if (fixed) Modifier else Modifier.heightIn(max = editorHeight)
        Column(bounds.padding(12.dp)) {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                if (!section.standalone) TextButton(enabled = !locked, onClick = { leaveEditor(); actions.toggle(section) }) { Text((if (expanded) "▾ " else "▸ ") + (if (number < 0) "页间批注" else if (number == 0) "篇首批注" else "第 $number 页批注") + if (expanded) " · 收起" else " · 展开") }
                FilledTonalButton(onClick = {
                    leaveEditor()
                    if (fixed) actions.edit(section) else actions.finish {}
                }, enabled = !locked) { Text(if (fixed) "编辑 Markdown" else "完成编辑") }
                TextButton(enabled = !locked, onClick = { leaveEditor(); actions.remove(section) }) { Text(if (section.standalone) "删除 Markdown 页面" else "删除批注") }
            }
            if (fixed && expanded && actions.needsLayout(section)) {
                Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                    Text(when {
                        actions.generating(section) -> "正在生成手写页…"
                        section.stale -> "当前手写页为上次排版"
                        actions.failed(section) -> "排版未完成"
                        else -> "尚未排版"
                    })
                    if (!locked) TextButton(onClick = { actions.start(section) }) { Text("重新排版") }
                }
            }
            if (fixed) return@Column
            if (expanded) EditorSurface(actions, section)
        }
    }
}
