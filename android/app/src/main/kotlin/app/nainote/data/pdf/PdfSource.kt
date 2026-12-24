package app.nainote.data.pdf

import app.nainote.core.Paper

data class ViewBox(val x0: Float, val y0: Float, val x1: Float, val y1: Float) {
    val width = x1 - x0
    val height = y1 - y0
    init { require(width.isFinite() && height.isFinite() && width > 0 && height > 0) }
}

internal val turns = setOf(0, 90, 180, 270)

data class PdfSource(val hash: String, val pageIndex: Int, val viewBox: ViewBox,
                     val rotation: Int, val userUnit: Float = 1f) {
    val width = if (rotation % 180 == 0) viewBox.width else viewBox.height
    val height = if (rotation % 180 == 0) viewBox.height else viewBox.width
    init {
        require(hash.matches(Regex("[0-9a-f]{64}")) && pageIndex >= 0 && rotation in turns)
        require(userUnit.isFinite() && userUnit > 0 && width / height in .1f..10f)
    }
}

fun PdfSource.toPaper() = Paper.Pdf(hash, pageIndex.toUInt(),
    listOf(viewBox.x0, viewBox.y0, viewBox.x1, viewBox.y1).map { it.toDouble() },
    userUnit.toDouble(), rotation)
