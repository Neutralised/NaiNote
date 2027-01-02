import { createApp, h, nextTick, ref, shallowRef } from 'vue'
import { DEFAULT_THINNING } from './ink'
import { BASE_BRUSH_WIDTH } from './palette'
import Editor from './markdown/Editor.vue'
import type { Draft } from './markdown/document'
import type { Paragraph, Intent, ImageSource } from './types'

declare const NativeEditor: {
  send(owner: string, version: string, sourceHash: string, action: string): void
  pick(owner: string, expected: string): void
  launch(owner: string, url: string): void
  remember(owner: string, draft: string | null): void
  ready(): void
  flushed(saved: boolean): void
}
const blocks = shallowRef<Paragraph[]>([]),
  version = shallowRef<number[]>([]),
  busy = ref(false),
  error = ref('')
const historyState = ref({ undo: false, redo: false })
const brush = ref({ pen: false, color: 0, width: BASE_BRUSH_WIDTH, thinning: DEFAULT_THINNING, multiply: false })
const editor = ref<InstanceType<typeof Editor>>()
let pending: { promise: Promise<boolean>; resolve: (saved: boolean) => void } | undefined,
  picked: ((image?: ImageSource) => void) | undefined
const client = {
  async image(hash: string) {
    const response = await fetch('/images/' + hash)
    if (!response.ok) throw Error('图片不可用')
    return response.arrayBuffer()
  },
}
function send(owner: string, action: Intent, v: number[]) {
  if (owner !== chapterId.value || pending) return Promise.resolve(false)
  busy.value = true
  error.value = ''
  let resolve!: (saved: boolean) => void
  const promise = new Promise<boolean>((done) => {
    resolve = done
  })
  pending = { promise, resolve }
  NativeEditor.send(owner, JSON.stringify(v), sourceHash, JSON.stringify(action))
  return promise
}
function complete(saved: boolean, message = '') {
  error.value = message
  busy.value = false
  pending?.resolve(saved)
  pending = undefined
}
function pickImage(owner: string, expected = '') {
  if (picked) return Promise.resolve(undefined)
  return new Promise<ImageSource | undefined>((resolve) => {
    picked = resolve
    NativeEditor.pick(owner, expected)
  })
}
const chapterId = ref('')
let sourceHash = ''
let mounted = false
let updates = Promise.resolve()
Object.assign(window, {
  chapter(
    id: string,
    v: number[],
    hash: string,
    reload: boolean,
    ack: boolean,
    focus: boolean,
    patch?: { start: number; deleteCount: number; blocks: Paragraph[] },
    draft?: Draft & { sourceHash: string },
  ) {
    updates = updates
      .then(async () => {
        if (ack && id !== chapterId.value) return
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
          if (pending) complete(false)
          picked?.()
          picked = undefined
          error.value = ''
          chapterId.value = id
          document.body.inert = false
          window.scrollTo(0, 0)
        }
        version.value = v
        sourceHash = hash
        if (!mounted) {
          mounted = true
          // Only reconcile a submitted splice if this chapter changed while the WebView was gone.
          if (draft && draft.sourceHash === hash) draft.submitted = undefined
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
                draft: owner === id ? draft : undefined,
                remember: (saved?: Draft) =>
                  NativeEditor.remember(
                    owner,
                    saved ? JSON.stringify({ ...saved, sourceHash }) : null,
                  ),
              })
            },
          }).mount('#app')
          draft = undefined
        }
        await nextTick()
        if (ack) complete(true)
        if (focus) editor.value?.focus()
      })
      .catch((e) => complete(false, String(e)))
  },
  failed(owner: string, message: string) {
    if (owner === chapterId.value) complete(false, message)
  },
  imagePicked(source?: ImageSource) {
    const resolve = picked
    picked = undefined
    resolve?.(source)
  },
  noteHistory(undo: boolean, redo: boolean) {
    historyState.value = { undo, redo }
  },
  brush(pen: boolean, color: number, width: number, thinning: number, multiply: boolean) {
    brush.value = { pen, color, width, thinning, multiply }
  },
  async flush() {
    // Blurring commits an IME composition before we inspect the editor document.
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur()
    document.body.inert = true
    let saved = false
    try {
      await updates
      if (pending && !(await pending.promise)) return
      saved = !!editor.value && (await editor.value.flush())
    } finally {
      NativeEditor.flushed(saved)
    }
  },
})
NativeEditor.ready()
