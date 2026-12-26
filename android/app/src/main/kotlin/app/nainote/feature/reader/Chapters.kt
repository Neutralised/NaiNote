package app.nainote.feature.reader

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import kotlinx.coroutines.delay
import androidx.compose.foundation.lazy.items
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.unit.dp
import app.nainote.data.core.PageOp
import app.nainote.data.core.ReaderSession
import org.json.JSONObject

internal val LocalChapters = staticCompositionLocalOf<Chapters?> { null }
internal class Chapters(val reader: ReaderSession, val report: (String) -> Unit) {
    val directory get() = reader.layoutDirectory
    private var active by mutableStateOf<String?>(null)
    var switching by mutableStateOf(false)
        private set
    var editor: ChapterEditor? = null
    private val failures = mutableStateMapOf<String, String>()
    private data class Layout(val section: MarkdownSection, val next: (() -> Unit)?)
    private data class Result(val hash: String, val count: Int, val warnings: Int)
    private var result by mutableStateOf<Result?>(null)
    private var job by mutableStateOf<Layout?>(null)
    private var leaveAfterFailure by mutableStateOf<(() -> Unit)?>(null)
    val refreshed = mutableStateMapOf<String, Int>()
    private var confirm by mutableStateOf<(() -> Unit)?>(null)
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
    private fun checked(section: MarkdownSection, action: () -> Unit) {
        if (locked) return
        if (hasInk(section)) confirm = action else action()
    }
    fun start(section: MarkdownSection) = checked(section) {
        finish { find(section.unitId)?.let { job = Layout(it) {} } }
    }
    fun expanded(section: MarkdownSection) = collapsed[section.unitId] != true
    fun toggle(section: MarkdownSection) {
        if (fixed(section)) collapsed[section.unitId] = expanded(section)
        else finish { collapsed[section.unitId] = true }
    }
    fun fixed(section: MarkdownSection) = active != section.unitId
    private fun activate(id: String) {
        collapsed.remove(id)
        active = id
        focus = id
        find(id)?.let { editor?.bind(it) }
    }
    fun edit(section: MarkdownSection) = checked(section) {
        finish(reuse = true) { find(section.unitId)?.let { activate(it.unitId) } ?: reset() }
    }
    private fun reset() {
        active = null
        focus = null
        close()
    }
    fun finish(reuse: Boolean = false, next: () -> Unit) {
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
                !saved || pending[id] == true -> { switching = false; editor?.resume(); report("批注尚未保存，请重试") }
                current != null && needsLayout(current) -> job = Layout(current, complete)
                else -> complete()
            }
        }
        editor?.takeIf { it.id == id }?.flush(flushed) ?: flushed(true)
    }
    fun display(note: NoteView) = buildList {
        for (unit in note.visible) {
            add(unit)
            if (unit is MarkdownSection && expanded(unit) && fixed(unit)) {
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
    val pending get() = reader.pendingChapters
    var focus by mutableStateOf<String?>(null)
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
        if (pending.isNotEmpty()) {
            report("请等待原稿保存后重试")
            return
        }
        reader.editPage(PageOp.Markdown(reader.version) { action.toString() }, onError = report) { report("批注已保存") }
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
                expanded(it) && needsLayout(it) && !failed(it) && !hasInk(it)
            } }
        } else null
        LaunchedEffect(candidate) {
            if (candidate != null) {
                delay(150)
                if (!this@Chapters.locked && active == null) job = Layout(candidate, null)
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
            AlertDialog(onDismissRequest = { confirm = null }, title = { Text("重新排版可能导致笔迹错位") },
                text = { Text("此批注已有手写笔迹。重排后将保留原页码和笔迹坐标，文字位置可能变化。") },
                confirmButton = { TextButton(onClick = { confirm = null; action() }) { Text("继续") } },
                dismissButton = { TextButton(onClick = { confirm = null }) { Text("取消") } })
        }
        TextButton(enabled = !locked, onClick = { open(null) }) { Text("篇首批注") }
        val deleted = remember(note) { note.units.filterIsInstance<MarkdownSection>().filter { it.hiddenBy.isNotEmpty() } }
        if (deleted.isNotEmpty()) {
            var browsing by remember { mutableStateOf(false) }
            TextButton(onClick = { browsing = true }) { Text("批注回收站（${deleted.size}）") }
            if (browsing) AlertDialog(
                onDismissRequest = { browsing = false },
                title = { Text("批注回收站") },
                text = {
                    LazyColumn(Modifier.heightIn(max = 420.dp)) {
                        items(deleted, key = { it.unitId }) { s ->
                            val blocks = s.content
                            val title = (0 until (blocks?.length() ?: 0)).firstNotNullOfOrNull { i ->
                                blocks?.optJSONObject(i)?.optString("text")?.takeIf { it.isNotBlank() }
                            } ?: "空白批注"
                            val number = note.units.takeWhile { it.unitId != s.unitId }.count { it is WritingPage && it.hiddenBy.isEmpty() }
                            Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                                Column(Modifier.weight(1f)) {
                                    Text(title.take(48), maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Text((if (number == 0) "篇首" else "第 $number 页后") + " · ${blocks?.length() ?: 0} 个段落", style = MaterialTheme.typography.bodySmall)
                                }
                                TextButton(enabled = !locked, onClick = {
                                    browsing = false
                                    send(JSONObject().put("op", "restore").put("id", s.unitId))
                                }) { Text("恢复") }
                            }
                        }
                    }
                },
                confirmButton = { TextButton(onClick = { browsing = false }) { Text("关闭") } },
            )
        }
        job?.let { task ->
            val section = task.section
            val output = result
            if (output == null) key(task) {
                ChapterLayout(directory, requireNotNull(section.content), done = { hash, count, warnings ->
                    result = Result(hash, count, warnings)
                }, error = { stop(it) }, cancel = if (task.next == null) null else ({ stop() }))
            } else {
                val ready = !reader.pageBusy && !reader.ink.busy && !reader.ink.editing && !reader.ink.paused && reader.saveError == null
                LaunchedEffect(task, ready) {
                    if (!ready) return@LaunchedEffect
                    val current = find(section.unitId)
                    if (current == null || current.sourceHash != section.sourceHash || (task.next == null && hasInk(current))) {
                        stop("批注已变化，请重新排版")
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
internal fun ChapterCard(number: Int, section: MarkdownSection, note: NoteView, busy: Boolean) {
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
    fun edit(op: String) = JSONObject().put("op", op).put("id", section.unitId)
    Surface(Modifier.widthIn(max = 760.dp).fillMaxWidth(), shape = MaterialTheme.shapes.medium) {
        Column(Modifier.padding(12.dp)) {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                TextButton(enabled = !locked, onClick = { leaveEditor(); actions.toggle(section) }) { Text((if (expanded) "▾ " else "▸ ") + (if (number == 0) "篇首批注" else "第 $number 页批注") + if (expanded) " · 收起" else " · 展开") }
                FilledTonalButton(onClick = {
                    leaveEditor()
                    if (fixed) actions.edit(section) else actions.finish {}
                }, enabled = !locked) { Text(if (fixed) "编辑 Markdown" else "完成编辑") }
                var moving by remember { mutableStateOf(false) }
                Box {
                    TextButton(enabled = !locked, onClick = { leaveEditor(); moving = true }) { Text("移动") }
                    DropdownMenu(moving, { moving = false }) {
                        for (i in 0..note.sheets.size) DropdownMenuItem({ Text(if (i == 0) "篇首" else "第 $i 页后") }, {
                            moving = false
                            actions.send(edit("move").put("after", note.sheets.getOrNull(i - 1)?.unitId))
                        })
                    }
                }
                TextButton(enabled = !locked, onClick = { leaveEditor(); actions.send(edit("delete")) }) { Text("删除批注") }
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
