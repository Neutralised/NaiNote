package app.nainote

import android.os.Build
import android.os.Bundle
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
import app.nainote.feature.ink.Stroke
import app.nainote.feature.reader.Reader

class PreviewInk : ViewModel() {
    val pages = mutableMapOf<String, MutableList<Stroke>>()
    var status by mutableStateOf("手写笔书写 · 手指滚动 · 笔迹仅本次预览有效")
}

class ReaderPreviewActivity : ComponentActivity() {
    private val ink by viewModels<PreviewInk>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            MaterialTheme(colorScheme = lightColorScheme(primary = Color(0xFF00685C), surface = Color.White)) {
                var reference by rememberSaveable { mutableStateOf(false) }
                val fixture by produceState<Fixture?>(null, reference) {
                    value = null
                    value = loadFixture(reference)
                }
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
                        Text(ink.status, Modifier.padding(start = 18.dp, bottom = 8.dp),
                            style = MaterialTheme.typography.labelMedium)
                        HorizontalDivider()
                        val document = fixture
                        if (document == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                        else Reader(document.file, document.note, Modifier.fillMaxSize()) { page, ordinal, zoom ->
                            InkOverlay(page.space, zoom, ink.pages.getOrPut(page.unitId) { mutableListOf() }) {
                                ink.status = "第 ${ordinal} 页 · $it"
                            }
                        }
                    }
                }
            }
        }
    }
}
