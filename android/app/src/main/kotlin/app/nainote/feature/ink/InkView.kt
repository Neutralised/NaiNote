package app.nainote.feature.ink

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Rect
import androidx.core.graphics.createBitmap
import kotlin.math.roundToInt
import android.graphics.Paint
import android.os.Build
import android.view.InputDevice
import android.view.MotionEvent
import android.view.View
import app.nainote.feature.reader.PdfWindow
import androidx.lifecycle.findViewTreeLifecycleOwner
import androidx.lifecycle.lifecycleScope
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
    private val original = PdfWindow(1f, 0f, 0f)
    private var zoom = original
    private var history: InkLayer? = null
    private var detail: InkLayer? = null
    private var redraw: Job? = null
    private val destination = Rect()
    private val filter = Paint(Paint.FILTER_BITMAP_FLAG)
    private var active = MotionEvent.INVALID_POINTER_ID
    private var preview = mutableListOf<InkPoint>()
    private var historical = 0
    private var pressureRange: InputDevice.MotionRange? = null
    private var defaultPressure = false

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val action = event.actionMasked
        val changed = event.actionIndex
        if (active == MotionEvent.INVALID_POINTER_ID) {
            if (action != MotionEvent.ACTION_DOWN && action != MotionEvent.ACTION_POINTER_DOWN) return false
            if (event.getToolType(changed) != MotionEvent.TOOL_TYPE_STYLUS ||
                event.getX(changed) !in 0f..width.toFloat() || event.getY(changed) !in 0f..height.toFloat()) return false
            active = event.getPointerId(changed)
            historical = 0
            val device = event.device
            pressureRange = device?.getMotionRange(MotionEvent.AXIS_PRESSURE, event.source)?.takeIf { it.range > 0 }
            defaultPressure = device != null && pressureRange == null
            parent.requestDisallowInterceptTouchEvent(true)
        }
        val index = event.findPointerIndex(active)
        if (action == MotionEvent.ACTION_CANCEL || index < 0) return finish("已取消 · 未落笔")
        if ((action == MotionEvent.ACTION_POINTER_DOWN || action == MotionEvent.ACTION_POINTER_UP) && changed != index) return true
        val up = action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP
        if (up && Build.VERSION.SDK_INT >= 33 && event.flags and MotionEvent.FLAG_CANCELED != 0) {
            return finish("已取消 · 未落笔")
        }
        if (preview.size + event.historySize + 1 > PointCodec.MAX_POINTS) return finish("笔迹过长 · 请分段书写")
        for (i in 0 until event.historySize) {
            if (!sample(event.getHistoricalX(index, i), event.getHistoricalY(index, i), event.getHistoricalPressure(index, i))) {
                return finish("采样无效 · 已取消")
            }
        }
        historical += event.historySize
        if (!sample(event.getX(index), event.getY(index), event.getPressure(index))) return finish("采样无效 · 已取消")
        if (up) {
            strokes.add(preview)
            if (strokes.size == 1 && zoom.scale > 1f) detail = InkLayer(width, height, zoom)
            val range = "%.2f–%.2f".format(preview.minOf { it.pressure }, preview.maxOf { it.pressure })
            return finish("本页 ${strokes.size} 笔 · ${preview.size} 点（历史 $historical）· 压力 $range")
        }
        invalidate()
        return true
    }

    private fun sample(x: Float, y: Float, pressure: Float): Boolean {
        if (width == 0 || height == 0 || !x.isFinite() || !y.isFinite() ||
            !pressure.isFinite()) return false
        val normalized = pressureRange?.let { (pressure - it.min) / it.range } ?: if (defaultPressure) .5f else pressure
        preview.add(InkPoint(
            (((x / width).coerceIn(0f, 1f) - zoom.x) / zoom.scale).coerceIn(0f, 1f),
            (((y / height).coerceIn(0f, 1f) - zoom.y) / zoom.scale).coerceIn(0f, 1f),
            normalized.coerceIn(0f, 1f)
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
        if (zoom.scale <= 1f) detail = null
        if (!isAttachedToWindow || zoom.scale <= 1f || detail?.window == zoom || strokes.isEmpty() || width == 0 || height == 0) return
        val window = zoom
        val w = width
        val h = height
        redraw = findViewTreeLifecycleOwner()?.lifecycleScope?.launch {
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
        detail = null
        destination.set(0, 0, w, h)
        history = null
        requestDetail()
    }

    private fun baseLayer() = history ?: InkLayer(width, height, original).also { history = it }

    override fun onDraw(canvas: Canvas) {
        if (width <= 0 || height <= 0) return
        val sharp = detail
        // A translated crop covers only part of the page. Fill the exposed strips
        // from the base cache without blending the same ink twice.
        canvas.save()
        if (sharp != null && sharp.window == zoom) {
            sharp.catchUp(strokes)
            canvas.drawBitmap(sharp.bitmap, null, destination, filter)
        } else if (sharp != null) {
            sharp.catchUp(strokes)
            val delta = zoom.relativeTo(sharp.window)
            canvas.save()
            canvas.translate(delta.x * width, delta.y * height)
            canvas.scale(delta.scale, delta.scale)
            canvas.drawBitmap(sharp.bitmap, null, destination, filter)
            canvas.restore()
            canvas.clipOutRect(delta.x * width, delta.y * height,
                (delta.x + delta.scale) * width, (delta.y + delta.scale) * height)
        }
        if (strokes.isNotEmpty() && sharp?.window != zoom) {
            val base = baseLayer()
            base.catchUp(strokes)
            canvas.translate(zoom.x * width, zoom.y * height)
            canvas.scale(zoom.scale, zoom.scale)
            canvas.drawBitmap(base.bitmap, null, destination, filter)
        }
        canvas.restore()
        canvas.save()
        canvas.translate(zoom.x * width, zoom.y * height)
        canvas.scale(zoom.scale, zoom.scale)
        pen.draw(canvas, preview, width, height)
        canvas.restore()
    }
}

/** Rasterize in display coordinates. Memory depends on view size, not magnification. */
private class InkLayer(private val width: Int, private val height: Int, val window: PdfWindow) {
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
        for (i in (if (points.size == 1) 0 else 1) until points.size) {
            val point = points[i]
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
