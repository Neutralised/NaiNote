import {
  openDB,
  type DBSchema,
  type StoreNames,
  type IDBPTransaction,
  type IDBPDatabase,
} from 'idb'
import { progress, type ExportRecord, type Exports } from './exports'
import { clearAssets, syncAssets, hash, partRange, withIdleNote, download as downloadFile } from './assets'
import { MAX_PDF_BYTES } from './pdf'
import init, {
  inspect_image,
  Session,
  directory,
  change_directory,
  merge_directory,
  directory_updates,
  directory_version,
  purge_preview,
  note_version,
  covers,
} from '../pkg/note_client'
import {
  catalog,
  validId,
  type Client,
  type DirectoryItem,
  type EraseBatch,
  type Header,
  type Events,
  type InkDelta,
  type PurgePreview,
  type View,
  type EditResult,
} from './types'
import { DocPurged, replicas } from './replicas'
import type { Account, Choice, Grant, Renewal, Workspace } from './account'

async function auth(action: string, body: object, signal?: AbortSignal) {
  const timeout = AbortSignal.timeout(15000)
  const request = new Request(`/api/v1/auth/${action}`, {
    method: 'POST',
    credentials: 'same-origin',
    redirect: 'error',
    cache: 'no-store',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
  })
  try {
    const response = await fetch(request)
    return { status: response.status, ok: response.ok, text: await response.text() }
  } catch (e) {
    if (signal?.aborted) throw e
    if (e instanceof TypeError || timeout.aborted) return undefined
    throw e
  }
}
function grant(text: string): Grant {
  let data
  try {
    data = JSON.parse(text)
  } catch {
    throw Error('账号服务返回的会话无效')
  }
  const { userId, expiresAt, accessToken } = data ?? {}
  if (
    typeof userId !== 'string' ||
    !validId(userId) ||
    !Number.isSafeInteger(expiresAt) ||
    typeof accessToken !== 'string' ||
    !accessToken.trim()
  )
    throw Error('账号服务返回的会话无效')
  return { userId, expiresAt, accessToken }
}
export async function renew(_instance: string, signal: AbortSignal): Promise<Renewal> {
  const response = await auth('refresh', {}, signal)
  if (!response || response.status >= 500 || [408, 429].includes(response.status))
    return { status: 'offline' }
  if (response.status === 401) return { status: 'expired' }
  if (!response.ok) throw Error('账号服务拒绝了请求')
  return { status: 'granted', grant: grant(response.text) }
}
export async function enter(choice: Choice, previous?: Workspace): Promise<Workspace> {
  const instance = crypto.randomUUID()
  if (choice.action === 'open') return { instance, profile: choice.profile }
  // Serialize cookie-changing operations across tabs. A refresh never sets a cookie.
  return navigator.locks.request('nainote:auth', async () => {
    if (choice.action === 'logout') {
      const response = await auth('logout', { expectedUserId: previous!.profile!.userId })
      const confirmed = response?.ok || response?.status === 401
      return { instance, warning: confirmed ? undefined : '已在本机退出，未能撤销服务器会话' }
    }
    const { action, email, password } = choice
    const response = await auth(action, {
      email,
      password,
      credentialDelivery: 'cookie',
      deviceName: 'Web',
    })
    if (!response) throw Error('无法连接账号服务，请检查网络后重试')
    if (response.status === 400) throw Error('请检查邮箱和密码格式')
    if (response.status === 401) throw Error('邮箱或密码错误')
    if (response.status === 408) throw Error('请求超时，请稍后重试')
    if (response.status === 409) throw Error('该邮箱已注册，请直接登录')
    if (response.status === 429) throw Error('请求过于频繁，请稍后重试')
    if (response.status >= 500) throw Error('账号服务暂不可用，请稍后重试')
    if (!response.ok) throw Error('账号服务拒绝了请求，请检查配置或稍后重试')
    const result = grant(response.text)
    return { instance, profile: { userId: result.userId, email }, grant: result }
  })
}

const COMPACT_EDITS = 128
const COMPACT_BYTES = 2 * 1024 * 1024

export interface Local extends DBSchema {
  exports: { key: string; value: ExportRecord }
  workspace: { key: string; value: { data: Uint8Array; pending: boolean } }
  notes: {
    key: string
    value: Header & { pending: boolean; initialized?: boolean }
  }
  recovery: { key: string; value: { title: string; keep: boolean } }
  records: {
    key: [string, number]
    value: { bytes: Uint8Array<ArrayBuffer>; length: number; sha: string }
  }
  assets: { key: string; value: File }
  asset_refs: { key: string; value: { all: string[]; required: string[] }; indexes: { required: string } }
  asset_parts: { key: [string, number]; value: { total: number; bytes: Blob } }
  asset_uploads: {
    key: string
    value: { confirmed: boolean; uploadId?: string }
  }
}

function openStore(name: string) {
  const opened = Promise.withResolvers<IDBPDatabase<Local>>()
  let blocked = false
  openDB<Local>(name, 4, {
    blocked() {
      blocked = true
      opened.reject(Error('请保存并关闭其他旧版 NaiNote 标签页，再刷新此页完成本地存储升级'))
    },
    upgrade(d, old) {
      d.createObjectStore('recovery')
      d.createObjectStore('exports')
      if (old >= 3) return
      if (!old) {
        d.createObjectStore('workspace')
        d.createObjectStore('notes')
        d.createObjectStore('records')
        d.createObjectStore('assets')
      }
      if (old === 2) d.deleteObjectStore('asset_refs')
      else d.createObjectStore('asset_uploads')
      d.createObjectStore('asset_refs').createIndex('required', 'required', { multiEntry: true })
      d.createObjectStore('asset_parts')
    },
  }).then((db) => {
    // IndexedDB cannot cancel an upgrade request after the blocked event.
    if (blocked) db.close()
    else opened.resolve(db)
  }, opened.reject)
  return opened.promise
}

async function indexAssets(
  tx: IDBPTransaction<Local, StoreNames<Local>[], 'readwrite'>,
  id: string,
  note: Session,
) {
  const refs = note.referenced_assets()
  const required = note.required_assets()
  const uploads = tx.objectStore('asset_uploads')
  await Promise.all([
    tx.objectStore('asset_refs').put({ all: refs, required }, id),
    ...refs.map(async (key) => {
      if ((await uploads.getKey(key)) === undefined) await uploads.add({ confirmed: false }, key)
    }),
  ])
}

// The file store determines presence. A note acknowledgement never confirms a file.
async function pendingAssets(
  tx: IDBPTransaction<Local, StoreNames<Local>[], 'readonly' | 'readwrite'>,
  id: string,
) {
  const refs = (await tx.objectStore('asset_refs').get(id))?.all
  if (!refs) throw Error('原件引用尚未建立')
  const pending = await Promise.all(
    refs.map(
      async (key) =>
        !(await tx.objectStore('asset_uploads').get(key))?.confirmed &&
        (await tx.objectStore('assets').getKey(key)) !== undefined,
    ),
  )
  return refs.filter((_, i) => pending[i])
}

function items(data: Uint8Array): DirectoryItem[] {
  return JSON.parse(directory(data))
}
async function list(db: IDBPDatabase<Local>) {
  const tx = db.transaction(['notes', 'workspace', 'recovery'])
  const [headers, row, ids, copies] = await Promise.all([
    tx.objectStore('notes').getAll(),
    tx.objectStore('workspace').get('local'),
    tx.objectStore('recovery').getAllKeys(),
    tx.objectStore('recovery').getAll(),
  ])
  if (!row?.data.length && headers.length) throw Error('工作区快照缺失')
  const directory = items(row?.data ?? new Uint8Array())
  const removed = new Set(ids)
  const visible = directory.filter((n) => !removed.has(n.id))
  const retained = copies.flatMap(({ title, keep }, i) =>
    keep ? [{ id: ids[i], title, parent: null, trashed: true, folder: false, recovery: true }] : [],
  )
  return catalog(headers, [...visible, ...retained])
}
export async function connect(account: Account, events: Events): Promise<Client> {
  if (!navigator.locks || !crypto.subtle) throw Error('请通过 HTTPS 或 localhost 使用本地笔记')
  const { signal } = account.lifetime
  await init()
  signal.throwIfAborted()
  const name = account.profile ? `nainote:user:${account.profile.userId}` : 'nainote:local'
  const db = await openStore(name)
  if (signal.aborted) {
    db.close()
    signal.throwIfAborted()
  }
  const exportParts = (jobId: string) => {
    const prefix = `export:${jobId}:`
    return IDBKeyRange.bound([prefix], [prefix + '\uffff'])
  }
  // Only the first tab can collect superseded layouts. Other tabs may still
  // have an undo stack or an import that has not committed its references.
  const lifetime = `${name}:assets`
  await navigator.locks.request(lifetime, { ifAvailable: true }, async (lock) => {
    if (!lock) return
    const tx = db.transaction(['notes', 'asset_refs', 'asset_uploads', 'assets', 'asset_parts'], 'readwrite')
    const parts = tx.objectStore('asset_parts')
    let cursor = await parts.openKeyCursor(IDBKeyRange.bound(['export:'], ['export;']))
    while (cursor) {
      const expiry = Number(cursor.key[0].split(':')[2])
      if (!(expiry > Date.now())) await parts.delete(cursor.key)
      cursor = await cursor.continue()
    }
    const refs = tx.objectStore('asset_refs')
    if ((await refs.count()) !== (await tx.objectStore('notes').count())) return
    const retained = new Set((await refs.getAll()).flatMap((row) => row.all))
    const uploads = tx.objectStore('asset_uploads')
    for (const key of await uploads.getAllKeys()) {
      if (retained.has(key)) continue
      await tx.objectStore('assets').delete(key)
      await tx.objectStore('asset_parts').delete(partRange(key))
      await uploads.delete(key)
    }
    await tx.done
  })
  const acquired = Promise.withResolvers<void>()
  void navigator.locks.request(lifetime, { mode: 'shared', signal }, () => {
    signal.throwIfAborted()
    acquired.resolve()
    return new Promise<void>((resolve) => signal.addEventListener('abort', () => resolve(), { once: true }))
  }).catch(acquired.reject)
  await acquired.promise.catch((error) => {
    db.close()
    throw error
  })
  const channel = new BroadcastChannel(name)
  let active: Session | undefined,
    id = '',
    release: (() => void) | undefined,
    pending: File | undefined,
    unsaved = false,
    indexedRevision = 0n,
    logBytes = 0
  function unlock() {
    release?.()
    release = undefined
  }
  // Opening waits for a short background commit, never another editor or HTTP.
  // Release this lock as soon as the long-lived writer has been claimed.
  async function withCommit<T>(key: string, work: () => Promise<T>) {
    return await navigator.locks.request(name + ':commit:' + key, { signal }, work)
  }
  // Keep the read lease when another tab takes over editing.
  let endReading: (() => void) | undefined
  async function lock(key: string) {
    if (!endReading && account.profile) {
      const acquired = Promise.withResolvers<void>()
      void navigator.locks.request(`${name}:reading:${key}`, { mode: 'shared', signal }, () => {
        const hold = Promise.withResolvers<void>()
        endReading = hold.resolve
        acquired.resolve()
        return hold.promise
      }).catch(acquired.reject)
      await acquired.promise
    }
    return withCommit(key, () => {
      const acquired = Promise.withResolvers<void>()
      void navigator.locks
        .request(name + ':' + key, { ifAvailable: true }, async (token) => {
          if (signal.aborted) return acquired.reject(signal.reason)
          if (!token) return acquired.resolve()
          const hold = Promise.withResolvers<void>()
          release = hold.resolve
          acquired.resolve()
          await hold.promise
        })
        .catch(acquired.reject)
      return acquired.promise
    })
  }
  channel.onmessage = ({ data }) => {
    if (data.type === 'take' && data.id === id && release && !unsaved && events.canYield()) {
      unlock()
      events.readOnly()
    } else if (data.type === 'restored') events.restored(data.hash)
    else if (data.type === 'changed' && (!release || id !== data.id)) events.refresh()
  }
  function releaseSession() {
    endReading?.()
    endReading = undefined
    unlock()
    active?.free()
    active = undefined
    id = ''
  }
  function close() {
    if (unsaved) throw Error('请先重试保存')
    releaseSession()
  }
  signal.addEventListener(
    'abort',
    () => {
      channel.close()
      db.close()
      releaseSession()
    },
    { once: true },
  )
  // Read the writer and the entire log in one consistent IndexedDB transaction.
  async function recover(store: IDBPDatabase<Local>, key: string) {
    const tx = store.transaction(['notes', 'records', 'asset_refs'])
    const range = IDBKeyRange.bound([key, 0], [key, Number.MAX_SAFE_INTEGER])
    const [entry, records, keys, indexed] = await Promise.all([
      tx.objectStore('notes').get(key),
      tx.objectStore('records').getAll(range),
      tx.objectStore('records').getAllKeys(range),
      tx.objectStore('asset_refs').getKey(key),
    ])
    if (!entry || entry.id !== key) throw Error('笔记不存在')
    if (keys.some(([, position], i) => position !== i)) throw Error('本地日志不连续')
    for (const row of records)
      if (row.bytes.length !== row.length || (await hash(row.bytes.buffer)) !== row.sha)
        throw Error('笔记校验失败，已保留本机数据')
    signal.throwIfAborted()
    const next = Session.open(
      JSON.stringify(entry),
      records.map((r) => r.bytes),
    )
    if (!indexed) {
      try {
        // Upgrade only this recovered note, outside the IndexedDB upgrade transaction.
        const prefix = `layout:${key}:`
        const old = await store.getAllKeys('assets', IDBKeyRange.bound(prefix, prefix + '~'))
        for (const name of old) {
          const digest = name.slice(prefix.length)
          const file = await store.get('assets', name)
          if (
            !file ||
            file.size > MAX_PDF_BYTES ||
            (await hash(await file.arrayBuffer())) !== digest
          )
            continue
          signal.throwIfAborted()
          const move = store.transaction(['assets', 'asset_uploads'], 'readwrite', {
            durability: 'strict',
          })
          const uploads = move.objectStore('asset_uploads')
          if (!(await uploads.getKey(digest))) await uploads.add({ confirmed: false }, digest)
          const files = move.objectStore('assets')
          await Promise.all([files.put(file, digest), files.delete(name), move.done])
        }
        signal.throwIfAborted()
        const index = store.transaction(['asset_refs', 'asset_uploads'], 'readwrite')
        // A concurrent commit always supplies the newer index.
        if (!(await index.objectStore('asset_refs').getKey(key)))
          await indexAssets(index, key, next)
        await index.done
      } catch (e) {
        next.free()
        throw e
      }
    }
    const tail = records.slice(1).reduce((sum, r) => sum + r.length, 0)
    return { note: next, tail }
  }
  async function read(key: string) {
    if (account.profile && !(await db.getKey('notes', key))) await download(key)
    const { note: next, tail } = await recover(db, key)
    logBytes = tail
    active?.free()
    active = next
    id = key
    indexedRevision = next.reference_revision()
    return JSON.parse(next.read()) as View
  }
  function commit(edit?: false, prepared?: Uint8Array): Promise<View>
  function commit(edit: true): Promise<EditResult>
  async function commit(edit = false, prepared?: Uint8Array): Promise<EditResult> {
    if (!active || !release) throw Error('本页只读')
    const session = active
    unsaved = true
    try {
      const view: EditResult = JSON.parse(edit ? active.read_edit() : active.read()),
        entry = view.entry
      const bytes = new Uint8Array(active.update()),
        sha = await hash(bytes.buffer)
      // No network or crypto awaits inside a transaction. Only creation mutates the directory.
      const write = async () => {
        const revision = session.reference_revision()
        const refs =
          entry.position === 0 || revision !== indexedRevision
            ? session
            : undefined
        const stores: (
          'notes' | 'records' | 'assets' | 'workspace' | 'asset_refs' | 'asset_uploads'
        )[] = ['notes', 'records']
        if (refs) stores.push('asset_refs', 'asset_uploads')
        if (entry.position === 0) stores.push('workspace')
        if (pending) stores.push('assets')
        const tx = db.transaction(stores, 'readwrite', {
          durability: 'strict',
        })
        let data = prepared
        if (entry.position === 0 && !data) {
          const row = await tx.objectStore('workspace').get('local')
          if (!row?.data.length && (await tx.objectStore('notes').count()))
            throw Error('工作区快照缺失')
          data = session.add_to_directory(row?.data ?? new Uint8Array(), true)
        }
        const initialized =
          entry.position > 0 && (await tx.objectStore('notes').get(id))?.initialized
        const operations: Promise<unknown>[] = [
          tx.objectStore('records').add({ bytes, length: bytes.length, sha }, [id, entry.position]),
          tx.objectStore('notes').put({ ...entry, pending: true, initialized }, id),
          tx.done,
        ]
        if (refs) operations.push(indexAssets(tx, id, refs))
        if (pending && entry.asset)
          operations.push(tx.objectStore('assets').put(pending, entry.asset))
        if (data) operations.push(tx.objectStore('workspace').put({ data, pending: true }, 'local'))
        await Promise.all(operations)
        indexedRevision = revision
      }
      if (entry.position === 0 && !prepared)
        await navigator.locks.request(name + ':workspace', { signal }, write)
      else await write()
      logBytes = entry.position === 0 ? 0 : logBytes + bytes.length
      pending = undefined
      unsaved = false
      if (entry.position >= COMPACT_EDITS || (entry.position > 0 && logBytes >= COMPACT_BYTES)) {
        try {
          const snap = new Uint8Array(active.export_snapshot())
          const snapSha = await hash(snap.buffer)
          const compacted = { ...entry, position: 0 }
          const tx = db.transaction(['notes', 'records'], 'readwrite', {
            durability: 'strict',
          })
          const initialized = (await tx.objectStore('notes').get(id))?.initialized
          await Promise.all([
            tx
              .objectStore('records')
              .delete(IDBKeyRange.bound([id, 0], [id, Number.MAX_SAFE_INTEGER])),
            tx
              .objectStore('records')
              .add({ bytes: snap, length: snap.length, sha: snapSha }, [id, 0]),
            tx.objectStore('notes').put({ ...compacted, pending: true, initialized }, id),
            tx.done,
          ])
          active.finish_compaction()
          logBytes = 0
          view.entry.position = 0
        } catch {
          // The edit itself is already durably saved; skip failed background compaction.
        }
      }
      channel.postMessage({ type: 'changed', id })
      events.changed(id, !('appended' in view || 'changed' in view))
      return view
    } catch (e) {
      throw Error('SAVE: ' + e)
    }
  }
  async function asset(key: string, mode = 'open') {
    const file = await db.get('assets', key)
    if (!file?.size || file.size > MAX_PDF_BYTES) throw Error('PDF 原件缺失或大小异常')
    const bytes = await file.arrayBuffer()
    if (mode !== 'open' && (await hash(bytes)) !== key) throw Error('PDF 原件校验失败')
    return bytes
  }
  async function ensureIndex(id: string) {
    if (!(await db.getKey('asset_refs', id))) (await recover(db, id)).note.free()
  }
  const api = replicas(account)
  const blocked = new Set<string>()
  async function storeInitial(note: Session, title?: string, files = new Map<string, File>()) {
    const entry: Header = JSON.parse(note.header())
    const bytes = new Uint8Array(note.update()),
      sha = await hash(bytes.buffer)
    const copied = title !== undefined
    await navigator.locks.request(name + ':workspace', { signal }, async () => {
      const tx = db.transaction(
        ['workspace', 'notes', 'records', 'assets', 'asset_refs', 'asset_uploads', 'recovery'],
        'readwrite',
        {
          durability: 'strict',
        },
      )
      const workspace = tx.objectStore('workspace'),
        notes = tx.objectStore('notes')
      const row = await workspace.get('local')
      if (await notes.get(entry.id)) return // Another tab already cached this snapshot.
      if (copied) {
        if (!row?.data.length && (await notes.count())) throw Error('工作区快照缺失')
        const data = change_directory(
          row?.data ?? new Uint8Array(),
          JSON.stringify({ type: 'add', id: entry.id, title }),
        )
        await workspace.put({ data, pending: true }, 'local')
      } else if (
        !row ||
        (await tx.objectStore('recovery').getKey(entry.id)) ||
        !items(row.data).some((item) => !item.folder && item.id === entry.id)
      )
        throw Error('目录条目已移除')
      await Promise.all([
        indexAssets(tx, entry.id, note),
        notes.add({ ...entry, pending: copied, initialized: !copied }, entry.id),
        tx.objectStore('records').add({ bytes, sha, length: bytes.length }, [entry.id, 0]),
        ...Array.from(files, ([key, file]) => tx.objectStore('assets').put(file, key)),
        tx.done,
      ])
    })
    channel.postMessage({ type: 'changed', id: entry.id })
    if (!copied) events.refresh()
  }
  async function download(key: string) {
    if (!validId(key)) throw Error('本机笔记不存在')
    const bytes = await fromLiveNote(key, api.snapshot(key))
    signal.throwIfAborted()
    const note = Session.from_cloud(key, bytes, Date.now())
    try {
      await storeInitial(note)
    } finally {
      note.free()
    }
  }
  // The original log and asset references stay in place. Once retained, a copy
  // can only be removed by the user, even if a shared file finishes uploading.
  async function removeBody(
    tx: IDBPTransaction<Local, StoreNames<Local>[], 'readwrite'>,
    key: string,
    hide: boolean,
  ) {
    const copies = tx.objectStore('recovery')
    await Promise.all([
      tx.objectStore('records').delete(IDBKeyRange.bound([key, 0], [key, Number.MAX_SAFE_INTEGER])),
      tx.objectStore('notes').delete(key),
      tx.objectStore('asset_refs').delete(key),
      hide ? copies.put({ title: '', keep: false }, key) : copies.delete(key),
    ])
  }
  async function verifyPurge(key: string, finalVersion: string) {
    if (await db.getKey('notes', key)) await ensureIndex(key)
    await navigator.locks.request(`${name}:reading:${key}`, { ifAvailable: true }, async (idle) => {
      const tx = db.transaction(
        ['workspace', 'notes', 'records', 'asset_refs', 'asset_uploads', 'assets', 'recovery'],
        'readwrite',
        { durability: 'strict' },
      )
      const copies = tx.objectStore('recovery')
      const previous = await copies.get(key)
      const header = await tx.objectStore('notes').get(key)
      if (previous?.keep) return
      const row = await tx.objectStore('workspace').get('local')
      if (!row?.data.length) throw Error('工作区快照缺失')
      const live = items(row.data).find((n) => n.id === key)
      // A reader can still own a draft, a queued gesture or an unsaved edit.
      const keep =
        !!header &&
        (!covers(finalVersion, note_version(JSON.stringify(header))) ||
          !idle ||
          (await pendingAssets(tx, key)).length > 0)
      if (keep || live) {
        await copies.put({ title: previous?.title ?? live?.title ?? '恢复的笔记', keep }, key)
      } else if (header) await removeBody(tx, key, false)
      await tx.done
    })
    events.refresh()
    channel.postMessage({ type: 'changed', id: 'workspace' })
  }
  // Downloads, confirmation previews and ordinary sync may all observe the
  // tombstone before the directory does. They must stop using that note ID.
  async function fromLiveNote<T>(key: string, request: Promise<T>) {
    try {
      return await request
    } catch (error) {
      if (error instanceof DocPurged) {
        events.syncDirectory()
        await verifyPurge(key, error.finalVersion)
      }
      throw error
    }
  }
  async function checkRemoved(key: string) {
    try {
      await api.version(`docs/${key}`)
      throw Error('暂时无法核对最终版本，已保留本机数据')
    } catch (e) {
      if (!(e instanceof DocPurged)) throw e
      await verifyPurge(key, e.finalVersion)
    }
  }
  async function sync(checkRemovedBodies = true) {
    if (!account.profile) return []
    return navigator.locks.request(name + ':sync', { signal }, async () => {
      const before = await db.get('workspace', 'local')
      const have = before && directory_version(before.data)
      const remote = await api.pull('workspace', have)
      // No network I/O inside the directory lock. Re-read after pull to retain concurrent edits.
      const { row, ids, removed } = await navigator.locks.request(
        name + ':workspace',
        { signal },
        async () => {
          const tx = db.transaction(['workspace', 'notes', 'recovery'], 'readwrite', {
            durability: 'strict',
          })
          const store = tx.objectStore('workspace')
          let row = await store.get('local')
          const previous = row?.data
          const notes = await tx.objectStore('notes').getAll()
          if (!row?.data.length && notes.length) throw Error('工作区快照缺失')
          if (remote) {
            row = {
              data: merge_directory(row?.data ?? new Uint8Array(), remote),
              pending: row?.pending ?? false,
            }
            await store.put(row, 'local')
          }
          if (!row) throw Error('工作区快照缺失')
          const live = new Set(
            items(row.data)
              .filter((item) => !item.folder)
              .map((item) => item.id),
          )
          const copies = tx.objectStore('recovery')
          const withoutBody = new Set(await copies.getAllKeys())
          const ids: string[] = [],
            removed: string[] = []
          let titles: Map<string, string> | undefined
          for (const { id } of notes) {
            const marked = withoutBody.delete(id)
            if (live.has(id) && !marked) {
              ids.push(id)
              continue
            }
            const copy = await copies.get(id)
            if (copy?.keep) continue
            if (!copy) {
              titles ??= new Map(items(previous ?? new Uint8Array()).map((n) => [n.id, n.title]))
              await copies.put({ title: titles.get(id) ?? '恢复的笔记', keep: false }, id)
            }
            removed.push(id)
          }
          // A 410 can precede the directory tombstone, even across an offline discard.
          for (const id of withoutBody) if (!live.has(id)) await copies.delete(id)
          await tx.done
          return { row, ids, removed }
        },
      )
      if (remote) {
        events.refresh()
        channel.postMessage({ type: 'changed', id: 'workspace' })
      }
      if (row.pending) {
        const version = directory_version(row.data)
        const delta = directory_updates(row.data, await api.version('workspace'))
        if (delta.length) await api.push('workspace', delta, version)
        const tx = db.transaction('workspace', 'readwrite')
        const current = await tx.store.get('local')
        if (current && directory_version(current.data) === version)
          await tx.store.put({ ...current, pending: false }, 'local')
        await tx.done
      }
      if (!checkRemovedBodies) return []
      for (const key of removed) {
        try {
          await checkRemoved(key)
        } catch (error) {
          signal.throwIfAborted()
          // Retry this durable candidate on the next directory poll. Other notes can still sync.
          console.warn('暂时无法核对最终版本，已保留本机数据', error)
        }
      }
      // The tab holding a live writer is responsible for its network exchange.
      // Never hold a writer lock across HTTP for a closed note.
      const held = new Set((await navigator.locks.query()).held?.map((lock) => lock.name))
      return ids.filter((key) => (id === key && release) || !held.has(name + ':' + key))
    })
  }
  async function syncNote(key: string): ReturnType<Client['syncNote']> {
    return await navigator.locks.request(
      name + ':sync:' + key,
      key === id && release ? { signal } : { ifAvailable: true },
      async (lock) => (lock ? exchange(key) : 'deferred'),
    )
  }
  async function exchange(key: string): ReturnType<Client['syncNote']> {
    try {
      if (await db.getKey('recovery', key)) return 'deferred'
      return await fromLiveNote(key, exchangeLive(key))
    } catch (error) {
      if (!(error instanceof DocPurged)) throw error
      return 'deferred'
    }
  }
  async function exchangeLive(key: string): ReturnType<Client['syncNote']> {
    const path = `docs/${key}`
    let remote = await api.version(path)
    const header = await db.get('notes', key)
    if (!header) throw Error('本地快照缺失')
    let have = note_version(JSON.stringify(header))
    if (!covers(remote, have)) {
      // Export synchronously from a matching, saved writer. A save in progress
      // or awaiting retry must only expose the last committed log to the server.
      let delta: Uint8Array
      if (id === key && release && !unsaved && active?.version_json() === have) {
        delta = active.updates_since(remote)
      } else {
        const { note } = await recover(db, key)
        try {
          have = note.version_json()
          delta = note.updates_since(remote)
        } finally {
          note.free()
        }
      }
      if (delta.length) remote = await api.push(path, delta, have)
    }
    // Acknowledging a push must not clear a later edit or move the receive cursor.
    if (header.pending || !header.initialized) {
      const tx = db.transaction('notes', 'readwrite')
      const current = await tx.store.get(key)
      if (current) {
        const pending = current.pending && !covers(remote, note_version(JSON.stringify(current)))
        await tx.store.put({ ...current, initialized: true, pending }, key)
      }
      await tx.done
    }
    if (covers(have, remote)) return 'synced'
    const bytes = await api.pull(path, have)
    if (!bytes) return 'synced'
    return (await receive(key, bytes)) ? 'updated' : 'deferred'
  }
  async function receive(key: string, bytes: Uint8Array<ArrayBuffer>) {
    signal.throwIfAborted()
    // Validate and hash off the live writer. A local edit racing this work
    // invalidates the staged header, so retry against the newer durable cut.
    const { note, tail } = await recover(db, key)
    try {
      const before = note.version_json()
      const now = Date.now()
      if (!note.merge_remote(bytes, now)) return true
      const entry: Header = JSON.parse(note.header())
      const previous = entry.position - 1
      const compact = entry.position >= COMPACT_EDITS || bytes.length + tail >= COMPACT_BYTES
      const data = compact ? new Uint8Array(note.export_snapshot()) : bytes
      if (compact) entry.position = 0
      const record = {
        bytes: data,
        length: data.length,
        sha: await hash(data.buffer),
      }
      async function commitRemote() {
        signal.throwIfAborted()
        const tx = db.transaction(
          ['notes', 'records', 'asset_refs', 'asset_uploads', 'recovery'],
          'readwrite',
          { durability: 'strict' },
        )
        const notes = tx.objectStore('notes'),
          records = tx.objectStore('records')
        if (await tx.objectStore('recovery').getKey(key)) return
        const current = await notes.get(key)
        if (
          !current ||
          current.position !== previous ||
          note_version(JSON.stringify(current)) !== before
        ) {
          events.changed(key)
          return
        }
        const writes: Promise<unknown>[] = []
        if (compact)
          writes.push(records.delete(IDBKeyRange.bound([key, 0], [key, Number.MAX_SAFE_INTEGER])))
        await Promise.all([
          ...writes,
          indexAssets(tx, key, note),
          records.add(record, [key, entry.position]),
          notes.put({ ...entry, initialized: true, pending: current.pending }, key),
          tx.done,
        ])
        signal.throwIfAborted()
        channel.postMessage({ type: 'changed', id: key })
        if (key === id && release && active) {
          active.merge_remote(bytes, now)
          indexedRevision = active.reference_revision()
          if (compact) active.finish_compaction()
          logBytes = compact ? 0 : logBytes + record.length
          return JSON.parse(active.read()) as View
        }
      }
      // The transaction reads the merged reference index from this WASM session.
      if (id === key && release) return await events.merge(key, commitRemote)
      return await withCommit(key, () =>
        navigator.locks.request(name + ':' + key, { ifAvailable: true }, async (lock) => {
          if (!lock) return false // A live writer receives its own hints.
          await commitRemote()
          return true
        }),
      )
    } finally {
      note.free()
    }
  }
  async function withLocal<T>(work: (local: IDBPDatabase<Local>) => Promise<T>) {
    if (!account.profile) throw Error('请选择目标账号')
    const local = await openStore('nainote:local')
    try {
      return await work(local)
    } finally {
      local.close()
    }
  }
  async function copyLocal(ids: string[]) {
    return withLocal(async (local) => {
      const notes = new Map(
        (await list(local)).filter((n) => !n.folder && !n.trashed).map((n) => [n.id, n]),
      )
      let copied = 0
      try {
        for (const id of ids) {
          const item = notes.get(id)
          if (!item) throw Error('本地笔记不存在')
          await copyOne(local, id, item.title)
          copied++
        }
        return { copied }
      } catch (error) {
        return { copied, error: String(error) }
      }
    })
  }
  async function copyOne(local: IDBPDatabase<Local>, key: string, title: string) {
    const { note: source } = await recover(local, key)
    try {
      const copy = source.copy_note(title, Date.now())
      try {
        const files = new Map<string, File>()
        for (const hashKey of copy.referenced_assets()) {
          try {
            const file = await local.get('assets', hashKey)
            if (file && (await hash(await file.arrayBuffer())) === hashKey) files.set(hashKey, file)
          } catch (error) {
            if (
              !(error instanceof DOMException) ||
              !['NotReadableError', 'NotFoundError'].includes(error.name)
            )
              throw error
          }
        }
        await storeInitial(copy, title, files)
      } finally {
        copy.free()
      }
    } finally {
      source.free()
    }
  }
  const exports: Exports = {
    list: () => db.getAll('exports'),
    // A replacement has a new request ID but still occupies the same pending slot.
    async withRequest({ docId, format }, work) {
      return await navigator.locks.request(`${name}:submission:${docId}:${format}`, { signal }, work)
    },
    async replace(previous, next) {
      const tx = db.transaction(['exports', 'asset_parts'], 'readwrite', { durability: 'strict' })
      const records = tx.objectStore('exports')
      if (next && 'requestId' in next) {
        const pending = (await records.getAll()).some(
          (r) =>
            'requestId' in r &&
            r.requestId !== previous &&
            r.docId === next.docId &&
            r.format === next.format,
        )
        if (pending) throw Error('已有未确认的提交，请继续原请求')
      }
      if (previous) {
        if (!(await records.getKey(previous))) throw Error('导出记录已变化，请重新打开')
        await records.delete(previous)
        if (!next) await tx.objectStore('asset_parts').delete(exportParts(previous))
      }
      if (next) await records.add(next, 'jobId' in next ? next.jobId : next.requestId)
      await tx.done
    },
    async head(key) {
      const tx = db.transaction(['notes', 'workspace', 'recovery'])
      const row = await tx.objectStore('notes').get(key)
      const directory = await tx.objectStore('workspace').get('local')
      const entry = directory && items(directory.data).find((item) => item.id === key && !item.folder)
      if (!entry || entry.trashed || (await tx.objectStore('recovery').getKey(key)))
        throw Error('笔记已删除或不可用')
      if (!row || (key === id && unsaved)) throw Error('请先保存笔记')
      return {
        title: entry.title,
        version: JSON.parse(note_version(JSON.stringify(row))),
        pending: row.pending || !row.initialized,
      }
    },
    async submit(key, body, beforeSend) {
      // Requests are immutable. Another tab may already have replaced or abandoned this ID.
      if (!(await db.getKey('exports', body.requestId))) throw Error('导出记录已变化，请重新打开')
      try {
        const response = await api.request(`docs/${key}/exports`, JSON.stringify(body), 'POST', beforeSend)
        return await response.json()
      } catch (e) {
        if (e instanceof DocPurged) return { code: 'DOC_PURGED' }
        const { status, code, missing } = e as {
          status?: number
          code?: string
          missing?: string[]
        }
        if (status === 404) return { code: 'NOT_FOUND' }
        if (status === 409) return { code, missing }
        throw e
      }
    },
    async query(jobId) {
      let state
      try {
        state = await (await api.request(`exports/${jobId}`)).json()
      } catch (e) {
        if (![404, 410].includes((e as { status: number }).status)) throw e
        state = { status: 'unavailable' }
      }
      if (['unavailable', 'failed', 'cancelled'].includes(state.status) || state.expiresAt <= Date.now())
        await db.delete('asset_parts', exportParts(jobId))
      return state
    },
    async download(job, product) {
      const key = `export:${job.jobId}`
      return await navigator.locks.request(`${name}:${key}`, { signal }, async () => {
        const file = await downloadFile(
          db,
          product.hash,
          () => api.request(`exports/${job.jobId}/file`),
          signal,
          {
            partKey: `${key}:${product.expiresAt}:${product.hash}`,
            check(size, mediaType) {
              if (product.expiresAt <= Date.now()) throw 'EXPORT_UNAVAILABLE'
              if (product.size !== size || product.mediaType !== mediaType) throw Error('成品信息不一致')
            },
          },
        )
        const latest = await progress(exports, job)
        if (
          latest.status !== 'completed' ||
          latest.hash !== product.hash ||
          latest.size !== product.size ||
          latest.expiresAt !== product.expiresAt
        )
          throw 'EXPORT_UNAVAILABLE'
        await db.delete('asset_parts', exportParts(job.jobId))
        signal.throwIfAborted()
        if (latest.expiresAt <= Date.now()) throw 'EXPORT_UNAVAILABLE'
        const link = document.createElement('a')
        link.href = URL.createObjectURL(file)
        link.download = `${job.title}.${job.format === 'pdf' ? 'pdf' : 'zip'}`
        link.click()
        setTimeout(() => URL.revokeObjectURL(link.href), 60000)
        return '已交给浏览器下载'
      }).catch(async (e) => {
        if (e === 'EXPORT_UNAVAILABLE' || [404, 410].includes(e?.status) || product.expiresAt <= Date.now()) {
          await db.delete('asset_parts', exportParts(job.jobId))
          throw 'EXPORT_UNAVAILABLE'
        }
        throw e
      })
    },
  }
  return {
    exports,
    close,
    get writable() {
      return !!release
    },
    list: () => list(db),
    async preparePurge(target) {
      await sync(false)
      const row = await db.get('workspace', 'local')
      if (!row || row.pending) throw Error('请先同步目录')
      const preview: PurgePreview | null = JSON.parse(purge_preview(row.data, target))
      if (!preview) return null
      try {
        for (const member of preview.body.members) {
          if (member.kind === 'folder') continue
          const version = await fromLiveNote(member.id, api.version(`docs/${member.id}`))
          covers(version, '{}')
          member.version = JSON.parse(version)
        }
        return preview
      } catch (e) {
        if (e instanceof DocPurged) return null
        throw e
      }
    },
    async purge(body) {
      await api.request('workspace/purge', JSON.stringify(body))
    },
    async saveRecovery(key) {
      const copy = await db.get('recovery', key)
      if (!copy?.keep) throw Error('恢复副本不存在')
      const { note } = await recover(db, key)
      try {
        const next = note.copy_note(copy.title, Date.now())
        try {
          await storeInitial(next, copy.title)
          return JSON.parse(next.header()).id
        } finally {
          next.free()
        }
      } finally {
        note.free()
      }
    },
    async discardRecovery(key) {
      await withIdleNote(db, key, async () => {
        const tx = db.transaction(
          ['workspace', 'notes', 'records', 'asset_refs', 'recovery'],
          'readwrite',
          { durability: 'strict' },
        )
        if (!(await tx.objectStore('recovery').get(key))?.keep) throw Error('恢复副本不存在')
        const row = await tx.objectStore('workspace').get('local')
        if (!row?.data.length) throw Error('工作区快照缺失')
        await removeBody(tx, key, items(row.data).some((n) => n.id === key))
        await tx.done
      })
      channel.postMessage({ type: 'changed', id: 'workspace' })
    },
    sync,
    syncNote,
    listen: api.listen,
    quota: async () => (await api.request('users/me/quota')).json(),
    unused: async () => (await api.request('assets/unused')).json(),
    async releaseAssets(body) {
      await api.request('assets/release', JSON.stringify(body))
    },
    async clearAssets(key, transfer) {
      if (!account.profile) throw Error('请先登录')
      // A queued check may outlive another tab's download. Probe now, then lock again at deletion.
      await withIdleNote(db, key, () => {})
      return transfer(async () => {
        const indexed = new Set(await db.getAllKeys('asset_refs'))
        for (const other of await db.getAllKeys('notes')) if (!indexed.has(other)) await ensureIndex(other)
        return clearAssets(db, key, api.request)
      })
    },
    localNotes: () => withLocal(list),
    copyLocal,
    async requiredBy(hash, active) {
      const removed = new Set(await db.getAllKeys('recovery'))
      const ids = (await db.getAllKeysFromIndex('asset_refs', 'required', hash)).filter(
        (key) => !removed.has(key),
      )
      return active && ids.includes(active) ? active : ids[0]
    },
    async syncAssets(id, mode) {
      if (await db.getKey('recovery', id)) return false
      await ensureIndex(id)
      const run = () => syncAssets(db, id, mode, api.request, signal, blocked, (key) => {
        events.restored(key)
        channel.postMessage({ type: 'restored', hash: key })
      })
      return mode === 'manual' ? navigator.locks.request(`${name}:reading:${id}`, { mode: 'shared', signal }, run) : run()
    },
    async pendingAssets(id) {
      await ensureIndex(id)
      return pendingAssets(db.transaction(['asset_refs', 'asset_uploads', 'assets']), id)
    },
    async change(action) {
      await navigator.locks.request(name + ':workspace', { signal }, async () => {
        const tx = db.transaction(['workspace', 'notes'], 'readwrite', {
          durability: 'strict',
        })
        const workspace = tx.objectStore('workspace')
        const row = await workspace.get('local')
        if (!row?.data.length && (await tx.objectStore('notes').count()))
          throw Error('工作区快照缺失')
        const data = change_directory(row?.data ?? new Uint8Array(), JSON.stringify(action))
        await Promise.all([workspace.put({ data, pending: true }, 'local'), tx.done])
      })
      channel.postMessage({ type: 'changed', id: 'workspace' })
      events.syncDirectory()
    },
    async create(seed, file) {
      const asset = file && (await hash(await file.arrayBuffer()))
      signal.throwIfAborted()
      const next = Session.new_note(JSON.stringify(seed), Date.now(), asset)
      let adopted = false
      try {
        // A remote deletion during file inspection must not leave a permanently pending save.
        return await navigator.locks.request(name + ':workspace', { signal }, async () => {
          const row = await db.get('workspace', 'local')
          if (!row?.data.length && (await db.count('notes'))) throw Error('工作区快照缺失')
          const data = next.add_to_directory(row?.data ?? new Uint8Array(), false)
          close()
          active = next
          adopted = true
          id = JSON.parse(next.read()).entry.id
          await lock(id)
          pending = file
          return commit(false, data)
        })
      } finally {
        if (!adopted) next.free()
      }
    },
    async open(key) {
      if (key === id && active && release) return JSON.parse(active.read())
      if (key !== id) {
        close()
        id = key
        await lock(key)
      }
      try {
        return await read(key)
      } catch (e) {
        close()
        throw e
      }
    },
    async takeover() {
      if (release) return
      for (let i = 0; i < 40 && !release; i++) {
        if (i % 4 === 0) channel.postMessage({ type: 'take', id })
        await new Promise((r) => setTimeout(r, 75))
        await lock(id)
      }
      if (!release) throw Error('另一标签页正在编辑或尚未保存，请稍后重试')
      active?.free()
      active = undefined
    },
    async edit(action) {
      if (!active || !release) throw Error('本页只读')
      return active.apply(JSON.stringify(action), Date.now())
        ? commit(true)
        : JSON.parse(active.read_edit())
    },
    async deletedInk(page) {
      if (!active) throw Error('笔记未打开')
      return JSON.parse(active.read_deleted_ink(page))
    },
    async erasePreview(batch: EraseBatch) {
      if (!active || !release) throw Error('本页只读')
      return JSON.parse(active.preview_erase(JSON.stringify(batch))) as InkDelta[]
    },
    async cancelErase() {
      if (!active) return []
      return JSON.parse(active.abort_erase()) as InkDelta[]
    },
    retry: commit,
    asset,
    async storeLayout(pdf) {
      if (!pdf.byteLength || pdf.byteLength > MAX_PDF_BYTES) throw Error('排版文件大小超限')
      const note = active
      const key = await hash(pdf)
      if (!note || note !== active || !release) throw Error('当前笔记不可写')
      const tx = db.transaction('assets', 'readwrite', {
        durability: 'strict',
      })
      await Promise.all([
        tx.store.put(new File([pdf], key, { type: 'application/pdf' }), key),
        tx.done,
      ])
      return key
    },
    layoutAsset(key) {
      return asset(key, 'check')
    },
    async importImage(file, expected) {
      if (!file.size || file.size > 20 * 1024 * 1024) throw Error('图片大小应在 20 MiB 以内')
      const bytes = await file.arrayBuffer()
      const source = JSON.parse(inspect_image(new Uint8Array(bytes)))
      if (expected && source.hash !== expected) throw Error('所选图片与原件不一致')
      await db.put('assets', new File([bytes], source.hash), source.hash)
      return source
    },
    async image(key, expected) {
      const file = await db.get('assets', key)
      if (!file?.size || file.size > 20 * 1024 * 1024) throw Error('图片原件缺失')
      const bytes = await file.arrayBuffer()
      const source = JSON.parse(inspect_image(new Uint8Array(bytes)))
      if (source.hash !== key || (expected && (source.width !== expected.width || source.height !== expected.height)))
        throw Error('图片校验失败')
      return bytes
    },
    async restoreAsset(key, file) {
      if (!file.size) throw Error('PDF 文件为空')
      if (file.size > MAX_PDF_BYTES) throw Error('PDF 超过 200 MiB 上限')
      const note = active
      if (!note || (await db.get('notes', id))?.asset !== key)
        throw Error('当前笔记的 PDF 原件已改变')
      const bytes = await file.arrayBuffer()
      if ((await hash(bytes)) !== key) throw Error('所选文件与 PDF 原件的 SHA-256 不一致')
      if (active !== note) throw Error('当前笔记已切换')
      // Persist exactly the bytes checked, even if the user changes the source file on disk.
      const original = new File([bytes], `${key}.pdf`, {
        type: 'application/pdf',
      })
      const tx = db.transaction('assets', 'readwrite', {
        durability: 'strict',
      })
      await Promise.all([tx.store.put(original, key), tx.done])
      channel.postMessage({ type: 'restored', hash: key })
      return bytes
    },
  }
}
