package app.nainote.feature.ink

import android.view.View
import app.nainote.core.InkWindow

/** One frame callback per gesture. Rust owns the accumulated hits and undo step. */
internal class EraserInput(
    private val host: View,
    private val page: InkPage,
    private val mode: Eraser,
    private val highlighterOnly: Boolean,
    val radius: Float,
    private val window: InkWindow,
    private val onCommitted: (UInt) -> Unit
) : Runnable {
    private var samples = mutableListOf<InkPoint>()
    private var scheduled = false
    private var started = false
    var cursor: InkPoint? = null
        private set

    fun add(point: InkPoint) {
        cursor = point
        samples.add(point)
    }

    fun schedulePreview() {
        if (scheduled) return
        scheduled = true
        host.postOnAnimation(this)
    }

    override fun run() {
        // A callback already dequeued by Choreographer can outlive UP or CANCEL.
        if (!scheduled) return
        scheduled = false
        if (page.session.busy) return schedulePreview()
        started = true
        page.session.send(batch(finish = false))
    }

    fun commit() {
        stopPreview()
        // The UP sample is always queued behind any in-flight preview.
        page.session.send(batch(finish = true)) { delta ->
            if (!page.session.busy && !page.session.editing && host.isAttachedToWindow) onCommitted(delta.touched)
        }
    }

    fun cancel() {
        stopPreview()
        if (started) page.session.send(InkChange.Cancel)
    }

    private fun stopPreview() {
        if (scheduled) host.removeCallbacks(this)
        scheduled = false
    }

    private fun batch(finish: Boolean): InkChange.Erase {
        val pending = samples
        samples = mutableListOf()
        return InkChange.Erase(page.unitId, mode, radius, window, pending, finish, highlighterOnly)
    }
}
