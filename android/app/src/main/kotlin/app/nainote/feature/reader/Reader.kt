package app.nainote.feature.reader

import app.nainote.data.pdf.OpenPdf
import app.nainote.data.pdf.PDF_CHANGED
import app.nainote.data.pdf.matchesPdfHash
import app.nainote.data.pdf.withPdf
import android.content.ActivityNotFoundException
import android.content.Intent
import android.widget.Toast
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import java.io.File
import java.io.IOException
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

@Composable
internal fun Reader(
    file: File?,
    note: NoteView,
    modifier: Modifier = Modifier,
    listState: LazyListState = rememberLazyListState(),
    busy: Boolean = false,
    onRotate: ((WritingPage) -> Unit)? = null,
    onAddPage: (() -> Unit)? = null,
    onOpenPages: (() -> Unit)? = null,
    onPdfChanged: (OpenPdf?) -> Unit = {},
    pdfRevision: Int = 0,
    onPdfFailure: ((String) -> Unit)? = null,
    overlay: @Composable (WritingPage, Int, PageZoom) -> Unit = { _, _, _ -> }
) {
    if (file == null) {
        DisposableEffect(Unit) {
            onPdfChanged(null)
            onDispose {}
        }
        Pages(null, note, modifier, listState, busy, onRotate, onAddPage, onOpenPages, overlay)
        return
    }
    key(file, pdfRevision) {
        var pdf by remember { mutableStateOf<OpenPdf?>(null) }
        var error by remember { mutableStateOf<String?>(null) }
        val scope = rememberCoroutineScope()
        val hash = note.allPages.firstOrNull()?.source?.hash
        val reads = remember(hash) { PdfReads(scope, file, hash) }
        LaunchedEffect(file, reads) {
            reads.run({ error = it; onPdfFailure?.invoke(it) }) {
                file.withPdf { opened ->
                    if (opened.count == 0) throw IOException("Empty PDF")
                    withContext(Dispatchers.Main) {
                        pdf = opened
                        onPdfChanged(opened)
                    }
                    try {
                        awaitCancellation()
                    } finally {
                        withContext(Dispatchers.Main.immediate) { onPdfChanged(null) }
                    }
                }
            }
        }
        val document = pdf
        when {
            error != null -> Column(modifier) {
                Text(error!!)
                Pages(null, note, Modifier.fillMaxSize(), listState, busy, onRotate, onAddPage, onOpenPages, overlay)
            }
            document == null -> CircularProgressIndicator()
            else -> Pages(document, note, modifier, listState, busy, onRotate, onAddPage, onOpenPages, overlay, reads)
        }
    }
}

internal class PdfReads(scope: CoroutineScope, file: File, hash: String?) {
    // Share one diagnostic scan across failed pages, outside PDFium's lock.
    private val diagnosis by lazy {
        scope.async(Dispatchers.IO) {
            try {
                if (hash != null && !file.matchesPdfHash(hash)) "无法读取 PDF。$PDF_CHANGED" else null
            } catch (_: IOException) {
                "无法读取 PDF 原件，请检查文件是否存在及存储是否可用"
            } catch (_: SecurityException) {
                "无权读取 PDF 原件"
            }
        }
    }

    suspend fun run(failed: (String) -> Unit, read: suspend () -> Unit) {
        val message = try {
            read()
            return
        } catch (_: SecurityException) {
            "PDF 受密码保护或无权读取"
        } catch (_: IOException) {
            "无法读取 PDF，请检查文件是否完整、大小及页面尺寸是否受支持"
        }
        failed(diagnosis.await() ?: message)
    }
}

@Composable
private fun Pages(
    pdf: OpenPdf?,
    note: NoteView,
    modifier: Modifier,
    state: LazyListState,
    busy: Boolean,
    onRotate: ((WritingPage) -> Unit)?,
    onAddPage: (() -> Unit)?,
    onOpenPages: (() -> Unit)?,
    overlay: @Composable (WritingPage, Int, PageZoom) -> Unit,
    reads: PdfReads? = null
) {
    if (note.visible.isEmpty()) {
        Box(modifier, contentAlignment = Alignment.Center) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text("当前没有可见页面", color = MaterialTheme.colorScheme.onSurfaceVariant)
                Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    if (onAddPage != null) {
                        Button(onClick = onAddPage, enabled = !busy) { Text("添加页面") }
                    }
                    if (onOpenPages != null && note.units.isNotEmpty()) {
                        OutlinedButton(onClick = onOpenPages) {
                            Text("查看已删除页面（${note.units.size}）")
                        }
                    }
                }
            }
        }
        return
    }
    val chapters = LocalChapters.current
    val visible = chapters?.display(note) ?: note.visible
    val owners = remember(note) {
        buildMap { for (section in note.visible.filterIsInstance<MarkdownSection>()) {
            for (sheet in section.sheets) put(sheet.unitId, section)
        } }
    }
    val reading = chapters?.display(note, reading = true) ?: note.visible
    val numbers = remember(reading) {
        reading.filterIsInstance<WritingPage>().mapIndexed { i, p -> p.unitId to i + 1 }.toMap()
    }
    val ordinals = remember(visible, numbers) {
        var ordinary = 0
        IntArray(visible.size) { i ->
            val unit = visible[i]
            if (unit is MarkdownSection && unit.standalone) ordinary = -1
            if (unit is WritingPage && unit.unitId !in owners) ordinary = numbers.getValue(unit.unitId)
            numbers[unit.unitId] ?: ordinary
        }
    }
    // Adjacent visible pages share one PDFium handle and one digest check.
    val visibleSections by remember(state, owners) {
        derivedStateOf { state.layoutInfo.visibleItemsInfo.mapNotNull { owners[it.key as? String] }.distinct() }
    }
    val backgrounds = visibleSections.associate { section ->
        val hash = (section.sheets.first() as Page).source.hash
        section.unitId to key(section.unitId, hash, chapters?.reader?.restoredFiles?.get(hash), chapters?.refreshed?.get(section.unitId)) {
            chapterBackground(File(requireNotNull(chapters).directory, "$hash.pdf"), hash,
                section.sheets.count { it is Page })
        }
    }
    BoxWithConstraints(modifier.imePadding()) {
        // A lazy item is otherwise measured with unlimited height, even above the IME.
        val editorHeight = (maxHeight - 24.dp).coerceAtLeast(150.dp)
        LazyColumn(
            Modifier.fillMaxSize(), state = state, horizontalAlignment = Alignment.CenterHorizontally,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            itemsIndexed(
                visible,
                key = { _, unit -> unit.unitId },
                contentType = { _, unit ->
                    when (unit) {
                        is MarkdownSection -> "markdown"
                        is BlankPage -> "blank"
                        is Page -> "pdf"
                    }
                },
            ) { idx, unit ->
                if (unit is MarkdownSection) {
                    if (unit.content == null) NoteCard(ordinals[idx], unit)
                    else ChapterCard(ordinals[idx], unit, busy, editorHeight)
                    return@itemsIndexed
                }
                val page = unit as WritingPage
                val owner = owners[page.unitId]
                if (owner != null) {
                    ChapterPaper(page, owner, ordinals[idx], backgrounds[owner.unitId], busy, overlay)
                    return@itemsIndexed
                }
                val ordinal = ordinals[idx]
                Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
                    val zoom = rememberSaveable(page.unitId, saver = PageZoom.Saver) { PageZoom() }
                    Row(Modifier.fillMaxWidth().height(40.dp), verticalAlignment = Alignment.CenterVertically) {
                        val rotLabel = if (page.space.degrees != 0) " · ${page.space.degrees}°" else ""
                        Text("第 ${ordinal} 页   /   ${numbers.size}$rotLabel", Modifier.padding(vertical = 6.dp),
                            style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        Spacer(Modifier.weight(1f))
                        LocalChapters.current?.let { controller ->
                            TextButton(enabled = !busy, onClick = { controller.open(page.unitId) }) { Text("页后批注") }
                        }
                        ZoomReset(zoom)
                        if (onRotate != null) {
                            Text(
                                "旋转",
                                style = MaterialTheme.typography.labelMedium,
                                color = if (!busy) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.primary.copy(alpha = 0.38f),
                                modifier = Modifier
                                    .clickable(enabled = !busy) { onRotate(page) }
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                            )
                        }
                    }
                    if (page is BlankPage || pdf == null) {
                        PaperSurface(page, zoom, ordinal, overlay)
                    } else if (page is Page) PageImage(pdf, requireNotNull(reads), page, zoom, ordinal, overlay) { target ->
                        val index = visible.indexOfFirst {
                            it is Page && it.source.hash == page.source.hash && it.source.pageIndex == target
                        }
                        if (index >= 0) state.requestScrollToItem(index)
                    }
                }
            }
        }
    }
}

@Composable
internal fun chapterBackground(file: File, hash: String, count: Int): ChapterBackground {
    val scope = rememberCoroutineScope()
    val reads = remember { PdfReads(scope, file, hash) }
    var pdf by remember { mutableStateOf<OpenPdf?>(null) }
    var missing by remember { mutableStateOf(false) }
    LaunchedEffect(file) {
        reads.run({ missing = true }) {
            if (!withContext(Dispatchers.IO) { file.matchesPdfHash(hash) }) throw IOException(PDF_CHANGED)
            file.withPdf { opened ->
                if (opened.count != count) throw IOException("页数不符")
                withContext(Dispatchers.Main) { pdf = opened }
                awaitCancellation()
            }
        }
    }
    return ChapterBackground(reads, pdf, missing)
}

internal class ChapterBackground(val reads: PdfReads, val pdf: OpenPdf?, val missing: Boolean)

@Composable
private fun ChapterPaper(page: WritingPage, section: MarkdownSection, ordinal: Int, background: ChapterBackground?, busy: Boolean,
                         overlay: @Composable (WritingPage, Int, PageZoom) -> Unit) {
    val zoom = rememberSaveable(page.unitId, saver = PageZoom.Saver) { PageZoom() }
    Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(if (page is BlankPage) "重排后保留的笔迹 · $ordinal" else "手写页 · $ordinal",
                style = MaterialTheme.typography.labelMedium)
            if (page is BlankPage) {
                val actions = requireNotNull(LocalChapters.current)
                var confirm by remember { mutableStateOf(false) }
                TextButton(enabled = !busy, onClick = { confirm = true }) { Text("删除余页") }
                if (confirm) AlertDialog(onDismissRequest = { confirm = false },
                    title = { Text("删除这张余页及其笔迹？") }, text = { Text("可以撤销。") },
                    confirmButton = { TextButton(enabled = !busy, onClick = {
                        confirm = false
                        actions.clearOverflow(page)
                    }) { Text("删除") } },
                    dismissButton = { TextButton(onClick = { confirm = false }) { Text("取消") } })
            }
            ZoomReset(zoom)
        }
        if (page is BlankPage) {
            PaperSurface(page, zoom, ordinal, overlay)
            return@Column
        }
        page as Page
        val actions = requireNotNull(LocalChapters.current)
        when {
            background?.missing == true -> {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("底图暂缺，仍可手写")
                    TextButton(enabled = !busy && !actions.locked, onClick = { actions.start(section) }) { Text("重新排版") }
                }
                PaperSurface(page, zoom, ordinal, overlay)
            }
            background?.pdf == null -> Box(Modifier.fillMaxWidth().aspectRatio(1f / page.space.height),
                contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            else -> PageImage(background.pdf, background.reads, page, zoom, ordinal, overlay) {}
        }
    }
}

// Keep the original page id, intrinsic dimensions and rotation even without the background.
@Composable
private fun PaperSurface(page: WritingPage, zoom: PageZoom, ordinal: Int,
                         overlay: @Composable (WritingPage, Int, PageZoom) -> Unit) {
    val label = if (page is Page) "底图暂缺" else "空白"
    Box(Modifier.fillMaxWidth().aspectRatio(page.space.displayWidth / page.space.displayHeight)
        .background(Color.White).pageGestures(zoom)
        .semantics { contentDescription = "${label}第 $ordinal 页" }) {
        overlay(page, ordinal, zoom)
    }
}

@Composable
private fun ZoomReset(zoom: PageZoom) {
    if (zoom.scale > 1f) TextButton(onClick = zoom::reset) {
        Text("${(zoom.scale * 100).toInt()}% · 复位")
    }
}

private data class Detail(val window: PdfWindow, val image: ImageBitmap)

internal fun openExternal(context: android.content.Context, uri: android.net.Uri) {
    try {
        val intent = if (uri.scheme == "mailto") Intent(Intent.ACTION_SENDTO, uri)
            else Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE)
        context.startActivity(intent)
    } catch (_: ActivityNotFoundException) {
        Toast.makeText(context, "没有可打开此链接的应用", Toast.LENGTH_SHORT).show()
    } catch (_: SecurityException) {
        Toast.makeText(context, "系统拒绝打开此链接", Toast.LENGTH_SHORT).show()
    }
}

@Composable
private fun PageImage(pdf: OpenPdf, reads: PdfReads, page: Page, zoom: PageZoom, ordinal: Int,
                      overlay: @Composable (WritingPage, Int, PageZoom) -> Unit,
                      navigate: (Int) -> Unit) = key(pdf, page) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val onNavigate by rememberUpdatedState(navigate)
    var size by remember { mutableStateOf(IntSize.Zero) }
    var error by remember { mutableStateOf<String?>(null) }
    val image by produceState<RenderedPage?>(null, pdf, page) {
        try {
            snapshotFlow { size.width }.collectLatest { width ->
                if (width > 0) reads.run({ error = it }) { value = pdf.renderPage(page, width) }
            }
        } finally {
            pdf.releasePage(page.source.pageIndex)
        }
    }
    val base = image
    if (error != null || base?.aligned == false) {
        Text(error ?: "PDF 页面与记录不符，请补回正确原件")
        PaperSurface(page, zoom, ordinal, overlay)
    } else {
        if (base?.missingAppearance == true) Text("本页部分批注或表单缺少保存的外观，请查看原件")
        Box(Modifier.fillMaxWidth().aspectRatio(base?.ratio ?: (page.space.displayWidth / page.space.displayHeight)).background(Color.White)
            .pageGestures(zoom) { x, y ->
                if (image?.aligned == true) scope.launch(Dispatchers.Main.immediate) {
                    reads.run({ Toast.makeText(context, it, Toast.LENGTH_SHORT).show() }) {
                        when (val link = pdf.linkAt(page, x, y)) {
                            is PdfLink.Destination -> onNavigate(link.index)
                            is PdfLink.Web -> openExternal(context, link.uri)
                            null -> Unit
                        }
                    }
                }
            }.onSizeChanged { size = it }, contentAlignment = Alignment.Center) {
            if (base == null) CircularProgressIndicator()
            else {
                val bitmap = remember(base) { base.bitmap.asImageBitmap() }
                val detail by produceState<Detail?>(null, size, zoom) {
                    if (size.width <= 0 || size.height <= 0) return@produceState
                    snapshotFlow { zoom.window() }.collectLatest { window ->
                        if (window.scale <= 1f) value = null
                        else reads.run({ Toast.makeText(context, it, Toast.LENGTH_SHORT).show() }) {
                            // Cancel queued work on the next gesture update, before waiting for idle.
                            delay(48)
                            val crop = pdf.renderWindow(page, size.width, size.height, window)
                            if (window == zoom.window()) value = Detail(window, crop.asImageBitmap())
                        }
                    }
                }
                val crop = detail
                Image(bitmap, "课件第 ${ordinal} 页",
                    Modifier.fillMaxSize().pageTransform(zoom, crop?.window, base = true), contentScale = ContentScale.FillBounds)
                if (crop != null) Image(crop.image, null,
                    Modifier.fillMaxSize().pageTransform(zoom, crop.window, base = false), contentScale = ContentScale.FillBounds)
                if (base.aligned) overlay(page, ordinal, zoom)
            }
        }
    }
}

@Composable
private fun NoteCard(number: Int, note: MarkdownSection) {
    var expanded by rememberSaveable(note.unitId) { mutableStateOf(false) }
    Surface(Modifier.widthIn(max = 760.dp).fillMaxWidth(), shape = RoundedCornerShape(12.dp)) {
        Column {
            Row(Modifier.fillMaxWidth().clickable { expanded = !expanded }.padding(16.dp),
                horizontalArrangement = Arrangement.SpaceBetween) {
                Text(if (number == 0) "Markdown 章节" else "第 $number 页批注", style = MaterialTheme.typography.titleSmall)
                Text(if (expanded) "收起" else "展开", color = MaterialTheme.colorScheme.primary)
            }
            if (expanded) Column(Modifier.padding(start = 16.dp, end = 16.dp, bottom = 18.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp)) {
                HorizontalDivider()
                note.blocks.forEach { block ->
                    when (block) {
                        is Block.Heading -> Text(block.text, style = MaterialTheme.typography.titleLarge)
                        is Block.Paragraph -> Text(block.text, style = MaterialTheme.typography.bodyLarge)
                        is Block.Formula -> Text(block.latex, fontFamily = FontFamily.Monospace)
                    }
                }
            }
        }
    }
}
