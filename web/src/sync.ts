import { computed, ref, watch, onUnmounted, type Ref } from 'vue'
import type { Account } from './account'
import type { Client } from './types'

// The network runs independently of the editor. A change during a round
// schedules another comparison against the newly committed versions.
export function useSync(
  account: Account,
  ready: Ref<boolean>,
  client: () => Client,
  current: () => string | undefined,
) {
  const message = ref('同步目录')
  const state = ref('云端待同步')
  const cloud = computed(() => (account.online.value ? state.value : '云端待同步'))
  const requested = new Set<string>()
  let running = false,
    all = false,
    timer: number | undefined
  const { signal } = account.lifetime
  function changed(id = current()) {
    if (!account.profile || signal.aborted || !id) return
    requested.add(id)
    if (current() === id) state.value = '云端待同步'
    if (timer === undefined) timer = window.setTimeout(drain, 300)
  }
  function sync() {
    all = true
    return drain()
  }
  async function drain() {
    clearTimeout(timer)
    timer = undefined
    if (running || !account.profile || !ready.value || signal.aborted || !account.online.value)
      return
    // Poll every cached note on startup and recovery. Edits and notifications
    // only need the affected bodies, even in a large account.
    const targets = all ? undefined : new Set(requested)
    requested.clear()
    all = false
    running = true
    message.value = '同步中…'
    const id = current()
    const checking = id && (!targets || targets.has(id))
    if (checking) state.value = '云端同步中…'
    try {
      const cached = await client().sync()
      const ids = targets ? cached.filter((key) => targets.has(key)) : cached
      let failure: unknown
      if (id && ids.includes(id)) ids.unshift(...ids.splice(ids.indexOf(id), 1))
      for (const key of ids) {
        signal.throwIfAborted()
        if (!account.online.value) break
        try {
          const complete = await client().syncNote(key)
          if (key === id && current() === id && !requested.has(id))
            state.value = complete ? '云端已同步' : '云端待同步'
        } catch (error) {
          if (key === id && current() === id) state.value = '云端同步失败'
          failure = error
        }
      }
      if (failure) throw failure
      message.value = '刷新目录'
    } catch (error) {
      if (!signal.aborted) {
        console.warn('同步失败', error)
        if (checking && current() === id && state.value === '云端同步中…')
          state.value = '云端同步失败'
        message.value = '同步失败，点击重试'
      }
    } finally {
      running = false
      if (all || (requested.size && timer === undefined)) void drain()
    }
  }
  if (account.profile) {
    watch(current, (id) => changed(id))
    watch([ready, account.online], ([connected, online], _, cleanup) => {
      if (!connected || !online) return
      void sync()
      const controller = new AbortController()
      cleanup(() => controller.abort())
      // Notifications are hints only. A dropped connection cannot lose an edit.
      const stop = AbortSignal.any([signal, controller.signal])
      let retry: number
      async function listen() {
        if (stop.aborted) return
        try {
          await client().listen(stop, (id) => {
            if (id) requested.add(id)
            else all = true
            void drain()
          })
        } catch (e) {
          if (!stop.aborted) console.warn('变更通知已断开', e)
        }
        if (!stop.aborted) {
          retry = window.setTimeout(() => {
            void listen()
            void sync()
          }, 5000)
        }
      }
      stop.addEventListener('abort', () => clearTimeout(retry), { once: true })
      void listen()
    })
    function foreground() {
      if (document.visibilityState === 'visible') void sync()
    }
    document.addEventListener('visibilitychange', foreground, { signal })
    const poll = window.setInterval(foreground, 15000)
    onUnmounted(() => {
      clearInterval(poll)
      clearTimeout(timer)
    })
  }
  return { sync, changed, message, cloud }
}
