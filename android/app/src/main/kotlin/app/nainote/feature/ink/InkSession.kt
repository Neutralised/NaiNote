package app.nainote.feature.ink

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** Immediate render deltas in the same order as the single writer. */
class InkSession internal constructor(private val submit: (InkChange) -> Unit) {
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
            if (edit.mask == "init") {
                submit(InkChange.Append(page.unitId, page.strokes[edit.spans.keys.single()]))
            } else {
                submit(InkChange.Erase(page.unitId, edit.spans.mapKeys { page.strokes[it.key].objectId }))
            }
            past.addLast(edit)
            future.clear()
        }
        updateActions()
    }

    fun undo(): String? = move(past, future, undo = true)
    fun redo(): String? = move(future, past, undo = false)

    private fun move(from: ArrayDeque<InkEdit>, to: ArrayDeque<InkEdit>, undo: Boolean): String? {
        if (active != null) return null
        val edit = from.removeLastOrNull() ?: return null
        submit(if (undo) InkChange.Undo else InkChange.Redo)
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
    data class Append(val unitId: String, val stroke: Stroke) : InkChange
    data class Erase(val unitId: String, val hits: Map<String, List<Span>>) : InkChange
    data object Undo : InkChange
    data object Redo : InkChange
}
