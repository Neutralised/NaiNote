package app.nainote.feature.reader

import app.nainote.data.pdf.OpenPdf
import app.nainote.data.pdf.Pdfium
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import androidx.core.net.toUri
import androidx.core.graphics.createBitmap
import java.io.IOException
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.sqrt

internal data class PdfWindow(val scale: Float, val x: Float, val y: Float) {
    fun relativeTo(previous: PdfWindow): PdfWindow {
        val factor = scale / previous.scale
        return PdfWindow(factor, x - previous.x * factor, y - previous.y * factor)
    }
}

internal data class RenderedPage(val bitmap: Bitmap, val ratio: Float, val aligned: Boolean,
                                 val missingAppearance: Boolean)

internal sealed interface PdfLink {
    data class Destination(val index: Int) : PdfLink
    data class Web(val uri: Uri) : PdfLink
}

// Fractions of the displayed page after removing viewport translation and zoom.
internal suspend fun OpenPdf.linkAt(page: Page, x: Float, y: Float): PdfLink? = read(page.source.pageIndex) { handle, _ ->
    if (x !in 0f..1f || y !in 0f..1f) return@read null
    val bytes = ByteArray(4096)
    val target = Pdfium.link(handle, (x * 1_000_000).roundToInt(), (y * 1_000_000).roundToInt(),
        page.extraRotation / 90, bytes)
    if (target in 0 until count) return@read PdfLink.Destination(target)
    val end = bytes.indexOf(0)
    if (end <= 0) return@read null
    externalUri(bytes.decodeToString(0, end))?.let { PdfLink.Web(it) }
}

internal fun externalUri(value: String): Uri? {
    if (value.any { it.isWhitespace() || it.isISOControl() || it in "\"\\<>`" } ||
        value.contains("%0a", true) || value.contains("%0d", true)) return null
    val uri = value.toUri().normalizeScheme()
    return when (uri.scheme) {
        "http", "https" -> uri.takeIf { !it.host.isNullOrBlank() && it.userInfo == null }
        "mailto" -> uri.takeIf { !it.schemeSpecificPart.substringBefore('?').isBlank() }
        else -> null
    }
}

internal suspend fun OpenPdf.renderPage(page: Page, widthPx: Int, retain: Boolean = true): RenderedPage = read(page.source.pageIndex, retain) { handle, g ->
    val ratio = if (page.extraRotation % 180 == 0) g[0] / g[1] else g[1] / g[0]
    if (ratio !in 0.1f..10f) throw IOException("Unsupported PDF dimensions")
    val box = page.source.viewBox
    val aligned = userUnit(page.source.pageIndex) == page.source.userUnit &&
        abs(g[2] - box.x0) < .01f && abs(g[3] - box.y0) < .01f &&
        abs(g[4] - box.x1) < .01f && abs(g[5] - box.y1) < .01f && g[6] == page.source.rotation.toFloat()
    val width = minOf(widthPx, 1800, (1800 * ratio).roundToInt()).coerceAtLeast(1)
    val height = (width / ratio).roundToInt().coerceIn(1, 1800)
    RenderedPage(renderBitmap(handle, width, height, page.extraRotation, PdfWindow(1f, 0f, 0f)), ratio,
        aligned, g[7] != 0f)
}

internal suspend fun OpenPdf.renderWindow(page: Page, width: Int, height: Int, window: PdfWindow): Bitmap = read(page.source.pageIndex, retain = true) { handle, _ ->
    require(width > 0 && height > 0)
    val factor = minOf(1.0, sqrt(4194304.0 / width / height), 4096.0 / maxOf(width, height))
    renderBitmap(handle, (width * factor).toInt().coerceAtLeast(1), (height * factor).toInt().coerceAtLeast(1), page.extraRotation, window)
}

private fun renderBitmap(handle: Long, w: Int, h: Int, rotation: Int, window: PdfWindow) = createBitmap(w, h).also { bitmap ->
    bitmap.eraseColor(Color.WHITE)
    Pdfium.draw(handle, bitmap, (w * window.x).roundToInt(), (h * window.y).roundToInt(),
        (w * window.scale).roundToInt(), (h * window.scale).roundToInt(), rotation / 90)
}
