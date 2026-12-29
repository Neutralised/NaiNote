package app.nainote.data.pdf

import android.graphics.Bitmap
import android.os.ParcelFileDescriptor
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

// PDFium is not thread-safe, including calls on different documents.
private val engine = Mutex()
internal object Pdfium {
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
        val units = try { app.nainote.core.pdfUnits("/proc/self/fd/${fd.fd}") }
            catch (e: app.nainote.core.CoreException) { throw IOException("无法读取 PDF 页树", e) }
        val pdf = engine.withLock { OpenPdf(Pdfium.open(fd.fd, length.toInt()), units) }
        try {
            if (pdf.count != units.size) throw IOException("PDF 页数不符")
            block(pdf)
        } finally {
            withContext(NonCancellable) { pdf.close() }
        }
    }
}

internal class OpenPdf(private val handle: Long, private val units: List<Double>) {
    fun userUnit(index: Int) = units[index].toFloat()
    val count = Pdfium.count(handle)
    private var closed = false
    private val warnings = mutableSetOf<Int>()

    // The JNI reader owns one FPDF_PAGE. Keep its parsed paths for zoom/pan,
    // never a second page or a zoom-level bitmap cache. All access holds engine.
    private var loaded = -1
    private val geometry = FloatArray(8)

    private fun unload() {
        if (loaded == -1) return
        Pdfium.unload(handle)
        loaded = -1
    }

    suspend fun close() = engine.withLock {
        if (closed) return@withLock
        unload()
        Pdfium.close(handle)
        closed = true
    }

    suspend fun releasePage(index: Int) = withContext(NonCancellable + Dispatchers.IO) {
        engine.withLock { if (loaded == index) unload() }
    }

    suspend fun <T> read(index: Int, retain: Boolean = false, block: (Long, FloatArray) -> T): T = withContext(Dispatchers.IO) {
        engine.withLock {
            ensureActive()
            if (closed || index !in 0 until count) throw IOException("PDF page unavailable")
            val reuse = loaded == index
            if (!reuse) {
                unload()
                Pdfium.load(handle, index, geometry)
                loaded = index
                // PDFium may synthesize appearances after a page was first loaded.
                if (geometry[7] != 0f) warnings.add(index)
                if (index in warnings) geometry[7] = 1f
            }
            var keep = false
            try {
                ensureActive() // Parsing a complex page may outlast the requested viewport.
                block(handle, geometry).also { keep = retain || reuse }
            } finally {
                if (!keep) unload()
            }
        }
    }

    suspend fun source(hash: String, index: Int): PdfSource = read(index) { _, g ->
        PdfSource(hash, index, ViewBox(g[2], g[3], g[4], g[5]), g[6].toInt(), userUnit(index))
    }
}
