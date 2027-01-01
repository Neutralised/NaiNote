package app.nainote.data.pdf

import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.security.MessageDigest
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive

internal const val MAX_PDF_BYTES = 200L * 1024 * 1024
internal const val PDF_CHANGED = "PDF 原件与导入时不一致，请打开笔记补回原件。"

internal suspend fun fingerprint(input: InputStream, output: OutputStream? = null): String {
    val context = currentCoroutineContext()
    return pdfDigest(input, output) { context.ensureActive() }
}

internal fun pdfDigest(input: InputStream, output: OutputStream? = null, limit: Long = MAX_PDF_BYTES, checkActive: () -> Unit = {}): String {
    val digest = MessageDigest.getInstance("SHA-256")
    val buffer = ByteArray(65536)
    var total = 0L
    while (true) {
        checkActive()
        val read = input.read(buffer)
        if (read < 0) break
        total += read
        if (total > limit) throw IOException(if (limit == MAX_PDF_BYTES) "PDF 超过 200 MiB 上限" else "文件超出预期长度")
        digest.update(buffer, 0, read)
        output?.write(buffer, 0, read)
    }
    if (total == 0L) throw IOException("PDF 文件为空")
    return digest.digest().toHexString()
}

internal suspend fun File.matchesPdfHash(expected: String): Boolean {
    if (!isFile || length() !in 1L..MAX_PDF_BYTES) return false
    return matchesDigest(expected, length())
}

internal suspend fun File.matchesDigest(expected: String, size: Long): Boolean {
    if (length() != size || size <= 0) return false
    val context = currentCoroutineContext()
    return inputStream().use { pdfDigest(it, limit = size) { context.ensureActive() } } == expected
}
