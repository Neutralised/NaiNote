package app.nainote.data.core

import app.nainote.core.EraseFilter as CoreEraseFilter
import app.nainote.core.InkPen
import app.nainote.core.InkStroke
import app.nainote.core.NoteSession
import app.nainote.feature.ink.EraseFilter
import app.nainote.feature.ink.Freehand
import app.nainote.feature.ink.PointCodec
import app.nainote.feature.ink.InkChange
import app.nainote.feature.ink.Eraser
import app.nainote.feature.ink.Stroke

private fun Stroke.pen() = InkPen(color.toUInt(), width, brush.thinning, brush.multiply)

fun NoteSession.appendStroke(unitId: String, stroke: Stroke): String {
    require(stroke.objectId == null) { "Only fresh pen input can be appended" }
    return addStroke(unitId, stroke.pointsBin, stroke.pen())
}

fun InkStroke.toStroke() = Stroke(PointCodec.decode(pointsBin), objectId, Freehand(pen.thinning, pen.multiply),
    pen.width, pen.color.toInt(), visible)

internal fun NoteSession.execute(change: InkChange) = when (change) {
    is InkChange.Append -> appendInk(change.unitId, change.stroke.pointsBin, change.stroke.pen())
    is InkChange.Erase -> eraseBatch(change.unitId, change.mode == Eraser.Partial, change.radius.toDouble(),
        change.window, PointCodec.encode(change.samples), change.finish, when (change.filter) {
            EraseFilter.All -> CoreEraseFilter.ALL
            EraseFilter.NormalOnly -> CoreEraseFilter.NORMAL_ONLY
            EraseFilter.MultiplyOnly -> CoreEraseFilter.MULTIPLY_ONLY
        })
    InkChange.Cancel -> cancelErase()
    is InkChange.History -> inkHistory(change.redo)
    is InkChange.Translate -> translateStrokes(change.unitId, change.objectIds, change.dx, change.dy)
}
