package app.nainote.feature.ink

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Paint
import android.os.Build
import android.view.InputDevice
import android.view.MotionEvent
import android.view.View
import app.nainote.core.InkWindow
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
    page: InkPage,
    private val report: (String) -> Unit
) : View(context) {
    var page: InkPage = page
        private set
    private val strokes get() = page.objects
    private val refresh: (RectF) -> Unit = { dirty ->
        history?.markDirty(dirty)
        detail?.markDirty(dirty)
        requestDetail()
        invalidate()
    }
    private fun stashBaseLayer() {
        val layer = history ?: return
        history = null
        if (historyRevision == page.revision && width > 0 && height > 0) {
            page.session.putBaseLayer(page.unitId, CachedBaseLayer(width, height, space, historyRevision, layer))
        }
    }
    fun bind(next: InkPage) {
        if (page === next) return
        if (active != MotionEvent.INVALID_POINTER_ID) cancel("已取消 · 页面切换")
        stashBaseLayer()
        if (isAttachedToWindow) page.listeners.remove(refresh)
        page = next
        removeCallbacks(renderDetail)
        redraw?.cancel()
        detail = null
        mask = null
        if (isAttachedToWindow) {
            page.listeners.add(refresh)
            requestDetail()
        }
        invalidate()
    }
    fun resetForReuse() {
        if (active != MotionEvent.INVALID_POINTER_ID) cancel("已取消 · 页面离开视口")
        stashBaseLayer()
        removeCallbacks(renderDetail)
        redraw?.cancel()
        detail = null
        mask = null
    }
    private var space = PageSpace(1f)
    fun setPageSpace(value: PageSpace) {
        if (space == value) return
        space = value
        mask = null
        history = null
        detail = null
        requestDetail()
        invalidate()
    }

    private val pen = InkPen()
    var tools = InkTools()
    var inkColor = ColorSlot.Blue.argb
    private var currentColor = inkColor
    private var current = tools
    private val radius get() = current.eraserDiameterDp * resources.displayMetrics.density / 2
    private val cursor = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = 2f * resources.displayMetrics.density
        color = 0xFF00685C.toInt()
    }
    private var eraser: EraserInput? = null
    private val visibleCount get() = strokes.count { it.visible.isNotEmpty() }
    private val original = PdfWindow(1f, 0f, 0f)
    private var zoom = original
    private var mask: InkLayer? = null
    private var history: InkLayer? = null
    private var historyRevision = -1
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
            if (!tools.erasing && inkColor ushr 24 == 0) return false
            if (!page.session.begin()) return false
            active = event.getPointerId(changed)
            current = tools
            currentColor = inkColor
            eraser = current.eraser?.let { mode ->
                val (x0, y0) = intrinsic(0f, 0f)
                val (x1, y1) = intrinsic(1f, 1f)
                val window = InkWindow(minOf(x0, x1), minOf(y0, y1), maxOf(x0, x1), maxOf(y0, y1))
                EraserInput(this, page, mode, radius * space.displayWidth / (width * zoom.scale), window) {
                    report("已擦除 $it 笔 · 本页 ${visibleCount} 笔")
                }
            }
            historical = 0
            val device = event.device
            pressureRange = device?.getMotionRange(MotionEvent.AXIS_PRESSURE, event.source)?.takeIf { it.range > 0 }
            defaultPressure = device != null && pressureRange == null
            parent.requestDisallowInterceptTouchEvent(true)
        }
        val index = event.findPointerIndex(active)
        if (action == MotionEvent.ACTION_CANCEL || index < 0) return cancel("已取消 · 未落笔")
        if ((action == MotionEvent.ACTION_POINTER_DOWN || action == MotionEvent.ACTION_POINTER_UP) && changed != index) return true
        val up = action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP
        if (up && Build.VERSION.SDK_INT >= 33 && event.flags and MotionEvent.FLAG_CANCELED != 0) {
            return cancel("已取消 · 未落笔")
        }
        for (i in 0 until event.historySize) {
            if (!sample(event.getHistoricalX(index, i), event.getHistoricalY(index, i), event.getHistoricalPressure(index, i))) {
                return cancel("采样无效 · 已取消")
            }
        }
        historical += event.historySize
        if (!sample(event.getX(index), event.getY(index), event.getPressure(index))) return cancel("采样无效 · 已取消")
        val input = eraser
        if (input != null) {
            if (up) {
                input.commit()
                return finish(null)
            }
            input.schedulePreview()
        } else if (preview.size > PointCodec.MAX_POINTS) return cancel("笔迹过长 · 请分段书写")
        else if (up) {
            val brush = current.brush
            page.add(Stroke(preview, brush = brush.preset, width = brush.baseWidth, color = currentColor))
            if (visibleCount == 1 && zoom.scale > 1f) detail = InkLayer(width, height, zoom, space)
            val range = "%.2f–%.2f".format(preview.minOf { it.pressure }, preview.maxOf { it.pressure })
            return finish("本页 ${visibleCount} 笔 · ${preview.size} 点（历史 $historical）· 压力 $range")
        } else if (mask == null && preview.size > 64 && currentColor ushr 24 < 255) {
            // Short gestures use the original path. Allocate coverage only for long translucent ink.
            mask = InkLayer(width, height, zoom, space, Bitmap.Config.ALPHA_8)
        }
        invalidate()
        return true
    }

    private fun sample(x: Float, y: Float, pressure: Float): Boolean {
        if (width == 0 || height == 0 || !x.isFinite() || !y.isFinite() ||
            !pressure.isFinite()) return false
        val normalized = pressureRange?.let { (pressure - it.min) / it.range } ?: if (defaultPressure) .5f else pressure
        // Keep samples outside the viewport. The canvas clips the path, so a
        // returning tip continues the original stroke without tracing the edge.
        val (u, v) = intrinsic(x / width, y / height)
        if (!u.isFinite() || !v.isFinite()) return false
        val point = InkPoint(u, v, normalized.coerceIn(0f, 1f))
        eraser?.add(point) ?: preview.add(point)
        return true
    }

    private fun intrinsic(x: Float, y: Float) = space.inverse(
        (x - zoom.x) * space.displayWidth / zoom.scale,
        (y - zoom.y) * space.displayHeight / zoom.scale)

    private fun cancel(message: String): Boolean {
        eraser?.cancel()
        return finish(message)
    }

    private fun finish(message: String?): Boolean {
        eraser = null
        active = MotionEvent.INVALID_POINTER_ID
        page.session.finish()
        mask = null
        preview = mutableListOf()
        parent?.requestDisallowInterceptTouchEvent(false)
        invalidate()
        message?.let(report)
        return true
    }

    fun setViewport(scale: Float, x: Float, y: Float) {
        val next = PdfWindow(scale, x, y)
        if (zoom == next) return
        mask = null
        zoom = next
        requestDetail()
        invalidate()
    }

    private val renderDetail = Runnable { startDetail() }

    private fun requestDetail() {
        removeCallbacks(renderDetail)
        redraw?.cancel()
        if (zoom.scale <= 1f) detail = null
        if (!isAttachedToWindow || zoom.scale <= 1f || detail?.window == zoom || width == 0 || height == 0) return
        if (strokes.none { it.visible.isNotEmpty() }) return
        postDelayed(renderDetail, 120)
    }

    private fun startDetail() {
        val window = zoom
        val geometry = space
        val w = width
        val h = height
        redraw = findViewTreeLifecycleOwner()?.lifecycleScope?.launch {
            // Rendering uses immutable samples and ranges while the UI accepts more edits.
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
        if (active != MotionEvent.INVALID_POINTER_ID) cancel("已取消 · 页面离开视口")
        stashBaseLayer()
        removeCallbacks(renderDetail)
        redraw?.cancel()
        detail = null
        mask = null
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
        mask = null
        history = null
        requestDetail()
    }

    private fun baseLayer(): InkLayer {
        history?.let { return it }
        val cached = page.session.takeBaseLayer(page.unitId, width, height, space, page.revision)
        val layer = cached ?: InkLayer(width, height, original, space)
        history = layer
        historyRevision = page.revision
        return layer
    }

    override fun onDraw(canvas: Canvas) {
        if (width <= 0 || height <= 0) return
        val sharp = detail
        // A translated crop covers only part of the page. Fill the exposed strips
        // from the base cache without blending the same ink twice.
        canvas.save()
        canvas.clipRect(0, 0, width, height)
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
            historyRevision = page.revision
            canvas.translate(zoom.x * width, zoom.y * height)
            canvas.scale(zoom.scale, zoom.scale)
            canvas.drawBitmap(base.bitmap, null, destination, filter)
        }
        canvas.restore()
        mask?.let { layer ->
            layer.extendMask(preview, current.brush)
            filter.color = currentColor
            canvas.drawBitmap(layer.bitmap, null, destination, filter)
            filter.color = android.graphics.Color.BLACK
            return
        }
        canvas.save()
        canvas.clipRect(0, 0, width, height)
        canvas.translate(zoom.x * width, zoom.y * height)
        canvas.scale(zoom.scale, zoom.scale)
        canvas.enterPage(space, width)
        val input = eraser
        if (input != null) {
            input.cursor?.let {
                val unit = space.displayWidth / (width * zoom.scale)
                cursor.strokeWidth = 2f * resources.displayMetrics.density * unit
                canvas.drawCircle(it.x, it.y, input.radius, cursor)
            }
        } else pen.preview(canvas, preview, current.brush, currentColor)
        canvas.restore()
    }
}
