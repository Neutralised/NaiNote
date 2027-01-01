package app.nainote

import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.CreateDocument
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.nainote.data.account.*
import app.nainote.data.local.ExportRecord
import java.text.DateFormat
import java.util.Date
import kotlinx.coroutines.*

private const val PAGE_SIZE = 10
private fun date(time: Long) = DateFormat.getDateTimeInstance().format(Date(time))
private fun describe(state: ExportStatus?, now: Long) = when (state) {
    null -> "无法查询，请联网后刷新"
    ExportStatus.Queued -> "排队中"
    ExportStatus.Running -> "生成中…"
    ExportStatus.Cancelled -> "已取消，笔记已彻底删除"
    ExportStatus.Unavailable -> "任务或成品已不可用"
    is ExportStatus.Completed -> if (now >= state.expiresAt) "成品已过期" else "已完成 · 有效期至 ${date(state.expiresAt)}"
    is ExportStatus.Failed -> "导出失败 · " + when (state.code) {
        "ATTEMPTS_EXHAUSTED" -> "已达到重试次数上限"
        "EXPORT_TIMEOUT" -> "处理超时"
        "INVALID_ORIGINAL" -> "原件无效"
        "RENDER_FAILED" -> "排版失败"
        "OUTPUT_ERROR" -> "写入文件失败"
        "STORAGE_ERROR" -> "云端存储错误"
        else -> state.code
    }
}

@Composable
internal fun ExportManager(model: LibraryModel) {
    var visible by rememberSaveable { mutableStateOf(false) }
    TextButton({ visible = true }, enabled = !model.busy) { Text("云端导出") }
    if (!visible) return
    val exports = model.exports
    val scope = rememberCoroutineScope()
    DisposableEffect(model) {
        val registration = model.lifetime.invokeOnCompletion { scope.cancel() }
        onDispose { registration.dispose() }
    }
    val notes = remember(model.entries) { model.entries.filter { it.cached && !it.trashed && !it.folder } }
    var id by remember { mutableStateOf(notes.firstOrNull()?.docId) }
    val note = notes.find { it.docId == id }
    var menu by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var loaded by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    var problem by remember { mutableStateOf<ExportChoice?>(null) }
    var records by remember { mutableStateOf(emptyList<ExportRecord>()) }
    var removal by remember { mutableStateOf<ExportRecord?>(null) }
    var page by remember { mutableIntStateOf(0) }
    val visibleRecords = records.drop(page * PAGE_SIZE).take(PAGE_SIZE)
    var revision by remember { mutableIntStateOf(0) }
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    var saving by rememberSaveable { mutableStateOf<String?>(null) }
    val states = remember { mutableStateMapOf<String, ExportStatus?>() }

    LaunchedEffect(revision, page) {
        try {
            records = exports.list()
            loaded = true
            now = System.currentTimeMillis()
            page = page.coerceAtMost((records.size - 1).coerceAtLeast(0) / PAGE_SIZE)
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            message = "无法读取本机导出记录，请重新打开"
            return@LaunchedEffect
        }
        for (job in records.drop(page * PAGE_SIZE).take(PAGE_SIZE).filter { it.version == null && it.id != saving }) launch {
            do {
                val status = try { exports.status(job) } catch (e: Exception) {
                    if (e is CancellationException) throw e
                    null
                }
                states[job.id] = status
                if (status != null && message == SIGN_IN_PROMPT) message = ""
                if (status != ExportStatus.Queued && status != ExportStatus.Running) break
                delay(2000)
            } while (isActive)
        }
    }
    LaunchedEffect(Unit) {
        while (isActive) { delay(2000); now = System.currentTimeMillis() }
    }
    fun runAction(label: String, success: String = "", fileJob: String? = null, action: suspend () -> Unit) {
        if (busy) return
        busy = true
        problem = null
        message = label
        scope.launch {
            try {
                action()
                message = success
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                if (e is ExportUnavailable && fileJob != null) states[fileJob] = ExportStatus.Unavailable
                message = when (e) {
                    is SyncError, is ExportUnavailable, is QuotaExceeded, is InvalidUpload -> e.message.orEmpty()
                    else -> "操作未完成，请检查网络、登录状态和存储空间后重试"
                }
            } finally {
                busy = false
                if (fileJob == null || fileJob !in states) revision++
            }
        }
    }
    fun start(choice: ExportChoice) {
        runAction(if (choice.missing != null) "正在补传本机原件…" else "正在同步正文…") {
            page = 0
            problem = exports.start(choice)
        }
    }
    fun deliver(uri: Uri?) {
        val key = saving
        saving = null
        if (key == null) return
        runAction("正在保存…", if (uri == null) "已取消保存" else "文件已保存", key) {
            exports.deliver(key, uri)
        }
    }
    removal?.let { record ->
        AlertDialog(onDismissRequest = { removal = null }, title = { Text("${record.title} · ${ExportFormat.parse(record.format).label}") },
            text = { Text(if (record.version != null) "放弃后将无法用原请求找回任务。云端可能已开始处理，重新导出可能创建重复任务。"
                else "移除后将无法从本机查看或下载这个任务。已保存的文件不受影响。") },
            confirmButton = { TextButton({
                removal = null
                runAction("正在移除本机记录…") { exports.remove(record) }
            }) { Text("确认") } }, dismissButton = { TextButton({ removal = null }) { Text("取消") } })
    }
    val pdf = rememberLauncherForActivityResult(CreateDocument(ExportFormat.PDF.media), ::deliver)
    val zip = rememberLauncherForActivityResult(CreateDocument(ExportFormat.MARKDOWN.media), ::deliver)
    AlertDialog(onDismissRequest = { if (!busy) visible = false }, title = { Text("云端导出") }, text = {
        LazyColumn(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            item {
                val issue = problem
                if (issue != null) {
                    Text("${issue.title} · ${issue.format.label}", style = MaterialTheme.typography.titleMedium)
                    if (issue.missing != null) {
                        Text("云端缺少以下原件。若本机也缺少，请在有原件的设备上同步后重试。")
                        SelectionContainer {
                            Text(issue.missing.joinToString("\n") { if (it == issue.course) "课件 PDF $it" else it },
                                style = MaterialTheme.typography.bodySmall)
                        }
                    } else Text("正文版本已变化。确认同步并导出最新版本吗？")
                    TextButton({ start(issue) }, enabled = !busy) {
                        Text(if (issue.missing != null) "补传并重试" else "确认导出最新版本")
                    }
                    TextButton({ problem = null }, enabled = !busy) { Text("取消") }
                } else {
                    if (notes.isEmpty()) Text("请先打开笔记，下载正文。")
                    else Box {
                        OutlinedButton({ menu = true }, enabled = !busy) { Text(note?.name ?: "选择笔记", maxLines = 1); Text(" ▾") }
                        DropdownMenu(menu, { menu = false }, Modifier.heightIn(max = 280.dp)) {
                            for (entry in notes) DropdownMenuItem({ Text(entry.name) }, {
                                menu = false; id = entry.docId; message = ""
                            })
                        }
                    }
                    if (note != null) for (format in ExportFormat.entries) {
                        val pending = records.any { it.version != null && it.docId == id && it.format == format.wire }
                        TextButton({ start(ExportChoice(note.docId, note.name, format)) }, enabled = loaded && !busy && !pending) {
                            Text("导出 ${format.label}")
                        }
                    }
                }
                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                if (message.isNotEmpty()) Text(message)
                Text("本机导出记录", style = MaterialTheme.typography.titleMedium)
                if (records.isEmpty()) Text("还没有导出记录")
            }
            items(visibleRecords, key = { it.id }) { record ->
                val format = ExportFormat.parse(record.format)
                HorizontalDivider()
                Text("${record.title} · ${format.label}", style = MaterialTheme.typography.titleSmall)
                Text(date(record.sentAt), style = MaterialTheme.typography.bodySmall)
                if (record.version == null) {
                    val state = states[record.id]
                    Text(if (record.id in states) describe(state, now) else "正在查询…")
                    if (state is ExportStatus.Completed && now < state.expiresAt) TextButton({
                        runAction("正在下载并校验文件…", fileJob = record.id) {
                            exports.download(record)
                            saving = record.id
                            val picker = if (format == ExportFormat.PDF) pdf else zip
                            picker.launch("${record.title}.${format.extension}")
                        }
                    }, enabled = !busy) { Text("下载文件") }
                } else if (record.replayable(now)) {
                    Text("提交结果未确认。继续原请求只导出当时的版本，不含后续编辑。")
                    TextButton({ runAction("正在找回任务…") { problem = exports.submit(record) } }, enabled = !busy) { Text("继续原请求") }
                } else {
                    Text("原请求已过 30 天确认期。重新导出会创建新任务。")
                    TextButton({ start(ExportChoice(record.docId, record.title, format, previous = record.id)) }, enabled = !busy) { Text("确认重新导出") }
                }
                TextButton({ removal = record }, enabled = !busy) {
                    Text(if (record.version == null) "移除记录" else "放弃请求")
                }
            }
            if (records.size > PAGE_SIZE) item {
                Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                    TextButton({ page-- }, enabled = !busy && page > 0) { Text("上一页") }
                    Text("${page + 1} / ${(records.size + PAGE_SIZE - 1) / PAGE_SIZE}")
                    TextButton({ page++ }, enabled = !busy && (page + 1) * PAGE_SIZE < records.size) { Text("下一页") }
                }
            }
        }
    }, confirmButton = { TextButton({ revision++ }, enabled = !busy) { Text("刷新进度") } },
        dismissButton = { TextButton({ visible = false }, enabled = !busy) { Text("关闭") } })
}
