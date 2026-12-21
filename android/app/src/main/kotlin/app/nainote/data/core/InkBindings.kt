package app.nainote.data.core

import app.nainote.core.InkPen
import app.nainote.core.InkStroke
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.feature.ink.Freehand
import app.nainote.feature.ink.PointCodec
import app.nainote.feature.ink.InkChange
import app.nainote.feature.ink.Eraser
import app.nainote.feature.ink.Stroke
import app.nainote.feature.reader.PdfSource

fun PdfSource.toPaper() = Paper.Pdf(hash, pageIndex.toUInt(),
    listOf(viewBox.x0, viewBox.y0, viewBox.x1, viewBox.y1).map { it.toDouble() },
    userUnit.toDouble(), rotation)

private fun Stroke.pen() = InkPen(color.toUInt(), width, brush.thinning)

fun NoteSession.appendStroke(unitId: String, stroke: Stroke): String {
    require(stroke.objectId == null) { "Only fresh pen input can be appended" }
    return addStroke(unitId, stroke.pointsBin, stroke.pen())
}

fun InkStroke.toStroke() = Stroke.committed(PointCodec.decode(pointsBin), Freehand(pen.thinning),
    pen.width, pen.color.toInt(), objectId, visible, radii)

internal fun NoteSession.execute(change: InkChange) = when (change) {
    is InkChange.Append -> appendInk(change.unitId, change.stroke.pointsBin, change.stroke.pen())
    is InkChange.Erase -> eraseBatch(change.unitId, change.mode == Eraser.Partial, change.radius.toDouble(),
        change.window, PointCodec.encode(change.samples), change.finish)
    InkChange.Cancel -> cancelErase()
    is InkChange.History -> inkHistory(change.redo)
}
