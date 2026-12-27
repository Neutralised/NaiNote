import { createApp, h, nextTick, ref, shallowRef } from 'vue'
import Editor from './markdown/Editor.vue'
import type { Paragraph, Intent, ImageSource } from './types'

declare const NativeEditor: {
  send(owner: string, version: string, action: string): void
  pick(owner: string, expected: string): void
  launch(owner: string, url: string): void
  dirty(owner: string, value: boolean): void
  ready(): void
  flushed(saved: boolean): void
}
const blocks = shallowRef<Paragraph[]>([]),
  version = shallowRef<number[]>([]),
  busy = ref(false),
  error = ref('')
const historyState = ref({ undo: false, redo: false })
const brush = ref({ pen: false, color: 0, width: 0.0045 })
const editor = ref<InstanceType<typeof Editor>>()
let finish: ((saved: boolean) => void) | undefined,
  picked: ((image?: ImageSource) => void) | undefined
const client = {
  async image(hash: string) {
    const response = await fetch('/images/' + hash)
    if (!response.ok) throw Error('图片不可用')
    return response.arrayBuffer()
  },
}
function send(owner: string, action: Intent, v: number[]) {
  if (owner !== chapterId.value || finish) return Promise.resolve(false)
  busy.value = true
  error.value = ''
  return new Promise<boolean>((resolve) => {
    finish = resolve
    NativeEditor.send(owner, JSON.stringify(v), JSON.stringify(action))
  })
}
function pickImage(owner: string, expected = '') {
  if (picked) return Promise.resolve(undefined)
  return new Promise<ImageSource | undefined>((resolve) => {
    picked = resolve
    NativeEditor.pick(owner, expected)
  })
}
const chapterId = ref('')
let mounted = false
let updates = Promise.resolve()
Object.assign(window, {
  chapter(
    id: string,
    v: number[],
    reload: boolean,
    ack: boolean,
    focus: boolean,
    patch?: { start: number; deleteCount: number; blocks: Paragraph[] },
  ) {
    updates = updates
      .then(async () => {
        if (patch && mounted) {
          blocks.value = [
            ...blocks.value.slice(0, patch.start),
            ...patch.blocks,
            ...blocks.value.slice(patch.start + patch.deleteCount),
          ]
        } else if (reload) {
          const response = await fetch('/chapter')
          if (!response.ok) throw Error('章节不可用')
          blocks.value = await response.json()
        }
        if (id !== chapterId.value) {
          picked?.()
          picked = undefined
          error.value = ''
          chapterId.value = id
          document.body.inert = false
          window.scrollTo(0, 0)
        }
        version.value = v
        if (!mounted) {
          mounted = true
          createApp({
            render: () => {
              const owner = chapterId.value
              return h(Editor, {
                key: owner,
                ref: editor,
                blocks: blocks.value,
                version: version.value,
                client,
                writable: true,
                send: (action: Intent, version: number[]) => send(owner, action, version),
                pickImage: (expected?: string) => pickImage(owner, expected),
                launch: (url: string) => NativeEditor.launch(owner, url),
                busy: busy.value,
                error: error.value,
                ...brush.value,
                ...historyState.value,
                onDirty: (v: boolean) => NativeEditor.dirty(owner, v),
              })
            },
          }).mount('#app')
        }
        await nextTick()
        if (ack) {
          busy.value = false
          const resolve = finish
          finish = undefined
          resolve?.(true)
        }
        if (focus) editor.value?.focus()
      })
      .catch((e) => {
        error.value = String(e)
        busy.value = false
        finish?.(false)
        finish = undefined
      })
  },
  failed(message: string) {
    error.value = message
    busy.value = false
    const resolve = finish
    finish = undefined
    resolve?.(false)
  },
  imagePicked(source?: ImageSource) {
    const resolve = picked
    picked = undefined
    resolve?.(source)
  },
  noteHistory(undo: boolean, redo: boolean) {
    historyState.value = { undo, redo }
  },
  brush(pen: boolean, color: number, width: number) {
    brush.value = { pen, color, width }
  },
  async flush() {
    document.body.inert = true
    let saved = false
    try {
      await updates
      saved = !editor.value || (await editor.value.flush())
    } finally {
      NativeEditor.flushed(saved)
    }
  },
})
NativeEditor.ready()
