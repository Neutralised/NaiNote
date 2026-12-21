package app.nainote.feature.reader

import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import androidx.core.net.toUri
import android.os.ParcelFileDescriptor
import androidx.core.graphics.createBitmap
import java.io.File
import java.io.IOException
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.sqrt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

internal const val MAX_PDF_BYTES = 200L * 1024 * 1024

internal data class PdfWindow(val scale: Float, val x: Float, val y: Float) {
    fun relativeTo(previous: PdfWindow): PdfWindow {
        val factor = scale / previous.scale
        return PdfWindow(factor, x - previous.x * factor, y - previous.y * factor)
    }
}

internal data class RenderedPage(val bitmap: Bitmap, val ratio: Float, val aligned: Boolean,
                                 val missingAppearance: Boolean)

// PDFium is not thread-safe, including calls on different documents.
private val engine = Mutex()
private object Pdfium {
    init {
        System.loadLibrary("pdfium")
        System.loadLibrary("nainote_pdf")
        init()
    }
    private external fun init()
    external fun open(fd: Int, length: Int): Long
    external fun count(handle: Long): Int
    external fun close(handle: Long)
    external fun load(handle: Long, index: Int, geometry: FloatArray)
    external fun unload(handle: Long)
    external fun link(handle: Long, x: Int, y: Int, rotation: Int, uri: ByteArray): Int
    external fun draw(handle: Long, bitmap: Bitmap, x: Int, y: Int, width: Int, height: Int, rotation: Int)
}

internal suspend fun <T> File.withPdf(block: suspend (OpenPdf) -> T): T = withContext(Dispatchers.IO) {
    ParcelFileDescriptor.open(this@withPdf, ParcelFileDescriptor.MODE_READ_ONLY).use { fd ->
        val length = fd.statSize
        if (length !in 1L..MAX_PDF_BYTES) throw IOException("Unsupported PDF size")
        val pdf = engine.withLock { OpenPdf(Pdfium.open(fd.fd, length.toInt())) }
        try {
            block(pdf)
        } finally {
            withContext(NonCancellable) { pdf.close() }
        }
    }
}

internal sealed interface PdfLink {
    data class Destination(val index: Int) : PdfLink
    data class Web(val uri: Uri) : PdfLink
}

internal class OpenPdf(private val handle: Long) {
    val count = Pdfium.count(handle)
    private var closed = false
    private val warnings = mutableSetOf<Int>()

    suspend fun close() = engine.withLock {
        if (!closed) Pdfium.close(handle)
        closed = true
    }

    private suspend fun <T> read(index: Int, block: (FloatArray) -> T): T = withContext(Dispatchers.IO) {
        engine.withLock {
            ensureActive()
            if (closed || index !in 0 until count) throw IOException("PDF page unavailable")
            val geometry = FloatArray(8)
            Pdfium.load(handle, index, geometry)
            try {
                if (geometry[7] != 0f) warnings.add(index)
                block(geometry)
            } finally {
                Pdfium.unload(handle)
            }
        }
    }

    suspend fun source(hash: String, index: Int): PdfSource = read(index) { g ->
        PdfSource(hash, index, ViewBox(g[2], g[3], g[4], g[5]), g[6].toInt())
    }

    // Fractions of the displayed page after removing viewport translation and zoom.
    suspend fun linkAt(page: Page, x: Float, y: Float): PdfLink? = read(page.source.pageIndex) {
        if (x !in 0f..1f || y !in 0f..1f) return@read null
        val bytes = ByteArray(4096)
        val target = Pdfium.link(handle, (x * 1_000_000).roundToInt(), (y * 1_000_000).roundToInt(),
            page.extraRotation / 90, bytes)
        if (target in 0 until count) return@read PdfLink.Destination(target)
        val end = bytes.indexOf(0)
        if (end <= 0) return@read null
        val uri = bytes.decodeToString(0, end).toUri()
        if (uri.scheme?.lowercase() in setOf("https", "http") && !uri.host.isNullOrBlank()) PdfLink.Web(uri)
        else null
    }

    suspend fun renderPage(page: Page, widthPx: Int): RenderedPage = read(page.source.pageIndex) { g ->
        val ratio = if (page.extraRotation % 180 == 0) g[0] / g[1] else g[1] / g[0]
        if (ratio !in 0.1f..10f) throw IOException("Unsupported PDF dimensions")
        val box = page.source.viewBox
        val aligned = abs(g[2] - box.x0) < .01f && abs(g[3] - box.y0) < .01f &&
            abs(g[4] - box.x1) < .01f && abs(g[5] - box.y1) < .01f && g[6] == page.source.rotation.toFloat()
        val width = minOf(widthPx, 1800, (1800 * ratio).roundToInt()).coerceAtLeast(1)
        val height = (width / ratio).roundToInt().coerceIn(1, 1800)
        RenderedPage(renderBitmap(width, height, page.extraRotation, PdfWindow(1f, 0f, 0f)), ratio,
            aligned, page.source.pageIndex in warnings)
    }

    suspend fun renderWindow(page: Page, width: Int, height: Int, window: PdfWindow): Bitmap = read(page.source.pageIndex) {
        require(width > 0 && height > 0)
        val factor = minOf(1.0, sqrt(4194304.0 / width / height), 4096.0 / maxOf(width, height))
        renderBitmap((width * factor).toInt().coerceAtLeast(1), (height * factor).toInt().coerceAtLeast(1), page.extraRotation, window)
    }

    private fun renderBitmap(w: Int, h: Int, rotation: Int, window: PdfWindow) = createBitmap(w, h).also { bitmap ->
        bitmap.eraseColor(Color.WHITE)
        Pdfium.draw(handle, bitmap, (w * window.x).roundToInt(), (h * window.y).roundToInt(),
            (w * window.scale).roundToInt(), (h * window.scale).roundToInt(), rotation / 90)
    }
}
