import type { Account } from './account'
import { covers } from '../pkg/note_client'

async function digest(bytes: Uint8Array<ArrayBuffer>) {
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))
  return `sha-256=:${btoa(String.fromCharCode(...hash))}:`
}

export function replicas(account: Account) {
  async function request(path: string, body?: string | Uint8Array<ArrayBuffer>) {
    const token = account.accessToken
    if (!token) throw Error('正文尚未下载，请联网并登录后重试')
    const headers: Record<string, string> = {
      Authorization: `Bearer ${token}`,
    }
    if (typeof body === 'string') headers['Content-Type'] = 'application/json'
    else if (body) {
      headers['Content-Type'] = 'application/octet-stream'
      headers['Content-Digest'] = await digest(body)
    }
    const response = await fetch(`/api/v1/${path}`, {
      method: body ? 'POST' : 'GET',
      headers,
      body,
      cache: 'no-store',
      redirect: 'error',
      credentials: 'omit',
      signal: AbortSignal.any([account.lifetime.signal, AbortSignal.timeout(30000)]),
    }).catch((error) => {
      if (account.lifetime.signal.aborted) throw error
      throw Error('无法连接服务器，请检查网络后重试')
    })
    if (!response.ok) {
      if (response.status === 409 && (await response.json()).code === 'DOC_NOT_INITIALIZED')
        throw Error('等待创建端上传首份正文，请稍后重新打开')
      if (path.startsWith('docs/') && path.endsWith('/snapshot'))
        throw Error(`正文尚未下载，请稍后重试 (${response.status})`)
      throw Error(`同步请求失败 (${response.status})`)
    }
    return response
  }
  return {
    async download(path: string, have?: string) {
      const response = await request(path, have ? `{"have":${have}}` : undefined)
      if (response.status === 204 && have) return undefined
      const bytes = new Uint8Array(await response.arrayBuffer())
      if ((await digest(bytes)) !== response.headers.get('Content-Digest'))
        throw Error('下载数据校验失败')
      return bytes
    },
    async version() {
      const { version } = await (await request('workspace/version')).json()
      return JSON.stringify(version)
    },
    async push(path: string, bytes: Uint8Array, sent: string) {
      const response = await request(`${path}/push`, new Uint8Array(bytes))
      if (!covers(JSON.stringify((await response.json()).version), sent))
        throw Error('上传版本尚未确认')
    },
  }
}
