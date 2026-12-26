package app.nainote.feature.reader

import android.content.Context
import android.net.Uri
import androidx.compose.runtime.staticCompositionLocalOf
import app.nainote.core.imageSource
import app.nainote.feature.ink.InkTools
import org.json.JSONObject
import java.io.File
import java.io.IOException

internal val blockNames = mapOf("codeBlock" to "代码块", "mathBlock" to "公式块", "imageBlock" to "图片", "inkBlock" to "手写块")
internal data class BlockBrush(val tools: InkTools, val color: Int)
internal val LocalBlockBrush = staticCompositionLocalOf<BlockBrush> { error("missing brush") }
private const val IMAGE_LIMIT = 20 * 1024 * 1024

internal fun importImage(app: Context, uri: Uri): JSONObject {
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

internal fun readImage(root: File, hash: String): Pair<ByteArray, JSONObject> {
    require(hash.matches(Regex("[0-9a-f]{64}")))
    val file = File(root, hash)
    require(file.length() in 1L..IMAGE_LIMIT.toLong())
    val data = file.readBytes()
    val source = JSONObject(imageSource(data))
    require(source.getString("hash") == hash)
    return data to source
}
