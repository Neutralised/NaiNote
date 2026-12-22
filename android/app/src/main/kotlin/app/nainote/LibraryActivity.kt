package app.nainote

import android.content.Intent
import android.content.pm.ApplicationInfo
import android.os.Bundle
import android.view.MotionEvent
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.OpenDocument
import androidx.activity.viewModels
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.nainote.core.validNoteTitle
import app.nainote.data.local.LibraryEntry
import app.nainote.feature.ink.PenRouter
import java.text.DateFormat
import java.util.Date

class LibraryActivity : ComponentActivity() {
    private val model by viewModels<LibraryModel>()
    private val router = PenRouter()
    override fun dispatchTouchEvent(event: MotionEvent) = router.dispatch(event) { super.dispatchTouchEvent(it) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val samples = Intent("app.nainote.SAMPLES").setPackage(packageName)
            .takeIf { applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0 }
        setContent { LibraryScreen(model, router, samples?.let { { startActivity(it) } }) }
    }
}

@Composable
fun LibraryScreen(model: LibraryModel, router: PenRouter, samples: (() -> Unit)? = null) {
    MaterialTheme(colorScheme = lightColorScheme(primary = Color(0xFF00685C), surface = Color.White)) {
        Surface(color = Color(0xFFF0F4F3)) {
            Column(Modifier.fillMaxSize().safeDrawingPadding()) {
                val note = model.editor
                if (note == null) Library(model, samples)
                else key(note.entry.docId) {
                    val failed = note.reader.saveError != null
                    var confirm by rememberSaveable { mutableStateOf(false) }
                    val leave = { if (failed) confirm = true else model.close() }
                    BackHandler(onBack = leave)
                    if (confirm && failed) AlertDialog(
                        onDismissRequest = { confirm = false },
                        title = { Text("放弃未保存的更改？") },
                        text = { Text("返回后将丢失尚未保存的笔迹和操作。已保存的内容会保留。") },
                        confirmButton = {
                            TextButton({ model.close(discardUnsaved = true) }) { Text("放弃并返回") }
                        },
                        dismissButton = { TextButton({ confirm = false }) { Text("继续编辑") } }
                    )
                    Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                        TextButton(onClick = leave, enabled = failed || (!note.reader.ink.busy && !note.reader.ink.editing && !note.reader.pageBusy)) {
                            Text("返回笔记库")
                        }
                        Text(note.entry.name, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleMedium)
                    }
                    NoteEditor(router, note.reader, note.file, note.document, model.tools,
                        { model.tools = it }, note.status) { note.status = it }
                }
            }
        }
    }
}

@Composable
private fun Library(model: LibraryModel, samples: (() -> Unit)?) {
    val picker = rememberLauncherForActivityResult(OpenDocument()) { uri -> uri?.let(model::importPdf) }
    var trash by rememberSaveable { mutableStateOf(false) }
    var search by rememberSaveable { mutableStateOf("") }
    var dialog by rememberSaveable { mutableStateOf<String?>(null) }
    BackHandler(trash) { trash = false; search = "" }
    Column(Modifier.fillMaxSize().padding(horizontal = 20.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Row(Modifier.fillMaxWidth().padding(top = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(if (trash) "回收站" else "本地笔记", Modifier.weight(1f), style = MaterialTheme.typography.headlineSmall)
            if (samples != null && !trash) TextButton(onClick = samples) { Text("样本") }
            TextButton(onClick = { trash = !trash; search = "" }, enabled = !model.busy) {
                Text(if (trash) "返回笔记库" else "回收站")
            }
        }
        if (!trash) Row(Modifier.fillMaxWidth().padding(vertical = 12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Button({ dialog = "" }, Modifier.weight(1f), enabled = !model.busy) { Text("新建笔记") }
            OutlinedButton({ picker.launch(arrayOf("application/pdf")) }, Modifier.weight(1f), enabled = !model.busy) { Text("导入 PDF") }
        }
        OutlinedTextField(search, { search = it }, Modifier.fillMaxWidth(), singleLine = true, label = { Text("搜索笔记") })
        Spacer(Modifier.height(12.dp))
        if (model.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        model.verifiedName?.let { Text("《$it》的 PDF 原件与导入时一致") }
        model.error?.let {
            Text(it, color = MaterialTheme.colorScheme.error)
            TextButton(onClick = model::refresh) { Text("刷新笔记库") }
        }
        val entries = model.entries.filter { it.trashed == trash && it.name.contains(search.trim(), ignoreCase = true) }
        if (entries.isEmpty() && !model.busy && model.error == null) {
            Spacer(Modifier.height(60.dp))
            Text(when {
                search.isNotBlank() -> "没有匹配的笔记"
                trash -> "回收站为空"
                else -> "新建空白笔记，或导入 PDF 开始批注"
            })
        }
        LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp), contentPadding = PaddingValues(vertical = 10.dp)) {
            items(entries, key = { it.docId }) { entry ->
                NoteRow(entry, !model.busy, { model.open(entry) }, { dialog = entry.docId }, { model.trash(entry) },
                    { model.verify(entry) })
            }
        }
    }
    dialog?.let { id ->
        val entry = model.entries.find { it.docId == id }
        NameDialog(entry, { dialog = null }) { name, pages ->
            dialog = null
            search = ""
            if (id.isEmpty()) model.create(name, pages) else model.rename(id, name)
        }
    }
}

@Composable
private fun NoteRow(entry: LibraryEntry, enabled: Boolean, open: () -> Unit, rename: () -> Unit, trash: () -> Unit,
                    verify: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val modified = remember(entry.modified) { DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT).format(Date(entry.modified)) }
    Surface(shape = MaterialTheme.shapes.medium) {
        Row(Modifier.fillMaxWidth().clickable(enabled && !entry.trashed, onClick = open).padding(14.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(entry.name, maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
                Text("${if (entry.pdf) "PDF" else "手写"} · ${entry.pages} 页 · $modified",
                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            if (entry.trashed) TextButton(trash, enabled = enabled) { Text("恢复") }
            else Box {
                TextButton({ menu = true }, enabled = enabled) { Text("更多") }
                DropdownMenu(menu, { menu = false }) {
                    DropdownMenuItem({ Text("重命名") }, { menu = false; rename() })
                    if (entry.pdf) DropdownMenuItem({ Text("检查原件") }, { menu = false; verify() })
                    DropdownMenuItem({ Text("移入回收站") }, { menu = false; trash() })
                }
            }
        }
    }
}

@Composable
private fun NameDialog(entry: LibraryEntry?, dismiss: () -> Unit, confirm: (String, Int) -> Unit) {
    var name by rememberSaveable { mutableStateOf(entry?.name.orEmpty()) }
    var pages by rememberSaveable { mutableStateOf("1") }
    val count = pages.toIntOrNull() ?: 0
    val valid = remember(name) { validNoteTitle(name) }
    AlertDialog(onDismissRequest = dismiss, title = { Text(if (entry == null) "新建空白笔记" else "重命名") }, text = {
        Column {
            OutlinedTextField(name, { name = it }, singleLine = true, label = { Text("笔记名称") },
                isError = name.isNotEmpty() && !valid,
                supportingText = { Text("1–255 个字符，不能包含换行或控制字符") })
            if (entry == null) OutlinedTextField(pages, { pages = it }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number), isError = count !in 1..100,
                label = { Text("A4 空白页数（1–100）") })
        }
    }, confirmButton = {
        TextButton({ confirm(name, count) }, enabled = valid && count in 1..100) {
            Text(if (entry == null) "创建" else "保存")
        }
    }, dismissButton = { TextButton(dismiss) { Text("取消") } })
}
