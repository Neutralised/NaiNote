package app.nainote.data.local

import app.nainote.feature.reader.MAX_PDF_BYTES
import java.io.InputStream
import java.io.OutputStream
import java.security.MessageDigest
import java.io.File
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive

internal const val PDF_CHANGED = "PDF 原件与导入时不一致，请重新导入原文件。笔记和批注已保留。"

internal suspend fun File.matchesPdfHash(expected: String): Boolean =
    length() in 1L..MAX_PDF_BYTES && inputStream().use { fingerprint(it) } == expected

internal suspend fun fingerprint(input: InputStream, copy: OutputStream? = null): String {
    val digest = MessageDigest.getInstance("SHA-256")
    val buffer = ByteArray(64 * 1024)
    var length = 0L
    while (true) {
        currentCoroutineContext().ensureActive()
        val size = input.read(buffer)
        if (size < 0) break
        length += size
        require(length <= MAX_PDF_BYTES) { "PDF 超过 200 MiB" }
        digest.update(buffer, 0, size)
        copy?.write(buffer, 0, size)
    }
    return digest.digest().toHexString()
}
