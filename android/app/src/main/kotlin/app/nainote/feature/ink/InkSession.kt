package app.nainote.feature.ink

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** Main-thread preview session for one note. Replace the history with the core's
 * UndoManager when the document binding is available. No bitmap or point snapshots. */
class InkSession {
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
internal class InkEdit(val page: InkPage, private val mask: String, private val spans: Map<Int, List<Span>>) {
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
