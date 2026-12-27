package app.nainote.feature.ink

import android.view.MotionEvent
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.viewinterop.AndroidView
import app.nainote.feature.reader.PageZoom
import app.nainote.feature.reader.PageSpace

@Composable
fun InkOverlay(router: PenRouter, space: PageSpace, zoom: PageZoom, ink: InkPage, tools: InkTools,
               color: Int, report: (String) -> Unit) {
    val page = remember { PenPage() }
    DisposableEffect(router, page) {
        router.pages.add(page)
        onDispose { router.pages.remove(page) }
    }
    val status = rememberUpdatedState(report)
    AndroidView(
        modifier = Modifier.fillMaxSize().onGloballyPositioned { page.layout = it },
        factory = { context -> InkView(context, ink) { status.value(it) } },
        onReset = { it.resetForReuse() },
        update = {
            page.view = it
            it.bind(ink)
            it.tools = tools
            it.inkColor = color
            it.setPageSpace(space)
            it.setViewport(zoom.scale, zoom.x, zoom.y)
        }
    )
}

internal class PenPage {
    var view: InkView? = null
    var layout: LayoutCoordinates? = null
}

/** Intercept before Compose hit testing. Keep the stream until the last palm lifts,
 * even when successive strokes start on different pages. */
class PenRouter {
    internal val pages = mutableSetOf<PenPage>()
    private var captured = false
    private var target: PenPage? = null
    private var pointer = MotionEvent.INVALID_POINTER_ID

    fun dispatch(event: MotionEvent, normal: (MotionEvent) -> Boolean): Boolean {
        val action = event.actionMasked
        val index = event.actionIndex
        if (action == MotionEvent.ACTION_DOWN) reset()
        if (target == null && (action == MotionEvent.ACTION_DOWN || action == MotionEvent.ACTION_POINTER_DOWN) &&
            event.getToolType(index) == MotionEvent.TOOL_TYPE_STYLUS) {
            val tip = Offset(event.getX(index), event.getY(index))
            val page = pages.firstOrNull {
                val layout = it.layout
                layout != null && layout.isAttached && it.view?.isAttachedToWindow == true && tip in layout.boundsInWindow()
            }
            if (page != null) {
                if (!captured && action == MotionEvent.ACTION_POINTER_DOWN) {
                    val cancel = MotionEvent.obtain(event)
                    try {
                        cancel.action = MotionEvent.ACTION_CANCEL
                        // The stylus takes over whether or not the previous target handled cancellation.
                        val _ = normal(cancel)
                    } finally {
                        cancel.recycle()
                    }
                }
                captured = true
                target = page
                pointer = event.getPointerId(index)
            }
        }
        if (!captured) return normal(event)
        val layout = target?.layout
        if (layout != null && layout.isAttached) {
            val origin = layout.positionInWindow()
            val local = MotionEvent.obtain(event)
            try {
                local.offsetLocation(-origin.x, -origin.y)
                target?.view?.dispatchTouchEvent(local)
            } finally {
                local.recycle()
            }
        }
        if (action == MotionEvent.ACTION_POINTER_UP && event.getPointerId(index) == pointer) target = null
        if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) reset()
        return true
    }

    private fun reset() {
        captured = false
        target = null
        pointer = MotionEvent.INVALID_POINTER_ID
    }
}
