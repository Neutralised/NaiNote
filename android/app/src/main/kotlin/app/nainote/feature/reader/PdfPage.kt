package app.nainote.feature.reader

import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import androidx.core.graphics.createBitmap
import java.io.File
import kotlin.math.roundToInt
import kotlin.math.sqrt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** The shift uses the same fractions of the display rectangle as PageZoom. */
internal data class PdfWindow(val scale: Float, val x: Float, val y: Float)

suspend fun File.renderPage(page: Page, widthPx: Int): Bitmap {
    val width = minOf(widthPx, 1800, (1800 * page.ratio).roundToInt()).coerceAtLeast(1)
    return render(page, width, (width / page.ratio).roundToInt().coerceIn(1, 1800), null)
}

internal suspend fun File.renderWindow(page: Page, width: Int, height: Int, window: PdfWindow): Bitmap {
    require(width > 0 && height > 0)
    // At most 16 MiB per detail image, independent of the gesture magnification.
    val factor = minOf(1.0, sqrt(4194304.0 / width / height), 4096.0 / maxOf(width, height))
    return render(page, (width * factor).toInt().coerceAtLeast(1),
        (height * factor).toInt().coerceAtLeast(1), window)
}

private suspend fun File.render(page: Page, width: Int, height: Int, window: PdfWindow?): Bitmap =
    withContext(Dispatchers.IO) {
        val descriptor = ParcelFileDescriptor.open(this@render, ParcelFileDescriptor.MODE_READ_ONLY)
        PdfRenderer(descriptor).use { pdf ->
            pdf.openPage(page.index).use { source ->
                val matrix = window?.let {
                    Matrix().apply {
                        setScale(width * it.scale / source.width, height * it.scale / source.height)
                        postTranslate(width * it.x, height * it.y)
                    }
                }
                createBitmap(width, height).also { bitmap ->
                    bitmap.eraseColor(Color.WHITE)
                    source.render(bitmap, null, matrix, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                }
            }
        }
    }
