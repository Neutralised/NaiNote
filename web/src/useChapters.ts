import { computed, nextTick, reactive, watch, type Ref } from 'vue'
import { layoutChapter } from './layout'
import type { Chapter, Client, Edit, View } from './types'

export function hasInk(s: Chapter) {
  return s.sheets.some((p) => p.ink.some((stroke) => stroke.paths.length))
}
export function needsLayout(s: Chapter) {
  return s.layout?.sourceHash !== s.sourceHash
}
const warning =
  '此 Markdown 已有手写笔迹。修改 Markdown 后将重新排版，保留原页码和笔迹坐标，文字和笔迹可能错位。继续吗？'

// One owner per open note, independent of the page that hosts the chapter.
export function useChapters(
  view: Ref<View | undefined>,
  client: () => Client,
  frozen: Ref<boolean>,
  retry: Ref<boolean>,
  writable: Ref<boolean>,
  save: (edit: Edit) => Promise<boolean>,
) {
  const state = reactive({
    active: '',
    refreshed: new Map<string, number>(),
    working: '',
    switching: false,
    dirty: false,
    issues: new Map<string, string>(),
  })
  type Host = { flush(): Promise<boolean>; focus(): void }
  let editor: Host | undefined
  let confirmed = false
  function attach(id: string, host: Host | null) {
    if (state.active === id) editor = host ?? undefined
  }
  function flush() {
    return !state.dirty || (editor?.flush() ?? false)
  }
  watch(
    () => state.active,
    () => {
      confirmed = false
      editor = undefined
      state.dirty = false
    },
    { flush: 'sync' },
  )
  function refreshLayout(hash: string) {
    for (const chapter of view.value?.sections ?? []) {
      if (chapter.layout?.hash === hash)
        state.refreshed.set(chapter.id, (state.refreshed.get(chapter.id) ?? 0) + 1)
    }
  }
  const find = (id: string) => view.value?.sections.find((s) => s.id === id && !s.deleted)
  const locked = computed(() => state.switching || !!state.working)
  watch(
    () => view.value?.entry.id,
    () => {
      state.active = ''
      state.issues.clear()
      state.refreshed.clear()
    },
  )
  watch(
    () => find(state.active),
    (s) => {
      if (!s) state.active = ''
    },
  )
  let task: Promise<boolean> | undefined
  async function idle() {
    if (frozen.value && !retry.value)
      await new Promise<void>((resolve) => {
        const stop = watch([frozen, retry], () => {
          if (!frozen.value || retry.value) {
            stop()
            resolve()
          }
        })
      })
    await nextTick()
    return !frozen.value && writable.value
  }
  async function publish(s: Chapter, inkAccepted: boolean) {
    const id = s.id,
      note = view.value!.entry.id
    state.working = id
    state.issues.delete(id)
    try {
      const result = await layoutChapter(s.blocks, (key) => client().image(key))
      const valid = () =>
        view.value?.entry.id === note &&
        find(id)?.sourceHash === s.sourceHash &&
        (inkAccepted || !hasInk(find(id)!))
      if (!(await idle()) || !valid()) return false
      const hash = await client().storeLayout(result.pdf)
      if (!(await idle()) || !valid()) return false
      if (
        !(await save({
          type: 'markdown',
          version: view.value!.entry.version,
          edit: { op: 'publish', id, sourceHash: s.sourceHash, hash, count: result.count },
        }))
      )
        throw Error('排版未保存，请重试')
      if (hash === s.layout?.hash) refreshLayout(hash)
      if (result.warnings) state.issues.set(id, `${result.warnings} 处公式无法排版，已显示源码`)
      return true
    } catch (error) {
      state.issues.set(id, String(error))
      return false
    } finally {
      state.working = ''
      task = undefined
    }
  }
  function generate(id: string, automatic = false): Promise<boolean | undefined> | undefined {
    const s = find(id)
    if (!s || !writable.value || locked.value) return
    const ink = hasInk(s)
    if (automatic && (state.active || ink || !needsLayout(s))) return
    if (!automatic && state.active) {
      return change().then((ok) => (ok ? generate(id) : false))
    }
    if (ink && !confirm(warning)) return
    task = publish(s, ink)
    return task
  }
  // Deleting the active chapter needs a durable draft, but no new PDF. Keep
  // the editor mounted until the committed view confirms it is gone.
  async function remove(id: string) {
    if (!writable.value || locked.value) return
    state.switching = true
    try {
      if (state.active === id) {
        if (!(await flush()) || !(await idle())) return
      } else if (!(await finish())) return
      if (!find(id)) return
      await save({
        type: 'markdown',
        version: view.value!.entry.version,
        edit: { op: 'delete', id },
      })
    } finally {
      state.switching = false
    }
  }
  async function finish() {
    if (task) await task
    if (!(await flush()) || (frozen.value && !(await idle()))) return false
    const s = find(state.active)
    const reflow = s && writable.value && needsLayout(s)
    const ink = reflow && hasInk(s)
    if (ink && !confirmed) confirmed = confirm(warning)
    if (reflow && (!ink || confirmed)) {
      task = publish(s, confirmed)
      if (
        !(await task) &&
        (retry.value || !confirm('排版未完成。原稿已保存，保留已有手写页并退出编辑？'))
      )
        return false
    }
    state.active = ''
    await nextTick()
    return true
  }
  async function change(target?: string | (() => Promise<string | undefined>)) {
    if (state.switching) return false
    let accepted = false
    if (typeof target === 'string') {
      const s = find(target)
      if (!s) return false
      accepted = writable.value && hasInk(s)
      if (accepted && !confirm(warning)) return false
    }
    state.switching = true
    try {
      if (!(await finish())) return false
      if (target) {
        const id = typeof target === 'string' ? target : await target()
        if (!id || !find(id)) return false
        state.active = id
        confirmed = accepted
        state.issues.delete(id)
      }
      return true
    } finally {
      state.switching = false
      await nextTick()
      if (target && state.active) editor?.focus()
    }
  }
  return reactive({ state, locked, change, generate, refreshLayout, attach, flush, idle, remove })
}
export type ChaptersSession = ReturnType<typeof useChapters>
