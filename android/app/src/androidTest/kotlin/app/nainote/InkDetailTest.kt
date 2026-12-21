package app.nainote

import org.junit.Rule
import android.graphics.Canvas
import android.graphics.Color
import android.os.Bundle
import android.view.MotionEvent
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.InkView
import app.nainote.core.NoteSession
import app.nainote.feature.ink.Stroke
import org.junit.Assert.assertTrue
import org.junit.Test

class InkDetailTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @Test fun longPreviewKeepsItsColorAcrossZoomAndClearsOnCancel(): Unit = NoteSession().use { note ->
        val page = note.testPage()
        val pixels = createBitmap(800, 800)
        ActivityScenario.launch(ReaderPreviewActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val view = InkView(activity, page) {}
                activity.setContentView(view, android.view.ViewGroup.LayoutParams(800, 800))
                view.layout(0, 0, 800, 800)
                view.inkColor = 0x80ff0000.toInt()
                fun sample(x: Int): Int {
                    pixels.eraseColor(Color.TRANSPARENT)
                    view.draw(Canvas(pixels))
                    return pixels.getPixel(x, 400)
                }
                view.send(MotionEvent.ACTION_DOWN, 200f, 400f, .9f)
                view.send(MotionEvent.ACTION_MOVE, 400f, 400f, .9f, extra = 70)
                assertTrue(sample(300) == 0x80ff0000.toInt())
                view.inkColor = Color.BLUE
                view.send(MotionEvent.ACTION_MOVE, 600f, 400f, .9f)
                assertTrue(sample(500) == 0x80ff0000.toInt())
                view.setViewport(2f, -.5f, -.5f)
                assertTrue(sample(700) == 0x80ff0000.toInt())
                view.send(MotionEvent.ACTION_CANCEL, 600f, 400f, .9f)
                assertTrue(sample(300) == Color.TRANSPARENT && page.objects.isEmpty())
            }
        }
    }

    @Test fun translucentStrokeBlendsOnlyOnceWhenItDoublesBack(): Unit = NoteSession().use { note ->
        val a = InkPoint(.2f, .5f, .5f)
        val b = InkPoint(.8f, .5f, .5f)
        val layer = note.testPage(listOf(Stroke(listOf(a, b, a), color = 0x80ff0000.toInt(), width = .05f)))
        val pixels = createBitmap(400, 400)
        ActivityScenario.launch(ReaderPreviewActivity::class.java).use { scenario ->
            scenario.onActivity {
                val view = InkView(it, layer) {}
                view.layout(0, 0, 400, 400)
                view.draw(Canvas(pixels))
                for (x in 77..323) {
                    val alpha = Color.alpha(pixels.getPixel(x, 200))
                    assertTrue("Unexpected opacity $alpha at $x", alpha == 128)
                }
            }
        }
    }

    @Test fun zoomSharpensEdgesAndKeepsNewInkAligned(): Unit = NoteSession().use { note ->
        val device = InstrumentationRegistry.getInstrumentation()
        val pixels = createBitmap(800, 800)
        val canvas = Canvas(pixels)
        fun line(y: Float) = Stroke(listOf(InkPoint(.4f, y, .6f), InkPoint(.6f, y, .6f)))
        val layer = note.testPage(listOf(line(.5f)))
        lateinit var view: InkView
        fun alpha(y: Int) = Color.alpha(pixels.getPixel(400, y))
        fun draw(): Int {
            pixels.eraseColor(Color.TRANSPARENT)
            view.draw(canvas)
            return (380..420).count { alpha(it) in 1..254 }
        }
        ActivityScenario.launch(ReaderPreviewActivity::class.java).use { scenario ->
            var scaled = 0
            scenario.onActivity {
                view = InkView(it, layer) {}
                it.setContentView(view, android.view.ViewGroup.LayoutParams(800, 800))
                view.layout(0, 0, 800, 800)
                view.setViewport(4f, -1.5f, -1.5f)
                scaled = draw()
                view.send(MotionEvent.ACTION_DOWN, 80f, 600f, .6f)
                view.send(MotionEvent.ACTION_UP, 720f, 600f, .6f)
            }
            val deadline = android.os.SystemClock.elapsedRealtime() + 5000
            var sharp = scaled
            while (sharp > 2 && android.os.SystemClock.elapsedRealtime() < deadline) {
                Thread.sleep(32)
                scenario.onActivity { sharp = draw() }
            }
            device.sendStatus(2, Bundle().apply { putString("stream", "4x partial pixels: $scaled -> $sharp\n") })
            assertTrue(sharp <= 2 && sharp < scaled)
            assertTrue(alpha(400) == 255 && alpha(600) == 255)
            scenario.onActivity {
                view.setViewport(4f, -1.5f, -1.75f)
                draw()
                assertTrue(alpha(200) == 255 && alpha(600) == 0)
                view.setViewport(1f, 0f, 0f)
                draw()
                assertTrue(alpha(200) == 0 && alpha(400) == 255 && alpha(450) == 255)
            }
        }
    }
}
