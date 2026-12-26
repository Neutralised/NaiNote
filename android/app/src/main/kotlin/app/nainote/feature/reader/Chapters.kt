package app.nainote.feature.reader

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.*
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.nainote.data.core.PageOp
import app.nainote.data.core.ReaderSession
import org.json.JSONObject

internal val LocalChapters = staticCompositionLocalOf<Chapters?> { null }
private val styles = mapOf("paragraph" to "正文", "quote" to "引用", "task" to "任务", "ordered" to "有序列表",
    "bullet" to "无序列表") + (1..6).associate { "h$it" to "标题 $it" }
private val marks = mapOf("bold" to "粗体", "italic" to "斜体", "strikethrough" to "删除线",
    "highlight" to "高亮", "math" to "公式", "code" to "代码", "link" to "链接")
private data class Draft(val after: String?, val section: MarkdownSection?, val index: Int, val version: ByteArray)

internal class Chapters(private val reader: ReaderSession, private val report: (String) -> Unit) {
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
    private var draft by mutableStateOf<Draft?>(null)
    private var message by mutableStateOf("")
    fun open(after: String?, section: MarkdownSection? = null, index: Int = 0) {
        message = ""
        draft = Draft(after, section, index, reader.version)
    }
    fun send(action: JSONObject, version: ByteArray = reader.version) {
        enqueue(version) { action }
    }
    fun enqueue(version: ByteArray = reader.version, build: () -> JSONObject) {
        reader.editPage(PageOp.Markdown(version) { build().toString() }, onError = {
            message = it
            report(it)
        }) {
            draft = null
            report("批注已保存")
        }
    }
    @Composable
    fun Controls(note: NoteView, busy: Boolean) {
        TextButton(enabled = !busy, onClick = { open(null) }) { Text("篇首批注") }
        val deleted = note.units.filterIsInstance<MarkdownSection>().filter { it.hiddenBy.isNotEmpty() }
        if (deleted.isNotEmpty()) {
            var menu by remember { mutableStateOf(false) }
            Box {
                TextButton(enabled = !busy, onClick = { menu = true }) { Text("恢复批注") }
                DropdownMenu(menu, { menu = false }) {
                    deleted.forEach { s -> DropdownMenuItem({ Text(s.content?.optJSONObject(0)?.optString("text").orEmpty().take(24).ifBlank { "空白批注" }) }, {
                        menu = false
                        send(JSONObject().put("op", "restore").put("id", s.unitId))
                    }) }
                }
            }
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
        val d = draft ?: return
        val block = d.section?.content?.getJSONObject(d.index)
        val original = block?.getString("text")
        var inserting by remember(d) { mutableStateOf(false) }
        var text by remember(d) { mutableStateOf(TextFieldValue(original.orEmpty())) }
        var link by remember(d) { mutableStateOf("") }
        var remove by remember(d) { mutableStateOf(false) }
        fun edit(op: String) = JSONObject().put("op", op).put("id", d.section?.unitId).put("block", d.index)
        AlertDialog(onDismissRequest = { if (!busy) draft = null }, title = { Text(if (original == null) "新建批注" else "编辑段落") },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    OutlinedTextField(text, { text = it }, enabled = !busy && !inserting, label = { Text("批注正文") }, minLines = 3, maxLines = 8,
                        placeholder = { Text("# 标题、**粗体**、- [ ] 任务，换行分段") })
                    if (block?.getString("kind") == "textBlock" && text.text == original) {
                        Row(Modifier.horizontalScroll(rememberScrollState())) {
                            if (d.index > 0) TextButton(enabled = !busy, onClick = { send(edit("join"), d.version) }) { Text("退格合段") }
                            styles.forEach { (key, label) -> TextButton(enabled = !busy, onClick = { send(edit("style").put("style", key), d.version) }) { Text(label) } }
                        }
                        Text("选中文字后应用格式", style = MaterialTheme.typography.labelSmall)
                        Row(Modifier.horizontalScroll(rememberScrollState())) {
                            FilterChip(remove, { remove = !remove }, { Text("移除格式") })
                            marks.forEach { (key, label) -> TextButton(enabled = !busy && !text.selection.collapsed, onClick = {
                                send(edit("mark").put("mark", key).put("start", text.selection.min).put("end", text.selection.max)
                                    .put("value", if (remove) null else if (key == "link") link else "on"), d.version)
                            }) { Text(label) } }
                        }
                        OutlinedTextField(link, { link = it }, label = { Text("链接地址") })
                        InsertBlock(busy, { inserting = it }) { content ->
                            send(edit("embed").put("offset", text.selection.min).put("content", content), d.version)
                        }
                    }
                    if (message.isNotEmpty()) Text(message, color = MaterialTheme.colorScheme.error)
                    if (reader.saveError != null) TextButton(onClick = reader::retrySave) { Text("保存失败，点击重试") }
                }
            }, confirmButton = { TextButton(enabled = !busy && !(inserting && text.text == original), onClick = {
                send(edit(if (original == null) "insert" else "write").put("text", text.text).put("after", d.after), d.version)
            }) { Text("保存批注") } }, dismissButton = { TextButton(enabled = !busy, onClick = { draft = null }) { Text("取消") } })
    }
}

@Composable
internal fun ChapterCard(number: Int, section: MarkdownSection, note: NoteView, busy: Boolean) {
    val actions = LocalChapters.current ?: return
    val blocks = section.content ?: return
    val expanded = actions.expanded(section)
    val fixed = actions.fixed(section)
    var confirm by remember(section) { mutableStateOf(false) }
    if (confirm) AlertDialog(onDismissRequest = { confirm = false }, title = { Text("重新排版？") },
        text = { Text("将保留原页码和坐标的笔迹，文字位置可能变化。") },
        confirmButton = { TextButton(onClick = { confirm = false; actions.start(section) }) { Text("重新排版") } },
        dismissButton = { TextButton(onClick = { confirm = false }) { Text("取消") } })
    fun edit(op: String) = JSONObject().put("op", op).put("id", section.unitId)
    Surface(Modifier.widthIn(max = 760.dp).fillMaxWidth(), shape = MaterialTheme.shapes.medium) {
        Column(Modifier.padding(12.dp)) {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                TextButton(onClick = { actions.toggle(section) }) { Text((if (number == 0) "篇首批注" else "第 $number 页批注") + if (expanded) " · 收起" else " · 展开") }
                FilledTonalButton(onClick = {
                    if (!expanded) actions.toggle(section)
                    when {
                        fixed -> actions.switch(section)
                        section.stale -> confirm = true
                        section.sheets.isNotEmpty() -> actions.switch(section)
                        else -> actions.start(section)
                    }
                }, enabled = !busy) { Text(if (fixed) "编辑 Markdown" else if (section.stale) "重新排版并手写" else "切换到手写") }
                var moving by remember { mutableStateOf(false) }
                Box {
                    TextButton(enabled = !busy, onClick = { moving = true }) { Text("移动") }
                    DropdownMenu(moving, { moving = false }) {
                        for (i in 0..note.sheets.size) DropdownMenuItem({ Text(if (i == 0) "篇首" else "第 $i 页后") }, {
                            moving = false
                            actions.send(edit("move").put("after", note.sheets.getOrNull(i - 1)?.unitId))
                        })
                    }
                }
                TextButton(enabled = !busy, onClick = { actions.send(edit("delete")) }) { Text("删除批注") }
            }
            if (fixed) return@Column
            if (expanded) section.removed?.let { removed ->
                repeat(removed.length()) { i ->
                    val item = removed.getJSONObject(i)
                    TextButton(enabled = !busy, onClick = { actions.send(edit("restoreBlock").put("target", item.getString("id"))) }) {
                        Text("恢复${blockNames[item.getString("kind")]}")
                    }
                }
            }
            if (expanded) repeat(blocks.length()) { i ->
                val b = blocks.getJSONObject(i)
                if (b.getString("kind") != "textBlock") {
                    key(b.getString("id")) {
                        Embedded(b, busy, { actions.open(null, section, i) }) { build ->
                            actions.enqueue { build().put("block", i).put("id", section.unitId) }
                        }
                    }
                    return@repeat
                }
                val style = b.getJSONObject("style")
                val level = style.optInt("level")
                Row(verticalAlignment = Alignment.CenterVertically) {
                    when (style.optString("listKind")) {
                        "task" -> Checkbox(b.getBoolean("checked"), { actions.send(edit("check").put("block", i).put("checked", it)) }, enabled = !busy)
                        "bullet" -> Text("•  ")
                        "ordered" -> Text("${style.optInt("start")}.  ")
                    }
                    if (style.optInt("quoteDepth") > 0) Text("┃ ", color = MaterialTheme.colorScheme.primary)
                    Text(remember(b) { richText(b) }, Modifier.weight(1f), fontSize = if (level > 0) (30 - 2 * level).sp else 16.sp,
                        fontWeight = if (level > 0) FontWeight.Bold else FontWeight.Normal)
                    if (b.getString("kind") == "textBlock") TextButton(enabled = !busy, onClick = { actions.open(null, section, i) }) { Text("编辑") }
                }
            }
        }
    }
}

private fun richText(b: JSONObject) = buildAnnotatedString {
    val text = b.getString("text")
    var pos = 0
    val spans = b.getJSONArray("spans")
    repeat(spans.length()) { i ->
        val s = spans.getJSONObject(i)
        val a = s.getJSONObject("attrs")
        append(text.substring(pos, s.getInt("start")))
        pos = s.getInt("end")
        val start = length
        append(s.optString("preview", text.substring(s.getInt("start"), pos)))
        addStyle(SpanStyle(
            fontWeight = if (a.has("bold")) FontWeight.Bold else null,
            fontStyle = if (a.has("italic")) FontStyle.Italic else null,
            fontFamily = if (a.has("code") || a.has("math")) FontFamily.Monospace else null,
            background = if (a.has("highlight")) Color(a.getLong("highlight")) else Color.Unspecified,
            textDecoration = when {
                a.has("strikethrough") -> TextDecoration.LineThrough
                a.has("link") -> TextDecoration.Underline
                else -> null
            }
        ), start, length)
    }
    append(text.substring(pos))
}
