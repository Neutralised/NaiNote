package app.nainote

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.nainote.data.core.ReaderSession
import app.nainote.feature.ink.InkOverlay
import app.nainote.feature.ink.InkToolbar
import app.nainote.feature.ink.rememberInkPalette
import app.nainote.feature.ink.InkTools
import app.nainote.feature.ink.PenRouter
import app.nainote.feature.reader.NoteView
import app.nainote.feature.reader.Reader
import java.io.File

@Composable
internal fun NoteEditor(router: PenRouter, reader: ReaderSession, file: File?, document: NoteView?,
                        tools: InkTools, select: (InkTools) -> Unit, status: String, report: (String) -> Unit) {
    val session = reader.ink
    val palette = rememberInkPalette()
    val brush = tools.brush
    val color = palette[brush.slot]
    val active = if (brush.color == color) tools else tools.copy(brush = brush.copy(color = color))
    InkToolbar(active, palette, session, { id, action ->
        val index = document?.sheets?.indexOfFirst { it.unitId == id } ?: -1
        report(if (index >= 0) "第 ${index + 1} 页 · $action" else action)
    }, select)
    Row(Modifier.fillMaxWidth().padding(horizontal = 18.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Text(status, Modifier.weight(1f).padding(end = 8.dp)
            .horizontalScroll(rememberScrollState()), maxLines = 1,
            style = MaterialTheme.typography.labelMedium)
        when {
            reader.saveError != null -> TextButton(onClick = reader::retrySave) {
                Text("保存失败，点击重试", color = MaterialTheme.colorScheme.error)
            }
            document != null -> Text(when {
                session.editing -> "编辑中"
                session.busy -> "保存中"
                else -> "已保存到本机"
            },
                style = MaterialTheme.typography.labelMedium)
        }
    }
    HorizontalDivider()
    if (document == null) LinearProgressIndicator(Modifier.fillMaxWidth())
    else Reader(file, document, Modifier.fillMaxSize()) { page, ordinal, zoom ->
        InkOverlay(router, page.space, zoom, session.page(page.unitId), active) {
            report("第 ${ordinal} 页 · $it")
        }
    }
}
