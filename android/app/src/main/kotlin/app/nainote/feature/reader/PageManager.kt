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
import java.io.File
import androidx.compose.foundation.lazy.rememberLazyListState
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
    chapters: Chapters,
    onJump: (String) -> Unit,
    onAddPage: () -> Unit,
    onRotate: (WritingPage) -> Unit,
    onMove: (NoteUnit, Int) -> Unit,
    onDelete: (WritingPage) -> Unit,
    onRestore: (WritingPage) -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val removed = remember(note) { note.units.filter { it.hiddenBy.isNotEmpty() } }
    val rows = chapters.display(note, reading = true).filterNot { it is MarkdownSection && it.content == null }
    val positions = remember(note) { note.visible.filterNot { it is MarkdownSection && it.content == null }
        .mapIndexed { i, unit -> unit.unitId to i }.toMap() }
    val numbers = remember(rows) { rows.filterIsInstance<WritingPage>().mapIndexed { i, p -> p.unitId to i+1 }.toMap() }
    val owners = remember(note) { buildMap {
        for (s in note.visible.filterIsInstance<MarkdownSection>()) for (p in s.sheets) put(p.unitId,s)
    } }
    val children = remember(rows) { rows.filterIsInstance<Page>().associateBy { it.unitId } }
    val list = rememberLazyListState()
    val covers = remember(removed) {
        removed.filterIsInstance<MarkdownSection>().associateBy { "del:${it.unitId}" }
    }
    // A LazyColumn may compose items ahead of the viewport. Open PDFs only for
    // visible rows and release each handle once its last thumbnail is cached.
    val visibleKeys by remember(list) { derivedStateOf { list.layoutInfo.visibleItemsInfo.map { it.key } } }
    val rendered = remember(visibleKeys, owners, covers, cache) { mutableStateMapOf<String, Boolean>() }
    val visibleSections = visibleKeys.mapNotNull { id ->
        if (id !is String) return@mapNotNull null
        val section = owners[id] ?: covers[id] ?: return@mapNotNull null
        val page = (if (id in covers) section.sheets.firstOrNull() as? Page else children[id])
            ?: return@mapNotNull null
        val key = page.thumbKey()
        section.takeIf { rendered[key] != true && cache.get(key) == null }
    }.distinctBy { it.unitId }
    val backgrounds = visibleSections.associate { s ->
        val hash = (s.sheets.first() as Page).source.hash
        s.unitId to key(s.unitId, hash, chapters.reader.restoredFiles[hash], chapters.refreshed[s.unitId]) {
            chapterBackground(File(chapters.directory, "$hash.pdf"), hash, s.sheets.count { it is Page })
        }
    }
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
                if (numbers.isEmpty()) "页面管理" else "页面管理（${numbers.size}）",
                Modifier.weight(1f),
                style = MaterialTheme.typography.titleSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            PanelAction("添加页面", primary, !busy, onAddPage)
            PanelAction("关闭", muted, true, onClose)
        }
        HorizontalDivider()
        LazyColumn(
            state = list,
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            itemsIndexed(
                rows,
                key = { _, p -> p.unitId },
                contentType = { _, p -> if (p is MarkdownSection) "chapter" else "sheet" },
            ) { _, unit ->
                val index = positions[unit.unitId]
                if (unit is MarkdownSection) {
                    ChapterRow(unit, unit.sheets.count { it.unitId in numbers }, requireNotNull(index), positions.size, busy, chapters, onMove, onJump)
                    return@itemsIndexed
                }
                val page = unit as WritingPage
                val owner = owners[page.unitId]
                val inkPage = ink.page(page.unitId)
                val rev = inkPage.revision
                val strokes = inkPage.objects
                val visibleStrokes = remember(rev) { strokes.count { it.visible.isNotEmpty() } }
                val label = if (owner != null) (if (page is Page) "手写页" else "保留笔迹") else when (page) {
                    is Page -> "PDF P.${page.source.pageIndex + 1}"
                    is BlankPage -> "空白页"
                }
                val rot = if (page.space.degrees != 0) " · ${page.space.degrees}°" else ""
                val inkLabel = if (visibleStrokes > 0) " · $visibleStrokes 笔" else ""
                Column(
                    Modifier
                        .fillMaxWidth()
                        .padding(start = if (owner != null) 14.dp else 0.dp)
                        .clip(CardShape)
                        .background(Color.White)
                        .border(1.dp, CardBorderColor, CardShape)
                        .clickable { onJump(page.unitId) }
                        .padding(8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Row(
                        Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        val background = owner?.let { backgrounds[it.unitId] }
                        PageThumb(if (owner == null) pdf else background?.pdf, page, strokes, rev, cache,
                            missing = background?.missing == true) { if (owner != null) rendered[it] = true }
                        Column(Modifier.weight(1f)) {
                            Text(
                                "第 ${numbers[page.unitId]} 页",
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
                    if (index != null) Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        PanelAction("上移", primary, !busy && index > 0) { onMove(page, index - 1) }
                        PanelAction("下移", primary, !busy && index < positions.size - 1) { onMove(page, index + 1) }
                        PanelAction("旋转", primary, !busy) { onRotate(page) }
                        PanelAction("删除", errorColor, !busy) { onDelete(page) }
                    }
                }
            }
            if (removed.isNotEmpty()) {
                item(key = "deleted-header", contentType = "header") {
                    Text("已删除页面（${removed.size}）", Modifier.padding(top = 6.dp, bottom = 2.dp, start = 4.dp),
                        style = MaterialTheme.typography.labelMedium, color = muted)
                }
                itemsIndexed(removed, key = { _, item -> "del:${item.unitId}" }) { _, unit ->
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
                        if (unit is MarkdownSection) {
                            val cover = unit.sheets.firstOrNull() as? Page
                            if (cover != null) {
                                val layer = ink.page(cover.unitId)
                                val background = backgrounds[unit.unitId]
                                PageThumb(background?.pdf, cover, layer.objects, layer.revision, cache,
                                    missing = background?.missing == true) { rendered[it] = true }
                            }
                            Column(Modifier.weight(1f)) {
                                Text(unit.title(), maxLines = 2, overflow = TextOverflow.Ellipsis)
                                Text((if (unit.standalone) "Markdown 页面" else "批注") + if (unit.stale) " · 上次排版" else "",
                                    style = MaterialTheme.typography.bodySmall, color = muted)
                            }
                            PanelAction("恢复", primary, !busy) { chapters.action(unit, "restore") }
                            return@Row
                        }
                        val page = unit as WritingPage
                        val inkPage = ink.page(page.unitId)
                        val rev = inkPage.revision
                        val strokes = inkPage.objects
                        val visibleStrokes = remember(rev) { strokes.count { it.visible.isNotEmpty() } }
                        val title = when (page) {
                            is Page -> "PDF 原件第 ${page.source.pageIndex + 1} 页"
                            is BlankPage -> "空白页"
                        }
                        val rot = if (page.space.degrees != 0) "${page.space.degrees}° · " else ""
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

internal fun MarkdownSection.title(fallback: String = if (standalone) "空白 Markdown 页面" else "空白批注"): String {
    val blocks = content ?: return fallback
    return (0 until blocks.length()).firstNotNullOfOrNull { i ->
        blocks.optJSONObject(i)?.optString("text")?.takeIf { it.isNotBlank() }?.take(48)
    } ?: (0 until blocks.length()).firstNotNullOfOrNull { i ->
        when (blocks.optJSONObject(i)?.optString("kind")) {
            "imageBlock" -> "图片"
            "inkBlock" -> "手写块"
            else -> null
        }
    } ?: if (sheets.isNotEmpty()) "已排版 ${sheets.count { it is Page }} 页" else fallback
}

private fun Chapters.action(section: MarkdownSection, op: String) = finish {
    send(org.json.JSONObject().put("op", op).put("id", section.unitId))
}

@Composable
private fun ChapterRow(s: MarkdownSection, pages: Int, index: Int, count: Int, busy: Boolean, chapters: Chapters,
                       onMove: (NoteUnit, Int) -> Unit, onJump: (String) -> Unit) {
    val primary = MaterialTheme.colorScheme.primary
    Column(Modifier.fillMaxWidth().clip(CardShape).background(MaterialTheme.colorScheme.surfaceVariant)
        .clickable { onJump(s.unitId) }.padding(8.dp)) {
        Text(s.title(), maxLines = 2, overflow = TextOverflow.Ellipsis)
        Text((if (s.standalone) "Markdown 页面" else "Markdown 批注") + if (s.sheets.isEmpty()) " · 尚未排版" else " · $pages 页", style = MaterialTheme.typography.bodySmall)
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            PanelAction("整章上移", primary, !busy && index > 0) { onMove(s, index - 1) }
            PanelAction("整章下移", primary, !busy && index + 1 < count) { onMove(s, index + 1) }
            PanelAction("删除", MaterialTheme.colorScheme.error, !busy) { chapters.remove(s) }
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

private fun WritingPage.thumbWidth() = (160f * minOf(1f, space.displayWidth / space.displayHeight)).roundToInt().coerceAtLeast(1)
private fun Page.thumbKey() = "${source.hash}:${source.pageIndex}:$extraRotation:${thumbWidth()}"

@Composable
private fun PageThumb(
    pdf: OpenPdf?,
    page: WritingPage,
    strokes: List<Stroke>,
    revision: Int,
    cache: LruCache<String, Bitmap>,
    missing: Boolean = false,
    onCached: (String) -> Unit = {},
) {
    val ratio = page.space.displayWidth / page.space.displayHeight
    val wDp = minOf(54f, 72f * ratio)
    val width = page.thumbWidth()
    var failed by remember(pdf, page) { mutableStateOf(false) }
    val notifyCached by rememberUpdatedState(onCached)
    val bitmap by produceState<Bitmap?>(null, pdf, page) {
        value = null
        if (page !is Page) return@produceState
        val key = page.thumbKey()
        val cached = cache.get(key)
        if (cached != null) {
            value = cached
            return@produceState
        }
        if (pdf == null) return@produceState
        // Brief debounce so fast LazyColumn flings cancel before calling PDFium.
        delay(60)
        try {
            val rendered = pdf.renderPage(page, width, retain = false)
            cache.put(key, rendered.bitmap)
            value = rendered.bitmap
            notifyCached(key)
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
        if (failed || missing) {
            Text(if (missing) "底图暂缺" else "底图失败", style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.error)
        }
    }
}
