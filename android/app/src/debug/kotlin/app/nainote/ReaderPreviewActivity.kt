package app.nainote

import java.io.File
import android.os.Build
import android.os.Bundle
import android.view.MotionEvent
import app.nainote.feature.ink.PenRouter
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.activity.viewModels
import androidx.lifecycle.ViewModel
import app.nainote.data.local.LocalNote
import app.nainote.data.local.NoteDatabase
import app.nainote.data.local.PdfAsset
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import android.content.Context
import android.content.SharedPreferences
import app.nainote.data.core.ReaderSession
import kotlinx.coroutines.launch
import app.nainote.feature.ink.InkTools

class PreviewInk : ViewModel() {
    // One app process, two built-in notes. A reopened Activity waits for the old FIFO to drain.
    internal companion object {
        var databaseName = "preview.db"
        var preferencePrefix = ""
        val locks = mapOf(false to Mutex(), true to Mutex())
    }

    private val notes = mutableMapOf<Boolean, PreviewNote>()

    fun open(context: Context, reference: Boolean): PreviewNote = notes.getOrPut(reference) {
        val note = PreviewNote()
        val app = context.applicationContext
        val name = databaseName
        // onCleared closes the queue instead of cancelling a transaction at a suspension point.
        CoroutineScope(Dispatchers.Main.immediate).launch {
            try {
                locks.getValue(reference).withLock {
                    val fixture = app.loadFixture(reference)
                    val hash = fixture.note.pages.first().source.hash
                    val key = if (reference) "reference" else "reader"
                    withContext(Dispatchers.IO) {
                        val asset = PdfAsset(hash, fixture.file.length(), fixture.note.pages.size)
                        NoteDatabase.acquire(app, name).use { handle ->
                            val local = LocalNote(handle.db, "$key-$hash", asset)
                            note.reader.run(local, fixture.note) { note.file = fixture.file }
                        }
                    }
                }
            } catch (error: Exception) {
                android.util.Log.e("PreviewInk", "Document session stopped", error)
                withContext(Dispatchers.Main) {
                    note.session.paused = true
                    note.failure = error
                }
            }
        }
        note
    }

    override fun onCleared() {
        notes.values.forEach { it.reader.close() }
    }

    var tools by mutableStateOf(InkTools())
}

class PreviewNote {
    internal val reader = ReaderSession()
    var failure by mutableStateOf<Exception?>(null)
    val session get() = reader.ink
    fun pdfSnapshot() = reader.pdfSnapshot()
    var file by mutableStateOf<File?>(null)
    var status by mutableStateOf("手写笔书写 · 手指滚动")
}

class ReaderPreviewActivity : ComponentActivity() {
    private val ink by viewModels<PreviewInk>()

    private val router = PenRouter()

    // Tests can replace the preview content with LibraryScreen in this same Activity.
    override fun getSharedPreferences(name: String?, mode: Int): SharedPreferences {
        val file = when (name) {
            "ink_presets", "ink_palette" -> PreviewInk.preferencePrefix + name
            else -> name
        }
        return super.getSharedPreferences(file, mode)
    }

    override fun dispatchTouchEvent(event: MotionEvent) = router.dispatch(event) { super.dispatchTouchEvent(it) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            MaterialTheme(colorScheme = lightColorScheme(primary = Color(0xFF00685C), surface = Color.White)) {
                var reference by rememberSaveable { mutableStateOf(false) }
                val note = remember(reference) { ink.open(this@ReaderPreviewActivity, reference) }
                Surface(color = Color(0xFFF0F4F3)) {
                    Column(Modifier.fillMaxSize().safeDrawingPadding()) {
                        Row(Modifier.fillMaxWidth().padding(horizontal = 18.dp, vertical = 12.dp),
                            verticalAlignment = Alignment.CenterVertically) {
                            Text("NaiNote", color = MaterialTheme.colorScheme.primary,
                                style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold)
                            Spacer(Modifier.weight(1f))
                            TextButton(onClick = { reference = !reference }) {
                                Text(if (reference) "定位样本" else "PDF 组件")
                            }
                            Text("API ${Build.VERSION.SDK_INT}  ·  ${Build.SUPPORTED_ABIS.joinToString()}",
                                style = MaterialTheme.typography.labelMedium)
                        }
                        val failure = note.failure
                        if (failure != null) {
                            Text("文档会话已停止，请保留本地数据。${failure.message}")
                            return@Column
                        }
                        NoteEditor(router, note.reader, note.file, ink.tools,
                            { ink.tools = it }, note.status) { note.status = it }
                    }
                }
            }
        }
    }
}
