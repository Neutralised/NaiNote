package app.nainote

import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.nainote.feature.reader.Reader

class ReaderPreviewActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            MaterialTheme(colorScheme = lightColorScheme(primary = Color(0xFF00685C), surface = Color.White)) {
                val fixture by produceState<Fixture?>(null) { value = loadFixture() }
                Surface(color = Color(0xFFF0F4F3)) {
                    Column(Modifier.fillMaxSize().safeDrawingPadding()) {
                        Row(Modifier.fillMaxWidth().padding(horizontal = 18.dp, vertical = 12.dp),
                            verticalAlignment = Alignment.CenterVertically) {
                            Text("NaiNote", color = MaterialTheme.colorScheme.primary,
                                style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold)
                            Spacer(Modifier.weight(1f))
                            Text("API ${Build.VERSION.SDK_INT}  ·  ${Build.SUPPORTED_ABIS.joinToString()}",
                                style = MaterialTheme.typography.labelMedium)
                        }
                        HorizontalDivider()
                        val document = fixture
                        if (document == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                        else Reader(document.file, document.sheets, Modifier.fillMaxSize())
                    }
                }
            }
        }
    }
}
