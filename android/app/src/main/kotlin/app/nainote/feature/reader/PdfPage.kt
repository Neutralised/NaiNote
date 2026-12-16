package app.nainote.feature.reader

import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import androidx.core.graphics.createBitmap
import java.io.File
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

suspend fun File.renderPage(page: Page, widthPx: Int): Bitmap = withContext(Dispatchers.IO) {
    val descriptor = ParcelFileDescriptor.open(this@renderPage, ParcelFileDescriptor.MODE_READ_ONLY)
    PdfRenderer(descriptor).use { pdf ->
        pdf.openPage(page.index).use { source ->
            val width = minOf(widthPx, 1800, (1800 * page.ratio).roundToInt()).coerceAtLeast(1)
            val height = (width / page.ratio).roundToInt().coerceIn(1, 1800)
            createBitmap(width, height).also { bitmap ->
                bitmap.eraseColor(Color.WHITE)
                source.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
            }
        }
    }
}
