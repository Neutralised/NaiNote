import type { IDBPDatabase } from 'idb'
import type { AssetMode, DirectoryItem } from './types'
import type { Local } from './browser'
import type { replicas } from './replicas'
import { FileDigest, asset_media, upload_plan, directory } from '../pkg/note_client'

type Database = IDBPDatabase<Local>
type Request = ReturnType<typeof replicas>['request']
export async function hash(data: ArrayBuffer) {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', data))
  return Array.from(digest, (b) => b.toString(16).padStart(2, '0')).join('')
}

async function fileHash(file: Blob, signal: AbortSignal) {
  const digest = new FileDigest()
  try {
    const chunk = 1024 * 1024
    for (let pos = 0; pos < file.size; pos += chunk) {
      signal.throwIfAborted()
      digest.update(new Uint8Array(await file.slice(pos, pos + chunk).arrayBuffer()))
    }
    return digest.finish()
  } finally {
    digest.free()
  }
}

async function upload(
  db: Database,
  request: Request,
  key: string,
  file: File,
  signal: AbortSignal,
  previous: string | undefined,
  required: () => Promise<boolean>,
  blocked: Set<string>,
  uploadCapacity: () => Promise<number>,
) {
  const size = file.size
  const mediaType = asset_media(new Uint8Array(await file.slice(0, 12).arrayBuffer()), size)
  const plan = async (response: Response, resuming = false) =>
    JSON.parse(upload_plan(await response.text(), key, size, mediaType, resuming))
  let next
  if (previous) {
    try {
      next = await plan(await request(`uploads/${previous}`), true)
    } catch (error) {
      if ((error as { status?: number }).status !== 404) throw error
    }
  }
  // A past successful session does not imply the object is still available.
  const create = !next || next.action === 'restart'
  if (create) {
    const quotaError = () => new UploadError(`云端空间不足，附件需要 ${size} 字节`)
    if (blocked.has(key) && (await uploadCapacity()) < size) throw quotaError()
    if ((await fileHash(file, signal)) !== key) return false
    if (!(await required())) return true
    try {
      next = await plan(await request('uploads', JSON.stringify({ hash: key, size, mediaType })))
      blocked.delete(key)
    } catch (e) {
      if ((e as { code?: string }).code !== 'QUOTA_EXCEEDED') throw e
      blocked.add(key)
      throw quotaError()
    }
  }
  if (next.action === 'send' || next.action === 'wait') {
    const id = next.id
    if (id !== previous) await db.put('asset_uploads', { confirmed: false, uploadId: id }, key)
    if (next.action === 'send') {
      if (!create && next.parts.length && (await fileHash(file, signal)) !== key) return false
      for (const { number, offset, length } of next.parts) {
        if (!(await required())) return true
        await request(
          `uploads/${id}/parts/${number}`,
          new Uint8Array(await file.slice(offset, offset + length).arrayBuffer()),
          'PUT',
        )
      }
      if (!(await required())) return true
      next = await plan(await request(`uploads/${id}/complete`, undefined, 'POST'))
    }
    if (next.action === 'wait') return { uploadId: id as string }
  }
  if (next.action === 'invalid') throw new UploadError('附件格式无效，无法上传')
  const confirmed = next.action === 'ready'
  await db.put('asset_uploads', { confirmed }, key)
  return confirmed
}

export const partRange = (key: string) =>
  IDBKeyRange.bound([key, 0], [key, Number.MAX_SAFE_INTEGER])

// Keep only verified contiguous offsets. Signed URLs are never persisted.
export async function download(
  db: Database,
  key: string,
  metadata: () => Promise<Response>,
  signal: AbortSignal,
  target?: { partKey: string; check: (size: number, mediaType: string) => void },
) {
  const partKey = target?.partKey ?? key
  const range = partRange(partKey)
  for (let attempt = 0; attempt < 2; attempt++) {
    const { hash: expected, size, mediaType, url, expiresAt } = await (await metadata()).json()
    const address = new URL(url)
    if (
      address.protocol !== 'https:' &&
      !(address.protocol === 'http:' && ['127.0.0.1', 'localhost'].includes(address.hostname))
    )
      throw Error('下载地址无效')
    if (expected !== key || !Number.isSafeInteger(size) || size <= 0) throw Error('下载信息与文件不符')
    if (target) target.check(size, mediaType)
    else if (size > (mediaType === 'application/pdf' ? 200 : 20) * 1024 * 1024) throw Error('原件信息无效')
    if (expiresAt <= Date.now()) continue
    const parts: Blob[] = []
    let offset = 0
    const clear = async () => {
      await db.delete('asset_parts', range)
      parts.length = 0
      offset = 0
    }
    let cursor = await db.transaction('asset_parts').store.openCursor(range)
    while (cursor) {
      const { bytes, total } = cursor.value
      if (total !== size || cursor.key[1] !== offset || offset + bytes.size > size) {
        await clear()
        break
      }
      parts.push(bytes)
      offset += bytes.size
      cursor = await cursor.continue()
    }
    if (offset < size) {
      const response = await fetch(address, {
        credentials: 'omit',
        cache: 'no-store',
        redirect: 'error',
        referrerPolicy: 'no-referrer',
        signal: AbortSignal.any([signal, AbortSignal.timeout(300000)]),
        headers: offset ? { Range: `bytes=${offset}-` } : {},
      })
      if ([401, 403].includes(response.status)) {
        await response.body?.cancel()
        continue
      }
      if (response.status === 200) {
        if (offset) await clear()
      } else if (
        response.status !== 206 ||
        response.headers.get('Content-Range') !== `bytes ${offset}-${size - 1}/${size}`
      ) {
        await response.body?.cancel()
        throw Error('续传范围无效')
      }
      const reader = response.body!.getReader()
      let buffer: BlobPart[] = [],
        length = 0
      async function save() {
        if (!length) return
        const bytes = new Blob(buffer)
        await db.put('asset_parts', { total: size, bytes }, [partKey, offset])
        parts.push(bytes)
        offset += length
        buffer = []
        length = 0
      }
      try {
        for (;;) {
          const { done, value } = await reader.read()
          if (done) break
          if (offset + length + value.length > size) throw Error('下载超出长度')
          buffer.push(value)
          length += value.length
          if (length >= 1024 * 1024) await save()
        }
      } finally {
        await reader.cancel().catch(() => {})
        await save()
      }
    }
    if (offset !== size) throw Error('下载未完成')
    const file = new File(parts, key, { type: mediaType })
    if (
      (await fileHash(file, signal)) !== key ||
      (!target &&
        asset_media(new Uint8Array(await file.slice(0, 12).arrayBuffer()), size) !== mediaType)
    ) {
      await clear()
      throw Error('下载校验失败')
    }
    signal.throwIfAborted()
    return file
  }
  throw Error('下载地址已过期')
}

class UploadError extends Error {}

export async function syncAssets(
  db: Database,
  id: string,
  mode: AssetMode,
  request: Request,
  signal: AbortSignal,
  blocked: Set<string>,
  restored: (key: string) => void,
) {
  const requiredKeys = (await db.get('asset_refs', id))?.required ?? []
  const repair = typeof mode === 'object' ? new Set(mode.repair) : undefined
  const keys = repair ? requiredKeys.filter((key) => repair.has(key)) : requiredKeys
  const manual = mode === 'manual'
  const checked = new Map<string, boolean>()
  let complete = true
  let failure: UploadError | undefined
  let capacity: number | undefined
  async function uploadCapacity() {
    if (capacity === undefined) {
      const q = await (await request('users/me/quota')).json()
      // A matching session on another device already reserved its entire size.
      capacity = Math.max(q.quotaBytes - q.usedBytes - q.reservedBytes, q.reservedBytes)
    }
    return capacity
  }
  for (let index = 0; index < keys.length; index += 2048) {
    const hashes = keys.slice(index, index + 2048)
    const missing = manual ? undefined : await missingAssets(request, hashes)
    const verifying = new Map<string, string>()
    for (const key of hashes) {
      try {
        const ok = await navigator.locks.request(
          `${db.name}:asset:${key}`,
          { signal },
          async () => {
            const required = async () => {
              const tx = db.transaction(['recovery', 'asset_refs'])
              return !(await tx.objectStore('recovery').getKey(id)) &&
                !!(await tx.objectStore('asset_refs').get(id))?.required.includes(key)
            }
            const tx = db.transaction(['asset_uploads', 'assets'])
            const [state, file] = await Promise.all([
              tx.objectStore('asset_uploads').get(key),
              tx.objectStore('assets').get(key),
            ])
            if (manual && file) {
              try {
                if ((await fileHash(file, signal)) === key) return true
              } catch (error) {
                signal.throwIfAborted()
                if (!(error instanceof DOMException)) throw error
              }
            }
            if (missing?.has(key)) {
              if (!(await required())) return true
              if (state?.confirmed) await db.put('asset_uploads', { confirmed: false }, key)
              return file
                ? upload(
                    db,
                    request,
                    key,
                    file,
                    signal,
                    state?.uploadId,
                    required,
                    blocked,
                    uploadCapacity,
                  )
                : false
            }
            blocked.delete(key)
            if (!repair && mode !== 'background' && (manual || !file)) {
              if (!(await required())) return
              const original = await download(db, key, () => request(`assets/${key}`), signal)
              const write = db.transaction(['assets', 'asset_parts'], 'readwrite')
              await write.objectStore('assets').put(original, key)
              await write.objectStore('asset_parts').delete(partRange(key))
              await write.done
              restored(key)
            }
            if (!state?.confirmed) await db.put('asset_uploads', { confirmed: true }, key)
            return true
          },
        )
        if (ok === undefined) continue
        if (manual) checked.set(key, ok === true)
        else if (repair && typeof ok === 'object') verifying.set(key, ok.uploadId)
        else if (ok !== true) complete = false
      } catch (e) {
        if (e instanceof UploadError) failure = e
        signal.throwIfAborted()
        if (manual) checked.set(key, false)
        else complete = false
      }
    }
    // Only wait for an explicit repair. Background transfers use ASSET_READY.
    if (verifying.size) {
      for (const delay of [500, 1000, 2000, 4000]) {
        await new Promise((resolve) => setTimeout(resolve, delay))
        signal.throwIfAborted()
        const pending = await missingAssets(request, [...verifying.keys()])
        const tx = db.transaction('asset_uploads', 'readwrite')
        for (const [key, uploadId] of verifying) {
          if (pending.has(key)) continue
          // Another tab may have started a different upload while we waited.
          if ((await tx.store.get(key))?.uploadId === uploadId)
            await tx.store.put({ confirmed: true }, key)
          verifying.delete(key)
        }
        await tx.done
        if (!verifying.size) break
      }
      if (verifying.size) complete = false
    }
  }
  if (manual) {
    const latest = (await db.get('asset_refs', id))?.required
    if (!latest || latest.some((key) => !checked.has(key)))
      throw Error('笔记已更新，请重新下载附件')
    return latest.every((key) => checked.get(key))
  }
  if (failure) throw failure
  return complete
}
async function missingAssets(request: Request, hashes: string[]) {
  const result = await (await request('assets/missing', JSON.stringify({ hashes }))).json()
  if (!Array.isArray(result.missing)) throw Error('无法确认云端原件')
  return new Set<string>(result.missing)
}

export function withIdleNote<T>(db: Database, id: string, work: () => T) {
  return navigator.locks.request(`${db.name}:reading:${id}`, { ifAvailable: true }, (lock) => {
    if (!lock) throw Error('请先关闭正在阅读的笔记，或等待其他标签页下载完成')
    return work()
  })
}

export async function clearAssets(db: Database, id: string, request: Request) {
  const keys = (await db.get('asset_refs', id))?.required ?? []
  const available = new Set<string>()
  for (let i = 0; i < keys.length; i += 2048) {
    const hashes = keys.slice(i, i + 2048)
    const missing = await missingAssets(request, hashes)
    for (const hash of hashes) if (!missing.has(hash)) available.add(hash)
  }
  return withIdleNote(db, id, async () => {
    const tx = db.transaction(
      ['workspace', 'notes', 'assets', 'asset_refs', 'asset_uploads', 'recovery'],
      'readwrite',
    )
    const row = await tx.objectStore('workspace').get('local')
    if (
      !row ||
      (await tx.objectStore('recovery').getKey(id)) ||
      !(JSON.parse(directory(row.data)) as DirectoryItem[]).some(
        (n) => n.id === id && !n.trashed && !n.folder,
      )
    )
      return 0
    const notes = tx.objectStore('notes')
    const refs = tx.objectStore('asset_refs')
    if ((await notes.get(id))?.pending || (await notes.count()) !== (await refs.count())) return 0
    const required = new Set((await refs.get(id))?.required)
    let cursor = await refs.openCursor()
    while (cursor) {
      if (cursor.key !== id) for (const hash of cursor.value.all) available.delete(hash)
      cursor = await cursor.continue()
    }
    const assets = tx.objectStore('assets')
    let count = 0
    for (const hash of available) {
      const state = await tx.objectStore('asset_uploads').get(hash)
      if (
        required.has(hash) &&
        state?.confirmed &&
        !state.uploadId &&
        (await assets.getKey(hash))
      ) {
        await assets.delete(hash)
        count++
      }
    }
    await tx.done
    return count
  })
}
