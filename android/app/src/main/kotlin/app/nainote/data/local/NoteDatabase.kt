package app.nainote.data.local

import android.content.Context
import androidx.room.*
import kotlinx.coroutines.sync.Mutex
import app.nainote.core.NoteSession
import app.nainote.core.Writer
import app.nainote.core.RemoteCommit
import app.nainote.core.CoreException
import app.nainote.core.versionsEqual
import app.nainote.data.pdf.MAX_PDF_BYTES
import app.nainote.data.pdf.pdfDigest
import java.security.MessageDigest
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import java.nio.file.StandardCopyOption.REPLACE_EXISTING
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
                    val version: ByteArray? = null,
                    @ColumnInfo(defaultValue = "0") val assetsIndexed: Boolean = true) {
    fun writer() = Writer(docId, peerId.toULong(), nextCounter)
}

// Only confirmed creators and downloaded bodies have this marker. Edits never remove it.
@Entity(tableName = "initialized")
internal class Initialized(@PrimaryKey val replica: String)

@Entity(tableName = "assets")
internal data class PdfAsset(@PrimaryKey val hash: String, val length: Long, val pageCount: Int)

@Entity(tableName = "recovery")
internal data class Recovery(@PrimaryKey val docId: String, val title: String, val keep: Boolean)

@Entity(tableName = "note_stats")
internal data class NoteStats(@PrimaryKey val docId: String, val modified: Long, val pages: Int, val pdf: Boolean)

@Entity(tableName = "asset_refs", primaryKeys = ["replica", "hash"])
internal class AssetRef(val replica: String, val hash: String, val course: Boolean, @ColumnInfo(defaultValue = "0") val required: Boolean)

@Entity(tableName = "asset_uploads")
internal class AssetUpload(@PrimaryKey val hash: String, val confirmed: Boolean = false, val uploadId: String? = null)

internal fun cleanExportParts(root: File, job: String? = null) {
    val now = System.currentTimeMillis()
    for (file in File(root, "exports").listFiles().orEmpty()) {
        if (!file.name.endsWith(".part")) continue
        val expiry = file.name.substringAfter('_').substringBefore('_').toLongOrNull()
        if (expiry == null || expiry <= now || file.name.substringBefore('_') == job) file.delete()
    }
}

// Until acceptance id is the request ID. Acceptance replaces the whole row, including the key.
@Entity(tableName = "exports")
internal class ExportRecord(@PrimaryKey val id: String, val docId: String, val title: String,
                          val format: String, val sentAt: Long, val version: ByteArray? = null) {
    fun replayable(now: Long = System.currentTimeMillis()) = version != null && now - sentAt in 0L until 30L * 86400000
}

internal class SnapshotChunk(@Embedded val checkpoint: Checkpoint, val actualSize: Int)

@Dao
internal interface Journal {
    @Query("SELECT * FROM exports ORDER BY sentAt DESC") fun exports(): List<ExportRecord>
    @Query("DELETE FROM exports WHERE id = :id") fun removeExport(id: String): Int
    @Insert fun insertExport(record: ExportRecord)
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
    @Query("SELECT assets.* FROM assets JOIN asset_refs USING(hash) WHERE replica = :id AND course = 1") fun asset(id: String): PdfAsset?

    @Query("SELECT * FROM recovery") fun recoveries(): List<Recovery>
    @Query("SELECT * FROM recovery WHERE docId = :id") fun recovery(id: String): Recovery?
    @Upsert fun markRecovery(row: Recovery)
    @Query("DELETE FROM recovery WHERE docId = :id AND keep = :retained") fun removeRecovery(id: String, retained: Boolean): Int
    @Query("DELETE FROM initialized WHERE replica = :id") fun removeInitialized(id: String)
    @Query("DELETE FROM writers WHERE replica = :id") fun removeWriter(id: String)
    @Query("DELETE FROM checkpoints WHERE replica = :id") fun removeCheckpoint(id: String)
    @Query("DELETE FROM note_stats WHERE docId = :id") fun removeStats(id: String)
    @Query("SELECT * FROM note_stats ORDER BY modified DESC, docId DESC") fun stats(): List<NoteStats>
    @Query("SELECT * FROM note_stats WHERE docId = :id") fun stat(id: String): NoteStats?
    @Query("UPDATE note_stats SET modified = :time WHERE docId = :id") fun touch(id: String, time: Long): Int
    @Query("UPDATE note_stats SET modified = :time, pages = :pages WHERE docId = :id") fun updateStats(id: String, time: Long, pages: Int): Int
    @Insert(onConflict = OnConflictStrategy.IGNORE) fun confirm(row: Initialized)
    @Query("SELECT EXISTS(SELECT 1 FROM initialized WHERE replica = :id)") fun initialized(id: String): Boolean
    @Query("UPDATE writers SET version = :version, assetsIndexed = 1 WHERE replica = :id AND position = :position")
    fun indexRecovered(id: String, position: Long, version: ByteArray)
    @Query("UPDATE writers SET pendingSync = 0 WHERE replica = :id AND position = :position")
    fun acknowledge(id: String, position: Long)
    @Insert fun insert(stats: NoteStats)
    @Upsert fun saveDirectory(checkpoint: Checkpoint, head: Head)
    @Insert fun create(checkpoint: Checkpoint, head: Head)
    @Query("DELETE FROM asset_refs WHERE replica = :id") fun clearRefs(id: String)
    @Insert fun reference(refs: List<AssetRef>)
    @Insert(onConflict = OnConflictStrategy.IGNORE) fun track(rows: List<AssetUpload>)
    @Query("SELECT hash FROM asset_refs LEFT JOIN asset_uploads USING(hash) WHERE replica = :id AND coalesce(confirmed, 0) = 0")
    fun unconfirmed(id: String): List<String>
    @Query("SELECT hash FROM asset_refs WHERE replica=:id AND required=1 AND replica NOT IN (SELECT docId FROM recovery)") fun required(id: String): List<String>
    @Query("SELECT asset_uploads.* FROM asset_refs JOIN asset_uploads USING(hash) WHERE replica=:id AND hash=:hash AND required=1 AND replica NOT IN (SELECT docId FROM recovery)")
    fun transfer(id: String, hash: String): AssetUpload?
    @Query("SELECT replica FROM asset_refs WHERE hash=:hash AND required=1 AND replica NOT IN (SELECT docId FROM recovery) ORDER BY replica=:active DESC LIMIT 1")
    fun requiredBy(hash: String, active: String?): String?
    @Query("SELECT replica FROM writers WHERE assetsIndexed=0 AND replica IN (SELECT docId FROM note_stats)")
    fun unindexedNotes(): List<String>
    @Query("""SELECT r.hash FROM asset_refs r JOIN asset_uploads u USING(hash) JOIN writers w USING(replica)
        WHERE r.replica=:id AND r.required=1 AND u.confirmed=1 AND u.uploadId IS NULL AND w.pendingSync=0
        AND r.hash NOT IN (SELECT hash FROM asset_refs WHERE replica<>:id)""")
    fun cacheCandidates(id: String): List<String>
    @Update fun trackUpload(state: AssetUpload)
    @Insert(onConflict = OnConflictStrategy.IGNORE) fun register(asset: PdfAsset)
    @Query("UPDATE assets SET length = :length, pageCount = :pages WHERE hash = :hash AND length = 0")
    fun completeAsset(hash: String, length: Long, pages: Int)
    @Insert fun append(record: UpdateRecord)
    @Update fun advance(head: Head): Int
}

@Database(entities = [Checkpoint::class, UpdateRecord::class, Head::class, PdfAsset::class, AssetRef::class, AssetUpload::class, NoteStats::class, Initialized::class, Recovery::class, ExportRecord::class],
    version = 6, exportSchema = false)
internal abstract class NoteDatabase : RoomDatabase() {
    // Serialize network exchanges across all handles of this account, without blocking local edits.
    val syncMutex = Mutex()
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
        private val writerMigration = object : androidx.room.migration.Migration(2, 3) {
            override fun migrate(db: androidx.sqlite.db.SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE writers ADD COLUMN version BLOB")
            }
        }
        private val assetMigration = object : androidx.room.migration.Migration(3, 5) {
            override fun migrate(db: androidx.sqlite.db.SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE asset_refs RENAME TO course_refs")
                db.execSQL("CREATE TABLE asset_refs (replica TEXT NOT NULL, hash TEXT NOT NULL, course INTEGER NOT NULL, required INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(replica,hash))")
                db.execSQL("INSERT INTO asset_refs SELECT replica,hash,1,0 FROM course_refs")
                db.execSQL("DROP TABLE course_refs")
                db.execSQL("CREATE TABLE asset_uploads (hash TEXT NOT NULL PRIMARY KEY, confirmed INTEGER NOT NULL, uploadId TEXT)")
                db.execSQL("INSERT INTO asset_uploads SELECT hash,0,NULL FROM assets")
                db.execSQL("ALTER TABLE writers ADD COLUMN assetsIndexed INTEGER NOT NULL DEFAULT 0")
            }
        }
        private val visibilityMigration = object : androidx.room.migration.Migration(4, 5) {
            override fun migrate(db: androidx.sqlite.db.SupportSQLiteDatabase) {
                db.execSQL("ALTER TABLE asset_refs ADD COLUMN required INTEGER NOT NULL DEFAULT 0")
                db.execSQL("UPDATE writers SET assetsIndexed=0 WHERE replica IN (SELECT docId FROM note_stats)")
            }
        }
        private val recoveryAndExportMigration = object : androidx.room.migration.Migration(5, 6) {
            override fun migrate(db: androidx.sqlite.db.SupportSQLiteDatabase) {
                db.execSQL("CREATE TABLE recovery (docId TEXT NOT NULL PRIMARY KEY, title TEXT NOT NULL, keep INTEGER NOT NULL)")
                db.execSQL("CREATE TABLE exports (id TEXT NOT NULL PRIMARY KEY, docId TEXT NOT NULL, title TEXT NOT NULL, format TEXT NOT NULL, sentAt INTEGER NOT NULL, version BLOB)")
            }
        }
        private val instances = mutableMapOf<String, NoteDatabase>()

        // Activity recreation, the debug reader and the local library can overlap while a writer drains.
        fun acquire(context: Context, name: String, root: java.io.File = context.filesDir) = synchronized(instances) {
            val path = context.getDatabasePath(name).path
            val db = instances.getOrPut(path) {
                check(root.isDirectory || root.mkdirs()) { "无法创建工作区目录" }
                Room.databaseBuilder(context.applicationContext, NoteDatabase::class.java, name)
                    .addMigrations(syncMigration, writerMigration, assetMigration, visibilityMigration, recoveryAndExportMigration)
                    .addCallback(object : RoomDatabase.Callback() {
                        override fun onOpen(db: androidx.sqlite.db.SupportSQLiteDatabase) {
                            cleanExportParts(root)
                            val unused = db.query("""SELECT hash FROM asset_uploads WHERE hash NOT IN (SELECT hash FROM asset_refs)
                                AND NOT EXISTS (SELECT 1 FROM writers JOIN note_stats ON replica=note_stats.docId WHERE assetsIndexed=0)""").use { rows ->
                                buildList { while (rows.moveToNext()) add(rows.getString(0)) }
                            }
                            if (unused.isEmpty()) return
                            val part = Regex("""[0-9a-f]{64}\.[0-9]+\.part""")
                            val parts = root.listFiles { _, name -> part.matches(name) }
                                ?.groupBy { it.name.substringBefore('.') } ?: return
                            for (hash in unused) {
                                if (!hash.matches(Regex("[0-9a-f]{64}"))) continue
                                val files = listOf(File(root, "$hash.pdf"), File(root, hash)) + parts[hash].orEmpty()
                                if (files.all { !it.exists() || it.delete() })
                                    db.execSQL("DELETE FROM asset_uploads WHERE hash=?", arrayOf(hash))
                            }
                        }
                    }).build().apply {
                        files = root
                        // Finish onOpen cleanup before an import or copy can publish files.
                        openHelper.writableDatabase
                    }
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
    private var indexedRevision = 0uL

    private fun indexAssets(hashes: Map<String, Boolean>) {
        journal.clearRefs(id)
        val refs = hashes.map { (key, required) -> AssetRef(id, key, key == asset?.hash, required) }
        journal.reference(refs)
        journal.track(hashes.keys.map { AssetUpload(it) })
    }

    private fun migrateLayouts(docId: String) {
        val old = File(files, "layouts/$docId").toPath()
        if (Files.notExists(old)) return
        // An unreadable directory must not be recorded as an empty, completed migration.
        Files.newDirectoryStream(old, "*.pdf").use { entries ->
            for (path in entries) {
                val hash = path.toFile().nameWithoutExtension
                if (!hash.matches(Regex("[0-9a-f]{64}")) || Files.size(path) !in 1L..MAX_PDF_BYTES) continue
                if (Files.newInputStream(path).use { pdfDigest(it) } == hash) {
                    journal.track(listOf(AssetUpload(hash)))
                    Files.move(path, files.toPath().resolve(path.fileName), ATOMIC_MOVE, REPLACE_EXISTING)
                }
            }
        }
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
            }
            indexAssets(core.assetReferences())
            journal.create(initial, first)
            if (stats != null) journal.insert(stats)
        }
        indexedRevision = core.assetRevision()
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
                if (head.version != null) check(versionsEqual(version, head.version)) { "笔记版本不一致" }
                if (!head.assetsIndexed || head.version == null) {
                    synchronized(db) {
                        val refs = core.assetReferences()
                        migrateLayouts(head.docId)
                        db.runInTransaction {
                            if (journal.head(id)?.position == position) {
                                indexAssets(refs)
                                journal.indexRecovered(id, position, version)
                            }
                        }
                    }
                }
            }
            indexedRevision = core.assetRevision()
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
        val revision = core.assetRevision()
        val assets = if (revision != indexedRevision) core.assetReferences() else null
        return {
            commit(at, writer, next, visiblePages, payload, delta == null, remote = false, assets)
            indexedRevision = revision
        }
    }

    private fun commit(at: Long, writer: Writer, next: ByteArray, pages: Int?, payload: Payload,
                       checkpoint: Boolean, remote: Boolean, assets: Map<String, Boolean>?) {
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
            if (assets != null) indexAssets(assets)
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
                override fun save(version: ByteArray, writer: Writer, pages: UInt, snapshot: ByteArray?, assets: Map<String, Boolean>): Boolean = try {
                    commit(before + 1, writer, version, pages.toInt(), Payload.of(snapshot ?: update),
                        checkpoint = snapshot != null, remote = true, assets)
                    true
                } catch (e: Exception) {
                    failure = e
                    false
                }
            })
        } catch (e: CoreException) {
            throw failure ?: e
        }
        if (position != before) indexedRevision = core.assetRevision()
        return position != before
    }
}
