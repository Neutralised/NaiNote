import { computed, ref, shallowReactive, watch } from 'vue'
import type {
  Client,
  Edit,
  EditResult,
  EraseBatch,
  InkDelta,
  LassoResult,
  PenEdit,
  TranslateEdit,
} from './types'

type Work = () => Promise<void>
type Job = { run: Work; pen?: PenEdit }

export function useEditor(client: () => Client, apply: (result: EditResult) => Promise<void>, reload: Work) {
  const busy = ref(true)
  const retry = ref(false)
  const writing = ref(false)
  const writable = ref(false)
  const status = ref('准备本地存储…')
  const error = ref('')
  const queue = shallowReactive<Job[]>([])
  const disabled = computed(() => busy.value || retry.value || !writable.value)
  const canStart = () => !writing.value && !disabled.value
  const frozen = computed(() => busy.value || retry.value || writing.value || queue.length > 0)
  const pensByPage = computed(() => {
    const groups = new Map<string, PenEdit[]>()
    for (const { pen } of queue) {
      if (!pen) continue
      const group = groups.get(pen.page)
      if (group) group.push(pen)
      else groups.set(pen.page, [pen])
    }
    return groups
  })

  const saveFailed = (e: unknown) => String(e).includes('SAVE:')
  function report(e: unknown) {
    error.value = String(e)
    retry.value = saveFailed(e)
    status.value = retry.value ? '尚未保存' : '操作失败'
  }

  const autosaving = ref(false)
  async function run(work: Work, background = false) {
    if (frozen.value) return
    busy.value = true
    error.value = ''
    autosaving.value = background
    // Preserve the writer lock immediately. Only surface slow background writes.
    const timer = background ? window.setTimeout(() => {
      autosaving.value = false
      status.value = '保存中…'
    }, 250) : undefined
    if (!background) status.value = '正在处理…'
    try {
      await work()
    } catch (e) {
      report(e)
    } finally {
      clearTimeout(timer)
      autosaving.value = false
      busy.value = false
    }
  }
  async function waitForWork() {
    if (busy.value) await new Promise<void>((resolve) => watch(busy, () => resolve(), { once: true }))
  }

  // Only the head can have reached the replica. Retry its save without replaying the edit.
  async function drain() {
    let persistOnly = retry.value
    retry.value = false
    error.value = ''
    while (queue.length) {
      try {
        if (persistOnly) await apply(await client().retry())
        else await queue[0].run()
      } catch (e) {
        report(e)
        if (retry.value) return
      }
      persistOnly = false
      queue.shift()
    }
  }
  function enqueue(run: Work, pen?: PenEdit) {
    queue.push({ run, pen })
    if (queue.length === 1 && !retry.value) void drain()
  }
  function saveAgain() {
    if (!retry.value || writing.value) return
    if (queue.length) return drain()
    retry.value = false
    return run(reload)
  }
  async function save(action: Edit): Promise<EditResult> {
    status.value = '保存中…'
    const result = await client().edit(action)
    await apply(result)
    return result
  }
  function pen(action: PenEdit) {
    enqueue(async () => {
      await save(action)
    }, action)
  }
  function translate(action: TranslateEdit, onSettled?: (selection?: LassoResult) => void) {
    enqueue(async () => {
      let selection: LassoResult | undefined
      try {
        const result = await save(action)
        if ('selection' in result) selection = result.selection
      } finally {
        onSettled?.(selection)
      }
    })
  }
  function lassoSelect(page: string, polygon: [number, number][]): Promise<LassoResult> {
    return new Promise((resolve, reject) => {
      enqueue(async () => {
        try {
          resolve(await client().lassoSelect(page, polygon))
        } catch (e) {
          reject(e)
          throw e
        }
      })
    })
  }

  // A single replica owns the live preview. Queue batches, cancellation and the final
  // edit in pointer order, even when the next gesture has already started sampling.
  function beginErase(restore: () => void) {
    let failed = false
    function batch(work: Work) {
      enqueue(async () => {
        if (failed) return
        try {
          await work()
        } catch (e) {
          if (!saveFailed(e)) {
            failed = true
            restore()
            await client().cancelErase()
          }
          throw e
        }
      })
    }
    return {
      preview(input: EraseBatch, paint: (deltas: InkDelta[]) => void) {
        batch(async () => paint(await client().erasePreview(input)))
      },
      cancel(paint: (deltas: InkDelta[]) => void) {
        batch(async () => paint(await client().cancelErase()))
      },
      finish(input: EraseBatch) {
        batch(async () => {
          await save({ type: 'erase', ...input })
        })
      },
    }
  }
  return {
    busy, retry, writing, writable, status, error, disabled, canStart, frozen, pensByPage,
    autosaving, run, waitForWork, saveAgain, pen, translate, lassoSelect, beginErase,
  }
}
