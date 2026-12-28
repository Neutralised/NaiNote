import { openDB, type DBSchema } from 'idb'
import { MAX_PDF_BYTES } from './pdf'
import init, { inspect_image, Session, directory, change_directory } from '../pkg/note_client'
import {
  catalog,
  validUserId,
  type Client,
  type EraseBatch,
  type Header,
  type Events,
  type InkDelta,
  type View,
  type EditResult,
} from './types'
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
    !validUserId(userId) ||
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

interface Local extends DBSchema {
  workspace: { key: string; value: { data: Uint8Array; pending: boolean } }
  notes: { key: string; value: Header & { pending: boolean } }
  records: {
    key: [string, number]
    value: { bytes: Uint8Array<ArrayBuffer>; length: number; sha: string }
  }
  assets: { key: string; value: File }
}
async function hash(data: ArrayBuffer) {
  const digest = await crypto.subtle.digest('SHA-256', data)
  return Array.from(new Uint8Array(digest), (v) => v.toString(16).padStart(2, '0')).join('')
}
export async function connect(account: Account, events: Events): Promise<Client> {
  if (!navigator.locks || !crypto.subtle) throw Error('请通过 HTTPS 或 localhost 使用本地笔记')
  const { signal } = account.lifetime
  await init()
  signal.throwIfAborted()
  const name = account.profile ? `nainote:user:${account.profile.userId}` : 'nainote:local'
  const db = await openDB<Local>(name, 1, {
    upgrade(d) {
      d.createObjectStore('workspace')
      d.createObjectStore('notes')
      d.createObjectStore('records')
      d.createObjectStore('assets')
    },
  })
  if (signal.aborted) {
    db.close()
    signal.throwIfAborted()
  }
  const channel = new BroadcastChannel(name)
  let active: Session | undefined,
    id = '',
    release: (() => void) | undefined,
    pending: File | undefined,
    newTitle = '',
    unsaved = false,
    logBytes = 0
  function unlock() {
    release?.()
    release = undefined
  }
  async function lock(key: string) {
    const acquired = Promise.withResolvers<void>()
    void navigator.locks
      .request(name + ':' + key, { ifAvailable: true }, async (token) => {
        const hold = Promise.withResolvers<void>()
        if (signal.aborted) return acquired.reject(signal.reason)
        if (token) release = hold.resolve
        acquired.resolve()
        if (token) await hold.promise
      })
      .catch(acquired.reject)
    await acquired.promise
  }
  channel.onmessage = ({ data }) => {
    if (data.type === 'take' && data.id === id && release && !unsaved && events.canYield()) {
      unlock()
      events.readOnly()
    } else if (data.type === 'restored') events.restored(data.hash)
    else if (data.type === 'changed' && (!release || id !== data.id)) events.refresh()
  }
  function releaseSession() {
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
  async function read(key: string) {
    const tx = db.transaction(['notes', 'records'])
    const range = IDBKeyRange.bound([key, 0], [key, Number.MAX_SAFE_INTEGER])
    const [entry, records, keys] = await Promise.all([
      tx.objectStore('notes').get(key),
      tx.objectStore('records').getAll(range),
      tx.objectStore('records').getAllKeys(range),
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
    active?.free()
    active = next
    id = key
    // Undo history is session-local. Only a freshly recovered writer can prune old PDFs.
    if (release) {
      const prefix = `layout:${id}:`
      const keep = new Set(next.referenced_assets())
      const cleanup = db.transaction('assets', 'readwrite')
      const keys = await cleanup.store.getAllKeys(IDBKeyRange.bound(prefix, prefix + '~'))
      for (const name of keys)
        if (!keep.has(name.slice(prefix.length))) await cleanup.store.delete(name)
      await cleanup.done
    }
    logBytes = records.reduce((sum, r, pos) => (pos === 0 ? 0 : sum + r.length), 0)
    return JSON.parse(next.read()) as View
  }
  function commit(): Promise<View>
  function commit(edit: true): Promise<EditResult>
  async function commit(edit = false): Promise<EditResult> {
    if (!active || !release) throw Error('本页只读')
    unsaved = true
    try {
      const view: EditResult = JSON.parse(edit ? active.read_edit() : active.read()),
        entry = view.entry
      const bytes = new Uint8Array(active.update()),
        sha = await hash(bytes.buffer)
      // No network or crypto awaits inside a transaction. Only creation mutates the directory.
      const write = async () => {
        const stores: ('notes' | 'records' | 'assets' | 'workspace')[] = ['notes', 'records']
        if (entry.position === 0) stores.push('workspace')
        if (pending) stores.push('assets')
        const tx = db.transaction(stores, 'readwrite', {
          durability: 'strict',
        })
        let data: Uint8Array | undefined
        if (entry.position === 0) {
          const row = await tx.objectStore('workspace').get('local')
          if (!row?.data.length && (await tx.objectStore('notes').count()))
            throw Error('工作区快照缺失')
          data = change_directory(
            row?.data ?? new Uint8Array(),
            JSON.stringify({ type: 'add', id, title: newTitle }),
          )
        }
        const operations: Promise<unknown>[] = [
          tx.objectStore('records').add({ bytes, length: bytes.length, sha }, [id, entry.position]),
          tx.objectStore('notes').put({ ...entry, pending: true }, id),
          tx.done,
        ]
        if (pending && entry.asset)
          operations.push(tx.objectStore('assets').put(pending, entry.asset))
        if (data) operations.push(tx.objectStore('workspace').put({ data, pending: true }, 'local'))
        await Promise.all(operations)
      }
      if (entry.position === 0)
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
          const tx = db.transaction(['notes', 'records'], 'readwrite', { durability: 'strict' })
          await Promise.all([
            tx
              .objectStore('records')
              .delete(IDBKeyRange.bound([id, 0], [id, Number.MAX_SAFE_INTEGER])),
            tx
              .objectStore('records')
              .add({ bytes: snap, length: snap.length, sha: snapSha }, [id, 0]),
            tx.objectStore('notes').put({ ...compacted, pending: true }, id),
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
      return view
    } catch (e) {
      throw Error('SAVE: ' + e)
    }
  }
  async function asset(key: string, mode = 'open', name = key) {
    const file = await db.get('assets', name)
    if (!file?.size || file.size > MAX_PDF_BYTES) throw Error('PDF 原件缺失或大小异常')
    const bytes = await file.arrayBuffer()
    if (mode !== 'open' && (await hash(bytes)) !== key) throw Error('PDF 原件校验失败')
    return bytes
  }
  return {
    close,
    get writable() {
      return !!release
    },
    async list() {
      const tx = db.transaction(['notes', 'workspace'])
      const [headers, row] = await Promise.all([
        tx.objectStore('notes').getAll(),
        tx.objectStore('workspace').get('local'),
      ])
      return catalog(headers, JSON.parse(directory(row?.data ?? new Uint8Array())))
    },
    async change(action) {
      await navigator.locks.request(name + ':workspace', { signal }, async () => {
        const tx = db.transaction('workspace', 'readwrite', { durability: 'strict' })
        const row = await tx.store.get('local')
        if (!row?.data.length) throw Error('工作区快照缺失')
        const data = change_directory(row.data, JSON.stringify(action))
        await Promise.all([tx.store.put({ data, pending: true }, 'local'), tx.done])
      })
      channel.postMessage({ type: 'changed', id: 'workspace' })
    },
    async create(seed, file) {
      const asset = file && (await hash(await file.arrayBuffer()))
      signal.throwIfAborted()
      const next = Session.new_note(JSON.stringify(seed), Date.now(), asset)
      close()
      active = next
      id = JSON.parse(next.read()).entry.id
      await lock(id)
      pending = file
      newTitle = seed.title
      return commit()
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
      const tx = db.transaction('assets', 'readwrite', { durability: 'strict' })
      await Promise.all([
        tx.store.put(new File([pdf], key, { type: 'application/pdf' }), `layout:${id}:${key}`),
        tx.done,
      ])
      return key
    },
    layoutAsset(key) {
      return asset(key, 'check', `layout:${id}:${key}`)
    },
    async importImage(file, expected) {
      if (!file.size || file.size > 20 * 1024 * 1024) throw Error('图片大小应在 20 MiB 以内')
      const bytes = await file.arrayBuffer()
      const source = JSON.parse(inspect_image(new Uint8Array(bytes)))
      if (expected && source.hash !== expected) throw Error('所选图片与原件不一致')
      await db.put('assets', new File([bytes], source.hash), source.hash)
      return source
    },
    async image(key) {
      const file = await db.get('assets', key)
      if (!file?.size || file.size > 20 * 1024 * 1024) throw Error('图片原件缺失')
      const bytes = await file.arrayBuffer()
      if (JSON.parse(inspect_image(new Uint8Array(bytes))).hash !== key) throw Error('图片校验失败')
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
      const original = new File([bytes], `${key}.pdf`, { type: 'application/pdf' })
      const tx = db.transaction('assets', 'readwrite', { durability: 'strict' })
      await Promise.all([tx.store.put(original, key), tx.done])
      channel.postMessage({ type: 'restored', hash: key })
      return bytes
    },
  }
}
