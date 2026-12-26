package app.nainote.feature.reader

import android.content.Context
import android.graphics.BitmapFactory
import android.net.Uri
import android.view.MotionEvent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.*
import androidx.compose.ui.input.pointer.pointerInteropFilter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.nainote.core.imageSource
import app.nainote.feature.ink.*
import kotlinx.coroutines.*
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException

internal val blockNames = mapOf("codeBlock" to "代码块", "mathBlock" to "公式块", "imageBlock" to "图片", "inkBlock" to "手写块")
internal data class BlockBrush(val session: InkSession, val tools: InkTools, val color: Int)
internal val LocalBlockBrush = staticCompositionLocalOf<BlockBrush> { error("missing brush") }
private const val IMAGE_LIMIT = 20 * 1024 * 1024

private fun importImage(app: Context, uri: Uri): JSONObject {
    val temp = File.createTempFile("image-", ".tmp", app.filesDir)
    try {
        app.contentResolver.openInputStream(uri)?.use { input ->
            temp.outputStream().use { out ->
                val buffer = ByteArray(32768)
                var total = 0
                while (true) {
                    val n = input.read(buffer)
                    if (n < 0) break
                    total += n
                    if (total > IMAGE_LIMIT) throw IOException("图片超过 20 MiB")
                    out.write(buffer, 0, n)
                }
                out.fd.sync()
            }
        } ?: throw IOException("无法打开图片")
        val source = JSONObject(imageSource(temp.readBytes()))
        if (!temp.renameTo(File(app.filesDir, source.getString("hash")))) throw IOException("图片保存失败")
        return source
    } finally { temp.delete() }
}

@Composable
internal fun InsertBlock(busy: Boolean, onSelect: (Boolean) -> Unit, insert: (JSONObject) -> Unit) {
    val app = LocalContext.current.applicationContext
    var kind by remember { mutableStateOf("") }
    var contents by remember { mutableStateOf("") }
    var language by remember { mutableStateOf("") }
    var issue by remember { mutableStateOf("") }
    var importing by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    fun content() = JSONObject().put("kind", kind).put("text", contents).put("language", language)
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) scope.launch {
            importing = true
            try {
                val source = withContext(Dispatchers.IO) { importImage(app, uri) }
                insert(content().put("source", source))
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { issue = e.message ?: "图片无法导入" }
            finally { importing = false }
        }
    }
    Text("在正文光标处插入独立块", style = MaterialTheme.typography.labelSmall)
    Row(Modifier.horizontalScroll(rememberScrollState())) {
        blockNames.forEach { (key, name) -> FilterChip(kind == key, {
            kind = if (kind == key) "" else key
            onSelect(kind.isNotEmpty())
        }, { Text(name) }, enabled = !busy && !importing) }
    }
    if (kind == "codeBlock") OutlinedTextField(language, { language = it }, label = { Text("语言") })
    if (kind.isNotEmpty()) {
        if (kind != "inkBlock") OutlinedTextField(contents, { contents = it }, label = { Text(when(kind) {
            "codeBlock" -> "代码"
            "imageBlock" -> "图注"
            else -> "LaTeX"
        }) })
        Button(enabled = !busy && !importing, onClick = {
            if (kind == "imageBlock") picker.launch(arrayOf("image/png", "image/jpeg", "image/webp"))
            else insert(content())
        }) { Text("插入${blockNames[kind]}") }
    }
    if (issue.isNotEmpty()) Text(issue, color = MaterialTheme.colorScheme.error)
}

internal fun readImage(root: File, hash: String): Pair<ByteArray, JSONObject> {
    require(hash.matches(Regex("[0-9a-f]{64}")))
    val file = File(root, hash)
    require(file.length() in 1L..IMAGE_LIMIT.toLong())
    val data = file.readBytes()
    val source = JSONObject(imageSource(data))
    require(source.getString("hash") == hash)
    return data to source
}

@Composable
private fun LocalImage(hash: String, ratio: Float, alt: String) {
    val root = LocalContext.current.filesDir
    var failed by remember(hash) { mutableStateOf(false) }
    val image by produceState<ImageBitmap?>(null, hash) {
        value = withContext(Dispatchers.IO) {
            try {
                val (data, source) = readImage(root, hash)
                val options = BitmapFactory.Options()
                val dimension = maxOf(source.getInt("width"), source.getInt("height"))
                while (dimension / options.inSampleSize.coerceAtLeast(1) > 2048) options.inSampleSize = options.inSampleSize.coerceAtLeast(1) * 2
                BitmapFactory.decodeByteArray(data, 0, data.size, options)?.asImageBitmap()
            } catch (_: Exception) { null }
        }
        failed = value == null
    }
    image?.let { Image(it, alt, Modifier.fillMaxWidth(ratio).aspectRatio(it.width.toFloat()/it.height)) }
    if (failed) Text("图片原件不可用")
    Text(alt)
}

@Composable
internal fun Embedded(b: JSONObject, busy: Boolean, edit: () -> Unit, command: (() -> JSONObject) -> Unit) {
    val style = b.getJSONObject("style")
    val text = b.getString("text")
    val ink = style.has("height")
    val ratio = style.optDouble(if (ink) "height" else "widthRatio", 1.0).toFloat()
    when (b.getString("kind")) {
        "imageBlock" -> LocalImage(style.getJSONObject("source").getString("hash"), ratio, text)
        "mathBlock" -> Text(b.optString("preview", text), fontSize = 22.sp, fontFamily = FontFamily.Serif)
        "codeBlock" -> {
            Text(style.getString("language"), style = MaterialTheme.typography.labelSmall)
            Text(text, Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceVariant)
                .horizontalScroll(rememberScrollState()).padding(12.dp), fontFamily = FontFamily.Monospace)
        }
        "inkBlock" -> {
            BlockCanvas(b, ratio, busy, command)
            Text("选压感笔书写 · 撤销可退回上一笔", style = MaterialTheme.typography.labelSmall)
        }
    }
    Row(Modifier.horizontalScroll(rememberScrollState())) {
        if (ink || style.has("source")) {
            val slider = remember(b) { SliderState(ratio, trackRange = if (ink) .15f..4f else .1f..1f) }
            Slider(slider, { slider.value = it }, Modifier.width(146.dp), enabled = !busy,
                onValueChangeFinished = { val size = slider.value; command { JSONObject().put("op", "resize").put("size", size) } })
        }
        if (!ink) TextButton(enabled = !busy, onClick = edit) { Text("编辑内容") }
        TextButton(enabled = !busy, onClick = { command { JSONObject().put("op", "removeBlock") } }) { Text("移除块") }
    }
}

@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun BlockCanvas(block: JSONObject, height: Float, busy: Boolean, command: (() -> JSONObject) -> Unit) {
    val pen = remember { InkPen() }
    val brush = LocalBlockBrush.current
    val strokes = remember(block) {
        val ink = block.optJSONArray("ink") ?: JSONArray()
        List(ink.length()) { i ->
            val item = ink.getJSONObject(i)
            val paths = item.getJSONArray("paths")
            item.getLong("color").toInt() to List(paths.length()) { j ->
                val path = paths.getJSONArray(j)
                List(path.length()) { k ->
                    val tip = path.getJSONArray(k)
                    InkPen.Tip(tip.getDouble(0).toFloat(), tip.getDouble(1).toFloat(), tip.getDouble(2).toFloat())
                }
            }
        }
    }
    val points = remember { mutableStateListOf<InkPoint>() }
    var px by remember { mutableFloatStateOf(0f) }
    DisposableEffect(Unit) { onDispose { if (points.isNotEmpty()) brush.session.finish() } }
    Canvas(Modifier.fillMaxWidth().aspectRatio(1f / height).background(Color.White).border(1.dp, Color.LightGray)
        .clipToBounds().onSizeChanged { px = it.width.toFloat() }.pointerInteropFilter { e ->
            if (e.actionMasked == MotionEvent.ACTION_DOWN && (busy || brush.tools.erasing || px <= 0 || !brush.session.begin())) return@pointerInteropFilter false
            if (e.actionMasked == MotionEvent.ACTION_CANCEL || e.actionMasked == MotionEvent.ACTION_POINTER_DOWN) {
                if (points.isNotEmpty()) brush.session.finish()
                points.clear()
                return@pointerInteropFilter true
            }
            if (e.actionMasked != MotionEvent.ACTION_DOWN && points.isEmpty()) return@pointerInteropFilter false
            if (e.actionMasked == MotionEvent.ACTION_UP) {
                brush.session.finish()
                // SnapshotStateList.toList() shares its immutable backing store. Encode on the FIFO worker.
                val stroke = points.toList()
                points.clear()
                command {
                    val samples = JSONArray()
                    stroke.forEach { samples.put(JSONArray().put(it.x).put(it.y).put(it.pressure)) }
                    JSONObject().put("op", "draw").put("samples", samples).put("width", brush.tools.brush.baseWidth)
                        .put("color", brush.color.toLong() and 0xffffffffL)
                }
            } else if (points.size < PointCodec.MAX_POINTS) {
                points.add(InkPoint(e.x / px, e.y / px, e.pressure.coerceIn(0f, 1f)))
            }
            true
        }) {
        val canvas = drawContext.canvas.nativeCanvas
        canvas.save()
        canvas.scale(size.width, size.width)
        strokes.forEach { (color, paths) -> pen.drawTips(canvas, paths, color) }
        if (points.isNotEmpty()) pen.preview(canvas, points, brush.tools.brush, brush.color)
        canvas.restore()
    }
}
