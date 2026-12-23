package app.nainote.feature.reader

import app.nainote.core.Paper

/** Read projection of the units and resolved blocks supplied by the document core. */
sealed interface NoteUnit {
    val unitId: String
    val hiddenBy: Set<String>
}

data class ViewBox(val x0: Float, val y0: Float, val x1: Float, val y1: Float) {
    val width = x1 - x0
    val height = y1 - y0
    init { require(width.isFinite() && height.isFinite() && width > 0 && height > 0) }
}

private val turns = setOf(0, 90, 180, 270)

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

sealed interface WritingPage : NoteUnit {
    val space: PageSpace
}

data class BlankPage(override val unitId: String, override val space: PageSpace) : WritingPage {
    override val hiddenBy = emptySet<String>()
}

data class Page(override val unitId: String, val source: PdfSource, val extraRotation: Int = 0,
                override val hiddenBy: Set<String> = emptySet()) : WritingPage {
    init { require(extraRotation in turns) }
    override val space = PageSpace(source.height / source.width, extraRotation)
}

/** Width-based intrinsic coordinates. Source rotation is already applied by PDFium. */
data class PageSpace(val height: Float, val degrees: Int = 0) {
    init { require(height.isFinite() && height > 0 && degrees in turns) }
    val displayWidth = if (degrees % 180 == 0) 1f else height
    val displayHeight = if (degrees % 180 == 0) height else 1f
    val originX = if (degrees == 90) height else if (degrees == 180) 1f else 0f
    val originY = if (degrees == 180) height else if (degrees == 270) 1f else 0f

    fun inverse(i: Float, j: Float) = when (degrees) {
        90 -> j to height - i
        180 -> 1f - i to height - j
        270 -> 1f - j to i
        else -> i to j
    }
}

sealed interface Block {
    val blockId: String
    data class Heading(override val blockId: String, val text: String, val level: Int) : Block {
        init { require(level in 1..6) }
    }
    data class Paragraph(override val blockId: String, val text: String) : Block
    data class Formula(override val blockId: String, val latex: String) : Block
}

data class MarkdownSection(override val unitId: String, val blocks: List<Block>,
                           override val hiddenBy: Set<String> = emptySet()) : NoteUnit

class NoteView(val units: List<NoteUnit>) {
    init {
        val ids = units.map { it.unitId } + units.filterIsInstance<MarkdownSection>().flatMap { s -> s.blocks.map { it.blockId } }
        require(ids.none { it.isBlank() } && ids.distinct().size == ids.size)
    }
    val visible = units.filter { it.hiddenBy.isEmpty() }
    val sheets = visible.filterIsInstance<WritingPage>()
    val pages = sheets.filterIsInstance<Page>()
}
