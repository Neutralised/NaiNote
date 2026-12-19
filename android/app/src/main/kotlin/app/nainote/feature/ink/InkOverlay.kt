package app.nainote.feature.ink

import android.view.MotionEvent
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.pointer.motionEventSpy
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.geometry.Offset
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import app.nainote.feature.reader.PageZoom
import app.nainote.feature.reader.PageSpace

@OptIn(ExperimentalComposeUiApi::class)
@Composable
fun InkOverlay(space: PageSpace, zoom: PageZoom, strokes: MutableList<Stroke>, report: (String) -> Unit) {
    val bridge = remember { PenBridge() }
    val status = rememberUpdatedState(report)
    AndroidView(
        modifier = Modifier.fillMaxSize()
            .onGloballyPositioned { bridge.origin = it.positionInRoot() }
            .motionEventSpy(bridge::observe),
        factory = { context -> InkView(context, strokes) { status.value(it) } },
        update = {
            bridge.view = it
            it.setPageSpace(space)
            it.setViewport(zoom.scale, zoom.x, zoom.y)
        }
    )
}

/** AndroidView declines finger DOWN so Compose can scroll. Forward a later pen
 * in that sequence using page-local coordinates, without consuming finger input. */
private class PenBridge {
    var view: InkView? = null
    var origin = Offset.Zero
    private var fingerFirst = false
    private var writing = false

    fun observe(event: MotionEvent) {
        val target = view ?: return
        val action = event.actionMasked
        if (action == MotionEvent.ACTION_DOWN) {
            fingerFirst = event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER
            writing = false
        }
        if (!fingerFirst) return
        val index = event.actionIndex
        val pen = event.getToolType(index) == MotionEvent.TOOL_TYPE_STYLUS
        if (!writing && !(action == MotionEvent.ACTION_POINTER_DOWN && pen)) return
        val local = MotionEvent.obtain(event)
        try {
            local.offsetLocation(-origin.x, -origin.y)
            writing = target.onTouchEvent(local) && action != MotionEvent.ACTION_CANCEL &&
                action != MotionEvent.ACTION_UP && !(action == MotionEvent.ACTION_POINTER_UP && pen)
        } finally {
            local.recycle()
        }
    }
}
