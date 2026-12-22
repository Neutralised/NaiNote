package app.nainote

import org.junit.Rule
import android.os.SystemClock
import android.os.Bundle
import androidx.test.platform.app.InstrumentationRegistry
import android.view.InputDevice
import android.view.MotionEvent
import android.view.ViewGroup
import androidx.test.core.app.ActivityScenario
import app.nainote.feature.ink.InkPoint
import app.nainote.feature.ink.InkView
import app.nainote.core.NoteSession
import app.nainote.feature.ink.Stroke
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.sin
import org.junit.Test
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue

/**
 * Replay the same pen motion over a light and a dense page. Run as a benchmark on an unlocked device:
 * `./gradlew :app:connectedDebugAndroidTest -Pandroid.testInstrumentationRunnerArguments.class=app.nainote.InkFrameTest -Pandroid.testInstrumentationRunnerArguments.benchmark=true`
 */
class InkFrameTest {
    @get:Rule(order = 0) val storage = PreviewStorage()
    @Test fun replay() = replay(false)
    @Test fun longTranslucentStroke() = replay(true)

    private fun replay(translucent: Boolean) {
        assumeTrue(
            "Benchmark only: pass -Pandroid.testInstrumentationRunnerArguments.benchmark=true",
            InstrumentationRegistry.getArguments().getString("benchmark") == "true"
        )
        ActivityScenario.launch(ReaderPreviewActivity::class.java).use { scenario ->
            val cases = if (translucent) listOf(100 to 1f) else listOf(10 to 1f, 100 to 1f, 400 to 1f, 400 to 4f)
            for ((count, scale) in cases) NoteSession().use { note ->
                val strokes = List(count) { i ->
                    Stroke(List(100) { j -> InkPoint(
                        .01f + (i % 10) * .098f + j * .00085f,
                        .02f + (i / 10) * .024f + .009f * sin(j * .15f), j / 100f
                    ) })
                }
                val layer = note.testPage(strokes)
                val done = CountDownLatch(1)
                val times = LongArray(41)
                scenario.onActivity { activity ->
                    val view = InkView(activity, layer) {}
                    if (translucent) view.inkColor = 0x803553CD.toInt()
                    activity.setContentView(view, ViewGroup.LayoutParams(-1, -1))
                    view.setViewport(scale, (1f - scale) / 2, (1f - scale) / 2)
                    val pen = MotionEvent.PointerProperties().apply { toolType = MotionEvent.TOOL_TYPE_STYLUS; id = 0 }
                    val coords = MotionEvent.PointerCoords().apply { pressure = .5f }
                    val start = SystemClock.uptimeMillis()
                    view.postOnAnimation(object : Runnable {
                        var frame = -8
                        override fun run() {
                            if (!view.isLaidOut) {
                                view.postOnAnimation(this)
                                return
                            }
                            if (frame >= 0) times[frame] = System.nanoTime()
                            val action = when (frame) {
                                -8 -> MotionEvent.ACTION_DOWN
                                40 -> MotionEvent.ACTION_UP
                                else -> MotionEvent.ACTION_MOVE
                            }
                            coords.x = view.width * (.25f + frame / 200f)
                            coords.y = view.height * (.5f + .08f * sin(frame * .2f))
                            val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, 1,
                                arrayOf(pen), arrayOf(coords), 0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_STYLUS, 0)
                            if (translucent && action == MotionEvent.ACTION_MOVE) {
                                // Simulate a long stroke with 1,506 batched samples, including pressure changes.
                                for (j in 1..31) {
                                    val t = frame + j / 32f
                                    coords.x = view.width * (.25f + t / 200f)
                                    coords.y = view.height * (.5f + .08f * sin(t * .2f))
                                    coords.pressure = .5f + .3f * sin(t)
                                    event.addBatch(SystemClock.uptimeMillis(), arrayOf(coords), 0)
                                }
                            }
                            check(view.dispatchTouchEvent(event))
                            event.recycle()
                            if (++frame <= 40) view.postOnAnimation(this) else done.countDown()
                        }
                    })
                }
                assertTrue(done.await(60, TimeUnit.SECONDS))
                val ms = times.asList().zipWithNext { a, b -> (b - a) / 1e6 }.sorted()
                InstrumentationRegistry.getInstrumentation().sendStatus(2, Bundle().apply {
                    putString("stream", "translucent=$translucent zoom=$scale strokes=$count p50=${ms[19]} p95=${ms[37]} over25ms=${ms.count { it > 25 }}\n")
                })
            }
        }
    }
}
