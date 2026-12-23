package app.nainote

import android.graphics.Canvas
import android.graphics.Color
import android.os.Bundle
import android.view.MotionEvent
import android.view.ViewGroup
import androidx.core.graphics.createBitmap
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import app.nainote.core.NoteSession
import app.nainote.feature.ink.Eraser
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.InkTools
import app.nainote.feature.ink.InkView
import app.nainote.feature.ink.Stroke
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.sin
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class DenseEraseTest {
    @get:Rule val storage = PreviewStorage()

    @Test fun densePartialSweep(): Unit = NoteSession().use { note ->
        // One translucent stroke crosses the eraser 80 times, with changing pressure.
        val stroke = Stroke(List(10241) { i ->
            val t = i / 128f
            val x = if (t.toInt() % 2 == 0) t % 1 else 1 - t % 1
            InkPoint(.1f + .8f * x, .5f + .007f * sin(t * 3.17f), .5f + .35f * sin(t * 9f))
        }, color = 0x803553cd.toInt())
        val page = note.testPage(listOf(stroke))
        val original = page.objects.single()
        val done = CountDownLatch(1)
        val times = LongArray(33)
        ActivityScenario.launch(ReaderPreviewActivity::class.java).use { scenario ->
            lateinit var view: InkView
            scenario.onActivity { activity ->
                view = InkView(activity, page) {}
                view.tools = InkTools(eraser = Eraser.Partial, eraserDiameterDp = 28f)
                activity.setContentView(view, ViewGroup.LayoutParams(1000, 1000))
                view.postOnAnimation(object : Runnable {
                    var batch = 0
                    override fun run() {
                        if (view.isLaidOut) {
                            if (batch >= 4) times[batch - 4] = System.nanoTime()
                            if (batch == 36) {
                                view.send(MotionEvent.ACTION_UP, 544f, 500f, .5f)
                                done.countDown()
                                return
                            }
                            repeat(4) { j ->
                                val i = batch * 4 + j
                                val action = if (i == 0) MotionEvent.ACTION_DOWN else MotionEvent.ACTION_MOVE
                                view.send(action, 400f + i, 500f, .5f)
                            }
                            batch++
                        }
                        view.postOnAnimation(this)
                    }
                })
            }
            assertTrue(done.await(60, TimeUnit.SECONDS))
            // Report frame intervals without imposing a device-specific timing threshold.
            val ms = times.asList().zipWithNext { a, b -> (b - a) / 1e6 }.sorted()
            InstrumentationRegistry.getInstrumentation().sendStatus(2, Bundle().apply {
                putString("stream", "dense erase frame intervals (ms) p50=${ms[15]} p95=${ms[30]} over25ms=${ms.count { it > 25 }}\n")
            })
            scenario.onActivity {
                val result = page.objects.single()
                assertEquals(original.objectId, result.objectId)
                assertArrayEquals(original.pointsBin, result.pointsBin)
                assertEquals(81, result.visible.size)
                val image = createBitmap(view.width, view.height)
                fun checkPixels(middle: Int) {
                    image.eraseColor(Color.TRANSPARENT)
                    view.draw(Canvas(image))
                    for (x in listOf(300, 500, 700)) {
                        assertEquals("alpha at $x", if (x == 500) middle else 128, Color.alpha(image.getPixel(x, 500)))
                    }
                }
                checkPixels(0)
                assertTrue(page.session.undo())
                checkPixels(128)
                assertTrue(page.session.redo())
                checkPixels(0)
            }
        }
    }
}
