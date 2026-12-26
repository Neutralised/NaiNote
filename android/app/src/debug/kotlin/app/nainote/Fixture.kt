package app.nainote

import app.nainote.data.pdf.PdfSource
import app.nainote.data.pdf.ViewBox
import android.content.Context
import java.nio.file.Files
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import app.nainote.feature.reader.*
import java.io.File
import java.security.MessageDigest
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

data class Fixture(val file: File, val note: NoteView)

private fun <T> JSONArray.objects(parse: (JSONObject) -> T) = List(length()) { parse(getJSONObject(it)) }

private fun parseUnit(raw: JSONObject, hash: String): NoteUnit {
    val id = raw.getString("unitId")
    val hidden = raw.optJSONObject("hiddenBy")?.keys()?.asSequence()?.toSet().orEmpty()
    return when (raw.getString("kind")) {
        "pdfPage" -> {
            val src = raw.getJSONObject("source")
            require(src.getString("hash") == hash)
            val box = src.getJSONArray("viewBox")
            require(box.length() == 4)
            fun at(i: Int) = box.getDouble(i).toFloat()
            val source = PdfSource(hash, src.getInt("pageIndex"), ViewBox(at(0), at(1), at(2), at(3)),
                src.getInt("rotation"), src.getDouble("userUnit").toFloat())
            Page(id, source, raw.getInt("extraRotation"), hidden)
        }
        "markdownSection" -> MarkdownSection(id, raw.getJSONArray("blocks").objects(::parseBlock), hidden)
        else -> error("Unsupported preview unit")
    }
}

private fun parseBlock(raw: JSONObject): Block {
    val id = raw.getString("blockId")
    return when (raw.getString("kind")) {
        "textBlock" -> {
            val style = raw.getJSONObject("style")
            when (style.getString("type")) {
                "heading" -> Block.Heading(id, raw.getString("text"), style.getInt("level"))
                "paragraph" -> Block.Paragraph(id, raw.getString("text"))
                else -> error("Unsupported preview style")
            }
        }
        "mathBlock" -> Block.Formula(id, raw.getString("latex"))
        else -> error("Unsupported preview block")
    }
}

suspend fun Context.loadFixture(reference: Boolean = false): Fixture = withContext(Dispatchers.IO) {
    val bytes = assets.open(if (reference) "pdf_reference.pdf" else "reader.pdf").use { it.readBytes() }
    val hash = MessageDigest.getInstance("SHA-256").digest(bytes).toHexString()
    val note = if (reference) {
        NoteView(listOf(
            Page("reference-target", PdfSource(hash, 0, ViewBox(10f, 20f, 610f, 820f), 90)),
            Page("reference-controls", PdfSource(hash, 1, ViewBox(0f, 0f, 800f, 600f), 0))
        ))
    } else {
        val json = JSONObject(assets.open("reader.json").bufferedReader().use { it.readText() })
        require(json.getInt("fixtureVersion") == 2)
        require(hash == json.getString("sha256")) { "PDF fixture checksum mismatch" }
        NoteView(json.getJSONArray("units").objects { parseUnit(it, hash) })
    }
    val file = File(filesDir, "$hash.pdf")
    if (!file.isFile || file.length() != bytes.size.toLong() || !file.readBytes().contentEquals(bytes)) {
        val temp = File.createTempFile("reader", ".tmp", filesDir)
        try {
            temp.outputStream().use {
                it.write(bytes)
                it.fd.sync()
            }
            try {
                Files.move(temp.toPath(), file.toPath(), ATOMIC_MOVE, REPLACE_EXISTING)
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(temp.toPath(), file.toPath(), REPLACE_EXISTING)
            }
        } finally {
            temp.delete()
        }
    }
    Fixture(file, note)
}
