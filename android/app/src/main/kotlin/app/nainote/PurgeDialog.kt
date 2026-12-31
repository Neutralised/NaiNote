package app.nainote

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.nainote.data.account.SyncError
import app.nainote.data.local.PurgePreview
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
internal fun PurgeDialog(model: LibraryModel, id: String, online: Boolean, dismiss: () -> Unit) {
    // Losing the dialog also loses the request. Rotation/restart never resubmits it.
    val scope = rememberCoroutineScope()
    var preview by remember { mutableStateOf<PurgePreview?>(null) }
    var busy by remember { mutableStateOf(false) }
    var uncertain by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    fun perform(confirmed: PurgePreview?) {
        if (busy || !online) return
        busy = true
        message = if (confirmed == null) "正在核对目录和笔记版本…" else "正在删除…"
        scope.launch {
            try {
                if (confirmed == null) {
                    preview = model.preparePurge(id)
                    message = ""
                } else if (model.purge(confirmed)) dismiss()
                else {
                    uncertain = false
                    preview = null
                    message = "目录或笔记已变化。请刷新删除范围，重新确认。"
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                uncertain = confirmed != null
                message = if (uncertain) "未确认删除结果。可重试同一请求，或关闭后查看同步结果。"
                    else if (e is SyncError) e.message.orEmpty() else "无法核对删除范围，请联网后刷新。"
            } finally { busy = false }
        }
    }
    LaunchedEffect(id) { perform(null) }
    AlertDialog(onDismissRequest = { if (!busy) dismiss() }, title = { Text("彻底删除") }, text = {
        Column {
            preview?.let { request ->
                Text("以下 ${request.rows.size} 项将从云端和所有设备的目录中永久删除，无法恢复。")
                LazyColumn(Modifier.heightIn(max = 280.dp)) {
                    items(request.rows) { Text(it, Modifier.padding(vertical = 6.dp)) }
                }
            }
            if (!online) Text("仅联网时可以彻底删除")
            else if (message.isNotEmpty()) Text(message)
        }
    }, confirmButton = {
        TextButton({ perform(preview) }, enabled = !busy && online) {
            Text(when {
                preview == null -> "刷新删除范围"
                uncertain -> "重试同一请求"
                else -> "确认彻底删除"
            }, color = if (preview == null) LocalContentColor.current else MaterialTheme.colorScheme.error)
        }
    }, dismissButton = { TextButton(dismiss, enabled = !busy) { Text("取消") } })
}
