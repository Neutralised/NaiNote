package app.nainote

import app.nainote.core.InkRange
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.data.core.appendStroke
import app.nainote.data.core.execute
import app.nainote.data.core.toStroke
import app.nainote.feature.ink.InkPage
import app.nainote.feature.ink.InkSession
import app.nainote.feature.ink.Stroke

/** Use the real core synchronously for deterministic pixel checks between events. */
internal fun NoteSession.testPage(strokes: List<Stroke> = emptyList(), gap: InkRange? = null): InkPage {
    val id = addPage(Paper.Blank(1.0))
    val ids = strokes.map { appendStroke(id, it) }
    if (gap != null) eraseRanges(id, mapOf(ids.single() to listOf(gap)))
    clearHistory()
    return loadTestPage()
}

internal fun NoteSession.loadTestPage(): InkPage {
    val sheet = view().pages.single()
    val page = InkSession { change, accept -> accept(execute(change)) }.page(sheet.unitId)
    sheet.strokes.forEach { page.add(it.toStroke()) }
    return page
}
