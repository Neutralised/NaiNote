import { createApp, h, nextTick, ref, shallowRef } from 'vue'
import Editor from './markdown/Editor.vue'
import type { Paragraph, Intent, ImageSource } from './types'

declare const NativeEditor: {
  send(version: string, action: string): void
  pick(): void
  dirty(value: boolean): void
  ready(): void
  flushed(ticket: number): void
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
function send(action: Intent, v: number[]) {
  if (finish) return Promise.resolve(false)
  busy.value = true
  error.value = ''
  return new Promise<boolean>((resolve) => {
    finish = resolve
    NativeEditor.send(JSON.stringify(v), JSON.stringify(action))
  })
}
function pickImage() {
  if (picked) return Promise.resolve(undefined)
  return new Promise<ImageSource | undefined>((resolve) => {
    picked = resolve
    NativeEditor.pick()
  })
}
let mounted = false
let updates = Promise.resolve()
Object.assign(window, {
  chapter(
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
        version.value = v
        if (!mounted) {
          mounted = true
          createApp({
            render: () =>
              h(Editor, {
                ref: editor,
                blocks: blocks.value,
                version: version.value,
                client,
                writable: true,
                send,
                pickImage,
                busy: busy.value,
                error: error.value,
                ...brush.value,
                ...historyState.value,
                onDirty: (v: boolean) => NativeEditor.dirty(v),
              }),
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
  async flush(ticket: number) {
    if (!editor.value || (await editor.value.flush())) NativeEditor.flushed(ticket)
  },
})
NativeEditor.ready()
