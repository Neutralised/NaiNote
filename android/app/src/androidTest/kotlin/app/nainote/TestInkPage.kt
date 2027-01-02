package app.nainote

import android.os.SystemClock
import android.view.InputDevice
import android.view.MotionEvent
import app.nainote.feature.ink.InkView
import org.junit.Assert.assertTrue
import app.nainote.core.InkRange
import app.nainote.core.NoteSession
import app.nainote.core.Paper
import app.nainote.data.core.appendStroke
import app.nainote.data.core.execute
import app.nainote.data.core.toStroke
import app.nainote.feature.ink.InkPage
import app.nainote.feature.ink.InkSession
import app.nainote.feature.ink.Stroke

/** Synthetic core-backed fixtures for pixel tests that need precise saved strokes or cut ranges. */
internal fun NoteSession.testPage(strokes: List<Stroke> = emptyList(), gap: InkRange? = null): InkPage {
    val id = addPage(Paper.Blank(1.0))
    val ids = strokes.map { appendStroke(id, it) }
    if (gap != null) eraseRanges(id, mapOf(ids.single() to listOf(gap)))
    clearHistory()
    return loadTestPage()
}

internal fun NoteSession.loadTestPage(): InkPage {
    val sheet = view().pages.single()
    val page = InkSession(
        { change, accept -> accept(execute(change)) },
        { pageId, poly, accept -> accept(lassoSelect(pageId, poly)) },
    ).page(sheet.unitId)
    sheet.strokes.forEach { page.add(it.toStroke()) }
    return page
}

internal fun InkView.send(action: Int, x: Float, y: Float, force: Float, extra: Int = 0) {
    val start = SystemClock.uptimeMillis()
    val pen = MotionEvent.PointerProperties().apply { id = 0; toolType = MotionEvent.TOOL_TYPE_STYLUS }
    val tip = MotionEvent.PointerCoords().apply { this.x = x; this.y = y; pressure = force }
    val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, 1, arrayOf(pen),
        arrayOf(tip), 0, 0, 1f, 1f, -100, 0, InputDevice.SOURCE_STYLUS, 0)
    try {
        repeat(extra) { event.addBatch(SystemClock.uptimeMillis(), arrayOf(tip), 0) }
        assertTrue(dispatchTouchEvent(event))
    } finally {
        event.recycle()
    }
}
