package app.nainote

import android.graphics.Bitmap
import android.util.LruCache
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.dp
import app.nainote.data.core.PageOp
import app.nainote.data.core.ReaderSession
import app.nainote.feature.ink.InkOverlay
import app.nainote.feature.ink.InkToolbar
import app.nainote.feature.ink.InkTools
import app.nainote.feature.ink.PenRouter
import app.nainote.feature.ink.rememberInkPalette
import app.nainote.feature.ink.rememberInkPresets
import app.nainote.data.pdf.OpenPdf
import app.nainote.feature.reader.PageManagerPanel
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import app.nainote.feature.reader.MarkdownSection
import app.nainote.feature.reader.title
import app.nainote.feature.reader.Chapters
import app.nainote.feature.reader.LocalChapters
import app.nainote.feature.reader.LocalBlockBrush
import app.nainote.feature.reader.BlockBrush
import app.nainote.feature.reader.Reader
import app.nainote.feature.reader.WritingPage
import java.io.File

@Composable
internal fun NoteEditor(router: PenRouter, reader: ReaderSession, file: File?,
                        tools: InkTools, select: (InkTools) -> Unit, status: String,
                        pdfRevision: Int = 0, onPdfFailure: ((String) -> Unit)? = null,
                        owner: Chapters? = null, report: (String) -> Unit) {
    val session = reader.ink
    val palette = rememberInkPalette()
    val presetStore = rememberInkPresets()
    LaunchedEffect(presetStore) {
        val loaded = presetStore.load()
        if (loaded != tools.presets) select(tools.copy(presets = loaded))
    }
    val selectAndPersist: (InkTools) -> Unit = { next ->
        for ((id, brush) in next.presets) {
            if (brush != tools.presets[id]) presetStore.save(id, brush)
        }
        select(next)
    }
    val activeColor = tools.brush.color(palette)
    val currentDoc = reader.document
    val listState = rememberLazyListState()
    val thumbCache = remember(reader, pdfRevision) { LruCache<String, Bitmap>(24) }
    var openPdf by remember(reader, pdfRevision) { mutableStateOf<OpenPdf?>(null) }
    var showPages by rememberSaveable { mutableStateOf(false) }

    val drafting by remember(reader) { derivedStateOf { reader.chapterDraft != null } }
    val busy = reader.pageBusy || session.busy || session.editing || reader.saveError != null
    val chapters = owner ?: remember(reader) { Chapters(reader, report) }
    DisposableEffect(chapters) { onDispose { chapters.close() } }
    LaunchedEffect(chapters.focus) {
        val id = chapters.focus ?: return@LaunchedEffect
        val index = reader.document?.let { chapters.display(it).indexOfFirst { item -> item.unitId == id } } ?: -1
        if (index >= 0) listState.scrollToItem(index)
        if (chapters.focus == id) chapters.focus = null
    }
    val pageError: (String) -> Unit = { report("页面操作失败 · $it") }
    var adding by remember(reader) { mutableStateOf(false) }
    val choosePage: () -> Unit = { adding = true }
    if (adding && currentDoc != null) {
        var after by remember { mutableStateOf<String?>(null) }
        val units = remember(currentDoc) { currentDoc.visible.filterNot { it is MarkdownSection && it.content == null } }
        val numbers = chapters.display(currentDoc, true).filterIsInstance<WritingPage>().mapIndexed { i, p -> p.unitId to i+1 }.toMap()
        fun insert(markdown: Boolean) { adding = false; chapters.addPage(after, markdown) }
        AlertDialog(onDismissRequest = { adding = false }, title = { Text("添加页面") }, text = {
            Column {
                Text("插入位置")
                LazyColumn(Modifier.heightIn(max = 240.dp)) {
                    item { TextButton(onClick = { after = null }) { Text(if (after == null) "✓ 文末" else "文末") } }
                    itemsIndexed(units, key = { _, unit -> unit.unitId }) { _, unit ->
                        val label = if (unit is MarkdownSection) {
                            val first = unit.sheets.firstNotNullOfOrNull { numbers[it.unitId] }
                            val last = unit.sheets.asReversed().firstNotNullOfOrNull { numbers[it.unitId] }
                            val range = when {
                                first == null -> "尚未排版"
                                first == last -> "第 $first 页"
                                else -> "第 $first–$last 页"
                            }
                            "$range · " + (if (unit.standalone) "Markdown 页面" else "批注") + " ${unit.title().take(16)} · 整章之后"
                        } else "第 ${numbers[unit.unitId]} 页之后"
                        TextButton(onClick = { after = unit.unitId }) { Text((if (after == unit.unitId) "✓ " else "") + label) }
                    }
                }
            }
        }, confirmButton = {
            Row {
                TextButton(onClick = { insert(false) }) { Text("纯手写页") }
                TextButton(onClick = { insert(true) }) { Text("Markdown 页面") }
            }
        }, dismissButton = { TextButton(onClick = { adding = false }) { Text("取消") } })
    }
    val rotatePage: (WritingPage) -> Unit = { page ->
        val next = (page.space.degrees + 90) % 360
        chapters.finish {
            reader.editPage(PageOp.Rotate(page.unitId, next), onError = pageError) {
                report("已旋转至 ${next}°")
            }
        }
    }

    InkToolbar(
        tools = tools,
        palette = palette,
        session = session,
        onHistory = { id, action ->
            val index = currentDoc?.let { chapters.display(it, true).filterIsInstance<WritingPage>() }?.indexOfFirst { it.unitId == id } ?: -1
            report(if (index >= 0) "第 ${index + 1} 页 · $action" else action)
        },
        select = selectAndPersist,
        pageBusy = reader.pageBusy || drafting || chapters.switching,
        pagesOpen = showPages,
        onAddPage = if (currentDoc != null) choosePage else null,
        onManagePages = if (currentDoc != null) { { showPages = !showPages } } else null,
    )
    Row(Modifier.fillMaxWidth().padding(horizontal = 18.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Text(status, Modifier.weight(1f).padding(end = 8.dp)
            .horizontalScroll(rememberScrollState()), maxLines = 1,
            style = MaterialTheme.typography.labelMedium)
        if (currentDoc != null) chapters.Controls(currentDoc, busy || chapters.switching, listState)
        when {
            reader.saveError != null -> TextButton(onClick = reader::retrySave) {
                Text("保存失败，点击重试", color = MaterialTheme.colorScheme.error)
            }
            currentDoc != null -> Text(when {
                session.editing -> "编辑中"
                session.busy || reader.pageBusy || drafting -> "保存中"
                else -> "已保存到本机"
            },
                style = MaterialTheme.typography.labelMedium)
        }
    }
    HorizontalDivider()
    if (currentDoc == null) LinearProgressIndicator(Modifier.fillMaxWidth())
    else BoxWithConstraints(Modifier.fillMaxSize()) {
        val panelWidth = if (maxWidth < 600.dp) maxWidth * 0.72f else 300.dp
        Row(Modifier.fillMaxSize()) {
            CompositionLocalProvider(LocalChapters provides chapters, LocalBlockBrush provides BlockBrush(tools, activeColor)) {
            Reader(
                file = file,
                note = currentDoc,
                modifier = Modifier.weight(1f).fillMaxHeight(),
                listState = listState,
                busy = busy,
                onRotate = rotatePage,
                onAddPage = choosePage,
                onOpenPages = { showPages = true },
                onPdfChanged = { openPdf = it },
                pdfRevision = pdfRevision,
                onPdfFailure = onPdfFailure,
            ) { page, ordinal, zoom ->
                InkOverlay(router, page.space, zoom, session.page(page.unitId), tools, activeColor) {
                    report("第 ${ordinal} 页 · $it")
                }
            }
            }
            if (showPages) {
                VerticalDivider()
                PageManagerPanel(
                    note = currentDoc,
                    pdf = openPdf,
                    ink = session,
                    cache = thumbCache,
                    busy = busy || chapters.locked,
                    chapters = chapters,
                    onJump = { id -> chapters.jump(currentDoc, id) },
                    onAddPage = choosePage,
                    onRotate = rotatePage,
                    onMove = { page, to ->
                        chapters.finish { reader.editPage(PageOp.Move(page.unitId, to), onError = pageError) { updated ->
                            chapters.jump(updated, page.unitId)
                            report("已移动") }
                        }
                    },
                    onDelete = { page ->
                        chapters.finish {
                            reader.editPage(PageOp.Delete(page.unitId), onError = pageError) {
                                report("已移入已删除页面")
                            }
                        }
                    },
                    onRestore = { page ->
                        chapters.finish {
                            reader.editPage(PageOp.Restore(page.unitId), onError = pageError) {
                                report("已恢复页面")
                            }
                        }
                    },
                    onClose = { showPages = false },
                    modifier = Modifier.width(panelWidth).fillMaxHeight().graphicsLayer(),
                )
            }
        }
    }
}
