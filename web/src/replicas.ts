import type { Account } from './account'
import { UNAUTHORIZED } from './types'
import { covers } from '../pkg/note_client'

export class DocPurged extends Error {
  constructor(readonly finalVersion: string) {
    super('云端已永久删除，请刷新目录')
  }
}

async function digest(bytes: Uint8Array<ArrayBuffer>) {
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))
  return `sha-256=:${btoa(String.fromCharCode(...hash))}:`
}

export function replicas(account: Account) {
  async function request(
    path: string,
    body?: string | Uint8Array<ArrayBuffer>,
    method = body ? 'POST' : 'GET',
    beforeSend?: () => void,
  ) {
    const headers: Record<string, string> = {}
    if (typeof body === 'string') headers['Content-Type'] = 'application/json'
    else if (body) {
      headers['Content-Type'] = 'application/octet-stream'
      headers['Content-Digest'] = await digest(body)
    }
    const response = await account.authorized(async () => {
      const token = account.accessToken
      if (!token) throw Error('正文尚未下载，请联网并登录后重试')
      beforeSend?.()
      const result = await fetch(`/api/v1/${path}`, {
        method,
        headers: { ...headers, Authorization: `Bearer ${token}` },
        body,
        cache: 'no-store',
        redirect: 'error',
        credentials: 'omit',
        signal: AbortSignal.any([
          account.lifetime.signal,
          AbortSignal.timeout(method === 'PUT' ? 120000 : 30000),
        ]),
      }).catch((error) => {
        if (account.lifetime.signal.aborted) throw error
        throw Error('无法连接服务器，请检查网络后重试')
      })
      if (result.status === 401) throw UNAUTHORIZED
      return result
    })
    if (!response.ok) {
      if (path === 'uploads' && response.status === 413)
        throw Object.assign(Error('上传被拒绝'), { code: (await response.json()).code })
      if (response.status === 409 || response.status === 410) {
        const { code, missing, finalVersion } = await response.json()
        if (response.status === 410 && path.startsWith('docs/') && code === 'DOC_PURGED') {
          const version = JSON.stringify(finalVersion)
          covers(version, '{}') // Parse even an empty final version, never default a missing one.
          throw new DocPurged(version)
        }
        if (code === 'DOC_NOT_INITIALIZED') throw Error('等待创建端上传首份正文，请稍后重新打开')
        throw Object.assign(Error(`请求失败 (${response.status})`), { status: response.status, code, missing })
      }
      if (path.startsWith('docs/') && path.endsWith('/snapshot'))
        throw Error(`正文尚未下载，请稍后重试 (${response.status})`)
      throw Object.assign(Error(`同步请求失败 (${response.status})`), { status: response.status })
    }
    return response
  }
  async function binary(response: Response) {
    if (response.status !== 200) throw Error('未收到快照，请重试')
    const bytes = new Uint8Array(await response.arrayBuffer())
    if ((await digest(bytes)) !== response.headers.get('Content-Digest'))
      throw Error('下载数据校验失败')
    return bytes
  }
  return {
    request,
    listen(
      signal: AbortSignal,
      reconnecting: boolean,
      notify: (id?: string, asset?: string) => void,
    ) {
      return new Promise<void>((resolve) => {
        const socket = new WebSocket('/ws/v1')
        const close = () => socket.close()
        signal.addEventListener('abort', close, { once: true })
        socket.onopen = () => {
          const accessToken = account.accessToken
          if (!accessToken || signal.aborted) return close()
          socket.send(JSON.stringify({ type: 'AUTH', accessToken }))
          if (reconnecting) notify()
        }
        socket.onmessage = ({ data }) => {
          if (signal.aborted) return
          const message = JSON.parse(data)
          if (message.type === 'CHANGED') notify(message.replica === 'workspace' ? 'workspace' : message.docId)
          if (message.type === 'ASSET_READY') notify(undefined, message.hash)
        }
        socket.onclose = () => {
          signal.removeEventListener('abort', close)
          resolve()
        }
      })
    },
    async snapshot(id: string) {
      return binary(await request(`docs/${id}/snapshot`))
    },
    async pull(path: string, have?: string) {
      if (!have) return binary(await request(`${path}/snapshot`))
      const response = await request(`${path}/pull`, `{"have":${have}}`)
      if (response.status !== 204) return binary(response)
    },
    async version(path: string) {
      const { version } = await (await request(`${path}/version`)).json()
      return JSON.stringify(version)
    },
    async push(path: string, bytes: Uint8Array, sent: string) {
      const response = await request(`${path}/push`, new Uint8Array(bytes))
      const committed = JSON.stringify((await response.json()).version)
      if (!covers(committed, sent)) throw Error('上传版本尚未确认')
      return committed
    },
  }
}
