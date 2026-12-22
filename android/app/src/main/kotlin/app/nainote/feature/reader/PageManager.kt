package app.nainote.feature.reader

import android.graphics.Bitmap
import android.util.LruCache
import app.nainote.data.pdf.OpenPdf
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.nainote.feature.ink.InkPen
import app.nainote.feature.ink.InkSession
import app.nainote.feature.ink.Stroke
import app.nainote.feature.ink.enterPage
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

/** Bounded 24-entry LRU cache for low-res PDF thumbnails, matching Web/Desktop. */
internal class ThumbCache {
    private val cache = LruCache<String, Bitmap>(24)
    fun get(key: String): Bitmap? = cache.get(key)
    fun put(key: String, bitmap: Bitmap) {
        cache.put(key, bitmap)
    }
    fun clear() {
        cache.evictAll()
    }
}

@Composable
internal fun PageManagerPanel(
    note: NoteView,
    pdf: OpenPdf?,
    ink: InkSession,
    cache: ThumbCache,
    busy: Boolean,
    onJump: (Int) -> Unit,
    onAddBlank: () -> Unit,
    onRotate: (WritingPage) -> Unit,
    onMove: (WritingPage, Int) -> Unit,
    onDelete: (WritingPage) -> Unit,
    onRestore: (WritingPage) -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(modifier = modifier, color = Color(0xFFF7FAF9)) {
        Column(Modifier.fillMaxSize()) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .background(Color.White)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "页面管理（${note.sheets.size}）",
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                TextButton(
                    onClick = onAddBlank,
                    enabled = !busy,
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp),
                ) { Text("加页") }
                TextButton(
                    onClick = onClose,
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp),
                ) { Text("关闭") }
            }
            HorizontalDivider()
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(10.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                itemsIndexed(note.sheets, key = { _, p -> p.unitId }) { index, page ->
                    val strokes = ink.page(page.unitId).objects
                    val visibleStrokes = strokes.count { it.visible.isNotEmpty() }
                    val label = when (page) {
                        is Page -> "PDF P.${page.source.pageIndex + 1}"
                        is BlankPage -> "空白页"
                    }
                    val rot = if (page.space.degrees != 0) " · ${page.space.degrees}°" else ""
                    val inkLabel = if (visibleStrokes > 0) " · $visibleStrokes 笔" else ""
                    Surface(
                        shape = RoundedCornerShape(10.dp),
                        color = Color.White,
                        border = androidx.compose.foundation.BorderStroke(1.dp, Color(0xFFDDE4E2)),
                        modifier = Modifier.fillMaxWidth().clickable { onJump(index) },
                    ) {
                        Column(Modifier.fillMaxWidth().padding(8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Row(
                                Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                PageThumb(pdf, page, strokes, cache)
                                Column(Modifier.weight(1f)) {
                                    Text(
                                        "第 ${index + 1} 页",
                                        style = MaterialTheme.typography.titleSmall,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    Text(
                                        "$label$rot$inkLabel",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                            Row(
                                Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                TextButton(
                                    onClick = { onMove(page, index - 1) },
                                    enabled = !busy && index > 0,
                                    contentPadding = PaddingValues(horizontal = 6.dp, vertical = 2.dp),
                                ) { Text("上移") }
                                TextButton(
                                    onClick = { onMove(page, index + 1) },
                                    enabled = !busy && index < note.sheets.lastIndex,
                                    contentPadding = PaddingValues(horizontal = 6.dp, vertical = 2.dp),
                                ) { Text("下移") }
                                TextButton(
                                    onClick = { onRotate(page) },
                                    enabled = !busy,
                                    contentPadding = PaddingValues(horizontal = 6.dp, vertical = 2.dp),
                                ) { Text("旋转") }
                                TextButton(
                                    onClick = { onDelete(page) },
                                    enabled = !busy,
                                    contentPadding = PaddingValues(horizontal = 6.dp, vertical = 2.dp),
                                ) { Text("删除", color = MaterialTheme.colorScheme.error) }
                            }
                        }
                    }
                }
                if (note.deleted.isNotEmpty()) {
                    item(key = "deleted-header") {
                        Text(
                            "已删除页面（${note.deleted.size}）",
                            Modifier.padding(top = 6.dp, bottom = 2.dp, start = 4.dp),
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    itemsIndexed(note.deleted, key = { _, p -> "del:${p.unitId}" }) { _, page ->
                        val strokes = ink.page(page.unitId).objects
                        val visibleStrokes = strokes.count { it.visible.isNotEmpty() }
                        val title = when (page) {
                            is Page -> "PDF 原件第 ${page.source.pageIndex + 1} 页"
                            is BlankPage -> "空白页"
                        }
                        val rot = if (page.space.degrees != 0) "${page.space.degrees}° · " else ""
                        Surface(
                            shape = RoundedCornerShape(10.dp),
                            color = Color.White.copy(alpha = 0.85f),
                            border = androidx.compose.foundation.BorderStroke(1.dp, Color(0xFFC5D2CE)),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(
                                Modifier.fillMaxWidth().padding(8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                PageThumb(pdf, page, strokes, cache)
                                Column(Modifier.weight(1f)) {
                                    Text(
                                        title,
                                        style = MaterialTheme.typography.titleSmall,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    Text(
                                        "$rot$visibleStrokes 笔",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                                FilledTonalButton(
                                    onClick = { onRestore(page) },
                                    enabled = !busy,
                                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                                ) { Text("恢复") }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun PageThumb(
    pdf: OpenPdf?,
    page: WritingPage,
    strokes: List<Stroke>,
    cache: ThumbCache,
) {
    val ratio = page.space.displayWidth / page.space.displayHeight
    val maxW = 54f
    val maxH = 72f
    val wDp = if (ratio >= maxW / maxH) maxW else (maxH * ratio).coerceAtLeast(28f)
    val hDp = (wDp / ratio).coerceAtLeast(28f)
    val shape = RoundedCornerShape(4.dp)

    val bitmap by produceState<Bitmap?>(null, pdf, page) {
        if (pdf == null || page !is Page) {
            value = null
            return@produceState
        }
        val key = "${page.source.pageIndex}:${page.extraRotation}:160"
        val cached = cache.get(key)
        if (cached != null) {
            value = cached
            return@produceState
        }
        // Brief debounce so fast LazyColumn flings cancel before calling PDFium.
        delay(60)
        try {
            val rendered = pdf.renderPage(page, 160)
            cache.put(key, rendered.bitmap)
            value = rendered.bitmap
        } catch (_: Exception) {
            value = null
        }
    }

    val pen = remember { InkPen() }
    Box(
        Modifier
            .size(wDp.dp, hDp.dp)
            .clip(shape)
            .background(Color.White)
            .border(1.dp, Color(0x28000000), shape),
    ) {
        val img = bitmap
        if (img != null) {
            Image(
                img.asImageBitmap(),
                contentDescription = null,
                modifier = Modifier.fillMaxSize(),
                contentScale = ContentScale.FillBounds,
            )
        }
        if (strokes.any { it.visible.isNotEmpty() }) {
            Canvas(Modifier.fillMaxSize()) {
                val widthPx = size.width.roundToInt()
                if (widthPx > 0) {
                    drawIntoCanvas { canvas ->
                        val native = canvas.nativeCanvas
                        native.save()
                        native.enterPage(page.space, widthPx)
                        for (s in strokes) {
                            if (s.visible.isNotEmpty()) pen.draw(native, s)
                        }
                        native.restore()
                    }
                }
            }
        }
    }
}
