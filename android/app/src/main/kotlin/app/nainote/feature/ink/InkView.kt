package app.nainote.feature.ink

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Rect
import androidx.core.graphics.createBitmap
import kotlin.math.roundToInt
import android.graphics.Paint
import android.os.Build
import android.view.MotionEvent
import android.view.View
import app.nainote.feature.reader.PdfWindow
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** One transparent view per displayed page. Finger gestures stay with the reader. */
@SuppressLint("ClickableViewAccessibility") // Freehand input has no click action.
class InkView(
    context: Context,
    private val strokes: MutableList<List<InkPoint>>,
    private val report: (String) -> Unit
) : View(context) {
    private val pen = InkPen()
    private var zoom = PdfWindow(1f, 0f, 0f)
    private var history: InkLayer? = null
    private var detail: InkLayer? = null
    private var redraw: Job? = null
    private val destination = Rect()
    private val filter = Paint(Paint.FILTER_BITMAP_FLAG)
    private var active = MotionEvent.INVALID_POINTER_ID
    private var preview = mutableListOf<InkPoint>()
    private var historical = 0
    private var hasPressure = true

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            if (event.getToolType(0) != MotionEvent.TOOL_TYPE_STYLUS) return false
            active = event.getPointerId(0)
            historical = 0
            hasPressure = event.device?.getMotionRange(MotionEvent.AXIS_PRESSURE, event.source) != null || event.device == null
            parent.requestDisallowInterceptTouchEvent(true)
        }
        if (active == MotionEvent.INVALID_POINTER_ID) return false
        if (event.actionMasked == MotionEvent.ACTION_CANCEL || event.pointerCount != 1 ||
            event.getPointerId(0) != active ||
            (Build.VERSION.SDK_INT >= 33 && event.flags and MotionEvent.FLAG_CANCELED != 0)) {
            return finish("已取消 · 未落笔")
        }
        if (preview.size + event.historySize + 1 > PointCodec.MAX_POINTS) return finish("笔迹过长 · 请分段书写")
        for (i in 0 until event.historySize) {
            if (!sample(event.getHistoricalX(i), event.getHistoricalY(i), event.getHistoricalPressure(i))) {
                return finish("采样越界 · 已取消")
            }
        }
        historical += event.historySize
        if (!sample(event.x, event.y, event.pressure)) return finish("采样越界 · 已取消")
        if (event.actionMasked == MotionEvent.ACTION_UP) {
            strokes.add(preview)
            if (strokes.size == 1) requestDetail()
            val range = "%.2f–%.2f".format(preview.minOf { it.pressure }, preview.maxOf { it.pressure })
            return finish("本页 ${strokes.size} 笔 · ${preview.size} 点（历史 $historical）· 压力 $range")
        }
        invalidate()
        return true
    }

    private fun sample(x: Float, y: Float, pressure: Float): Boolean {
        if (width == 0 || height == 0 || x !in 0f..width.toFloat() || y !in 0f..height.toFloat() ||
            !pressure.isFinite()) return false
        preview.add(InkPoint(
            ((x / width - zoom.x) / zoom.scale).coerceIn(0f, 1f),
            ((y / height - zoom.y) / zoom.scale).coerceIn(0f, 1f),
            if (hasPressure) pressure.coerceIn(0f, 1f) else 0.5f
        ))
        return true
    }

    private fun finish(message: String): Boolean {
        active = MotionEvent.INVALID_POINTER_ID
        preview = mutableListOf()
        parent?.requestDisallowInterceptTouchEvent(false)
        invalidate()
        report(message)
        return true
    }

    fun setViewport(scale: Float, x: Float, y: Float) {
        val next = PdfWindow(scale, x, y)
        if (zoom == next) return
        zoom = next
        requestDetail()
        invalidate()
    }

    private fun requestDetail() {
        redraw?.cancel()
        detail = null
        if (zoom.scale <= 1f || strokes.isEmpty() || width == 0 || height == 0) return
        val window = zoom
        val w = width
        val h = height
        redraw = CoroutineScope(Dispatchers.Main.immediate).launch {
            delay(120)
            // Finished strokes are immutable. The UI can append more while the worker draws.
            val snapshot = strokes.toList()
            detail = withContext(Dispatchers.Default) {
                val layer = InkLayer(w, h, window)
                for (stroke in snapshot) {
                    ensureActive()
                    layer.append(stroke)
                }
                layer
            }
            invalidate()
        }
    }

    override fun onDetachedFromWindow() {
        if (active != MotionEvent.INVALID_POINTER_ID) finish("已取消 · 页面离开视口")
        redraw?.cancel()
        detail = null
        history = null
        super.onDetachedFromWindow()
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        requestDetail()
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        destination.set(0, 0, w, h)
        history = null
        requestDetail()
    }

    override fun onDraw(canvas: Canvas) {
        if (width <= 0 || height <= 0) return
        val sharp = detail
        if (sharp != null) {
            sharp.catchUp(strokes)
            canvas.drawBitmap(sharp.bitmap, null, destination, filter)
        }
        canvas.save()
        canvas.translate(zoom.x * width, zoom.y * height)
        canvas.scale(zoom.scale, zoom.scale)
        if (strokes.isNotEmpty()) {
            val base = history ?: InkLayer(width, height, PdfWindow(1f, 0f, 0f)).also { history = it }
            base.catchUp(strokes)
            if (sharp == null) canvas.drawBitmap(base.bitmap, null, destination, filter)
        }
        pen.draw(canvas, preview, width, height)
        canvas.restore()
    }
}

/** Rasterize in display coordinates. Memory depends on view size, not magnification. */
private class InkLayer(private val width: Int, private val height: Int, window: PdfWindow) {
    private val factor = minOf(1f, 2048f / maxOf(width, height))
    val bitmap = createBitmap(maxOf(1, (width * factor).roundToInt()), maxOf(1, (height * factor).roundToInt()))
    private val canvas = Canvas(bitmap).apply {
        scale(bitmap.width.toFloat() / this@InkLayer.width, bitmap.height.toFloat() / this@InkLayer.height)
        translate(window.x * this@InkLayer.width, window.y * this@InkLayer.height)
        scale(window.scale, window.scale)
    }
    private val pen = InkPen()
    private var count = 0

    fun append(stroke: List<InkPoint>) {
        pen.draw(canvas, stroke, width, height)
        count++
    }

    fun catchUp(strokes: List<List<InkPoint>>) {
        while (count < strokes.size) append(strokes[count])
    }
}

private class InkPen {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0xFF3553CD.toInt()
        strokeCap = Paint.Cap.ROUND
    }

    fun draw(canvas: Canvas, points: List<InkPoint>, width: Int, height: Int) {
        var previous = points.firstOrNull() ?: return
        for (point in points) {
            paint.strokeWidth = width * (0.002f + 0.005f * point.pressure)
            if (point.x == previous.x && point.y == previous.y) {
                canvas.drawPoint(point.x * width, point.y * height, paint)
            } else {
                canvas.drawLine(previous.x * width, previous.y * height, point.x * width, point.y * height, paint)
            }
            previous = point
        }
    }
}
