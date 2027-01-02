package app.nainote.feature.ink

import android.graphics.RectF
import android.util.LruCache
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.nainote.core.InkDelta
import app.nainote.core.InkUpdate
import app.nainote.core.InkWindow
import app.nainote.core.LassoResult
import app.nainote.core.SelectedStroke
import app.nainote.feature.reader.PageSpace

internal class CachedBaseLayer(
    val width: Int,
    val height: Int,
    val space: PageSpace,
    val revision: Int,
    val layer: InkLayer,
)

/** Main-thread render cache. History availability comes from the same native
 * call that applied the edit. Never speculate about which step Loro will undo. */
class InkSession internal constructor(
    private val submit: (InkChange, (InkDelta) -> Unit) -> Unit,
    private val queryLasso: (String, List<Double>, (LassoResult) -> Unit) -> Unit = { _, _, cb ->
        cb(LassoResult(emptyList(), null))
    },
) {
    private val pages = mutableMapOf<String, InkPage>()
    // Keep the same four-bitmap budget when pages also cache a multiplier.
    private val baseCache = object : LruCache<String, CachedBaseLayer>(4) {
        override fun sizeOf(key: String, value: CachedBaseLayer) = value.layer.bitmapCount
    }
    internal var editing by mutableStateOf(false)
        private set
    private var pending by mutableIntStateOf(0)
    private var undoAvailable by mutableStateOf(false)
    private var redoAvailable by mutableStateOf(false)
    @Volatile internal var closed = false
        private set
    internal var paused by mutableStateOf(false)
    internal fun close() {
        closed = true
        paused = true
        baseCache.evictAll()
    }
    internal fun putBaseLayer(unitId: String, entry: CachedBaseLayer) {
        if (!closed) baseCache.put(unitId, entry)
    }
    internal fun takeBaseLayer(unitId: String, width: Int, height: Int, space: PageSpace, revision: Int): InkLayer? {
        val entry = baseCache.remove(unitId) ?: return null
        return if (entry.width == width && entry.height == height && entry.space == space && entry.revision == revision) {
            entry.layer
        } else null
    }
    internal val busy get() = pending > 0
    val canUndo get() = !paused && !editing && !busy && undoAvailable
    val canRedo get() = !paused && !editing && !busy && redoAvailable

    fun page(unitId: String) = pages.getOrPut(unitId) { InkPage(this, unitId) }

    internal fun begin(): Boolean {
        if (paused || editing) return false
        editing = true
        return true
    }

    internal fun finish() { editing = false }

    internal fun syncHistory(canUndo: Boolean, canRedo: Boolean) {
        undoAvailable = canUndo
        redoAvailable = canRedo
    }

    internal fun send(change: InkChange, accept: (InkDelta) -> Unit = {}) {
        if (closed) return
        pending++
        submit(change) { delta ->
            delta.updates.groupBy { it.unitId }.forEach { (id, updates) -> pages.getValue(id).applyUpdates(updates) }
            undoAvailable = delta.canUndo
            redoAvailable = delta.canRedo
            pending--
            accept(delta)
        }
    }

    internal fun lassoSelect(unitId: String, polygon: List<Double>, accept: (LassoResult) -> Unit) {
        if (closed) return
        queryLasso(unitId, polygon, accept)
    }

    fun undo(onPage: (String?) -> Unit = {}) = move(false, onPage)
    fun redo(onPage: (String?) -> Unit = {}) = move(true, onPage)

    private fun move(redo: Boolean, onPage: (String?) -> Unit): Boolean {
        val available = if (redo) canRedo else canUndo
        if (!available) return false
        send(InkChange.History(redo)) { onPage(it.updates.firstOrNull()?.unitId) }
        return true
    }
}

/** Slots are stable in the append-only reader. A pending stroke can be drawn
 * immediately. FIFO delivery binds its core ID before any later edit arrives. */
class InkPage internal constructor(internal val session: InkSession, val unitId: String) {
    private val strokes = mutableListOf<Stroke>()
    val objects: List<Stroke> get() = strokes
    var revision by mutableIntStateOf(0)
        private set
    internal val listeners = mutableSetOf<(RectF, List<Int>) -> Unit>()
    private val slots = mutableMapOf<String, Int>()

    internal fun add(stroke: Stroke) {
        if (session.closed) return
        val index = strokes.size
        strokes.add(stroke)
        revision++
        val id = stroke.objectId
        if (id != null) slots[id] = index
        else session.send(InkChange.Append(unitId, stroke)) { delta ->
            val assigned = checkNotNull(delta.appendedId)
            val currentIdx = strokes.indexOf(stroke)
            if (currentIdx >= 0) slots[assigned] = currentIdx
            stroke.objectId = assigned
        }
    }

    internal fun applyUpdates(updates: List<InkUpdate>) {
        val dirty = RectF()
        val insertedAt = mutableListOf<Int>()
        for (update in updates) {
            val index = slots[update.objectId]
            if (index != null) {
                val old = strokes[index]
                val pts = update.pointsBin
                val new = if (pts != null) old.withPoints(PointCodec.decode(pts), update.visible)
                else old.projected(update.visible)
                strokes[index] = new
                if (pts != null) {
                    old.bounds(dirty)
                    new.bounds(dirty)
                } else {
                    old.damage(new, dirty)
                }
            } else {
                val pts = update.pointsBin ?: continue
                val pen = update.pen ?: continue
                val created = Stroke(
                    PointCodec.decode(pts),
                    update.objectId,
                    Freehand(pen.thinning, pen.multiply),
                    pen.width,
                    pen.color.toInt(),
                    update.visible,
                )
                val anchor = update.afterId?.let { slots[it] }
                val insertAt = if (anchor != null) anchor + 1 else strokes.size
                strokes.add(insertAt, created)
                for (k in insertAt until strokes.size) {
                    strokes[k].objectId?.let { slots[it] = k }
                }
                created.bounds(dirty)
                insertedAt.add(insertAt)
            }
        }
        if (!dirty.isEmpty) {
            revision++
            listeners.forEach { it(dirty, insertedAt) }
        }
    }
}

internal sealed interface InkChange {
    class Append(val unitId: String, val stroke: Stroke) : InkChange
    class Erase(val unitId: String, val mode: Eraser, val radius: Float, val window: InkWindow,
                val samples: List<InkPoint>, val finish: Boolean, val filter: EraseFilter) : InkChange
    data object Cancel : InkChange
    class History(val redo: Boolean) : InkChange
    class Translate(val unitId: String, val items: List<SelectedStroke>, val dx: Double, val dy: Double) : InkChange
}
