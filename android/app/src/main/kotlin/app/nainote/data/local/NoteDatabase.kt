package app.nainote.data.local

import android.content.Context
import androidx.room.*
import app.nainote.core.NoteSession
import app.nainote.core.Writer
import app.nainote.core.RemoteCommit
import app.nainote.core.CoreException
import app.nainote.core.versionsEqual
import java.security.MessageDigest
import java.util.concurrent.Callable

internal class Payload(val bytes: ByteArray, val length: Int, val digest: ByteArray) {
    fun read(): ByteArray {
        check(bytes.size == length && digest.contentEquals(hash(bytes))) { "本地笔记校验失败" }
        return bytes
    }

    companion object {
        private fun hash(bytes: ByteArray) = MessageDigest.getInstance("SHA-256").digest(bytes)
        fun of(bytes: ByteArray) = Payload(bytes, bytes.size, hash(bytes))
    }
}

@Entity(tableName = "checkpoints")
internal class Checkpoint(@PrimaryKey val replica: String, val position: Long, val version: ByteArray,
                          @Embedded val snapshot: Payload)

@Entity(tableName = "updates", primaryKeys = ["replica", "position"])
internal class UpdateRecord(val replica: String, val position: Long, @Embedded val delta: Payload)

// SQLite INTEGER preserves the 64 bits of an unsigned Loro peer ID.
@Entity(tableName = "writers")
internal class Head(@PrimaryKey val replica: String, val position: Long, val docId: String,
                    val peerId: Long, val nextCounter: Int, val pendingSync: Boolean,
                    val version: ByteArray? = null) {
    fun writer() = Writer(docId, peerId.toULong(), nextCounter)
}

// Only confirmed creators and downloaded bodies have this marker. Edits never remove it.
@Entity(tableName = "initialized")
internal class Initialized(@PrimaryKey val replica: String)

@Entity(tableName = "assets")
internal data class PdfAsset(@PrimaryKey val hash: String, val length: Long, val pageCount: Int)

@Entity(tableName = "note_stats")
internal data class NoteStats(@PrimaryKey val docId: String, val modified: Long, val pages: Int, val pdf: Boolean)

// An imported note references one immutable PDF. Blank notes have no reference.
@Entity(tableName = "asset_refs")
internal class PdfRef(@PrimaryKey val replica: String, val hash: String)

internal class SnapshotChunk(@Embedded val checkpoint: Checkpoint, val actualSize: Int)

@Dao
internal interface Journal {
    @Query("SELECT version FROM checkpoints WHERE replica = :id") fun checkpointVersion(id: String): ByteArray?
    // Read snapshots in slices smaller than Android's SQLite CursorWindow.
    @Query("SELECT replica, position, version, length, digest, length(bytes) AS actualSize, substr(bytes, 1, 1048576) AS bytes FROM checkpoints WHERE replica = :id")
    fun firstChunk(id: String): SnapshotChunk?
    @Query("SELECT substr(bytes, :offset, 1048576) FROM checkpoints WHERE replica = :id")
    fun chunk(id: String, offset: Int): ByteArray
    @Query("SELECT * FROM writers WHERE replica = :id") fun head(id: String): Head?
    @Query("SELECT * FROM updates WHERE replica = :id ORDER BY position")
    fun updates(id: String): List<UpdateRecord>
    @Query("DELETE FROM updates WHERE replica = :id AND position <= :position")
    fun prune(id: String, position: Long)
    @Query("SELECT EXISTS(SELECT 1 FROM asset_refs WHERE hash = :hash)") fun referenced(hash: String): Boolean
    @Update fun replaceCheckpoint(checkpoint: Checkpoint): Int
    @Query("SELECT assets.* FROM assets JOIN asset_refs USING(hash) WHERE replica = :id") fun asset(id: String): PdfAsset?

    @Query("SELECT * FROM note_stats ORDER BY modified DESC, docId DESC") fun stats(): List<NoteStats>
    @Query("SELECT * FROM note_stats WHERE docId = :id") fun stat(id: String): NoteStats?
    @Query("UPDATE note_stats SET modified = :time WHERE docId = :id") fun touch(id: String, time: Long): Int
    @Query("UPDATE note_stats SET modified = :time, pages = :pages WHERE docId = :id") fun updateStats(id: String, time: Long, pages: Int): Int
    @Insert(onConflict = OnConflictStrategy.IGNORE) fun confirm(row: Initialized)
    @Query("SELECT EXISTS(SELECT 1 FROM initialized WHERE replica = :id)") fun initialized(id: String): Boolean
    @Query("UPDATE writers SET version = :version WHERE replica = :id AND position = :position AND version IS NULL")
    fun indexVersion(id: String, position: Long, version: ByteArray)
    @Query("UPDATE writers SET pendingSync = 0 WHERE replica = :id AND position = :position")
    fun acknowledge(id: String, position: Long)
    @Insert fun insert(stats: NoteStats)
    @Upsert fun saveDirectory(checkpoint: Checkpoint, head: Head)
    @Insert fun create(checkpoint: Checkpoint, head: Head)
    @Insert fun reference(ref: PdfRef)
    @Insert(onConflict = OnConflictStrategy.IGNORE) fun register(asset: PdfAsset)
    @Query("UPDATE assets SET length = :length, pageCount = :pages WHERE hash = :hash AND length = 0")
    fun completeAsset(hash: String, length: Long, pages: Int)
    @Insert fun append(record: UpdateRecord)
    @Update fun advance(head: Head): Int
}

@Database(entities = [Checkpoint::class, UpdateRecord::class, Head::class, PdfAsset::class, PdfRef::class, NoteStats::class, Initialized::class],
    version = 4, exportSchema = false)
internal abstract class NoteDatabase : RoomDatabase() {
    abstract fun journal(): Journal
    lateinit var files: java.io.File
        private set
    private var owners = 0

    class Handle internal constructor(val db: NoteDatabase, private val path: String) : AutoCloseable {
        private var released = false
        override fun close() = synchronized(instances) {
            if (!released) {
                released = true
                if (--db.owners == 0) {
                    instances.remove(path)
                    db.close()
                }
            }
        }
    }

    companion object {
        private val syncMigration = object : androidx.room.migration.Migration(1, 2) {
            override fun migrate(db: androidx.sqlite.db.SupportSQLiteDatabase) {
                db.execSQL("CREATE TABLE initialized (replica TEXT NOT NULL PRIMARY KEY)")
            }
        }
        private fun writerMigration(from: Int) = object : androidx.room.migration.Migration(from, 4) {
            override fun migrate(db: androidx.sqlite.db.SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE writers ADD COLUMN version BLOB")
                // Early sync builds kept the tail version in a separate table.
                if (from == 3) {
                    db.execSQL("UPDATE writers SET version = (SELECT version FROM note_progress WHERE replica = writers.replica)")
                    db.execSQL("DROP TABLE note_progress")
                }
            }
        }
        private val instances = mutableMapOf<String, NoteDatabase>()

        // Activity recreation, the debug reader and the local library can overlap while a writer drains.
        fun acquire(context: Context, name: String, root: java.io.File = context.filesDir) = synchronized(instances) {
            val path = context.getDatabasePath(name).path
            val db = instances.getOrPut(path) {
                check(root.isDirectory || root.mkdirs()) { "无法创建工作区目录" }
                Room.databaseBuilder(context.applicationContext, NoteDatabase::class.java, name).addMigrations(syncMigration, writerMigration(2), writerMigration(3)).build().apply { files = root }
            }
            check(db.files == root) { "工作区目录不一致" }
            db.owners++
            Handle(db, path)
        }
    }
}

private inline fun Payload.complete(actualSize: Int, chunk: (Int) -> ByteArray): Payload {
    check(length == actualSize) { "本地记录长度不符" }
    if (bytes.size == length) return this
    val result = bytes.copyOf(length)
    var offset = bytes.size
    while (offset < result.size) {
        val next = chunk(offset + 1)
        check(next.isNotEmpty()) { "本地记录不完整" }
        next.copyInto(result, offset)
        offset += next.size
    }
    return Payload(result, length, digest)
}

internal fun Journal.checkpoint(id: String): Checkpoint? {
    val first = firstChunk(id) ?: return null
    val record = first.checkpoint
    return Checkpoint(id, record.position, record.version,
        record.snapshot.complete(first.actualSize) { chunk(id, it) })
}

/** Used only by the serial worker holding the replica's write lock. */
internal class LocalNote(private val db: NoteDatabase, private val id: String, private val asset: PdfAsset?) {
    val files get() = db.files
    fun layoutDirectory(core: NoteSession): java.io.File {
        val dir = java.io.File(files, "layouts/${core.writerState().docId}")
        val files = dir.listFiles() ?: return dir
        val keep = core.referencedAssets().toSet()
        for (file in files) {
            if (file.extension == "tmp" || (file.extension == "pdf" && file.nameWithoutExtension !in keep)) file.delete()
        }
        return dir
    }
    private val journal = db.journal()
    var position = 0L
        private set
    private var checkpointPosition = 0L
    private var logBytes = 0L
    lateinit var version: ByteArray
        private set

    fun create(core: NoteSession, stats: NoteStats? = null) {
        version = core.version()
        val initial = Checkpoint(id, 0, version, Payload.of(core.snapshot()))
        val first = core.writerState().head(0, version, true)
        db.runInTransaction {
            if (asset != null) {
                journal.register(asset)
                if (asset.length > 0) journal.completeAsset(asset.hash, asset.length, asset.pageCount)
                journal.reference(PdfRef(id, asset.hash))
            }
            journal.create(initial, first)
            if (stats != null) journal.insert(stats)
        }
    }

    fun open(initialize: NoteSession.() -> Unit): NoteSession {
        // Read a consistent cut, including all snapshot slices. Replay outside the SQLite transaction.
        val (checkpoint, head, updates) = db.runInTransaction(Callable {
            val checkpoint = journal.checkpoint(id)
            val head = journal.head(id)
            val pdf = journal.asset(id)
            val updates = journal.updates(id)
            if (checkpoint == null) check(head == null && updates.isEmpty() && pdf == null) { "本地快照缺失" }
            else check(head != null && pdf == asset) { "本地笔记记录不完整" }
            Triple(checkpoint, head, updates)
        })
        val core = if (checkpoint == null) NoteSession() else {
            checkpointPosition = checkpoint.position
            position = checkpoint.position
            logBytes = updates.sumOf { it.delta.length.toLong() }
            val snapshot = checkpoint.snapshot.read()
            val deltas = updates.map {
                position++
                check(it.position == position) { "本地更新日志不连续" }
                it.delta.read()
            }
            check(position == checkNotNull(head).position) { "本地更新日志缺失" }
            NoteSession.recover(snapshot, deltas, head.writer())
        }
        try {
            if (checkpoint == null) {
                core.initialize()
                create(core)
            } else {
                check(core.writerState() == checkNotNull(head).writer()) { "本地写入历史不一致" }
                version = core.version()
                if (updates.isEmpty()) check(versionsEqual(version, checkpoint.version)) { "快照版本不一致" }
                if (head.version == null) journal.indexVersion(id, position, version)
                else check(versionsEqual(version, head.version)) { "笔记版本不一致" }
            }
            core.clearHistory()
            return core
        } catch (error: Throwable) {
            core.close()
            throw error
        }
    }

    private fun Writer.head(at: Long, version: ByteArray, pending: Boolean) =
        Head(id, at, docId, peerId.toLong(), nextCounter, pending, version)

    private fun compact(size: Int) = position + 1 - checkpointPosition >= 128 || logBytes + size >= 2L * 1024 * 1024

    /** Freeze one edit before attempting I/O. Retrying never runs the core command twice. */
    fun prepare(core: NoteSession, visiblePages: Int? = null): (() -> Unit)? {
        val next = core.version()
        if (versionsEqual(next, version)) return null
        val at = position + 1
        val writer = core.writerState()
        val delta = if (compact(0)) null else core.updatesSince(version).takeUnless { compact(it.size) }
        val payload = Payload.of(delta ?: core.snapshot())
        return { commit(at, writer, next, visiblePages, payload, delta == null, remote = false) }
    }

    private fun commit(at: Long, writer: Writer, next: ByteArray, pages: Int?, payload: Payload,
                       checkpoint: Boolean, remote: Boolean) {
        db.runInTransaction {
            val previous = checkNotNull(journal.head(id))
            check(previous.position == at - 1) { "笔记版本已变化" }
            val head = writer.head(at, next, !remote || previous.pendingSync)
            if (checkpoint) {
                check(journal.replaceCheckpoint(Checkpoint(id, at, next, payload)) == 1)
                journal.prune(id, at)
            } else journal.append(UpdateRecord(id, at, payload))
            if (head.docId == id) {
                if (pages != null) journal.updateStats(id, System.currentTimeMillis(), pages)
                else journal.touch(id, System.currentTimeMillis())
            }
            check(journal.advance(head) == 1) { "本地写入者记录缺失" }
        }
        if (checkpoint) {
            checkpointPosition = at
            logBytes = 0
        } else logBytes += payload.length
        position = at
        version = next
    }

    // The core holds the candidate until the host transaction succeeds. Keep
    // SQLite errors on this side of the UniFFI callback for the retry UI.
    fun receive(update: ByteArray, core: NoteSession): Boolean {
        val before = position
        var failure: Exception? = null
        try {
            core.mergeRemote(update, asset?.hash, compact(update.size), object : RemoteCommit {
                override fun save(version: ByteArray, writer: Writer, pages: UInt, snapshot: ByteArray?): Boolean = try {
                    commit(before + 1, writer, version, pages.toInt(), Payload.of(snapshot ?: update),
                        checkpoint = snapshot != null, remote = true)
                    true
                } catch (e: Exception) {
                    failure = e
                    false
                }
            })
        } catch (e: CoreException) {
            throw failure ?: e
        }
        return position != before
    }
}
