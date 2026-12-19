package app.nainote.feature.reader

import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import androidx.core.graphics.createBitmap
import java.io.File
import java.io.IOException
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.sqrt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

internal data class PdfWindow(val scale: Float, val x: Float, val y: Float) {
    fun relativeTo(previous: PdfWindow): PdfWindow {
        val factor = scale / previous.scale
        return PdfWindow(factor, x - previous.x * factor, y - previous.y * factor)
    }
}

internal data class RenderedPage(val bitmap: Bitmap, val ratio: Float, val aligned: Boolean)

/** The descriptor stays inside the IO scope even if construction or delivery is cancelled. */
internal suspend fun <T> File.withPdf(block: suspend (OpenPdf) -> T): T = withContext(Dispatchers.IO) {
    if (length() > 200L * 1024 * 1024) throw IOException("PDF exceeds 200 MiB")
    ParcelFileDescriptor.open(this@withPdf, ParcelFileDescriptor.MODE_READ_ONLY).use { fd ->
        val pdf = OpenPdf(PdfRenderer(fd))
        try {
            block(pdf)
        } finally {
            withContext(NonCancellable) { pdf.close() }
        }
    }
}

internal class OpenPdf(private val renderer: PdfRenderer) {
    val count = renderer.pageCount
    private val lock = Mutex()
    private var closed = false

    suspend fun close() = lock.withLock {
        closed = true
        renderer.close()
    }

    private suspend fun <T> read(index: Int, block: (PdfRenderer.Page) -> T): T = withContext(Dispatchers.IO) {
        lock.withLock {
            if (closed || index !in 0 until count) throw IOException("PDF page unavailable")
            renderer.openPage(index).use(block)
        }
    }

    suspend fun renderPage(page: Page, widthPx: Int): RenderedPage = read(page.source.pageIndex) { source ->
        val ratio = if (page.extraRotation % 180 == 0) source.width.toFloat() / source.height
            else source.height.toFloat() / source.width
        if (ratio !in 0.1f..10f) throw IOException("Unsupported PDF dimensions")
        // PdfRenderer reports integer points after applying crop and rotation.
        val aligned = abs(source.width - page.source.width) < 1f && abs(source.height - page.source.height) < 1f
        val width = minOf(widthPx, 1800, (1800 * ratio).roundToInt()).coerceAtLeast(1)
        val height = (width / ratio).roundToInt().coerceIn(1, 1800)
        RenderedPage(source.renderBitmap(width, height, page.extraRotation, PdfWindow(1f, 0f, 0f)), ratio, aligned)
    }

    suspend fun renderWindow(page: Page, width: Int, height: Int, window: PdfWindow): Bitmap = read(page.source.pageIndex) { source ->
        require(width > 0 && height > 0)
        val factor = minOf(1.0, sqrt(4194304.0 / width / height), 4096.0 / maxOf(width, height))
        source.renderBitmap((width * factor).toInt().coerceAtLeast(1), (height * factor).toInt().coerceAtLeast(1), page.extraRotation, window)
    }
}

private fun PdfRenderer.Page.renderBitmap(w: Int, h: Int, rotation: Int, window: PdfWindow): Bitmap {
    val space = PageSpace(height.toFloat() / width, rotation)
    val matrix = Matrix().apply {
        setRotate(rotation.toFloat())
        postTranslate(space.originX * width, space.originY * width)
        postScale(w * window.scale / (space.displayWidth * width), h * window.scale / (space.displayHeight * width))
        postTranslate(w * window.x, h * window.y)
    }
    return createBitmap(w, h).also { bitmap ->
        bitmap.eraseColor(Color.WHITE)
        render(bitmap, null, matrix, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
    }
}
