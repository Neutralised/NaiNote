import { ref, shallowRef } from 'vue'
import { enter, renew } from '@host'
import { UNAUTHORIZED, validId } from './types'

export type Profile = { userId: string; email: string }
export type Choice =
  | { action: 'open'; profile?: Profile }
  | { action: 'login' | 'register'; email: string; password: string }
  | { action: 'logout' }
export type Grant = { userId: string; expiresAt: number; accessToken?: string }
export type Renewal =
  { status: 'granted'; grant: Grant } | { status: 'expired' | 'changed' | 'offline' }
export type Workspace = {
  instance: string
  profile?: Profile
  grant?: Grant
  warning?: string
  recover?: boolean
}
const browser = import.meta.env.MODE !== 'desktop'
const prefix = 'nainote:profile:'
const selected = 'nainote:selected'
const changes = browser ? new BroadcastChannel('nainote:auth') : undefined
// Only account labels and the last selection are persisted in the UI.
export function profiles(): Profile[] {
  return Object.keys(localStorage)
    .filter((k) => k.startsWith(prefix) && validId(k.slice(prefix.length)))
    .map((k) => ({
      userId: k.slice(prefix.length),
      email: localStorage.getItem(k)!,
    }))
}

export class Account {
  readonly status = ref('')
  readonly online = ref(false)
  readonly lifetime = new AbortController()
  private task?: AbortController
  private renewal?: Promise<void>
  private timer?: number
  private suspended = false
  private grant?: Grant
  constructor(readonly workspace: Workspace) {}
  get profile() {
    return this.workspace.profile
  }
  get instance() {
    return this.workspace.instance
  }
  get accessToken() {
    if (this.grant && this.grant.expiresAt > Date.now()) return this.grant.accessToken
  }
  // Web and Tauri share one renewal per rejected grant. A late 401 must not
  // invalidate a newer grant or resume an instance that has been closed.
  async authorized<T>(send: () => Promise<T>): Promise<T> {
    for (let attempt = 0; ; attempt++) {
      this.lifetime.signal.throwIfAborted()
      const sent = this.grant
      try {
        return await send()
      } catch (error) {
        if (error !== UNAUTHORIZED) throw error
        this.lifetime.signal.throwIfAborted()
        if (attempt) {
          if (sent === this.grant) this.suspend('会话已失效，请重新登录')
          throw Error('授权失败，请重试或重新登录')
        }
        if (sent && sent === this.grant) await this.refresh()
        else await this.renewal
        if (!this.grant) throw Error(this.status.value)
      }
    }
  }
  start() {
    if (!this.profile) {
      this.status.value = this.workspace.warning ?? ''
      return
    }
    const { signal } = this.lifetime
    changes?.addEventListener(
      'message',
      ({ data }) => {
        if (data.action === 'logout' && data.userId === this.profile?.userId)
          this.suspend('会话已退出，请重新登录')
        else if (data.action === 'login') {
          this.suspended = false
          void this.refresh()
        }
      },
      { signal },
    )
    window.addEventListener('online', () => void this.refresh(), { signal })
    window.addEventListener('offline', () => this.offline(), { signal })
    document.addEventListener(
      'visibilitychange',
      () => {
        if (
          document.visibilityState === 'visible' &&
          (!this.grant || this.grant.expiresAt <= Date.now())
        )
          void this.refresh()
      },
      { signal },
    )
    const grant = this.workspace.grant
    delete this.workspace.grant
    if (grant) this.accept(grant)
    else void this.refresh()
  }
  private stop(message: string) {
    this.task?.abort()
    clearTimeout(this.timer)
    this.online.value = false
    this.grant = undefined
    this.status.value = message
  }
  private suspend(message: string) {
    this.suspended = true
    this.stop(message)
  }
  private offline() {
    if (this.suspended) return
    this.stop('离线 · 可继续编辑')
    this.timer = window.setTimeout(() => void this.refresh(), 30000)
  }
  accountChanged() {
    this.suspend('账号已变化，请重新登录')
  }
  private accept(grant: Grant) {
    if (grant.userId !== this.profile?.userId) return this.accountChanged()
    const ttl = grant.expiresAt - Date.now()
    if (!Number.isFinite(ttl) || ttl <= 0) return this.suspend('会话已失效，请重新登录')
    this.grant = grant
    this.online.value = true
    this.status.value = '已登录'
    this.timer = window.setTimeout(
      () => void this.refresh(),
      Math.max(250, ttl - Math.min(30000, ttl / 5)),
    )
  }
  private refresh() {
    return (this.renewal = this.refreshGrant())
  }
  private async refreshGrant() {
    if (this.suspended || this.lifetime.signal.aborted) return
    this.stop('正在续期…')
    const task = new AbortController()
    this.task = task
    try {
      const result = await renew(this.instance, task.signal)
      if (task.signal.aborted) return
      if (result.status === 'granted') this.accept(result.grant)
      else if (result.status === 'offline') this.offline()
      else if (result.status === 'changed') this.accountChanged()
      else this.suspend('会话已失效，请重新登录')
    } catch {
      if (!task.signal.aborted) this.suspend('无法续期，请重新登录')
    }
  }
  dispose() {
    this.lifetime.abort()
    this.stop('')
  }
}

export const currentAccount = shallowRef<Account>()
export async function switchAccount(choice: Choice) {
  const old = currentAccount.value
  const workspace = await enter(choice, old?.workspace)
  if (changes && workspace.grant) {
    // Set-Cookie has already taken effect, even if this clock rejects the access token.
    changes.postMessage({ action: 'login' })
    if (workspace.grant.expiresAt <= Date.now()) {
      if (old?.profile && old.profile.userId !== workspace.grant.userId) old.accountChanged()
      throw Error('访问令牌已过期，请检查系统时间')
    }
  }
  old?.dispose()
  const { profile } = workspace
  if (choice.action === 'logout' && old?.profile)
    changes?.postMessage({ action: 'logout', userId: old.profile.userId })
  try {
    if (choice.action === 'logout' && old?.profile)
      localStorage.removeItem(prefix + old.profile.userId)
    if (profile && choice.action !== 'open')
      localStorage.setItem(prefix + profile.userId, profile.email)
    if (
      old &&
      (choice.action !== 'logout' || localStorage.getItem(selected) === old.profile?.userId)
    )
      localStorage.setItem(selected, profile?.userId ?? '')
    if (browser) sessionStorage.setItem(selected, profile?.userId ?? '')
  } catch (e) {
    // The host has already switched stores. A failed preference write cannot roll it back.
    if (!(e instanceof DOMException)) throw e
    workspace.warning ??= '无法记住工作区，重启后可能需要重新登录'
  }
  const next = new Account(workspace)
  currentAccount.value = next
  next.start()
}
export function restoreAccount() {
  const id = (browser ? sessionStorage.getItem(selected) : null) ?? localStorage.getItem(selected)
  return switchAccount({
    action: 'open',
    profile: profiles().find((p) => p.userId === id),
  })
}
