package app.nainote.feature.reader

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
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
    private val writing = mutableStateMapOf<String, Boolean>()
    private val collapsed = mutableStateMapOf<String, Boolean>()
    private var job by mutableStateOf<Pair<MarkdownSection, ByteArray>?>(null)
    fun clearOverflow(page: BlankPage) {
        reader.editPage(PageOp.ClearOverflow(page.unitId), onError = report) { report("已删除余页，可撤销") }
    }
    fun start(section: MarkdownSection) { job = section to reader.version }
    fun expanded(section: MarkdownSection) = collapsed[section.unitId] != true
    fun toggle(section: MarkdownSection) { collapsed[section.unitId] = expanded(section) }
    fun fixed(section: MarkdownSection) = writing[section.unitId] == true && section.sheets.isNotEmpty()
    fun switch(section: MarkdownSection) { writing[section.unitId] = !fixed(section) }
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
    val editors = mutableMapOf<String, ChapterEditor>()
    val ready = mutableStateMapOf<String, Boolean>()
    val pending get() = reader.pendingChapters
    var focus by mutableStateOf<String?>(null)
    fun open(after: String?) {
        val known = reader.document?.units?.map { it.unitId }.orEmpty().toSet()
        val action = JSONObject().put("op", "insert").put("after", after).put("text", "")
        reader.editPage(PageOp.Markdown(reader.version) { action.toString() }, onError = report) { updated ->
            focus = updated.units.firstOrNull { it.unitId !in known }?.unitId
        }
    }
    fun send(action: JSONObject) {
        reader.editPage(PageOp.Markdown(reader.version) { action.toString() }, onError = report) { report("批注已保存") }
    }
    fun release(id: String) {
        if (pending[id]!=true) { ready.remove(id); editors.remove(id)?.close() }
    }
    fun close() { editors.values.forEach { it.close() }; editors.clear() }
    @Composable
    fun Controls(note: NoteView, locked: Boolean) {
        TextButton(enabled = !locked, onClick = { open(null) }) { Text("篇首批注") }
        val deleted = note.units.filterIsInstance<MarkdownSection>().filter { it.hiddenBy.isNotEmpty() }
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
        job?.let { (section, version) ->
            ChapterLayout(directory, requireNotNull(section.content), done = { hash, count, warnings ->
                job = null
                val action = JSONObject().put("op", "publish").put("id", section.unitId)
                    .put("hash", hash).put("sourceHash", section.sourceHash).put("count", count)
                reader.editPage(PageOp.Markdown(version) { action.toString() }, onError = report) {
                    writing[section.unitId] = true
                    collapsed.remove(section.unitId)
                    report(if (warnings == 0) "已切换到手写" else "$warnings 处公式无法排版，已显示源码")
                }
            }, error = { job = null; report(it) }, cancel = { job = null })
        }
    }
}

@Composable
internal fun ChapterCard(number: Int, section: MarkdownSection, note: NoteView, busy: Boolean) {
    val actions = LocalChapters.current ?: return
    val locked = busy || actions.pending[section.unitId] == true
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
    var confirm by remember(section) { mutableStateOf(false) }
    if (confirm) ReflowConfirmation(actions, section) { confirm = false }
    fun edit(op: String) = JSONObject().put("op", op).put("id", section.unitId)
    Surface(Modifier.widthIn(max = 760.dp).fillMaxWidth(), shape = MaterialTheme.shapes.medium) {
        Column(Modifier.padding(12.dp)) {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                TextButton(enabled = !locked, onClick = { leaveEditor(); actions.toggle(section) }) { Text((if (number == 0) "篇首批注" else "第 $number 页批注") + if (expanded) " · 收起" else " · 展开") }
                FilledTonalButton(onClick = {
                    leaveEditor()
                    if (!expanded) actions.toggle(section)
                    when {
                        fixed -> actions.switch(section)
                        section.stale -> confirm = true
                        section.sheets.isNotEmpty() -> actions.switch(section)
                        else -> actions.start(section)
                    }
                }, enabled = !locked) { Text(if (fixed) "编辑 Markdown" else if (section.stale) "重新排版并手写" else "切换到手写") }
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
            if (fixed) return@Column
            if (expanded) EditorSurface(actions, section)
        }
    }
}

@Composable
internal fun ReflowConfirmation(actions: Chapters, section: MarkdownSection, dismiss: () -> Unit) {
    AlertDialog(onDismissRequest = { dismiss() }, title = { Text("重新排版？") },
        text = { Text("将保留原页码和坐标的笔迹，文字位置可能变化。") },
        confirmButton = { TextButton(onClick = { dismiss(); actions.start(section) }) { Text("重新排版") } },
        dismissButton = { TextButton(onClick = { dismiss() }) { Text("取消") } })
}
