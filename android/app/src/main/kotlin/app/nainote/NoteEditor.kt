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
import app.nainote.feature.reader.NoteView
import app.nainote.data.pdf.OpenPdf
import app.nainote.feature.reader.PageManagerPanel
import app.nainote.feature.reader.Chapters
import app.nainote.feature.reader.LocalChapters
import app.nainote.feature.reader.LocalBlockBrush
import app.nainote.feature.reader.BlockBrush
import app.nainote.feature.reader.Reader
import app.nainote.feature.reader.WritingPage
import kotlinx.coroutines.launch
import java.io.File

@Composable
internal fun NoteEditor(router: PenRouter, reader: ReaderSession, file: File?,
                        tools: InkTools, select: (InkTools) -> Unit, status: String,
                        pdfRevision: Int = 0, onPdfFailure: ((String) -> Unit)? = null,
                        owner: Chapters? = null, report: (String) -> Unit) {
    val session = reader.ink
    val palette = rememberInkPalette()
    val currentDoc = reader.document
    val listState = rememberLazyListState()
    val scope = rememberCoroutineScope()
    val thumbCache = remember(reader, pdfRevision) { LruCache<String, Bitmap>(24) }
    var openPdf by remember(reader, pdfRevision) { mutableStateOf<OpenPdf?>(null) }
    var showPages by rememberSaveable { mutableStateOf(false) }

    val busy = reader.pageBusy || session.busy || session.editing || reader.saveError != null
    val chapters = owner ?: remember(reader) { Chapters(reader, report) }
    DisposableEffect(chapters) { onDispose { chapters.close() } }
    LaunchedEffect(chapters.focus) {
        val id = chapters.focus ?: return@LaunchedEffect
        val index = reader.document?.let { chapters.display(it).indexOfFirst { item -> item.unitId == id } } ?: -1
        if (index >= 0) listState.scrollToItem(index)
        if (chapters.focus == id) chapters.focus = null
    }
    val scrollToSheet: (NoteView, Int) -> Unit = { doc, sheetIndex ->
        val sheet = doc.sheets.getOrNull(sheetIndex)
        val itemIndex = if (sheet != null) chapters.display(doc).indexOfFirst { it.unitId == sheet.unitId } else -1
        if (itemIndex >= 0) scope.launch { listState.scrollToItem(itemIndex) }
    }
    val pageError: (String) -> Unit = { report("页面操作失败 · $it") }
    val addBlank: () -> Unit = {
        reader.editPage(PageOp.AddBlank, onError = pageError) { updated ->
            scrollToSheet(updated, updated.sheets.lastIndex)
            report("已追加第 ${updated.sheets.size} 页")
        }
    }
    val rotatePage: (WritingPage) -> Unit = { page ->
        val next = (page.space.degrees + 90) % 360
        reader.editPage(PageOp.Rotate(page.unitId, next), onError = pageError) {
            report("已旋转至 ${next}°")
        }
    }

    InkToolbar(
        tools = tools,
        palette = palette,
        session = session,
        onHistory = { id, action ->
            val index = currentDoc?.sheets?.indexOfFirst { it.unitId == id } ?: -1
            report(if (index >= 0) "第 ${index + 1} 页 · $action" else action)
        },
        select = select,
        pageBusy = reader.pageBusy || chapters.pending.isNotEmpty() || chapters.switching,
        pagesOpen = showPages,
        onAddBlank = if (currentDoc != null) addBlank else null,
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
                session.busy || reader.pageBusy || chapters.pending.isNotEmpty() -> "保存中"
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
            CompositionLocalProvider(LocalChapters provides chapters, LocalBlockBrush provides BlockBrush(tools, palette[tools.brush.slot])) {
            Reader(
                file = file,
                note = currentDoc,
                modifier = Modifier.weight(1f).fillMaxHeight(),
                listState = listState,
                busy = busy,
                onRotate = rotatePage,
                onAddBlank = addBlank,
                onOpenPages = { showPages = true },
                onPdfChanged = { openPdf = it },
                pdfRevision = pdfRevision,
                onPdfFailure = onPdfFailure,
            ) { page, ordinal, zoom ->
                InkOverlay(router, page.space, zoom, session.page(page.unitId), tools, palette[tools.brush.slot]) {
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
                    busy = busy,
                    onJump = { idx -> scrollToSheet(currentDoc, idx) },
                    onAddBlank = addBlank,
                    onRotate = rotatePage,
                    onMove = { page, to ->
                        reader.editPage(PageOp.Move(page.unitId, to), onError = pageError) { updated ->
                            scrollToSheet(updated, to)
                            report("已移动至第 ${to + 1} 页")
                        }
                    },
                    onDelete = { page ->
                        reader.editPage(PageOp.Delete(page.unitId), onError = pageError) {
                            report("已移入已删除页面")
                        }
                    },
                    onRestore = { page ->
                        reader.editPage(PageOp.Restore(page.unitId), onError = pageError) {
                            report("已恢复页面")
                        }
                    },
                    onClose = { showPages = false },
                    modifier = Modifier.width(panelWidth).fillMaxHeight().graphicsLayer(),
                )
            }
        }
    }
}
