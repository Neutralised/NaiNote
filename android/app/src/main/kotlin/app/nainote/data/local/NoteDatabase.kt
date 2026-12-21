package app.nainote.data.local

import android.content.Context
import androidx.room.*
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
internal class PdfAsset(@PrimaryKey val hash: String, val fileName: String, val length: Long, val pageCount: Int)

// The preview has exactly one immutable PDF per note.
@Entity(tableName = "asset_refs")
internal class PdfRef(@PrimaryKey val replica: String, val hash: String)

@Dao
internal interface Journal {
    @Query("SELECT * FROM checkpoints WHERE replica = :id") fun checkpoint(id: String): Checkpoint?
    @Query("SELECT * FROM writers WHERE replica = :id") fun head(id: String): Head?
    @Query("SELECT * FROM updates WHERE replica = :id ORDER BY position") fun updates(id: String): List<UpdateRecord>
    @Query("SELECT assets.* FROM assets JOIN asset_refs USING(hash) WHERE replica = :id") fun asset(id: String): PdfAsset?

    @Insert fun create(checkpoint: Checkpoint, head: Head, ref: PdfRef)
    @Insert(onConflict = OnConflictStrategy.IGNORE) fun register(asset: PdfAsset)
    @Insert fun append(record: UpdateRecord)
    @Update fun advance(head: Head): Int
}

@Database(entities = [Checkpoint::class, UpdateRecord::class, Head::class, PdfAsset::class, PdfRef::class],
    version = 1, exportSchema = false)
internal abstract class NoteDatabase : RoomDatabase() {
    abstract fun journal(): Journal

    companion object {
        fun open(context: Context, name: String) = Room.databaseBuilder(context, NoteDatabase::class.java, name).build()
    }
}

/** Used only by the serial worker holding the replica's write lock. */
internal class LocalNote(private val db: NoteDatabase, private val id: String, private val asset: PdfAsset) {
    private val journal = db.journal()
    private var position = 0L
    private lateinit var version: ByteArray

    fun open(initialize: NoteSession.() -> Unit): NoteSession {
        val checkpoint = journal.checkpoint(id)
        val head = journal.head(id)
        val updates = journal.updates(id)
        val pdf = journal.asset(id)
        val core = if (checkpoint == null) {
            check(head == null && updates.isEmpty() && pdf == null) { "本地快照缺失" }
            NoteSession()
        } else {
            check(head != null && pdf?.hash == asset.hash && pdf.length == asset.length &&
                pdf.fileName == asset.fileName && pdf.pageCount == asset.pageCount) { "本地笔记记录不完整" }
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
                version = core.version()
                val initial = Checkpoint(id, position, version, Payload.of(core.snapshot()))
                val first = core.writerState().head(position)
                db.runInTransaction {
                    journal.register(asset)
                    journal.create(initial, first, PdfRef(id, asset.hash))
                }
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
                check(journal.advance(head) == 1) { "本地写入者记录缺失" }
            }
            position = update.position
            version = next
        }
    }
}
