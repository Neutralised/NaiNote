package app.nainote

import android.content.Context
import java.nio.file.Files
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import app.nainote.feature.reader.*
import java.io.File
import java.security.MessageDigest
import kotlin.math.abs
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

data class Fixture(val file: File, val sheets: List<Sheet>)

private fun <T> JSONArray.objects(parse: (JSONObject) -> T) = List(length()) { parse(getJSONObject(it)) }

private fun parsePage(raw: JSONObject): Page {
    val box = raw.getJSONArray("viewBox")
    require(box.length() == 4)
    val width = box.getDouble(2) - box.getDouble(0)
    val height = box.getDouble(3) - box.getDouble(1)
    require(width > 0 && height > 0)
    val ratio = when (raw.getInt("rotation")) {
        0, 180 -> width / height
        90, 270 -> height / width
        else -> error("Invalid PDF rotation")
    }
    require(abs(ratio - raw.getDouble("aspectRatio")) < 0.00001)
    return Page(raw.getString("pageId"), raw.getInt("pdfPageIndex"), ratio.toFloat(),
        (if (raw.getInt("rotation") % 180 == 0) width else height).toFloat())
}

private fun parseBlock(raw: JSONObject): Block = when (raw.getString("kind")) {
    "heading" -> Block.Heading(raw.getString("text"))
    "paragraph" -> Block.Paragraph(raw.getString("text"))
    "mathBlock" -> Block.Formula(raw.getString("latex"))
    else -> error("Unsupported fixture block: ${raw.getString("kind")}")
}

suspend fun Context.loadFixture(): Fixture = withContext(Dispatchers.IO) {
    val json = JSONObject(assets.open("reader.json").bufferedReader().use { it.readText() })
    require(json.getInt("fixtureVersion") == 1)
    val sheets = assembleSheets(
        json.getJSONArray("pages").objects(::parsePage),
        json.getJSONArray("notes").objects { PageNote(it.getString("pageId"), it.getJSONArray("blocks").objects(::parseBlock)) }
    )
    val bytes = assets.open("reader.pdf").use { it.readBytes() }
    val hash = MessageDigest.getInstance("SHA-256").digest(bytes).toHexString()
    require(hash == json.getString("sha256")) { "PDF fixture checksum mismatch" }
    val file = File(cacheDir, "$hash.pdf")
    if (!file.isFile || file.length() != bytes.size.toLong() || !file.readBytes().contentEquals(bytes)) {
        val temp = File.createTempFile("reader", ".tmp", cacheDir)
        try {
            temp.writeBytes(bytes)
            Files.move(temp.toPath(), file.toPath(), ATOMIC_MOVE)
        } finally {
            temp.delete()
        }
    }
    Fixture(file, sheets)
}
