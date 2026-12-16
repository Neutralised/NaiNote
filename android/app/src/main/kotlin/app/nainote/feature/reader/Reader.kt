package app.nainote.feature.reader

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.delay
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
fun Reader(
    file: File, sheets: List<Sheet>, modifier: Modifier = Modifier,
    overlay: @Composable (Page, PageZoom) -> Unit = { _, _ -> }
) {
    key(file) {
        var pdf by remember { mutableStateOf<OpenPdf?>(null) }
        var error by remember { mutableStateOf<String?>(null) }
        LaunchedEffect(file) {
            readPdf({ error = it }) {
                file.withPdf { opened ->
                    if (opened.count == 0) throw IOException("Empty PDF")
                    withContext(Dispatchers.Main) { pdf = opened }
                    awaitCancellation()
                }
            }
        }
        val document = pdf
        when {
            error != null -> Text(error!!)
            document == null -> CircularProgressIndicator()
            else -> Pages(document, sheets, modifier, overlay)
        }
    }
}

private suspend fun readPdf(failed: (String) -> Unit, read: suspend () -> Unit) {
    try {
        read()
    } catch (_: SecurityException) {
        failed("PDF 受密码保护或无权读取")
    } catch (_: IOException) {
        failed("无法读取 PDF，请检查文件是否完整、大小及页面尺寸是否受支持")
    }
}

@Composable
private fun Pages(pdf: OpenPdf, sheets: List<Sheet>, modifier: Modifier, overlay: @Composable (Page, PageZoom) -> Unit) {
    val state = rememberLazyListState()
    val matched = pdf.count == sheets.size
    val pages = remember(pdf, sheets) {
        if (matched) sheets else List(pdf.count) { Sheet(Page("readonly-$it", it, 1f), null) }
    }
    LazyColumn(
        modifier, state = state, horizontalAlignment = Alignment.CenterHorizontally,
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        pages.forEach { (page, note) ->
            item(key = "page:${page.id}") {
                Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
                    val zoom = rememberSaveable(page.id, saver = PageZoom.Saver) { PageZoom() }
                    Row(Modifier.fillMaxWidth().height(48.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text("第 ${page.index + 1} 页   /   ${pdf.count}", Modifier.padding(vertical = 8.dp),
                            style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        Spacer(Modifier.weight(1f))
                        if (zoom.scale > 1f) TextButton(onClick = zoom::reset) {
                            Text("${(zoom.scale * 100).toInt()}% · 复位")
                        }
                    }
                    PageImage(pdf, page, zoom, matched, overlay)
                }
            }
            if (note != null) item(key = "note:${page.id}") {
                NoteCard(page.index + 1, note)
            }
        }
    }
}

private data class Detail(val window: PdfWindow, val image: ImageBitmap)

@Composable
private fun PageImage(pdf: OpenPdf, page: Page, zoom: PageZoom, matched: Boolean,
                      overlay: @Composable (Page, PageZoom) -> Unit) = key(pdf, page) {
    var size by remember { mutableStateOf(IntSize.Zero) }
    var error by remember { mutableStateOf<String?>(null) }
    val image by produceState<RenderedPage?>(null, size.width) {
        if (size.width > 0) readPdf({ error = it }) { value = pdf.renderPage(page, size.width) }
    }
    val base = image
    if (error != null) Text(error!!)
    else {
        if (!matched) Text("PDF 页数与记录不符，当前只读")
        else if (base?.aligned == false) Text("PDF 页面尺寸或方向与记录不符，本页只读")
        Box(Modifier.fillMaxWidth().aspectRatio(base?.ratio ?: page.ratio).background(Color.White)
            .pageGestures(zoom).onSizeChanged { size = it }, contentAlignment = Alignment.Center) {
            if (base == null) CircularProgressIndicator()
            else {
                val window = PdfWindow(zoom.scale, zoom.x, zoom.y)
                val detail = if (window.scale > 1f && size.width > 0 && size.height > 0) {
                    produceState<Detail?>(null, size, window) {
                        delay(120)
                        readPdf({ error = it }) {
                            value = Detail(window, pdf.renderWindow(page, size.width, size.height, window).asImageBitmap())
                        }
                    }.value
                } else null
                val label = "课件第 ${page.index + 1} 页"
                if (detail?.window != window) {
                    Image(base.bitmap.asImageBitmap(), if (detail == null) label else null,
                        Modifier.fillMaxSize().pageTransform(window), contentScale = ContentScale.FillBounds)
                }
                if (detail != null) Image(detail.image, label,
                    Modifier.fillMaxSize().pageTransform(window.relativeTo(detail.window)), contentScale = ContentScale.FillBounds)
                if (matched && base.aligned) overlay(page, zoom)
            }
        }
    }
}

@Composable
private fun NoteCard(number: Int, note: PageNote) {
    var expanded by rememberSaveable(note.pageId) { mutableStateOf(false) }
    Surface(Modifier.widthIn(max = 760.dp).fillMaxWidth(), shape = RoundedCornerShape(12.dp)) {
        Column {
            Row(Modifier.fillMaxWidth().clickable { expanded = !expanded }.padding(16.dp),
                horizontalArrangement = Arrangement.SpaceBetween) {
                Text("第 $number 页批注", style = MaterialTheme.typography.titleSmall)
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
