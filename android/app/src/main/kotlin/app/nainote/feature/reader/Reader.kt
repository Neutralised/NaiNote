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

@Composable
fun Reader(
    file: File, sheets: List<Sheet>, modifier: Modifier = Modifier,
    overlay: @Composable (Page, PageZoom) -> Unit = { _, _ -> }
) {
    val state = rememberLazyListState()
    LazyColumn(
        modifier, state = state, horizontalAlignment = Alignment.CenterHorizontally,
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        sheets.forEach { (page, note) ->
            item(key = "page:${page.id}") {
                Column(Modifier.widthIn(max = 760.dp).fillMaxWidth()) {
                    val zoom = rememberSaveable(page.id, saver = PageZoom.Saver) { PageZoom() }
                    Row(Modifier.fillMaxWidth().height(48.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text("第 ${page.index + 1} 页   /   ${sheets.size}", Modifier.padding(vertical = 8.dp),
                            style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        Spacer(Modifier.weight(1f))
                        if (zoom.scale > 1f) TextButton(onClick = zoom::reset) {
                            Text("${(zoom.scale * 100).toInt()}% · 复位")
                        }
                    }
                    PageImage(file, page, zoom, overlay)
                }
            }
            if (note != null) item(key = "note:${page.id}") {
                NoteCard(page.index + 1, note)
            }
        }
    }
}

@Composable
private fun PageImage(file: File, page: Page, zoom: PageZoom, overlay: @Composable (Page, PageZoom) -> Unit) {
    var size by remember { mutableStateOf(IntSize.Zero) }
    Box(Modifier.fillMaxWidth().aspectRatio(page.ratio).background(Color.White)
        .pageGestures(zoom).onSizeChanged { size = it }, contentAlignment = Alignment.Center) {
        val image by produceState<ImageBitmap?>(null, file, page, size.width) {
            if (size.width > 0) value = file.renderPage(page, size.width).asImageBitmap()
        }
        val bitmap = image
        if (bitmap == null) CircularProgressIndicator()
        else {
            val window = PdfWindow(zoom.scale, zoom.x, zoom.y)
            val detail = if (window.scale > 1f && size.width > 0 && size.height > 0) {
                key(file, page, size, window) {
                    produceState<ImageBitmap?>(null) {
                        delay(120)
                        value = file.renderWindow(page, size.width, size.height, window).asImageBitmap()
                    }.value
                }
            } else null
            // A new gesture immediately drops the old crop. The pen layer stays mounted.
            val imageModifier = if (detail == null) Modifier.pageTransform(zoom) else Modifier
            Image(detail ?: bitmap, "课件第 ${page.index + 1} 页", imageModifier.fillMaxSize(),
                contentScale = ContentScale.FillBounds)
            overlay(page, zoom)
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
