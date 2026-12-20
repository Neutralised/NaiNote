package app.nainote.feature.ink

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** Main-thread render projection and undo order until the core exposes UndoManager. */
class InkSession internal constructor(private val submit: (InkChange) -> Unit) {
    private var localMasks by mutableIntStateOf(0)
    val hasPreviewMasks get() = localMasks != 0
    internal val editing get() = active != null
    private val pages = mutableMapOf<String, InkPage>()
    private val past = ArrayDeque<InkEdit>()
    private val future = ArrayDeque<InkEdit>()
    private var active: InkPage? = null
    var canUndo by mutableStateOf(false)
        private set
    var canRedo by mutableStateOf(false)
        private set

    fun page(unitId: String) = pages.getOrPut(unitId) { InkPage(this, unitId) }

    private fun updateActions() {
        canUndo = active == null && past.isNotEmpty()
        canRedo = active == null && future.isNotEmpty()
    }

    internal fun begin(page: InkPage): Boolean {
        if (active != null) return false
        active = page
        updateActions()
        return true
    }

    internal fun finish(page: InkPage, edit: InkEdit?) {
        check(active === page)
        active = null
        if (edit != null) {
            publish(edit, undo = false, initial = true)
            past.addLast(edit)
            future.clear()
        }
        updateActions()
    }

    // Never translate init into a deletion or a cut into a whole-stroke erase.
    private fun publish(edit: InkEdit, undo: Boolean, initial: Boolean) {
        val page = edit.page
        when {
            edit.mask == "init" -> {
                if (initial) submit(InkChange.Append(page.unitId, page.strokes[edit.spans.keys.single()]))
                else localMasks += if (undo) 1 else -1
            }
            edit.spans.any { (index, spans) -> spans.singleOrNull() != page.strokes[index].domain } ->
                localMasks += if (undo) -1 else 1
            undo -> submit(InkChange.Restore(page.unitId, edit.mask))
            else -> submit(InkChange.Erase(page.unitId, edit.mask, edit.spans.keys.map { page.strokes[it].objectId }))
        }
    }

    fun undo(): String? = move(past, future, undo = true)
    fun redo(): String? = move(future, past, undo = false)

    private fun move(from: ArrayDeque<InkEdit>, to: ArrayDeque<InkEdit>, undo: Boolean): String? {
        if (active != null) return null
        val edit = from.removeLastOrNull() ?: return null
        publish(edit, undo, initial = false)
        edit.apply(undo)
        to.addLast(edit)
        updateActions()
        return edit.page.unitId
    }
}

/** The preview list is append-only. Masks never remove or reorder its slots. */
class InkPage internal constructor(internal val session: InkSession, val unitId: String) {
    internal val strokes = mutableListOf<Stroke>()
    val objects: List<Stroke> get() = strokes
    internal val listeners = mutableSetOf<(Collection<Stroke>) -> Unit>()
}

/** Creation is undone by adding init. Erasure is undone by removing only that gesture's mask. */
internal class InkEdit(val page: InkPage, val mask: String, val spans: Map<Int, List<Span>>) {
    fun apply(undo: Boolean) {
        val hide = undo == (mask == "init")
        val dirty = mutableListOf<Stroke>()
        for ((index, ranges) in spans) {
            val before = page.strokes[index]
            val after = if (hide) before.erase(mask, ranges) else before.restore(mask)
            page.strokes[index] = after
            dirty.add(if (hide) before else after)
        }
        page.listeners.forEach { it(dirty) }
    }
}

/** Immutable input for the single writer. Local IDs never cross the FFI boundary. */
internal sealed interface InkChange {
    val unitId: String
    data class Append(override val unitId: String, val stroke: Stroke) : InkChange
    data class Erase(override val unitId: String, val mask: String, val objects: List<String>) : InkChange
    data class Restore(override val unitId: String, val mask: String) : InkChange
}
