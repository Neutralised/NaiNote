package app.nainote

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.nainote.data.account.Quota
import app.nainote.data.account.QuotaExceeded
import app.nainote.data.account.SyncError
import app.nainote.data.account.Unused
import app.nainote.data.account.quota
import app.nainote.data.account.releaseBody
import app.nainote.data.account.unused
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

private fun size(bytes: Long) = when {
    bytes < 1024 -> "$bytes B"
    bytes < 1048576 -> "%.1f KiB".format(bytes / 1024.0)
    else -> "%.1f MiB".format(bytes / 1048576.0)
}

@Composable
internal fun AssetManager(model: LibraryModel) {
    var visible by remember { mutableStateOf(false) }
    TextButton({ visible = true }, enabled = !model.busy) { Text("附件管理") }
    if (!visible) return
    val scope = rememberCoroutineScope()
    val notes = remember(model.entries) { model.entries.filter { it.cached && !it.trashed && !it.folder } }
    val titles = remember(model.entries) { model.entries.associate { it.docId to it.name } }
    var id by remember { mutableStateOf(notes.firstOrNull()?.docId) }
    val note = notes.find { it.docId == id }
    var menu by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    var quota by remember { mutableStateOf<Quota?>(null) }
    var unused by remember { mutableStateOf<List<Unused>?>(null) }
    var selected by remember { mutableStateOf(emptySet<String>()) }
    var pending by remember { mutableStateOf<String?>(null) }

    suspend fun refresh(list: Boolean) {
        selected = emptySet()
        pending = null
        unused = null
        quota = null
        try {
            val api = model.remote()
            quota = api.quota()
            if (list) unused = api.unused()
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            message += " 请联网后刷新云端数据。"
        }
    }
    fun runAction(block: suspend () -> Unit) {
        if (busy) return
        busy = true
        message = ""
        scope.launch {
            try { block() } catch (e: Exception) {
                if (e is CancellationException) throw e
                message = if (pending != null) "未确认释放结果。可重试同一请求，或刷新清单。"
                    else when (e) {
                        is SyncError, is QuotaExceeded -> e.message.orEmpty()
                        else -> "附件操作失败，请检查网络和登录状态后重试"
                    }
            } finally { busy = false }
        }
    }
    LaunchedEffect(Unit) { runAction { refresh(false) } }
    AlertDialog(onDismissRequest = { if (!busy) visible = false }, title = { Text("附件管理") }, text = {
        LazyColumn(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (pending == null) item {
                Text("本机缓存", style = MaterialTheme.typography.titleMedium)
                if (note == null) Text("请先打开笔记，下载正文。")
                if (notes.isNotEmpty()) Box {
                    OutlinedButton({ menu = true }, enabled = !busy) { Text(note?.name ?: "选择笔记", maxLines = 1); Text(" ▾") }
                    DropdownMenu(menu, { menu = false }, Modifier.heightIn(max = 280.dp)) {
                        notes.forEach { entry -> DropdownMenuItem({ Text(entry.name) }, {
                            menu = false; id = entry.docId; message = ""
                        }) }
                    }
                }
                if (note != null) {
                    TextButton({ runAction { message = model.manageAssets(note.docId, false) } }, enabled = !busy) { Text("下载全部附件") }
                    TextButton({ runAction { message = model.manageAssets(note.docId, true) } }, enabled = !busy) { Text("清理本机已同步附件缓存") }
                    Text("清理只影响本机，离线时可能无法查看附件。", style = MaterialTheme.typography.bodySmall)
                }
            }
            item {
                Text("云端空间", style = MaterialTheme.typography.titleMedium)
                quota?.let { Text("已用 ${size(it.used)} / ${size(it.total)}，上传预留 ${size(it.reserved)}") }
                TextButton({ runAction { refresh(true) } }, enabled = !busy) { Text(if (unused == null) "查看未使用附件" else "刷新清单") }
                if (unused?.isEmpty() == true) Text("没有可释放的云端附件")
                if (pending != null) Text("将永久释放这 ${selected.size} 个云端原件。恢复已删除内容时可能缺少附件。")
                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                if (message.isNotEmpty()) Text(message)
            }
            items(unused.orEmpty().filter { pending == null || it.hash in selected }, key = { it.hash }) { asset ->
                val checked = asset.hash in selected
                Row(Modifier.fillMaxWidth().clickable(!busy && pending == null) {
                    selected = if (checked) selected - asset.hash else selected + asset.hash
                }) {
                    if (pending == null) Checkbox(checked, null, enabled = !busy)
                    Column {
                        Text("${size(asset.size)}  ${asset.hash.take(16)}…")
                        for (ref in asset.refs) Text("隐藏引用，${titles[ref.docId] ?: ref.docId}，页面 ${ref.unitId}" +
                            (ref.blockId?.let { "，图片 $it" } ?: ""), style = MaterialTheme.typography.bodySmall)
                    }
                }
            }
        }
    }, confirmButton = {
        val body = pending
        if (body != null) TextButton({ runAction {
            if (model.releaseAssets(body, selected)) {
                message = "已释放选中的云端附件"
            } else message = "引用已变化，请重新选择并确认。"
            refresh(true)
        } }, enabled = !busy) { Text("确认释放", color = MaterialTheme.colorScheme.error) }
        else if (!unused.isNullOrEmpty()) TextButton({
            pending = releaseBody(unused.orEmpty().filter { it.hash in selected })
            message = ""
        }, enabled = !busy && selected.isNotEmpty()) { Text("释放所选 (${selected.size})") }
    }, dismissButton = { TextButton({ visible = false }, enabled = !busy) { Text("关闭") } })
}
