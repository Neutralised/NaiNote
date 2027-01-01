import { validId, type Client } from './types'

export type Format = 'pdf' | 'markdown_zip'
export const formats = { pdf: 'PDF', markdown_zip: 'Markdown ZIP' }
const mediaTypes = { pdf: 'application/pdf', markdown_zip: 'application/zip' }
export type Version = Record<string, string>
type Note = { docId: string; title: string; format: Format }
export type Submission = Note & {
  sentAt: number
  requestId: string
  version: Version
}
export type Job = Note & { sentAt: number; jobId: string }
export type ExportRecord = Submission | Job
export type Product = {
  hash: string
  size: number
  mediaType: string
  expiresAt: number
}
export type Progress =
  | { status: 'queued' | 'running' | 'cancelled' | 'unavailable' }
  | { status: 'failed'; errorCode: string }
  | ({ status: 'completed' } & Product)
export type ExportChoice = Note & {
  missing?: string[]
  version?: Version
  previous?: string
}

export interface Exports {
  list(): Promise<ExportRecord[]>
  // Keep a pending submission stable from the preflight check through the durable response.
  withRequest<T>(note: Note, work: () => Promise<T>): Promise<T>
  // A single durable transaction, including when the new key is the job ID.
  replace(previous?: string, next?: ExportRecord): Promise<void>
  head(id: string): Promise<{ version: Version; pending: boolean; title: string }>
  submit(
    id: string,
    body: Pick<Submission, 'requestId' | 'version' | 'format'>,
    beforeSend: () => void,
  ): Promise<unknown>
  query(id: string): Promise<unknown>
  download(job: Job, product: Product): Promise<string>
}

export function expired(request: Submission, now = Date.now()) {
  return !(now >= request.sentAt && now - request.sentAt < 30 * 86400000)
}
function sameVersion(a: Version, b: Version) {
  return (
    Object.keys(a).length === Object.keys(b).length && Object.keys(a).every((k) => a[k] === b[k])
  )
}

async function submit(
  client: Client,
  saved: Submission,
  replay: boolean,
): Promise<ExportChoice | undefined> {
  const { exports } = client
  const { docId, title, sentAt, requestId, version, format } = saved
  const response = (await exports.submit(docId, { requestId, version, format }, () => {
    // Authorization can call us a second time after renewing the grant.
    if (replay && expired(saved)) throw Error('已超出原请求的确认期限，请重新导出')
    replay = true
  })) as {
    jobId?: string
    code?: string
    missing?: string[]
  }
  if (typeof response.jobId === 'string' && validId(response.jobId)) {
    await exports.replace(requestId, {
      docId,
      title,
      format,
      sentAt,
      jobId: response.jobId,
    })
    return
  }
  if (response.code === 'VERSION_CHANGED') {
    await exports.replace(requestId)
    return { docId, format, ...(await syncVersion(client, docId)) }
  }
  if (
    response.code === 'MISSING_ASSETS' &&
    Array.isArray(response.missing) &&
    response.missing.length &&
    response.missing.every((k) => typeof k === 'string' && /^[a-f0-9]{64}$/.test(k))
  ) {
    await exports.replace(requestId)
    return { docId, title, format, version, missing: response.missing }
  }
  if (response.code === 'DOC_PURGED' || response.code === 'NOT_FOUND') {
    await exports.replace(requestId)
    throw Error('笔记已彻底删除或不可用')
  }
  throw Error('未能确认导出结果，请继续原请求')
}

async function syncVersion(client: Client, docId: string) {
  if (!(await client.sync()).includes(docId))
    throw Error('笔记不可用或正在其他标签页编辑，请关闭其他编辑页后重试')
  const result = await client.syncNote(docId)
  const { version, pending, title } = await client.exports.head(docId)
  if (result === 'deferred' || pending) throw Error('正文尚未同步，请等待保存和同步完成后重试')
  return { version, title }
}

export async function startExport(
  client: Client,
  note: (ExportChoice & { version: Version }) | Submission,
): Promise<ExportChoice | undefined> {
  if ('requestId' in note) return client.exports.withRequest(note, () => submit(client, note, true))
  const { docId, format, previous, version: before } = note
  const { version, title } = await syncVersion(client, docId)
  if (!sameVersion(before, version)) return { docId, title, format, version, previous }
  return client.exports.withRequest(note, async () => {
    const saved = {
      docId,
      title,
      format,
      version,
      requestId: crypto.randomUUID(),
      sentAt: Date.now(),
    }
    await client.exports.replace(previous, saved)
    return submit(client, saved, false)
  })
}

export async function progress(exports: Exports, job: Job): Promise<Progress> {
  const data = (await exports.query(job.jobId)) as Progress & {
    jobId: string
    format: Format
  }
  if (data.status === 'unavailable') return { status: 'unavailable' }
  if (data.jobId === job.jobId && data.format === job.format) {
    switch (data.status) {
      case 'queued':
      case 'running':
      case 'cancelled':
        return { status: data.status }
      case 'failed':
        if (typeof data.errorCode === 'string')
          return { status: 'failed', errorCode: data.errorCode }
        break
      case 'completed': {
        const { hash, size, mediaType, expiresAt } = data
        if (
          typeof hash === 'string' &&
          /^[a-f0-9]{64}$/.test(hash) &&
          Number.isSafeInteger(size) &&
          size > 0 &&
          mediaType === mediaTypes[job.format] &&
          Number.isSafeInteger(expiresAt)
        )
          return { status: 'completed', hash, size, mediaType, expiresAt }
      }
    }
  }
  throw Error('导出任务信息无效')
}
