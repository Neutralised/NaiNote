package app.nainote.feature.reader

import android.graphics.Bitmap
import android.graphics.Canvas as AndroidCanvas
import android.util.LruCache
import app.nainote.data.pdf.OpenPdf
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
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.graphics.createBitmap
import app.nainote.feature.ink.InkPen
import app.nainote.feature.ink.InkSession
import app.nainote.feature.ink.Stroke
import app.nainote.feature.ink.enterPage
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.IOException
import kotlin.math.ceil
import kotlin.math.roundToInt

private val CardShape = RoundedCornerShape(10.dp)
private val ThumbShape = RoundedCornerShape(4.dp)
private val ActionShape = RoundedCornerShape(6.dp)
private val CardBorderColor = Color(0xFFDDE4E2)
private val DeletedBorderColor = Color(0xFFC5D2CE)
private val ThumbBorderColor = Color(0x28000000)

@Composable
internal fun PageManagerPanel(
    note: NoteView,
    pdf: OpenPdf?,
    ink: InkSession,
    cache: LruCache<String, Bitmap>,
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
    val primary = MaterialTheme.colorScheme.primary
    val errorColor = MaterialTheme.colorScheme.error
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Column(modifier.background(Color(0xFFF7FAF9))) {
        Row(
            Modifier
                .fillMaxWidth()
                .background(Color.White)
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                "页面管理（${note.sheets.size}）",
                Modifier.weight(1f),
                style = MaterialTheme.typography.titleSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            PanelAction("加页", primary, !busy, onAddBlank)
            PanelAction("关闭", muted, true, onClose)
        }
        HorizontalDivider()
        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            itemsIndexed(
                note.sheets,
                key = { _, p -> p.unitId },
                contentType = { _, _ -> "sheet" },
            ) { index, page ->
                val inkPage = ink.page(page.unitId)
                val rev = inkPage.revision
                val strokes = inkPage.objects
                val visibleStrokes = remember(rev) { strokes.count { it.visible.isNotEmpty() } }
                val label = when (page) {
                    is Page -> "PDF P.${page.source.pageIndex + 1}"
                    is BlankPage -> "空白页"
                }
                val rot = if (page.space.degrees != 0) " · ${page.space.degrees}°" else ""
                val inkLabel = if (visibleStrokes > 0) " · $visibleStrokes 笔" else ""
                Column(
                    Modifier
                        .fillMaxWidth()
                        .clip(CardShape)
                        .background(Color.White)
                        .border(1.dp, CardBorderColor, CardShape)
                        .clickable { onJump(index) }
                        .padding(8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Row(
                        Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        PageThumb(pdf, page, strokes, rev, cache)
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
                                color = muted,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        PanelAction("上移", primary, !busy && index > 0) { onMove(page, index - 1) }
                        PanelAction("下移", primary, !busy && index < note.sheets.lastIndex) { onMove(page, index + 1) }
                        PanelAction("旋转", primary, !busy) { onRotate(page) }
                        PanelAction("删除", errorColor, !busy) { onDelete(page) }
                    }
                }
            }
            if (note.deleted.isNotEmpty()) {
                item(key = "deleted-header", contentType = "header") {
                    Text(
                        "已删除页面（${note.deleted.size}）",
                        Modifier.padding(top = 6.dp, bottom = 2.dp, start = 4.dp),
                        style = MaterialTheme.typography.labelMedium,
                        color = muted,
                    )
                }
                itemsIndexed(
                    note.deleted,
                    key = { _, p -> "del:${p.unitId}" },
                    contentType = { _, _ -> "deleted" },
                ) { _, page ->
                    val inkPage = ink.page(page.unitId)
                    val rev = inkPage.revision
                    val strokes = inkPage.objects
                    val visibleStrokes = remember(rev) { strokes.count { it.visible.isNotEmpty() } }
                    val title = when (page) {
                        is Page -> "PDF 原件第 ${page.source.pageIndex + 1} 页"
                        is BlankPage -> "空白页"
                    }
                    val rot = if (page.space.degrees != 0) "${page.space.degrees}° · " else ""
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .clip(CardShape)
                            .background(Color.White.copy(alpha = 0.85f))
                            .border(1.dp, DeletedBorderColor, CardShape)
                            .padding(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        PageThumb(pdf, page, strokes, rev, cache)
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
                                color = muted,
                            )
                        }
                        PanelAction("恢复", primary, !busy) { onRestore(page) }
                    }
                }
            }
        }
    }
}

@Composable
private fun PanelAction(label: String, color: Color, enabled: Boolean, onClick: () -> Unit) {
    Text(
        text = label,
        style = MaterialTheme.typography.labelMedium,
        color = if (enabled) color else color.copy(alpha = 0.38f),
        modifier = Modifier
            .clip(ActionShape)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 6.dp),
    )
}

@Composable
private fun PageThumb(
    pdf: OpenPdf?,
    page: WritingPage,
    strokes: List<Stroke>,
    revision: Int,
    cache: LruCache<String, Bitmap>,
) {
    val ratio = page.space.displayWidth / page.space.displayHeight
    val wDp = minOf(54f, 72f * ratio)
    val width = (160f * minOf(1f, ratio)).roundToInt().coerceAtLeast(1)
    var failed by remember(pdf, page) { mutableStateOf(false) }
    val bitmap by produceState<Bitmap?>(null, pdf, page) {
        value = null
        if (pdf == null || page !is Page) return@produceState
        val key = "${page.source.pageIndex}:${page.extraRotation}:$width"
        val cached = cache.get(key)
        if (cached != null) {
            value = cached
            return@produceState
        }
        // Brief debounce so fast LazyColumn flings cancel before calling PDFium.
        delay(60)
        try {
            val rendered = pdf.renderPage(page, width)
            cache.put(key, rendered.bitmap)
            value = rendered.bitmap
        } catch (_: IOException) {
            failed = true
        } catch (_: SecurityException) {
            failed = true
        }
    }

    val inkBitmap by produceState<Bitmap?>(null, page.unitId, page.space, revision) {
        val snapshot = strokes.filter { it.visible.isNotEmpty() }
        if (snapshot.isEmpty()) {
            value = null
            return@produceState
        }
        value = withContext(Dispatchers.Default) {
            val height = ceil(width / ratio).toInt().coerceAtLeast(1)
            val bmp = createBitmap(width, height, Bitmap.Config.ARGB_8888)
            val canvas = AndroidCanvas(bmp)
            canvas.enterPage(page.space, width)
            val pen = InkPen()
            for (s in snapshot) pen.draw(canvas, s)
            bmp
        }
    }

    Column(Modifier.width(54.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Box(
            Modifier
                .size(wDp.dp, (wDp / ratio).dp)
                .clip(ThumbShape)
                .background(Color.White)
                .border(1.dp, ThumbBorderColor, ThumbShape),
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
            val inkImg = inkBitmap
            if (inkImg != null) {
                Image(
                    inkImg.asImageBitmap(),
                    contentDescription = null,
                    modifier = Modifier.fillMaxSize(),
                    contentScale = ContentScale.FillBounds,
                )
            }
        }
        if (failed) {
            Text("底图失败", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.error)
        }
    }
}
