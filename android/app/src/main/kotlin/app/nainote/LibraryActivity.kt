package app.nainote

import app.nainote.feature.reader.Chapters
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
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.selection.SelectionContainer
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
import app.nainote.feature.reader.Page
import java.text.DateFormat
import java.util.Date

class LibraryActivity : ComponentActivity() {
    private val accounts by viewModels<AccountModel>()
    private val router = PenRouter()
    override fun dispatchTouchEvent(event: MotionEvent) = router.dispatch(event) { super.dispatchTouchEvent(it) }

    override fun onResume() {
        super.onResume()
        accounts.active.connected()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val samples = Intent("app.nainote.SAMPLES").setPackage(packageName)
            .takeIf { applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0 }
        setContent {
            val workspace = accounts.active
            key(workspace) {
                LibraryScreen(workspace.library, router, samples?.let { { startActivity(it) } },
                    online = accounts.connected && workspace.accessToken != null) {
                    AccountMenu(accounts)
                }
            }
        }
    }
}

@Composable
fun LibraryScreen(model: LibraryModel, router: PenRouter, samples: (() -> Unit)? = null,
                  online: Boolean = false, account: @Composable () -> Unit = {}) {
    MaterialTheme(colorScheme = lightColorScheme(primary = Color(0xFF00685C), surface = Color.White)) {
        Surface(color = Color(0xFFF0F4F3)) {
            Column(Modifier.fillMaxSize().safeDrawingPadding()) {
                val note = model.editor
                if (note == null) Library(model, samples, online, account)
                else key(note.entry.docId) {
                    val failed = note.reader.saveError != null
                    var confirm by rememberSaveable { mutableStateOf(false) }
                    val chapters = remember(note.reader) { Chapters(note.reader) { note.status = it } }
                    LaunchedEffect(note) {
                        if (note.editOnOpen) {
                            note.editOnOpen = false
                            val section = note.reader.document?.visible?.singleOrNull() as? app.nainote.feature.reader.MarkdownSection
                            if (section != null) chapters.edit(section)
                        }
                    }
                    val leave = { if (failed) confirm = true else chapters.finish { model.close() } }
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
                        TextButton(onClick = leave, enabled = failed || (!note.reader.ink.busy && !note.reader.ink.editing && !chapters.switching && !note.reader.pageBusy)) {
                            Text("返回笔记库")
                        }
                        Text(note.entry.name, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleMedium)
                        if (model.recovering) Text("恢复副本 · 修改仅存本机", style = MaterialTheme.typography.labelMedium)
                        else if (model.cloud.isNotEmpty()) TextButton(onClick = model::sync) { Text(model.cloud) }
                        if (note.pdfHash != null) PdfOriginal(note, model)
                    }
                    NoteEditor(router, note.reader, note.file, model.tools,
                        { model.tools = it }, note.status, note.pdfRevision, owner = chapters, onPdfFailure = {
                            note.file = null
                            note.pdfIssue = it
                            note.status = it
                        }) { note.status = it }
                }
            }
        }
    }
}

@Composable
private fun PdfOriginal(note: OpenNote, model: LibraryModel) {
    val id = note.entry.docId
    val picker = rememberLauncherForActivityResult(OpenDocument()) { uri ->
        if (uri != null) model.recoverPdf(id, uri)
    }
    var details by rememberSaveable { mutableStateOf(false) }
    val missing = note.file == null
    val ink = note.reader.ink
    TextButton(onClick = { details = true }, enabled = !ink.editing && !ink.busy && !note.reader.pageBusy) {
        if (missing) Text("底图暂缺 · 补回原件", color = MaterialTheme.colorScheme.error)
        else Text("PDF 原件")
    }
    if (note.checkingPdf) {
        AlertDialog(onDismissRequest = {}, title = { Text("正在校验 PDF 原件…") },
            text = { LinearProgressIndicator(Modifier.fillMaxWidth()) }, confirmButton = {})
    } else if (details) {
        val doc = note.reader.document ?: return
        val pages = doc.sheets.mapIndexedNotNull { i, sheet -> if (sheet is Page) i + 1 else null }
        val deleted = doc.allPages.size - pages.size
        AlertDialog(onDismissRequest = { details = false }, title = { Text("PDF 原件") }, text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                if (missing) Text("底图暂不可用，仍可在原页面书写和擦除。")
                note.pdfIssue?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                Text("请选择导入时的同一份 PDF。文件名可以不同，内容必须完全一致。")
                SelectionContainer { Text("SHA-256\n${note.pdfHash}", style = MaterialTheme.typography.bodySmall) }
                if (pages.isNotEmpty()) Text("关联页码　${pages.joinToString("、")}")
                if (deleted > 0) Text("已删除页面中另有 $deleted 页")
            }
        }, confirmButton = {
            TextButton({ details = false; picker.launch(arrayOf("application/pdf")) }) { Text("选择原件") }
        }, dismissButton = {
            TextButton({ details = false; model.recoverPdf(id) }) { Text(if (missing) "重试加载" else "检查原件") }
        })
    }
}

@Composable
private fun Library(model: LibraryModel, samples: (() -> Unit)?, online: Boolean, account: @Composable () -> Unit) {
    var creationParent by rememberSaveable { mutableStateOf<String?>(null) }
    val picker = rememberLauncherForActivityResult(OpenDocument()) { uri -> uri?.let { model.importPdf(it, creationParent) } }
    val markdownPicker = rememberLauncherForActivityResult(OpenDocument()) { uri -> uri?.let { model.importMarkdown(it, creationParent) } }
    var choosing by remember { mutableStateOf(false) }
    val trash = model.inTrash
    var purging by remember { mutableStateOf<String?>(null) }
    var discarding by remember { mutableStateOf<LibraryEntry?>(null) }
    var search by rememberSaveable { mutableStateOf("") }
    var dialog by rememberSaveable { mutableStateOf<String?>(null) }
    var moving by rememberSaveable { mutableStateOf<String?>(null) }
    val folders = remember(model.entries) { model.entries.filter { it.folder && !it.trashed }.associateBy { it.docId } }
    val current = folders[model.folderId]
    fun enter(id: String?) { model.folderId = id; search = "" }
    LaunchedEffect(current, model.folderId) {
        if (current == null && model.folderId != null) enter(null)
    }
    BackHandler(trash || current != null || search.isNotEmpty()) {
        when {
            search.isNotEmpty() -> search = ""
            trash -> model.inTrash = false
            else -> enter(current?.parent)
        }
    }
    Column(Modifier.fillMaxSize().padding(horizontal = 20.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Row(Modifier.fillMaxWidth().padding(top = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(if (trash) "回收站" else if (model.syncStatus.isNotEmpty()) "我的笔记" else "本地笔记", Modifier.weight(1f), style = MaterialTheme.typography.headlineSmall)
            if (samples != null && !trash) TextButton(onClick = samples) { Text("样本") }
            TextButton(onClick = { model.inTrash = !trash; search = "" }, enabled = !model.busy) {
                Text(if (trash) "返回笔记库" else "回收站")
            }
        }
        account()
        if (model.syncStatus.isNotEmpty()) {
            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.SpaceBetween) {
                TextButton(onClick = model::sync) { Text(model.syncStatus) }
                ExportManager(model)
                AssetManager(model)
                TextButton(onClick = model::chooseLocal, enabled = !model.busy) { Text("复制本地笔记") }
            }
            val count = model.entries.count { it.recovery }
            if (count > 0) TextButton({ model.inTrash = true; search = "" }) { Text("回收站中有 $count 份本机恢复副本") }
            else Text(if (trash) "彻底删除需要联网，删除前请核对范围。" else "目录和正文自动同步，打开笔记时按需下载附件。", style = MaterialTheme.typography.bodySmall)
        }
        model.selection?.let { CopyLocal(model, it) }
        if (!trash) Row(Modifier.fillMaxWidth().padding(vertical = 12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Button({ creationParent = model.folderId; dialog = "" }, Modifier.weight(1f), enabled = !model.busy) { Text("新建笔记") }
            OutlinedButton({ creationParent = model.folderId; dialog = "folder" }, Modifier.weight(1f), enabled = !model.busy,
                contentPadding = PaddingValues(horizontal = 4.dp)) { Text("新建文件夹") }
            Box(Modifier.weight(1f)) {
                OutlinedButton({ choosing = true }, Modifier.fillMaxWidth(), enabled = !model.busy) { Text("导入文件") }
                DropdownMenu(choosing, { choosing = false }) {
                    DropdownMenuItem({ Text("导入 PDF") }, { choosing = false; creationParent = model.folderId; picker.launch(arrayOf("application/pdf")) })
                    DropdownMenuItem({ Text("导入 Markdown (.md)") }, { choosing = false; creationParent = model.folderId; markdownPicker.launch(arrayOf("*/*")) })
                }
            }
        }
        OutlinedTextField(search, { search = it }, Modifier.fillMaxWidth(), singleLine = true, label = { Text("搜索笔记和文件夹") })
        if (!trash && current != null) FolderPath(current, folders, ::enter)
        Spacer(Modifier.height(12.dp))
        if (model.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        model.verifiedName?.let { Text("《$it》的 PDF 原件与导入时一致") }
        if (model.selection == null) model.error?.let {
            Text(it, color = MaterialTheme.colorScheme.error)
            TextButton(onClick = model::refresh) { Text("刷新笔记库") }
        }
        val entries = remember(model.entries, trash, current, search) {
            val text = search.trim()
            model.entries.filter { it.trashed == trash &&
                (if (text.isNotEmpty()) it.name.contains(text, ignoreCase = true) else trash || it.parent == current?.docId) }
        }
        if (entries.isEmpty() && !model.busy && model.error == null) {
            Spacer(Modifier.height(60.dp))
            Text(when {
                search.isNotBlank() -> "没有匹配的笔记或文件夹"
                trash -> "回收站为空"
                current != null -> "文件夹为空"
                else -> "新建笔记，或导入 PDF、Markdown 文件"
            })
        }
        LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp), contentPadding = PaddingValues(vertical = 10.dp)) {
            items(entries, key = { it.docId }) { entry ->
                NoteRow(entry, !model.busy, { if (entry.folder) enter(entry.docId) else model.open(entry) },
                    { dialog = entry.docId }, { model.trash(entry) }, { model.verify(entry) }, { moving = entry.docId },
                    online = online, purge = if (model.syncStatus.isNotEmpty()) { { purging = entry.docId } } else null,
                    save = { model.saveRecovery(entry.docId) }, discard = { discarding = entry })
            }
        }
    }
    purging?.let { id -> PurgeDialog(model, id, online) { purging = null } }
    discarding?.let { copy ->
        AlertDialog(onDismissRequest = { discarding = null }, title = { Text("丢弃本机恢复副本？") },
            text = { Text("《${copy.name}》中本机独有的编辑和附件可能永久丢失。已另存的新笔记不受影响。") },
            confirmButton = {
                TextButton({ discarding = null; model.discardRecovery(copy.docId) }, enabled = !model.busy) {
                    Text("确认丢弃", color = MaterialTheme.colorScheme.error)
                }
            }, dismissButton = { TextButton({ discarding = null }) { Text("取消") } })
    }
    moving?.let { id ->
        val item = model.entries.find { it.docId == id && !it.trashed }
        if (item == null) LaunchedEffect(id) { moving = null }
        else MoveDialog(item, folders, { moving = null }) { parent ->
            moving = null
            model.move(id, parent)
        }
    }
    dialog?.let { id ->
        val entry = model.entries.find { it.docId == id }
        val lost = (id.isEmpty() || id == "folder") && creationParent != null && creationParent !in folders
        val parent = if (lost) null else creationParent
        NameDialog(entry, id == "folder" || entry?.folder == true, lost, { dialog = null }) { name, pages, markdown ->
            dialog = null
            search = ""
            when {
                id == "folder" -> model.createFolder(name, parent)
                id.isNotEmpty() -> model.rename(id, name)
                markdown -> model.createMarkdown(name, parent)
                else -> model.create(name, pages, parent)
            }
        }
    }
}

@Composable
private fun FolderPath(current: LibraryEntry?, folders: Map<String, LibraryEntry>, enter: (String?) -> Unit) {
    val path = remember(current, folders) { generateSequence(current) { folders[it.parent] }.toList().asReversed() }
    val scroll = rememberScrollState()
    LaunchedEffect(path, scroll.maxValue) { scroll.scrollTo(scroll.maxValue) }
    Row(Modifier.fillMaxWidth().horizontalScroll(scroll), verticalAlignment = Alignment.CenterVertically) {
        TextButton({ enter(null) }) { Text("根目录") }
        for (folder in path) {
            Text("›")
            TextButton({ enter(folder.docId) }) {
                Text(folder.name, Modifier.widthIn(max = 180.dp), maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
private fun MoveDialog(item: LibraryEntry, folders: Map<String, LibraryEntry>, dismiss: () -> Unit, move: (String?) -> Unit) {
    var destination by rememberSaveable { mutableStateOf<String?>(null) }
    val current = folders[destination]
    if (destination != null && current == null) {
        LaunchedEffect(destination) { dismiss() }
        return
    }
    val choices = folders.values.filter { it.parent == destination && it.docId != item.docId }
    AlertDialog(onDismissRequest = dismiss, title = { Text("移动到") }, text = {
        Column {
            Text(item.name, maxLines = 2, overflow = TextOverflow.Ellipsis)
            FolderPath(current, folders) { destination = it }
            if (choices.isEmpty()) Text("没有可选的子文件夹")
            else LazyColumn(Modifier.heightIn(max = 300.dp)) {
                items(choices, key = { it.docId }) { folder ->
                    Row(Modifier.fillMaxWidth().clickable { destination = folder.docId }.padding(12.dp)) {
                        Text(folder.name, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis)
                        Text("›")
                    }
                }
            }
        }
    }, confirmButton = {
        TextButton({ move(destination) }, enabled = destination != item.parent) { Text("移动到这里") }
    }, dismissButton = { TextButton(dismiss) { Text("取消") } })
}

@Composable
private fun CopyLocal(model: LibraryModel, choice: CopySelection) {
    val (notes, selected) = choice
    AlertDialog(onDismissRequest = model::dismissLocal,
        title = { Text("复制本地笔记") },
        text = {
            Column {
                Text(if (notes.isEmpty()) "本地没有可复制的笔记" else "将所选笔记和可用附件复制到当前账号。本地原件会保留。")
                model.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                LazyColumn(Modifier.heightIn(max = 340.dp)) {
                    items(notes, key = { it.docId }) { note ->
                        Row(Modifier.fillMaxWidth().clickable(!model.busy) { model.toggleLocal(note.docId) },
                            verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = note.docId in selected, onCheckedChange = null, modifier = Modifier.padding(12.dp))
                            Column {
                                Text(note.name)
                                Text(DateFormat.getDateTimeInstance().format(Date(note.modified)), style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
            }
        }, confirmButton = {
            TextButton(model::copyLocal, enabled = !model.busy && selected.isNotEmpty()) { Text("复制所选 (${selected.size})") }
        }, dismissButton = {
            TextButton(model::dismissLocal, enabled = !model.busy) { Text("取消") }
        })
}

@Composable
private fun NoteRow(entry: LibraryEntry, enabled: Boolean, open: () -> Unit, rename: () -> Unit, trash: () -> Unit,
                    verify: () -> Unit, move: () -> Unit, online: Boolean, purge: (() -> Unit)?, save: () -> Unit, discard: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val modified = remember(entry.modified) { DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT).format(Date(entry.modified)) }
    Surface(shape = MaterialTheme.shapes.medium) {
        Row(Modifier.fillMaxWidth().clickable(enabled && (!entry.trashed || entry.recovery), onClick = open).padding(14.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(entry.name, maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
                if (entry.recovery) Text("本机恢复副本 · 点击阅读", color = MaterialTheme.colorScheme.primary)
                Text(if (entry.folder) "文件夹" else if (!entry.cached) "正文未下载" else if (entry.pages == 0) "笔记 · $modified" else "${if (entry.pdf) "PDF" else "手写"} · ${entry.pages} 页 · $modified",
                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            if (entry.recovery) Box {
                TextButton({ menu = true }, enabled = enabled) { Text("更多") }
                DropdownMenu(menu, { menu = false }) {
                    DropdownMenuItem({ Text("另存为新笔记") }, { menu = false; save() })
                    DropdownMenuItem({ Text("丢弃副本") }, { menu = false; discard() })
                }
            } else if (entry.trashed) {
                TextButton(trash, enabled = enabled) { Text("恢复") }
                if (purge != null) TextButton(purge, enabled = enabled && online) {
                    Text("彻底删除", color = MaterialTheme.colorScheme.error)
                }
            }
            else Box {
                TextButton({ menu = true }, enabled = enabled) { Text("更多") }
                DropdownMenu(menu, { menu = false }) {
                    DropdownMenuItem({ Text("重命名") }, { menu = false; rename() })
                    DropdownMenuItem({ Text("移动到") }, { menu = false; move() })
                    if (entry.pdf) DropdownMenuItem({ Text("检查原件") }, { menu = false; verify() })
                    DropdownMenuItem({ Text("移入回收站") }, { menu = false; trash() })
                }
            }
        }
    }
}

@Composable
private fun NameDialog(entry: LibraryEntry?, folder: Boolean, lost: Boolean, dismiss: () -> Unit, confirm: (String, Int, Boolean) -> Unit) {
    var name by rememberSaveable { mutableStateOf(entry?.name.orEmpty()) }
    var markdown by rememberSaveable { mutableStateOf(false) }
    var pages by rememberSaveable { mutableStateOf("1") }
    val count = pages.toIntOrNull() ?: 0
    val valid = remember(name) { validNoteTitle(name) }
    AlertDialog(onDismissRequest = dismiss, title = { Text(if (entry != null) "重命名" else if (folder) "新建文件夹" else "新建笔记") }, text = {
        Column {
            if (lost) Text("原文件夹已不可用，可改在根目录创建。")
            OutlinedTextField(name, { name = it }, singleLine = true, label = { Text(if (folder) "文件夹名称" else "笔记名称") },
                isError = name.isNotEmpty() && !valid,
                supportingText = { Text("1–255 个字符，不能包含换行或控制字符") })
            if (entry == null && !folder) Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                FilterChip(!markdown, { markdown = false }, { Text("空白画布") })
                FilterChip(markdown, { markdown = true }, { Text("Markdown") })
            }
            if (entry == null && !folder && !markdown) OutlinedTextField(pages, { pages = it }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number), isError = count !in 1..100,
                label = { Text("A4 空白页数（1–100）") })
        }
    }, confirmButton = {
        TextButton({ confirm(name, count, markdown) }, enabled = valid && (markdown || count in 1..100)) {
            Text(if (lost) "在根目录创建" else if (entry == null) "创建" else "保存")
        }
    }, dismissButton = { TextButton(dismiss) { Text("取消") } })
}
