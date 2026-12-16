package app.nainote.feature.reader

data class Page(val id: String, val index: Int, val ratio: Float) {
    init {
        require(id.isNotBlank() && index >= 0 && ratio.isFinite() && ratio > 0)
    }
}

sealed interface Block {
    data class Heading(val text: String) : Block
    data class Paragraph(val text: String) : Block
    data class Formula(val latex: String) : Block
}

data class PageNote(val pageId: String, val blocks: List<Block>)

data class Sheet(val page: Page, val note: PageNote?)

/** PDF order is independent of the order and visibility of the notes. */
fun assembleSheets(pages: List<Page>, notes: List<PageNote>): List<Sheet> {
    require(pages.isNotEmpty())
    val ids = pages.map { it.id }.toSet()
    require(ids.size == pages.size && notes.all { it.pageId in ids })
    val byPage = notes.associateBy { it.pageId }
    require(byPage.size == notes.size)
    return pages.sortedBy { it.index }.mapIndexed { index, page ->
        require(index == page.index)
        Sheet(page, byPage[page.id])
    }
}
