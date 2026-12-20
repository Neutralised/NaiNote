package app.nainote

import android.os.Build
import android.os.Bundle
import android.view.MotionEvent
import app.nainote.feature.ink.PenRouter
import app.nainote.feature.ink.InkOverlay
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
import androidx.lifecycle.viewModelScope
import android.content.Context
import app.nainote.core.CoreException
import app.nainote.data.core.ReaderSession
import kotlinx.coroutines.launch
import app.nainote.feature.ink.InkTools
import app.nainote.feature.ink.InkToolbar
import app.nainote.feature.reader.Reader

class PreviewInk : ViewModel() {
    private val notes = mutableMapOf<Boolean, PreviewNote>()

    fun open(context: Context, reference: Boolean): PreviewNote = notes.getOrPut(reference) {
        val note = PreviewNote()
        val app = context.applicationContext
        viewModelScope.launch {
            val fixture = app.loadFixture(reference)
            try {
                note.reader.run(fixture.note) { note.fixture = fixture.copy(note = it) }
            } catch (error: CoreException) {
                // Stop editing this document. Keep other open notes usable.
                note.failure = error
            }
        }
        note
    }
    var tools by mutableStateOf(InkTools())
}

class PreviewNote {
    internal val reader = ReaderSession()
    var failure by mutableStateOf<CoreException?>(null)
    val session get() = reader.ink
    var fixture by mutableStateOf<Fixture?>(null)
    var status by mutableStateOf("手写笔书写 · 手指滚动 · 笔迹仅本次预览有效")
}

class ReaderPreviewActivity : ComponentActivity() {
    private val ink by viewModels<PreviewInk>()

    private val router = PenRouter()

    override fun dispatchTouchEvent(event: MotionEvent) = router.dispatch(event) { super.dispatchTouchEvent(it) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            MaterialTheme(colorScheme = lightColorScheme(primary = Color(0xFF00685C), surface = Color.White)) {
                var reference by rememberSaveable { mutableStateOf(false) }
                val note = remember(reference) { ink.open(this@ReaderPreviewActivity, reference) }
                val fixture = note.fixture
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
                            Text("文档会话已停止，变更未保存。${failure.message}")
                            return@Column
                        }
                        InkToolbar(ink.tools, note.session, { id, action ->
                            val index = fixture?.note?.pages?.indexOfFirst { it.unitId == id } ?: -1
                            note.status = if (index >= 0) "第 ${index + 1} 页 · $action" else action
                        }) { ink.tools = it }
                        Text(note.status, Modifier.padding(start = 18.dp, bottom = 8.dp),
                            style = MaterialTheme.typography.labelMedium)
                        if (note.session.hasPreviewMasks) {
                            Text("部分笔迹变更仅在预览中生效", Modifier.padding(start = 18.dp),
                                style = MaterialTheme.typography.labelMedium)
                        }
                        HorizontalDivider()
                        val document = fixture
                        if (document == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                        else Reader(document.file, document.note, Modifier.fillMaxSize()) { page, ordinal, zoom ->
                            InkOverlay(router, page.space, zoom, note.session.page(page.unitId), ink.tools) {
                                note.status = "第 ${ordinal} 页 · $it"
                            }
                        }
                    }
                }
            }
        }
    }
}
