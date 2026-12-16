package app.nainote.feature.ink

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Rect
import androidx.core.graphics.createBitmap
import kotlin.math.roundToInt
import android.graphics.Paint
import android.os.Build
import android.view.MotionEvent
import android.view.View
import app.nainote.feature.reader.PageZoom

/** One transparent view per displayed page. Finger gestures stay with the reader. */
@SuppressLint("ClickableViewAccessibility") // Freehand input has no click action.
class InkView(
    context: Context,
    private val strokes: MutableList<List<InkPoint>>,
    private val zoom: PageZoom = PageZoom(),
    private val report: (String) -> Unit
) : View(context) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0xFF3553CD.toInt()
        strokeCap = Paint.Cap.ROUND
    }
    // The preview owns append-only strokes. Keep vectors for re-layout, rasterize each completed stroke once.
    private var history: Bitmap? = null
    private var cachedCount = 0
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

    override fun onDetachedFromWindow() {
        if (active != MotionEvent.INVALID_POINTER_ID) finish("已取消 · 页面离开视口")
        history = null
        super.onDetachedFromWindow()
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        destination.set(0, 0, w, h)
        history = null
    }

    override fun onDraw(canvas: Canvas) {
        if (strokes.isNotEmpty() && width > 0 && height > 0) {
            val bitmap = history ?: createHistory().also { history = it }
            if (cachedCount < strokes.size) {
                val layer = Canvas(bitmap)
                layer.scale(bitmap.width.toFloat() / width, bitmap.height.toFloat() / height)
                while (cachedCount < strokes.size) {
                    drawStroke(layer, strokes[cachedCount])
                    cachedCount++
                }
            }
            canvas.drawBitmap(bitmap, null, destination, filter)
        }
        drawStroke(canvas, preview)
    }

    private fun createHistory(): Bitmap {
        // Limit each attached page to at most 16 MiB of ARGB pixels.
        val scale = minOf(1f, 2048f / maxOf(width, height))
        cachedCount = 0
        return createBitmap(maxOf(1, (width * scale).roundToInt()), maxOf(1, (height * scale).roundToInt()))
    }

    private fun drawStroke(canvas: Canvas, points: List<InkPoint>) {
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
