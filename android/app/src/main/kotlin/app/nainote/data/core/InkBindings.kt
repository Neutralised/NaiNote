package app.nainote.data.core

import app.nainote.core.InkPen
import app.nainote.core.InkStroke
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.feature.ink.Freehand
import app.nainote.feature.ink.PointCodec
import app.nainote.feature.ink.Span
import app.nainote.feature.ink.Stroke
import app.nainote.feature.ink.Transform
import app.nainote.feature.reader.PdfSource

fun PdfSource.toPaper() = Paper.Pdf(hash, pageIndex.toUInt(),
    listOf(viewBox.x0, viewBox.y0, viewBox.x1, viewBox.y1).map { it.toDouble() },
    userUnit.toDouble(), rotation)

/** Only a fresh pen gesture can be appended. The returned ID replaces the preview ID. */
fun NoteSession.appendStroke(unitId: String, stroke: Stroke): String {
    require(stroke.erasedSpans.isEmpty() && stroke.transform == Transform()) {
        "The core MVP cannot import masked or transformed strokes"
    }
    return addStroke(unitId, stroke.pointsBin, InkPen(stroke.color.toUInt(), stroke.width, stroke.brush.thinning))
}

fun InkStroke.toStroke(): Stroke {
    val points = PointCodec.decode(pointsBin)
    val full = listOf(Span.full(points))
    val masks = buildMap {
        erasedBy.forEach { put(it, full) }
        if (creationUndone) put("init", full)
        partialErases.forEach { (id, ranges) ->
            // Rendering uses Float. Sub-pixel gaps may collapse at this precision.
            put(id, ranges.mapNotNull { range ->
                val start = range.start.toFloat()
                val end = range.end.toFloat()
                if (start < end) Span(start, end) else null
            })
        }
    }
    return Stroke(points, objectId, Freehand(pen.thinning), pen.width, pen.color.toInt(), erasedSpans = masks)
}
