package app.nainote.feature.ink

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.RectF
import android.graphics.PorterDuff
import android.graphics.Rect
import androidx.core.graphics.createBitmap
import kotlin.math.roundToInt
import android.graphics.Paint
import android.os.Build
import android.view.InputDevice
import android.view.MotionEvent
import android.view.View
import app.nainote.feature.reader.PdfWindow
import app.nainote.feature.reader.PageSpace
import androidx.lifecycle.findViewTreeLifecycleOwner
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** One transparent view per displayed page. Finger gestures stay with the reader. */
@SuppressLint("ClickableViewAccessibility") // Freehand input has no click action.
class InkView(
    context: Context,
    val page: InkPage,
    private val report: (String) -> Unit
) : View(context) {
    private val strokes get() = page.strokes
    private val refresh: (Collection<Stroke>) -> Unit = { dirty ->
        // More than one edit may arrive before onDraw catches up with new strokes.
        history?.catchUp(strokes)
        detail?.catchUp(strokes)
        repair(dirty)
        invalidate()
    }
    private var space = PageSpace(1f)
    fun setPageSpace(value: PageSpace) {
        if (space == value) return
        space = value
        history = null
        detail = null
        requestDetail()
        invalidate()
    }

    private val pen = InkPen()
    var tools = InkTools()
    private var current = tools
    private val radius get() = current.eraserDiameterDp * resources.displayMetrics.density / 2
    private val cursor = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = 2f * resources.displayMetrics.density
        color = 0xFF00685C.toInt()
    }
    private var eraseId = ""
    private val originals = mutableMapOf<Int, Stroke>()
    private var lastX = 0f
    private var lastY = 0f
    private val visibleCount get() = strokes.count { it.visible.isNotEmpty() }
    private val original = PdfWindow(1f, 0f, 0f)
    private var zoom = original
    private var history: InkLayer? = null
    private var detail: InkLayer? = null
    private var redraw: Job? = null
    private val destination = Rect()
    private val filter = Paint(Paint.FILTER_BITMAP_FLAG)
    private var active = MotionEvent.INVALID_POINTER_ID
    private var preview = mutableListOf<InkPoint>()
    private var outside = false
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
            if (!page.session.begin(page)) return false
            active = event.getPointerId(changed)
            current = tools
            if (current.erasing) eraseId = newId()
            outside = false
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
        val first = preview.size
        for (i in 0 until event.historySize) {
            if (outside) break
            if (!sample(event.getHistoricalX(index, i), event.getHistoricalY(index, i), event.getHistoricalPressure(index, i))) {
                return finish("采样无效 · 已取消")
            }
        }
        historical += event.historySize
        if (!outside && !sample(event.getX(index), event.getY(index), event.getPressure(index))) return finish("采样无效 · 已取消")
        if (current.erasing) {
            if (first < preview.size) eraseSamples(first)
            if (preview.size > 1) preview.subList(0, preview.lastIndex).clear()
        } else if (preview.size > PointCodec.MAX_POINTS) return finish("笔迹过长 · 请分段书写")
        if (up) {
            if (current.erasing) {
                val count = originals.size
                val edit = if (count == 0) null else InkEdit(page, eraseId,
                    originals.keys.associateWith { strokes[it].erasedSpans.getValue(eraseId) })
                originals.clear()
                return finish("已擦除 $count 笔 · 本页 ${visibleCount} 笔", edit)
            }
            val brush = current.brush
            val stroke = Stroke(preview, brush = brush.preset, width = brush.baseWidth, color = brush.color.argb)
            strokes.add(stroke)
            val edit = InkEdit(page, "init", mapOf(strokes.lastIndex to listOf(stroke.domain)))
            if (visibleCount == 1 && zoom.scale > 1f) detail = InkLayer(width, height, zoom, space)
            val range = "%.2f–%.2f".format(preview.minOf { it.pressure }, preview.maxOf { it.pressure })
            return finish("本页 ${visibleCount} 笔 · ${preview.size} 点（历史 $historical）· 压力 $range", edit)
        }
        invalidate()
        return true
    }

    private fun sample(x: Float, y: Float, pressure: Float): Boolean {
        if (width == 0 || height == 0 || !x.isFinite() || !y.isFinite() ||
            !pressure.isFinite()) return false
        val normalized = pressureRange?.let { (pressure - it.min) / it.range } ?: if (defaultPressure) .5f else pressure
        var sx = x / width
        var sy = y / height
        if (sx !in 0f..1f || sy !in 0f..1f) {
            // Stop at the first exit, keeping the stroke pending until UP or CANCEL.
            if (preview.isEmpty()) return false
            val px = lastX
            val py = lastY
            fun fraction(start: Float, end: Float) = when {
                end < 0f -> start / (start - end)
                end > 1f -> (1f - start) / (end - start)
                else -> 1f
            }
            val t = minOf(fraction(px, sx), fraction(py, sy)).coerceIn(0f, 1f)
            sx = px + (sx - px) * t
            sy = py + (sy - py) * t
            outside = true
        }
        lastX = sx
        lastY = sy
        val (u, v) = space.inverse((sx - zoom.x) * space.displayWidth / zoom.scale,
            (sy - zoom.y) * space.displayHeight / zoom.scale)
        preview.add(InkPoint(u, v, normalized.coerceIn(0f, 1f)))
        return true
    }

    private fun eraseSamples(first: Int) {
        val reach = radius * space.displayWidth / (width * zoom.scale)
        val changed = mutableListOf<Stroke>()
        val mode = checkNotNull(current.eraser)
        val sweeps = (first..preview.lastIndex).map { Sweep(preview[maxOf(0, it - 1)], preview[it], reach) }
        val hits = mutableListOf<Span>()
        for (index in strokes.indices) {
            val stroke = strokes[index]
            hits.clear()
            for (part in stroke.visible) for (sweep in sweeps) {
                val ranges = part.intersections(sweep, mode)
                if (ranges.isEmpty()) continue
                hits.addAll(ranges)
                if (mode == Eraser.Whole) break
            }
            if (hits.isEmpty()) continue
            if (originals.isEmpty()) {
                history?.catchUp(strokes)
                detail?.catchUp(strokes)
            }
            originals.putIfAbsent(index, stroke)
            strokes[index] = stroke.erase(eraseId, hits)
            changed.add(stroke)
        }
        if (changed.isNotEmpty()) repair(changed)
    }

    private fun repair(changed: Collection<Stroke>) {
        history?.repair(changed, strokes)
        detail?.repair(changed, strokes)
        requestDetail()
    }

    private fun finish(message: String, edit: InkEdit? = null, detached: Boolean = false): Boolean {
        if (originals.isNotEmpty()) {
            originals.forEach { (index, stroke) -> strokes[index] = stroke }
            if (!detached) repair(originals.values)
            originals.clear()
        }
        active = MotionEvent.INVALID_POINTER_ID
        page.session.finish(page, edit)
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

    private val renderDetail = Runnable { startDetail() }

    private fun requestDetail() {
        removeCallbacks(renderDetail)
        redraw?.cancel()
        if (zoom.scale <= 1f) detail = null
        if (!isAttachedToWindow || zoom.scale <= 1f || detail?.window == zoom || strokes.isEmpty() || width == 0 || height == 0) return
        postDelayed(renderDetail, 120)
    }

    private fun startDetail() {
        val window = zoom
        val geometry = space
        val w = width
        val h = height
        redraw = findViewTreeLifecycleOwner()?.lifecycleScope?.launch {
            // Finished strokes are immutable. The UI can append more while the worker draws.
            val snapshot = strokes.toList()
            detail = withContext(Dispatchers.Default) {
                val layer = InkLayer(w, h, window, geometry)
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
        if (active != MotionEvent.INVALID_POINTER_ID) finish("已取消 · 页面离开视口", detached = true)
        removeCallbacks(renderDetail)
        redraw?.cancel()
        detail = null
        history = null
        page.listeners.remove(refresh)
        super.onDetachedFromWindow()
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        page.listeners.add(refresh)
        requestDetail()
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        detail = null
        destination.set(0, 0, w, h)
        history = null
        requestDetail()
    }

    private fun baseLayer() = history ?: InkLayer(width, height, original, space).also { history = it }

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
        canvas.enterPage(space, width)
        if (current.erasing) {
            preview.lastOrNull()?.let {
                val unit = space.displayWidth / (width * zoom.scale)
                cursor.strokeWidth = 2f * resources.displayMetrics.density * unit
                canvas.drawCircle(it.x, it.y, radius * unit, cursor)
            }
        } else with(current.brush) { pen.draw(canvas, preview, preset, baseWidth, color.argb) }
        canvas.restore()
    }
}

/** Rasterize in display coordinates. Memory depends on view size, not magnification. */
private class InkLayer(private val width: Int, private val height: Int, val window: PdfWindow, private val space: PageSpace) {
    private val factor = minOf(1f, 2048f / maxOf(width, height))
    val bitmap = createBitmap(maxOf(1, (width * factor).roundToInt()), maxOf(1, (height * factor).roundToInt()))
    private val canvas = Canvas(bitmap).apply {
        scale(bitmap.width.toFloat() / this@InkLayer.width, bitmap.height.toFloat() / this@InkLayer.height)
        translate(window.x * this@InkLayer.width, window.y * this@InkLayer.height)
        scale(window.scale, window.scale)
        enterPage(space, this@InkLayer.width)
    }
    private val pen = InkPen()
    private var count = 0

    fun append(stroke: Stroke) {
        draw(stroke)
        count++
    }

    private fun draw(stroke: Stroke) {
        for (part in stroke.visible) pen.draw(canvas, part.points, stroke.brush, stroke.pageWidth, stroke.color)
    }

    fun repair(changed: Collection<Stroke>, strokes: List<Stroke>) {
        val dirty = RectF()
        val margin = 3f * space.displayWidth / (width * factor * window.scale)
        for (stroke in changed) for (part in stroke.visible) {
            dirty.union(part.left - margin, part.top - margin, part.right + margin, part.bottom + margin)
        }
        canvas.save()
        if (canvas.clipRect(dirty)) {
            canvas.drawColor(0, PorterDuff.Mode.CLEAR)
            for (stroke in strokes) {
                if (stroke.visible.any { dirty.intersects(it.left, it.top, it.right, it.bottom) }) draw(stroke)
            }
        }
        canvas.restore()
        count = strokes.size
    }

    fun catchUp(strokes: List<Stroke>) {
        while (count < strokes.size) append(strokes[count])
    }
}
