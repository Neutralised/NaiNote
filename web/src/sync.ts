import { computed, ref, watch, onUnmounted, type Ref } from 'vue'
import type { Account } from './account'
import type { Client } from './types'
import { startExport, type ExportChoice, type Submission } from './exports'

// The network runs independently of the editor. A change during a round
// schedules another comparison against the newly committed versions.
export function useSync(
  account: Account,
  ready: Ref<boolean>,
  client: () => Client,
  selected: () => string | undefined,
  isRecovery: (id: string) => boolean,
  refresh: () => void,
) {
  function current() {
    const id = selected()
    return id && !isRecovery(id) ? id : undefined
  }
  const message = ref('同步目录')
  const state = ref('云端待同步')
  const pendingFiles = ref<string>()
  const attachmentMessage = ref('')
  const cloud = computed(() =>
    !account.online.value
      ? '云端待同步'
      : state.value === '云端已同步' && pendingFiles.value && pendingFiles.value === current()
        ? attachmentMessage.value || '正文已同步，附件待同步'
        : state.value,
  )
  const requested = new Set<string>()
  let running = false,
    all = false,
    directoryPending = false,
    cursor = 0,
    timer: number | undefined
  const { signal } = account.lifetime
  // A single transfer queue per account never holds up body sync or the editor.
  const files = new Set<string>()
  let transferring = false
  // Manual operations share the same transfer lane as polling and notifications.
  function queue() {
    let tail = Promise.resolve()
    return function enqueue<T>(work: () => Promise<T>) {
      const next = tail.then(() => {
        signal.throwIfAborted()
        return work()
      })
      tail = next.then(
        () => {},
        () => {},
      )
      return next
    }
  }
  const transfer = queue()
  // An export and the background poll must not compete for the same incoming merge.
  const exchange = queue()
  async function exportNote(note: ExportChoice | Submission) {
    // Capture the selection before an in-flight background merge can change it.
    const version = note.version ?? (await client().exports.head(note.docId)).version
    const repair = 'missing' in note ? note.missing : undefined
    if (repair && !(await transfer(() => client().syncAssets(note.docId, { repair }))))
      throw Error('部分原件不在本机或仍在上传校验，请补齐后重试')
    try {
      return await exchange(() => startExport(client(), { ...note, version }))
    } finally {
      if (!signal.aborted) refresh()
    }
  }
  function manageFiles(id: string, clear: boolean) {
    if (clear) return client().clearAssets(id, transfer)
    return transfer(() => client().syncAssets(id, 'manual'))
  }
  async function enqueue(id?: string) {
    if (!id || signal.aborted) return
    files.add(id)
    if (transferring) return
    transferring = true
    try {
      while (files.size && account.online.value && !signal.aborted) {
        const active = current()
        const key = active && files.has(active) ? active : files.values().next().value!
        let complete = false
        let problem = ''
        try {
          complete = await transfer(() => {
            files.delete(key)
            return client().syncAssets(key, key === current() ? 'open' : 'background')
          })
        } catch (e) {
          if (signal.aborted) return
          const reason = e instanceof Error ? e.message : String(e)
          if (reason.startsWith('云端空间不足') || reason.startsWith('附件格式无效'))
            problem = reason
        }
        if (key === current() && !files.has(key)) {
          attachmentMessage.value = problem
          pendingFiles.value = complete ? undefined : key
        }
      }
    } finally {
      transferring = false
    }
  }
  const references = new Set<string>()
  function changed(id = current(), checkFiles = true) {
    if (!account.profile || signal.aborted || !id || isRecovery(id)) return
    if (checkFiles) references.add(id)
    requested.add(id)
    if (current() === id) state.value = '云端待同步'
    if (timer === undefined) timer = window.setTimeout(drain, 300)
  }
  function sync() {
    all = true
    return drain()
  }
  function syncDirectory() {
    directoryPending = true
    return drain()
  }
  async function drain(rotate = false) {
    clearTimeout(timer)
    timer = undefined
    if (!all && !directoryPending && !rotate && !requested.size) return
    if (running || !account.profile || !ready.value || signal.aborted || !account.online.value)
      return
    // Poll every cached note on startup and recovery. Edits and notifications
    // only need the affected bodies, even in a large account.
    const targets = all ? undefined : new Set(requested)
    directoryPending = false
    requested.clear()
    all = false
    running = true
    message.value = '同步中…'
    const id = current()
    const checking = id && (!targets || targets.has(id))
    if (checking) state.value = '云端同步中…'
    let updated = false
    try {
      const cached = await exchange(() => client().sync())
      if (rotate && targets) {
        const background = cached.filter((key) => key !== id)
        if (background.length) targets.add(background[cursor++ % background.length])
      }
      const eligible = new Set(cached)
      const queue = new Set(targets ? [...targets].filter((key) => eligible.has(key)) : cached)
      if (checking && !queue.has(id) && current() === id) state.value = '云端待同步'
      let failure: unknown
      let last: string | undefined
      const background = queue.values()
      while (queue.size) {
        signal.throwIfAborted()
        if (!account.online.value) break
        // Recheck focus between requests. Give a busy writer the next turn,
        // but still let background notes advance between successive edits.
        const active = current()
        const priority =
          active &&
          (queue.has(active) || (active !== last && requested.has(active) && eligible.has(active)))
        const key = priority ? active : background.next().value!
        queue.delete(key)
        // This comparison covers requests made before it starts. Keep later ones.
        requested.delete(key)
        last = key
        if (key === active) state.value = '云端同步中…'
        try {
          const result = await exchange(() => client().syncNote(key))
          if (result === 'updated') updated = true
          if (result !== 'deferred') {
            const checkFiles = references.delete(key) || result === 'updated'
            if (checkFiles && current() === key) {
              pendingFiles.value = key
              attachmentMessage.value = ''
            }
            if (checkFiles || !targets || rotate) void enqueue(key)
          }
          if (current() === key && !requested.has(key))
            state.value = result === 'deferred' ? '云端待同步' : '云端已同步'
        } catch (error) {
          if (current() === key && !requested.has(key)) state.value = '云端同步失败'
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
      if (updated && !signal.aborted) refresh()
      running = false
      if (all || directoryPending || (requested.size && timer === undefined)) void drain()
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
      async function listen(reconnecting = false) {
        if (stop.aborted) return
        try {
          await client().listen(stop, reconnecting, (id, asset) => {
            if (asset) {
              // A shared original needs one recheck. Prefer the open reader for download.
              void client()
                .requiredBy(asset, current())
                .then(enqueue)
                .catch(() => {})
              return
            }
            if (id === 'workspace') directoryPending = true
            else if (id) requested.add(id)
            else all = true
            void drain()
          })
        } catch (e) {
          if (!stop.aborted) console.warn('变更通知已断开', e)
        }
        if (!stop.aborted) {
          retry = window.setTimeout(() => void listen(true), 5000)
        }
      }
      stop.addEventListener('abort', () => clearTimeout(retry), { once: true })
      void listen()
    })
    function foreground() {
      if (document.visibilityState === 'visible') void sync()
    }
    document.addEventListener('visibilitychange', foreground, { signal })
    // A missed hint should not require a full account scan every 15 seconds.
    const poll = window.setInterval(() => {
      if (document.visibilityState !== 'visible' || running || !account.online.value) return
      const id = current()
      if (id) requested.add(id)
      void drain(true)
    }, 15000)
    onUnmounted(() => {
      clearInterval(poll)
      clearTimeout(timer)
    })
  }
  return { sync, syncDirectory, changed, message, cloud, manageFiles, exportNote }
}
