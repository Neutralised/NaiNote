package app.nainote.data.local

import app.nainote.core.DirectoryEntry
import app.nainote.core.encodeVersionJson
import app.nainote.data.account.SyncError
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

/** Both the list and the HTTP body belong to one in-memory confirmation. */
internal data class PurgePreview(val rows: List<String>, val body: String)

internal suspend fun purgePreview(
    target: String, version: ByteArray, entries: List<DirectoryEntry>, noteVersion: suspend (String) -> ByteArray,
): PurgePreview {
    if (entries.none { it.docId == target && it.trashed }) throw SyncError("目标已恢复或已删除，请查看最新目录")
    val included = mutableSetOf(target)
    val paths = mutableMapOf<String, String>()
    val rows = mutableListOf<String>()
    val members = JSONArray()
    for (item in entries) {
        val path = item.parent?.let { "${paths.getValue(it)} / ${item.name}" } ?: item.name
        if (item.folder) paths[item.docId] = path
        if (item.docId != target && item.parent !in included) continue
        included.add(item.docId)
        rows.add(if (item.folder) "文件夹 · $path" else "笔记 · $path")
        val member = JSONObject().put("id", item.docId).put("parentId", item.parent ?: JSONObject.NULL)
            .put("kind", if (item.folder) "folder" else "note")
        if (!item.folder) member.put("version", JSONObject(encodeVersionJson(noteVersion(item.docId))))
        members.put(member)
    }
    val body = JSONObject().put("requestId", UUID.randomUUID().toString()).put("targetId", target)
        .put("workspaceVersion", JSONObject(encodeVersionJson(version))).put("members", members)
    return PurgePreview(rows, body.toString())
}
