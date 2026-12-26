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
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.flow.debounce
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
    onAddBlank: (() -> Unit)? = null,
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
        Pages(null, note, modifier, listState, busy, onRotate, onAddBlank, onOpenPages, overlay)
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
                Pages(null, note, Modifier.fillMaxSize(), listState, busy, onRotate, onAddBlank, onOpenPages, overlay)
            }
            document == null -> CircularProgressIndicator()
            else -> Pages(document, note, modifier, listState, busy, onRotate, onAddBlank, onOpenPages, overlay, reads)
        }
    }
}

private class PdfReads(scope: CoroutineScope, file: File, hash: String?) {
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
    onAddBlank: (() -> Unit)?,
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
                    if (onAddBlank != null) {
                        Button(onClick = onAddBlank, enabled = !busy) { Text("追加空白页") }
                    }
                    if (onOpenPages != null && note.deleted.isNotEmpty()) {
                        OutlinedButton(onClick = onOpenPages) {
                            Text("查看已删除页面（${note.deleted.size}）")
                        }
                    }
                }
            }
        }
        return
    }
    val ordinals = remember(note.visible) {
        var count = 0
        IntArray(note.visible.size) { i ->
            if (note.visible[i] is WritingPage) ++count else count
        }
    }
    LazyColumn(
        modifier, state = state, horizontalAlignment = Alignment.CenterHorizontally,
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        itemsIndexed(
            note.visible,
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
                else ChapterCard(ordinals[idx], unit, note, busy)
                return@itemsIndexed
            }
            val page = unit as WritingPage
            val ordinal = ordinals[idx]
            Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
                val zoom = rememberSaveable(page.unitId, saver = PageZoom.Saver) { PageZoom() }
                Row(Modifier.fillMaxWidth().height(40.dp), verticalAlignment = Alignment.CenterVertically) {
                    val rotLabel = if (page.space.degrees != 0) " · ${page.space.degrees}°" else ""
                    Text("第 ${ordinal} 页   /   ${note.sheets.size}$rotLabel", Modifier.padding(vertical = 6.dp),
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
                    val index = note.visible.indexOfFirst {
                        it is Page && it.source.hash == page.source.hash && it.source.pageIndex == target
                    }
                    if (index >= 0) state.requestScrollToItem(index)
                }
            }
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

@OptIn(FlowPreview::class)
@Composable
private fun PageImage(pdf: OpenPdf, reads: PdfReads, page: Page, zoom: PageZoom, ordinal: Int,
                      overlay: @Composable (WritingPage, Int, PageZoom) -> Unit,
                      navigate: (Int) -> Unit) = key(pdf, page) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val onNavigate by rememberUpdatedState(navigate)
    var size by remember { mutableStateOf(IntSize.Zero) }
    var error by remember { mutableStateOf<String?>(null) }
    val image by produceState<RenderedPage?>(null, size.width) {
        if (size.width > 0) reads.run({ error = it }) { value = pdf.renderPage(page, size.width) }
    }
    val base = image
    if (error != null) {
        Text(error!!)
        PaperSurface(page, zoom, ordinal, overlay)
    } else {
        if (base?.missingAppearance == true) Text("本页部分批注或表单缺少保存的外观，请查看原件")
        if (base?.aligned == false) Text("PDF 页面尺寸或方向与记录不符，本页只读")
        Box(Modifier.fillMaxWidth().aspectRatio(base?.ratio ?: (page.space.displayWidth / page.space.displayHeight)).background(Color.White)
            .pageGestures(zoom) { x, y ->
                if (image?.aligned == true) scope.launch(Dispatchers.Main.immediate) {
                    reads.run({ Toast.makeText(context, it, Toast.LENGTH_SHORT).show() }) {
                        when (val link = pdf.linkAt(page, x, y)) {
                            is PdfLink.Destination -> onNavigate(link.index)
                            is PdfLink.Web -> try {
                                context.startActivity(Intent(Intent.ACTION_VIEW, link.uri).addCategory(Intent.CATEGORY_BROWSABLE))
                            } catch (_: ActivityNotFoundException) {
                                Toast.makeText(context, "没有可打开此链接的浏览器", Toast.LENGTH_SHORT).show()
                            }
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
                    snapshotFlow { zoom.window() }.debounce { if (it.scale > 1f) 120L else 0L }.collectLatest { window ->
                        if (window.scale <= 1f) value = null
                        else reads.run({ Toast.makeText(context, it, Toast.LENGTH_SHORT).show() }) {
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
