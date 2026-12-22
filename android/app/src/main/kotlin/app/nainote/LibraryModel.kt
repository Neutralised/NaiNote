package app.nainote

import android.app.Application
import android.net.Uri
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import app.nainote.data.core.ReaderSession
import app.nainote.data.local.LibraryEntry
import app.nainote.data.local.NoteLibrary
import app.nainote.data.local.OpenedNote
import app.nainote.feature.ink.InkTools
import app.nainote.feature.reader.NoteView
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.isActive

internal class OpenNote(val entry: LibraryEntry, val file: File?, val document: NoteView, val reader: ReaderSession) {
    var status by mutableStateOf("手写笔书写 · 手指滚动")
}

class LibraryModel @JvmOverloads constructor(
    app: Application, private val library: NoteLibrary = NoteLibrary(app)
) : AndroidViewModel(app) {
    private var current: ReaderSession? = null
    internal var editor by mutableStateOf<OpenNote?>(null)
        private set
    var tools by mutableStateOf(InkTools())
    var entries by mutableStateOf(emptyList<LibraryEntry>())
        private set
    var busy by mutableStateOf(false)
        private set
    var error by mutableStateOf<String?>(null)
        private set

    var verifiedName by mutableStateOf<String?>(null)
        private set

    private val initialRefresh: Job? = change { null }

    private fun failed(e: Exception) {
        if (e is CancellationException) throw e
        android.util.Log.e("NoteLibrary", "Local operation failed", e)
        error = when (e) {
            is SecurityException -> "无法读取文件，请检查授权或选择无需密码的 PDF。"
            is IOException -> "无法读取或保存文件，请检查 PDF 是否完整及本机剩余空间。"
            is android.database.sqlite.SQLiteException -> "无法读写本地笔记库，请检查剩余空间后重试。"
            else -> e.message ?: "笔记操作失败，请重试。"
        }
    }

    private fun operation(block: suspend () -> Unit): Job? {
        if (!viewModelScope.isActive || busy || current != null) return null
        busy = true
        error = null
        verifiedName = null
        return viewModelScope.launch {
            try {
                block()
            } catch (e: Exception) {
                failed(e)
            } finally {
                if (current == null) busy = false
            }
        }
    }

    private fun change(block: suspend () -> LibraryEntry?): Job? = operation {
        val created = block()
        if (created != null) {
            entries = listOf(created) + entries.filterNot { it.docId == created.docId }
            startEditor(created)
        } else {
            entries = library.list()
        }
    }

    fun verify(entry: LibraryEntry) {
        operation {
            library.verifyPdf(entry.docId)
            verifiedName = entry.name
        }
    }

    fun refresh() { change { null } }
    fun create(name: String, pages: Int) { change { library.create(name, pages) } }

    fun importPdf(uri: Uri) {
        if (!viewModelScope.isActive) return
        viewModelScope.launch {
            initialRefresh?.join()
            change { library.importPdf(uri) }
        }
    }

    fun rename(id: String, name: String) { change { library.rename(id, name); null } }
    fun trash(entry: LibraryEntry) { change { library.trash(entry.docId, !entry.trashed); null } }

    fun open(entry: LibraryEntry) { operation { startEditor(entry) } }

    private fun startEditor(entry: LibraryEntry) {
        val reader = ReaderSession()
        current = reader
        // Appending already accepted edits must survive the ViewModel being cleared.
        CoroutineScope(Dispatchers.Main.immediate).launch {
            var opened: OpenedNote? = null
            try {
                val handle = library.open(entry.docId) { reader.closing }
                opened = handle
                if (reader.closing) return@launch
                reader.run(handle.local) { note ->
                    // A PDF note may also contain appended blank pages or soft-deleted pages;
                    // verify every PDF page belongs to the note's recorded asset hash.
                    check(
                        if (handle.pdfHash == null) note.allPages.isEmpty()
                        else note.allPages.all { it.source.hash == handle.pdfHash }
                    ) { "笔记页面与目录不符" }
                    if (!viewModelScope.isActive) return@run
                    editor = OpenNote(handle.entry.copy(pages = note.sheets.size), handle.file, note, reader)
                    busy = false
                }
            } catch (e: Exception) {
                failed(e)
            } finally {
                opened?.release()
                editor = null
                current = null
                busy = false
                if (viewModelScope.isActive && error == null) refresh()
            }
        }
    }

    fun close(discardUnsaved: Boolean = false) {
        val note = editor ?: return
        if (note.reader.saveError != null) {
            if (!discardUnsaved) return
        } else if (note.reader.ink.busy || note.reader.ink.editing || note.reader.pageBusy) return
        busy = true
        editor = null
        note.reader.close()
    }

    override fun onCleared() { current?.close() }
}
