package app.nainote.feature.ink

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.RectF
import android.graphics.PorterDuff
import androidx.core.graphics.createBitmap
import app.nainote.feature.reader.PageSpace
import app.nainote.feature.reader.PdfWindow
import kotlin.math.roundToInt

/** Rasterize in display coordinates. Memory depends on view size, not magnification. */
internal class InkLayer(private val width: Int, private val height: Int, val window: PdfWindow, private val space: PageSpace,
                        config: Bitmap.Config = Bitmap.Config.ARGB_8888) {
    private val factor = minOf(1f, 2048f / maxOf(width, height))
    val bitmap = createBitmap(maxOf(1, (width * factor).roundToInt()), maxOf(1, (height * factor).roundToInt()), config)
    private val canvas = Canvas(bitmap).apply {
        scale(bitmap.width.toFloat() / this@InkLayer.width, bitmap.height.toFloat() / this@InkLayer.height)
        translate(window.x * this@InkLayer.width, window.y * this@InkLayer.height)
        scale(window.scale, window.scale)
        enterPage(space, this@InkLayer.width)
    }
    private val pen = InkPen()
    private var count = 0

    // Extend an opaque coverage mask. Apply the brush color once at composition time.
    fun extendMask(points: List<InkPoint>, brush: Brush) {
        pen.preview(canvas, points, brush, android.graphics.Color.WHITE, count)
        count = points.size
    }

    fun append(stroke: Stroke) {
        draw(stroke)
        count++
    }

    private fun draw(stroke: Stroke) {
        pen.draw(canvas, stroke)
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
