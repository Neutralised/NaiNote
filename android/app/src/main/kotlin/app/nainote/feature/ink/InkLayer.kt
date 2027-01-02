package app.nainote.feature.ink

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.PorterDuff
import android.os.Build
import androidx.core.graphics.createBitmap
import app.nainote.feature.reader.PageSpace
import app.nainote.feature.reader.PdfWindow
import kotlin.math.roundToInt

/** Rasterize in display coordinates. Memory depends on view size, not magnification. */
internal class InkLayer(private val width: Int, private val height: Int, val window: PdfWindow, private val space: PageSpace,
                        config: Bitmap.Config = Bitmap.Config.ARGB_8888) {
    private val factor = minOf(1f, 2048f / maxOf(width, height))
    private val bitmap = createBitmap(maxOf(1, (width * factor).roundToInt()), maxOf(1, (height * factor).roundToInt()), config)
    private fun surface(bitmap: Bitmap) = Canvas(bitmap).apply {
        scale(bitmap.width.toFloat() / this@InkLayer.width, bitmap.height.toFloat() / this@InkLayer.height)
        translate(window.x * this@InkLayer.width, window.y * this@InkLayer.height)
        scale(window.scale, window.scale)
        enterPage(space, this@InkLayer.width)
    }
    private val canvas = surface(bitmap)
    private val pen = InkPen()
    private val filter = Paint(Paint.FILTER_BITMAP_FLAG)
    private var count = 0

    // For opaque paper B, cached ink gives normal OVER (highlights MULTIPLY B).
    // Each new highlight also modulates the existing normal pixels, preserving
    // their alpha. Later normal ink still covers both in document order.
    private var highlights: Bitmap? = null
    val bitmapCount get() = if (highlights == null) 1 else 2
    private val neutral = if (Build.VERSION.SDK_INT >= 29) Color.TRANSPARENT else Color.WHITE
    private val highlightCanvas by lazy(LazyThreadSafetyMode.NONE) {
        val layer = createBitmap(bitmap.width, bitmap.height)
        layer.eraseColor(neutral)
        highlights = layer
        surface(layer)
    }

    fun composite(target: Canvas, destination: Rect) {
        highlights?.let {
            filter.inkBlend(true)
            target.drawBitmap(it, null, destination, filter)
            filter.inkBlend(false)
        }
        target.drawBitmap(bitmap, null, destination, filter)
    }

    fun drawMask(target: Canvas, destination: Rect, color: Int, multiply: Boolean) {
        if (multiply && Build.VERSION.SDK_INT < 29) {
            filter.inkBlend(true)
            filter.alpha = 255
            target.saveLayer(0f, 0f, width.toFloat(), height.toFloat(), filter)
            target.drawColor(Color.WHITE)
            filter.inkBlend(false)
            filter.color = color
            target.drawBitmap(bitmap, null, destination, filter)
            target.restore()
        } else {
            filter.inkBlend(multiply)
            filter.color = color
            target.drawBitmap(bitmap, null, destination, filter)
        }
    }

    // Extend an opaque coverage mask. Apply the brush color once at composition time.
    fun extendMask(points: List<InkPoint>, tools: InkTools) {
        pen.preview(canvas, points, tools, Color.WHITE, count, mask = true)
        count = points.size
    }

    fun append(stroke: Stroke) {
        if (stroke.visible.isNotEmpty()) draw(stroke, null)
        count++
    }

    private fun draw(stroke: Stroke, clip: RectF?, partFilter: ((Int) -> Boolean)? = null) {
        if (stroke.brush.multiply) pen.draw(highlightCanvas, stroke, clip, underlay = canvas, partFilter = partFilter)
        else pen.draw(canvas, stroke, clip, partFilter = partFilter)
    }

    // A hidden layer can accumulate several edits before the next pan or zoom.
    private val pending = RectF()
    // null value hides the entire stroke; non-null set hides only those visible-part indices.
    private var hidden: Map<String, Set<Int>?> = emptyMap()
    fun markDirty(changed: RectF, insertedAt: List<Int> = emptyList()) {
        pending.union(changed)
        for (pos in insertedAt) {
            if (pos < count) count++
        }
    }
    fun setHidden(map: Map<String, Set<Int>?>, dirty: RectF) {
        if (hidden == map) return
        hidden = map
        pending.union(dirty)
    }

    fun catchUp(strokes: List<Stroke>) {
        while (count < strokes.size) append(strokes[count])
        if (pending.isEmpty) return
        val pixel = space.displayWidth / (width * factor * window.scale)
        val dirty = pending.apply { inset(-3 * pixel, -3 * pixel) }
        canvas.save()
        if (canvas.clipRect(dirty)) {
            canvas.drawColor(0, PorterDuff.Mode.CLEAR)
            // A previously hidden marker may become visible for the first time on undo.
            val markers = if (highlights != null || strokes.any { it.brush.multiply && it.visible.isNotEmpty() })
                highlightCanvas else null
            markers?.save()
            markers?.clipRect(dirty)
            markers?.drawColor(neutral, PorterDuff.Mode.SRC)
            // Keep an extra pixel of geometry for antialiasing at the rounded clip edge.
            dirty.inset(-pixel, -pixel)
            for (stroke in strokes) {
                val id = stroke.objectId
                val hasHidden = id != null && id in hidden
                val skip = if (hasHidden) hidden[id] else null
                if (hasHidden && skip == null) continue
                if (stroke.visible.any { dirty.intersects(it.left, it.top, it.right, it.bottom) }) {
                    if (skip == null) draw(stroke, dirty)
                    else draw(stroke, dirty) { idx -> idx !in skip }
                }
            }
            markers?.restore()
        }
        canvas.restore()
        pending.setEmpty()
    }
}
