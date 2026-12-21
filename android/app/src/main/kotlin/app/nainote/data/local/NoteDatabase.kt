package app.nainote.data.local

import android.content.Context
import androidx.room.*
import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase
import app.nainote.core.NoteSession
import app.nainote.core.Writer
import java.security.MessageDigest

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
                    val peerId: Long, val nextCounter: Int, val pendingSync: Boolean) {
    fun writer() = Writer(docId, peerId.toULong(), nextCounter)
}

@Entity(tableName = "assets")
internal data class PdfAsset(@PrimaryKey val hash: String, val fileName: String, val length: Long, val pageCount: Int)

@Entity(tableName = "note_stats")
internal data class NoteStats(@PrimaryKey val docId: String, val modified: Long, val pages: Int, val pdf: Boolean)

// An imported note references one immutable PDF. Blank notes have no reference.
@Entity(tableName = "asset_refs")
internal class PdfRef(@PrimaryKey val replica: String, val hash: String)

internal class SnapshotChunk(@Embedded val checkpoint: Checkpoint, val actualSize: Int)

@Dao
internal interface Journal {
    // Read large PDF snapshots in slices smaller than Android's SQLite CursorWindow.
    @Query("SELECT replica, position, version, length, digest, length(bytes) AS actualSize, substr(bytes, 1, 1048576) AS bytes FROM checkpoints WHERE replica = :id")
    fun firstChunk(id: String): SnapshotChunk?
    @Query("SELECT substr(bytes, :offset, 1048576) FROM checkpoints WHERE replica = :id")
    fun chunk(id: String, offset: Int): ByteArray
    @Query("SELECT * FROM writers WHERE replica = :id") fun head(id: String): Head?
    @Query("SELECT * FROM updates WHERE replica = :id ORDER BY position") fun updates(id: String): List<UpdateRecord>
    @Query("SELECT assets.* FROM assets JOIN asset_refs USING(hash) WHERE replica = :id") fun asset(id: String): PdfAsset?

    @Query("SELECT * FROM note_stats ORDER BY modified DESC, docId DESC") fun stats(): List<NoteStats>
    @Query("UPDATE note_stats SET modified = :time WHERE docId = :id") fun touch(id: String, time: Long): Int
    @Insert fun insert(stats: NoteStats)
    @Upsert fun saveDirectory(checkpoint: Checkpoint, head: Head)
    @Insert fun create(checkpoint: Checkpoint, head: Head)
    @Insert fun reference(ref: PdfRef)
    @Insert(onConflict = OnConflictStrategy.IGNORE) fun register(asset: PdfAsset)
    @Insert fun append(record: UpdateRecord)
    @Update fun advance(head: Head): Int
}

@Database(entities = [Checkpoint::class, UpdateRecord::class, Head::class, PdfAsset::class, PdfRef::class, NoteStats::class],
    version = 2, exportSchema = false)
internal abstract class NoteDatabase : RoomDatabase() {
    abstract fun journal(): Journal

    companion object {
        private val library = object : Migration(1, 2) {
            override fun migrate(db: SupportSQLiteDatabase) {
                db.execSQL("""CREATE TABLE note_stats (docId TEXT NOT NULL PRIMARY KEY,
                    modified INTEGER NOT NULL, pages INTEGER NOT NULL, pdf INTEGER NOT NULL)""")
            }
        }
        fun open(context: Context, name: String) = Room.databaseBuilder(context, NoteDatabase::class.java, name)
            .addMigrations(library).build()
    }
}

internal fun Journal.checkpoint(id: String): Checkpoint? {
    val first = firstChunk(id) ?: return null
    val record = first.checkpoint
    val payload = record.snapshot
    check(payload.length == first.actualSize) { "本地快照长度不符" }
    if (payload.bytes.size == payload.length) return record
    val bytes = payload.bytes.copyOf(payload.length)
    var offset = payload.bytes.size
    while (offset < bytes.size) {
        val next = chunk(id, offset + 1)
        check(next.isNotEmpty()) { "本地快照不完整" }
        next.copyInto(bytes, offset)
        offset += next.size
    }
    return Checkpoint(id, record.position, record.version, Payload(bytes, bytes.size, payload.digest))
}

/** Used only by the serial worker holding the replica's write lock. */
internal class LocalNote(private val db: NoteDatabase, private val id: String, private val asset: PdfAsset?) {
    private val journal = db.journal()
    private var position = 0L
    private lateinit var version: ByteArray

    fun create(core: NoteSession, stats: NoteStats? = null) {
        version = core.version()
        val initial = Checkpoint(id, 0, version, Payload.of(core.snapshot()))
        val first = core.writerState().head(0)
        db.runInTransaction {
            if (asset != null) {
                journal.register(asset)
                journal.reference(PdfRef(id, asset.hash))
            }
            journal.create(initial, first)
            if (stats != null) journal.insert(stats)
        }
    }

    fun open(initialize: NoteSession.() -> Unit): NoteSession {
        val checkpoint = journal.checkpoint(id)
        val head = journal.head(id)
        val updates = journal.updates(id)
        val pdf = journal.asset(id)
        val core = if (checkpoint == null) {
            check(head == null && updates.isEmpty() && pdf == null) { "本地快照缺失" }
            NoteSession()
        } else {
            check(head != null && pdf == asset) { "本地笔记记录不完整" }
            position = checkpoint.position
            val snapshot = checkpoint.snapshot.read()
            val deltas = updates.map {
                position++
                check(it.position == position) { "本地更新日志不连续" }
                it.delta.read()
            }
            check(position == head.position) { "本地更新日志缺失" }
            NoteSession.recover(snapshot, deltas, head.writer())
        }
        try {
            if (checkpoint == null) {
                core.initialize()
                create(core)
            } else {
                check(core.writerState() == checkNotNull(head).writer()) { "本地写入历史不一致" }
                version = core.version()
                if (updates.isEmpty()) check(version.contentEquals(checkpoint.version)) { "快照版本不一致" }
            }
            core.clearHistory()
            return core
        } catch (error: Throwable) {
            core.close()
            throw error
        }
    }

    private fun Writer.head(at: Long) = Head(id, at, docId, peerId.toLong(), nextCounter, true)

    /** Freeze one edit before attempting I/O. Retrying never runs the core command twice. */
    fun prepare(core: NoteSession): (() -> Unit)? {
        val next = core.version()
        if (next.contentEquals(version)) return null
        val update = UpdateRecord(id, position + 1, Payload.of(core.updatesSince(version)))
        val head = core.writerState().head(update.position)
        return {
            db.runInTransaction {
                journal.append(update)
                if (head.docId == id) journal.touch(id, System.currentTimeMillis())
                check(journal.advance(head) == 1) { "本地写入者记录缺失" }
            }
            position = update.position
            version = next
        }
    }
}
