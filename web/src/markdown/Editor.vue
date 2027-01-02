<script setup lang="ts">
import { computed, nextTick, onMounted, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import type { BlockEdit, Client, Intent, Paragraph } from '../types'
import { codeVariables } from './code'
import Menu from './Menu.vue'
import {
  Undo2,
  Redo2,
  Bold,
  Italic,
  Highlighter,
  Strikethrough,
  Code,
  Link2,
  Image,
  PenLine,
  SquareCode,
  Sigma,
  Radical,
  CodeXml,
  TextCursorInput,
} from 'lucide-vue-next'
import { externalLink, openExternal } from '../links'
import Embedded from '../Embedded.vue'
import {
  atomic,
  project,
  pendingPrefix,
  locate,
  visibleOffset,
  splice,
  sameSource,
  difference,
  type Selection,
  type Draft,
} from './document'
import { instant, source, type Surface } from './surface'
const props = defineProps<{
  launch?: (url: string) => void
  pickImage?: (expected?: string) => Promise<import('../types').ImageSource | undefined>
  blocks: Paragraph[]
  version: number[]
  writable: boolean
  client: Pick<Client, 'image'> & Partial<Pick<Client, 'importImage'>>
  send: (action: Intent, version: number[]) => Promise<boolean>
  retry?: () => Promise<boolean>
  idle?: () => Promise<boolean>
  draft?: Draft
  remember?: (value?: Draft) => void
  undo: boolean
  redo: boolean
  busy: boolean
  pen: boolean
  color: number
  width: number
  thinning?: number
  multiply?: boolean
  error: string
}>()
const emit = defineEmits<{ drawing: [boolean]; dirty: [boolean] }>()
const host = ref<HTMLElement>(),
  mode = ref(props.draft?.source ?? false),
  issue = ref(''),
  saveIssue = ref(''),
  dirty = ref(false),
  saving = ref(false)
const doc = computed(() => project(props.blocks))
const objects = shallowRef(new Map<string, HTMLElement>())
const embeds = computed(() =>
  props.blocks.flatMap((b, i) =>
    atomic(b) && objects.value.has(b.id!) ? [{ b, i, el: objects.value.get(b.id!)! }] : [],
  ),
)
let editor: Surface | undefined,
  composing = false,
  timer: number | undefined,
  pending: Promise<boolean> | undefined
let base = doc.value,
  submitted: string | undefined,
  retrying = false,
  disposed = false
function mount(selection: Selection = { anchor: 0, head: 0 }, focus = false) {
  editor?.destroy()
  const nodes = new Map<string, HTMLElement>()
  const clamp = (p: number) => Math.min(doc.value.text.length, p)
  editor = (mode.value ? source : instant)({
    root: host.value!,
    doc: doc.value,
    writable: props.writable,
    selection: { anchor: clamp(selection.anchor), head: clamp(selection.head) },
    input,
    boundary() {
      if (!composing && dirty.value) void flush()
    },
    protected() {
      issue.value = '图片和手写块请使用块上的移动或移除按钮'
    },
    object(i) {
      const key = props.blocks[i].id!
      const existing = nodes.get(key)
      if (existing) return existing
      const el = document.createElement('span')
      el.className = 'embedded'
      el.contentEditable = 'false'
      nodes.set(props.blocks[i].id!, el)
      return el
    },
    check(id, checked) {
      void act({ op: 'check', checked }, id)
    },
  })
  objects.value = nodes
  if (focus) editor.focus()
}
function changed(value: boolean) {
  if (dirty.value === value) return
  dirty.value = value
  emit('dirty', value)
  if (!value) props.remember?.()
}
function remember(text: string) {
  if (editor && dirty.value)
    props.remember?.({
      text,
      positions: editor.positions(),
      selection: editor.selection(),
      source: mode.value,
      submitted,
    })
}
function input(text: string) {
  clearTimeout(timer)
  if (!dirty.value) base = doc.value
  changed(composing || text !== doc.value.text || saving.value)
  remember(text)
  if (!composing && dirty.value && !retrying && !saving.value)
    timer = window.setTimeout(() => void flush(), 180)
}
function compositionStart() {
  if (dirty.value) void flush()
  composing = true
  if (!dirty.value) base = doc.value
  changed(true)
  remember(editor!.read())
}
function compositionEnd() {
  composing = false
  requestAnimationFrame(() => {
    if (editor) {
      input(editor.read())
      void flush()
    }
  })
}
// Apply only the normalization of the acknowledged splice. A second edit can
// already be present, even on the other side of an embedded object.
function accept(raw: string) {
  const surface = editor!
  const current = surface.read()
  const canonical = doc.value.text
  if (canonical !== raw && current !== canonical) {
    const { start, tail } = difference(raw, canonical)
    let from = start,
      to = raw.length - tail
    const insert = canonical.slice(start, canonical.length - tail)
    if (current !== raw) {
      const local = difference(raw, current)
      if (raw.length - local.tail <= from) {
        from += current.length - raw.length
        to += current.length - raw.length
      } else if (local.start < to) return // The user edited the same source. Parse it afresh.
    }
    const { anchor, head } = surface.selection()
    const map = (p: number) =>
      p <= from
        ? p
        : p >= to
          ? p + insert.length - (to - from)
          : from + Math.min(p - from, insert.length)
    let selection = { anchor: map(anchor), head: map(head) }
    if (current === raw && !mode.value && anchor === head) {
      const empty = doc.value.parts.find(
        (p) => p.block.kind === 'codeBlock' && !p.block.text && head === p.end - 1,
      )
      if (empty) selection = { anchor: empty.syntax[0][1], head: empty.syntax[0][1] }
    }
    surface.insert(from, to, insert, selection)
    // A protected range can reject a transaction. Never resubmit the same diff indefinitely.
    if (surface.read() === current) throw Error('原稿格式未能更新，请检查选区后重试')
  }
}
async function persist() {
  if (!editor || composing) return false
  saving.value = true
  try {
    while (dirty.value && !disposed) {
      if (retrying) {
        if (props.retry && !(await props.retry())) return false
        await nextTick()
        retrying = false
        base = doc.value
      }
      if (props.idle && !(await props.idle())) return false
      if (disposed || composing) return false
      const current = doc.value
      if (!sameSource(base, current)) throw Error('章节已变化，请重新定位选区')
      if (submitted !== undefined) {
        const raw = submitted
        submitted = undefined
        accept(raw)
      }
      const value = editor.read()
      if (value === current.text) {
        editor.refresh(current)
        saveIssue.value = ''
        changed(false)
        break
      }
      const action = splice(current, value, editor.positions())
      const start = current.parts[action.from.block].start + action.from.offset
      const tail = current.parts[action.to.block].start + action.to.offset
      submitted = current.text.slice(0, start) + action.text + current.text.slice(tail)
      remember(value)
      if (!(await props.send(action, props.version))) {
        retrying = !!props.retry
        if (!retrying) submitted = undefined
        saveIssue.value = props.error || '尚未保存，请重试'
        return false
      }
      await nextTick()
      base = doc.value
    }
    return !dirty.value
  } catch (e) {
    saveIssue.value = String(e)
    return false
  } finally {
    saving.value = false
  }
}
function flush(): Promise<boolean> {
  clearTimeout(timer)
  return (pending ??= persist().finally(() => (pending = undefined)))
}
async function act(action: BlockEdit | { op: 'undo' } | { op: 'redo' }, id?: string) {
  const before = action.op === 'moveBlock' ? props.blocks.findIndex((b) => b.id === id) : 0
  if (!(await flush()) || disposed) return false
  let intent: Intent
  if (action.op === 'undo' || action.op === 'redo') intent = action
  else {
    const block = props.blocks.findIndex((b) => b.id === id)
    if (block < 0) return false
    intent =
      action.op === 'moveBlock'
        ? { ...action, block, before: action.before + block - before }
        : { ...action, block }
  }
  const ok = await props.send(intent, props.version)
  issue.value = ok ? '' : props.error || '操作未保存，请重试'
  return ok
}
async function switchMode(next: boolean) {
  if (mode.value === next || !(await flush()) || !editor) return
  const sel = editor.selection(),
    pos = editor.caretTop()
  selectedLink.value = ''
  mode.value = next
  mount(sel, true)
  await nextTick()
  const parent = host.value!.closest('.reader') ?? document.scrollingElement
  const top = editor.caretTop()
  if (parent && pos !== undefined && top !== undefined) parent.scrollTop += top - pos
}
function wrap(left: string, right = '', placeholder = '') {
  if (!editor || composing) return
  const { anchor, head } = editor.selection(),
    from = Math.min(anchor, head),
    to = Math.max(anchor, head)
  const body = editor.read().slice(from, to) || placeholder
  const start = from + left.length
  editor.insert(from, to, left + body + right, {
    anchor: start,
    head: start + body.length,
  })
  editor.focus()
  void flush()
}
async function paragraph(prefix: string) {
  if (!editor || composing || !(await flush())) return
  if (props.blocks[locate(doc.value, editor.selection().head).block].kind !== 'textBlock') {
    issue.value = '段落样式仅适用于正文'
    return
  }
  const { head } = editor.selection(),
    text = editor.read(),
    start = text.slice(0, head).lastIndexOf('\n') + 1
  const n = pendingPrefix(text.slice(start).split('\n', 1)[0]).length
  const pos = Math.max(start + prefix.length, head + prefix.length - n)
  editor.insert(start, start + n, prefix, { anchor: pos, head: pos })
  editor.focus()
  void flush()
}
const selectedLink = ref('')
const linkPosition = ref({})
function selectLink(event: MouseEvent) {
  const link = (event.target as HTMLElement).closest<HTMLElement>('.link[title]')
  selectedLink.value = externalLink(link?.title) ?? ''
  if (!selectedLink.value || !link) return
  const root = link.closest<HTMLElement>('.md')!
  const bounds = root.getBoundingClientRect()
  const line =
    Array.from(link.getClientRects()).find(
      (rect) => event.clientY >= rect.top && event.clientY <= rect.bottom,
    ) ?? link.getBoundingClientRect()
  const above = event.clientY > window.innerHeight / 2
  const y = (((above ? line.top : line.bottom) - bounds.top) * root.offsetHeight) / bounds.height
  linkPosition.value = { top: `${y}px`, transform: above ? 'translateY(-100%)' : 'none' }
}
async function launchLink() {
  const url = selectedLink.value
  selectedLink.value = ''
  try {
    if (props.launch) props.launch(url)
    else await openExternal(url)
  } catch {
    issue.value = '无法打开链接，请检查系统默认应用'
  }
}
const field = ref<HTMLInputElement>(),
  draft = ref(''),
  target = ref<string>()
watch(
  () => props.blocks,
  (blocks) => {
    if (target.value && target.value !== 'link' && !blocks.some((b) => b.id === target.value))
      target.value = undefined
  },
)
async function editField(index: number | 'link') {
  target.value = index === 'link' ? index : props.blocks[index].id!
  draft.value = index === 'link' ? '' : props.blocks[index].text
  await nextTick()
  field.value?.focus()
}
function confirmField() {
  if (target.value === 'link') {
    const url = draft.value.trim()
    if (!externalLink(url) && !/^#(?:unit|block):\S+$/.test(url)) {
      issue.value = '请输入有效的链接地址'
      return
    }
    issue.value = ''
    wrap('[', `](${url})`, '链接文字')
  } else if (target.value !== undefined)
    void act({ op: 'caption', text: draft.value }, target.value)
  target.value = undefined
}
const file = ref<HTMLInputElement>()
async function embed(image?: File | true) {
  if (!editor || !(await flush())) return
  const at = editor.selection().head,
    { block } = locate(doc.value, at),
    p = doc.value.parts[block]
  if (p.block.kind !== 'textBlock') {
    issue.value = '请在正文段落中选择插入位置'
    return
  }
  const version = props.version
  try {
    const source =
      image === true
        ? await props.pickImage?.()
        : image
          ? await props.client.importImage?.(image)
          : undefined
    if (image && !source) return
    const content: Extract<Intent, { op: 'embed' }>['content'] = source
      ? { kind: 'imageBlock', text: '', source }
      : { kind: 'inkBlock' }
    if (!(await props.send({ op: 'embed', block, offset: visibleOffset(p, at), content }, version)))
      issue.value = props.error || '插入失败，请重新选择位置'
  } catch (e) {
    issue.value = String(e)
  }
}
function chooseFile() {
  const image = file.value?.files?.[0]
  if (image) void embed(image)
  if (file.value) file.value.value = ''
}
const formats = [
  { name: '粗体', token: '**', icon: Bold },
  { name: '斜体', token: '*', icon: Italic },
  { name: '高亮', token: '==', icon: Highlighter },
  { name: '删除线', token: '~~', icon: Strikethrough },
  { name: '代码', token: '`', icon: Code },
]
function key(e: KeyboardEvent) {
  if (e.target instanceof HTMLInputElement) return
  if ((e.metaKey || e.ctrlKey) && ['z', 'y'].includes(e.key.toLowerCase())) {
    e.preventDefault()
    e.stopPropagation()
    if (!composing && props.writable)
      void act({
        op: e.shiftKey || e.key.toLowerCase() === 'y' ? 'redo' : 'undo',
      })
  }
}
watch([() => props.blocks, () => props.writable], () => {
  if (!editor || saving.value || dirty.value || composing) return
  mount(editor.selection(), host.value!.contains(document.activeElement))
})
onMounted(() => {
  const saved = props.draft
  mount(saved?.selection, props.writable)
  if (!saved || !editor) return
  const old = [-1, ...editor.positions(), doc.value.text.length]
  const next = [-1, ...saved.positions, saved.text.length]
  // Restore each editable span separately, leaving the embedded widgets intact.
  for (let i = old.length - 1; i > 0; i--) {
    const start = old[i - 1] + 1
    const text = saved.text.slice(next[i - 1] + 1, next[i])
    if (text !== doc.value.text.slice(start, old[i]))
      editor.insert(start, old[i], text, { anchor: start, head: start })
  }
  const { head } = saved.selection
  editor.insert(head, head, '', saved.selection)
  if (saved.submitted !== undefined) accept(saved.submitted)
  input(editor.read())
  if (!dirty.value) props.remember?.()
})
onBeforeUnmount(() => {
  disposed = true
  clearTimeout(timer)
  editor?.destroy()
  editor = undefined
})
defineExpose({ flush, focus: () => editor?.focus() })
</script>
<template>
  <section class="md" :style="codeVariables" @keydown.capture="key">
    <div class="md-bar" @mousedown.prevent>
      <template v-if="writable">
        <button
          class="md-history"
          aria-label="撤销笔记操作"
          title="撤销笔记操作 (Ctrl+Z)"
          :disabled="busy || (!dirty && !undo)"
          @click="act({ op: 'undo' })"
        >
          <Undo2 />
        </button>
        <button
          class="md-history"
          aria-label="重做笔记操作"
          title="重做笔记操作 (Ctrl+Y)"
          :disabled="busy || dirty || !redo"
          @click="act({ op: 'redo' })"
        >
          <Redo2 />
        </button>
        <Menu label="段落">
          <button @click="paragraph('')">正文</button>
          <button v-for="n in 6" :key="n" @click="paragraph('#'.repeat(n) + ' ')">
            标题 {{ n }}
          </button>
          <button
            v-for="[name, prefix] in [
              ['引用', '> '],
              ['无序列表', '- '],
              ['有序列表', '1. '],
              ['任务', '- [ ] '],
            ]"
            :key="name"
            @click="paragraph(prefix)"
          >
            {{ name }}
          </button>
        </Menu>
        <Menu label="格式">
          <button
            v-for="{ name, token, icon } in formats"
            :key="name"
            @click="wrap(token, token, name)"
          >
            <component :is="icon" />{{ name }}
          </button>
        </Menu>
        <Menu label="插入">
          <button @click="wrap('$', '$', 'x')"><Radical />行内公式</button>
          <button @click="wrap('\n$$', '$$\n', 'x^2')"><Sigma />独立公式</button>
          <button @click="wrap('\n```\n', '\n```\n', '代码')"><SquareCode />代码块</button>
          <button @click="editField('link')"><Link2 />链接</button>
          <button @click="pickImage ? embed(true) : file?.click()"><Image />图片</button>
          <button @click="embed()"><PenLine />手写块</button>
        </Menu>
        <input
          hidden
          ref="file"
          aria-label="图片原件"
          type="file"
          accept="image/png,image/jpeg,image/webp"
          @change="chooseFile"
        />
      </template>
      <button
        class="md-switch"
        :title="mode ? '返回即时编辑' : '切换到 Markdown 源码'"
        @click="switchMode(!mode)"
      >
        <TextCursorInput v-if="mode" /><CodeXml v-else />{{ mode ? '即时编辑' : '源码' }}
      </button>
    </div>
    <div v-if="selectedLink" class="selected-link" :style="linkPosition">
      <span>{{ selectedLink }}</span><button @click="launchLink">打开链接</button>
      <button @click="selectedLink = ''">关闭</button>
    </div>
    <form
      v-if="target !== undefined"
      @submit.prevent="confirmField"
      @keydown.esc="target = undefined"
    >
      <label
        >{{ target === 'link' ? '链接地址' : '图片说明' }}
        <input
          ref="field"
          v-model="draft"
          :placeholder="target === 'link' ? 'https://、mailto: 或内部目标' : ''"
      /></label>
      <button>确定</button><button type="button" @click="target = undefined">取消</button>
    </form>
    <div
      @compositionstart="compositionStart"
      @compositionend="compositionEnd"
      @paste.capture="flush"
      class="editing-area"
      ref="host"
      @click.capture="selectLink"
      @keydown="selectedLink = ''"
      @click.self="editor?.focus()"
      @focusout="flush"
    />
    <div role="alert" v-if="saveIssue">{{ saveIssue }} <button @click="flush">重试保存原稿</button></div>
    <div role="alert" v-if="issue">{{ issue }} <button @click="issue = ''">关闭提示</button></div>
    <Teleport v-for="{ i, b, el } in embeds" :key="b.id!" :to="el">
      <Embedded
        :pick-image="pickImage"
        :writable="writable"
        :index="i"
        :count="blocks.length"
        :client="client"
        :busy="busy"
        :block="b"
        :pen="pen"
        :color="color"
        :width="width"
        :thinning="thinning"
        :multiply="multiply"
        @drawing="emit('drawing', $event)"
        :save="(edit) => act(edit, b.id!)"
        @edit="editField(i)"
      />
    </Teleport>
  </section>
</template>
<style>
.md .selected-link {
  position: absolute;
  inset-inline: 0;
  z-index: 2;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 12px;
  background: #edf6f3;
  font-size: 14px;
}
.md .selected-link span {
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
  max-height: 5em;
  overflow: auto;
}
.md .selected-link button {
  color: #00685c;
}
.md {
  position: relative;
  font:
    16px/1.75 system-ui,
    sans-serif;
  min-width: 0;
  overflow-wrap: anywhere;
  container-type: inline-size;
  --writing-height: clamp(230px, 54vh, 620px);
  color: #26312f;
}
.md-bar {
  display: flex;
  align-items: center;
  border-block: 1px solid #e8eeec;
  padding: 3px 0;
  color: #455854;
  font-size: 13px;
  position: relative;
  background: white;
  z-index: 3;
}
.md-switch {
  display: flex;
  align-items: center;
  gap: 6px;
  min-height: 36px;
  margin-left: auto;
  font: inherit;
  color: #356b60;
  cursor: pointer;
  background: none;
  padding: 0 9px;
  white-space: nowrap;
}
.md-switch svg {
  width: 17px;
  height: 17px;
}
.md form {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
  font-size: 14px;
  padding: 10px 2px;
}
.md form input {
  max-width: 50cqw;
  padding: 6px 8px;
  border: 1px solid #d6e2df;
  border-radius: 5px;
}
@container (max-width:405px) {
  .md-bar .md-menu > button,
  .md-switch {
    padding: 0 5px;
    gap: 2px;
  }
  .md-bar .md-menu:nth-child(5) .md-options {
    left: -48px;
  }
}
@container (max-width:322px) {
  .md-bar .md-menu > button svg,
  .md-switch svg {
    display: none;
  }
}
@font-face {
  font-family: NaiNoteMono;
  src: url('@expo-google-fonts/roboto-mono/400Regular/RobotoMono_400Regular.ttf') format('truetype');
}
@font-face {
  font-family: NaiNoteEmoji;
  src: url('@expo-google-fonts/noto-emoji/400Regular/NotoEmoji_400Regular.ttf') format('truetype');
  font-display: swap;
}
@font-face {
  font-family: NaiNoteBody;
  src: url('@expo-google-fonts/noto-sans-sc/400Regular/NotoSansSC_400Regular.ttf')
    format('truetype');
  font-display: swap;
}
.md-history {
  background: none;
  border: 0;
  padding: 0 7px;
  min-height: 36px;
  color: inherit;
  cursor: pointer;
  display: grid;
  place-items: center;
}
.md-history svg {
  width: 17px;
  height: 17px;
}
.md-history:disabled {
  opacity: 0.4;
  cursor: default;
}
.md .editing-area {
  position: relative;
  padding: clamp(14px, 3cqw, 30px) clamp(3px, 3cqw, 32px) 0;
  cursor: text;
}
.md .ProseMirror[data-empty='true']::before {
  content: '开始写作…';
  color: #81918e;
  position: absolute;
  pointer-events: none;
}
.md .ProseMirror {
  font-family: NaiNoteBody, NaiNoteEmoji, sans-serif;
  position: relative;
  white-space: pre-wrap;
  outline: none;
  min-height: var(--writing-height);
  word-break: break-word;
  caret-color: #00685c;
}
.md .syntax,
.md .tex-source {
  font-size: 0 !important;
  line-height: 0;
  color: transparent;
}
.md .live-source {
  font:
    16px/1.55 Consolas,
    monospace !important;
  color: #182934 !important;
  background: #f4f5f7;
  white-space: pre-wrap;
}
.md .block-source {
  display: block;
  padding: 8px 66px 8px 12px;
  border-radius: 5px 5px 0 0;
  box-shadow: inset 0 0 0 1px #edf0f2;
}
.md .math-done {
  float: right;
  position: relative;
  z-index: 1;
  margin: 3px 5px 0 0;
  border: 0;
  background: transparent;
  color: #46665e;
  font: 13px system-ui;
  cursor: pointer;
  padding: 7px;
}
.md .live-math {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  vertical-align: middle;
  color: #647574;
  font-size: 14px;
  padding: 4px 10px;
  max-width: 100%;
  overflow: auto;
}
.md .live-math img {
  font-size: 18px;
  max-width: none;
  flex: none;
}
.md .inline-source {
  color: #963cb7;
  caret-color: #132f28;
}
.md .inline-delimiter {
  color: #8a9797;
  caret-color: #132f28;
}
.md .inline-preview {
  position: absolute;
  z-index: 2;
  pointer-events: none;
  background: #101112;
  color: white;
  padding: 10px 14px;
  border-radius: 6px;
  box-shadow: 0 2px 8px #0002;
  overflow: visible;
  width: max-content;
  max-width: 100%;
  flex-direction: column;
}
.md .inline-preview::before {
  content: '';
  position: absolute;
  top: -5px;
  left: clamp(9px, var(--pointer), 100% - 9px);
  transform: translateX(-50%) rotate(45deg);
  width: 10px;
  height: 10px;
  background: #101112;
}
.md .inline-preview img {
  filter: invert(1);
  max-width: 100%;
  max-height: 8em;
  object-fit: contain;
}
.md .block-preview {
  display: flex;
  flex-direction: column;
  align-items: safe center;
  gap: 12px;
  width: 100%;
  min-height: 88px;
  padding: 20px 12px;
  border: 1px solid #e3e9eb;
  border-top: 0;
  border-radius: 0 0 5px 5px;
  box-shadow: 0 1px 1px #1a344326;
}
.md .block-preview img,
.md img.display {
  font-size: 21px;
}
.md .math-error {
  display: block;
  max-width: 100%;
  padding: 2px 6px;
  background: #fff4a6;
  color: #b32017;
  font:
    15px/1.5 Consolas,
    monospace;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.md .math-error.display {
  width: fit-content;
  cursor: text;
}
.md .display-tex {
  white-space: normal;
}
.md .display-row {
  position: relative;
  display: inline-flex;
  vertical-align: middle;
  margin: 22px 0 10px;
  width: 100%;
  justify-content: center;
  align-items: center;
  min-height: 44px;
  padding: 6px 0;
}
.md [contenteditable='true'] .display-row {
  cursor: text;
  transition: background-color 190ms ease-out;
}
.md [contenteditable='true'] .display-row::after {
  content: '公式  </>';
  position: absolute;
  top: 0;
  right: 0;
  transform: translateY(-100%);
  background: #f4f5f7;
  color: #647574;
  padding: 1px 9px;
  font: 12px/1.55 system-ui;
  opacity: 0;
  pointer-events: none;
  transition: opacity 190ms ease-out;
}
.md [contenteditable='true'] .display-row:hover {
  background-color: #f4f5f7;
}
.md [contenteditable='true'] .display-row:hover::after {
  opacity: 1;
}
@media (prefers-reduced-motion: reduce) {
  .md [contenteditable='true'] .display-row,
  .md [contenteditable='true'] .display-row::after {
    transition: none;
  }
}
.md .table-row {
  display: grid;
  border: 1px solid #c9d5d3;
  border-bottom: 0;
  background: white;
  line-height: 1.55;
  cursor: text;
}
.md .table-row > span {
  padding: 6px 9px;
  box-shadow: inset -1px -1px #dce4e2;
  overflow-wrap: anywhere;
  min-height: 1.55em;
}
.md .table-row > span:hover { background: #edf7f5; }
.md .table-head { font-weight: 700; background: #eff5f4; }
.md .table-source {
  display: block;
  padding: 6px 10px;
  background: #f2f7f6;
  box-shadow: inset 3px 0 #61a698;
  font: 14px/1.65 NaiNoteMono, NaiNoteBody, NaiNoteEmoji, monospace;
}
.md .relative { color: #31685f; text-decoration: underline dotted; }
.md .underline { text-decoration: underline; }
.md .sub, .md .sup { font-size: 75%; line-height: 0; }
.md .sub { vertical-align: sub; }
.md .sup { vertical-align: super; }
.md .md-rule {
  display: inline-block;
  width: 100%;
  color: transparent;
  background: linear-gradient(#bac5c3, #bac5c3) center / 100% 1px no-repeat;
}
.md .heading,
.md .bold {
  font-weight: 700;
}
.md .italic {
  font-style: italic;
}
.md .strikethrough {
  text-decoration: line-through;
}
.md .highlight {
  background: #ffdf80;
}
.md .quote {
  border-left: 3px solid #61a698;
  padding-left: 10px;
}
.md .link {
  color: #096259;
  text-decoration: underline;
}
.md .code {
  background: #edf3f1;
  font-family: NaiNoteMono, NaiNoteBody, NaiNoteEmoji, monospace;
}
.md .fence {
  display: none;
}
.md .fenced {
  display: block;
  margin: 12px 0 var(--code-gap);
  padding: var(--code-insetY) var(--code-insetX);
  border: 1px solid var(--code-border);
  border-radius: var(--code-radius);
  background: var(--code-background);
  color: var(--code-foreground);
  font:
    var(--code-size)/var(--code-leading) NaiNoteMono,
    NaiNoteBody,
    NaiNoteEmoji,
    monospace;
  tab-size: var(--code-tabs);
  white-space: pre-wrap;
  word-break: break-all;
}
.md .code-language {
  display: inline-block;
  width: min(var(--code-labelWidth), 50%);
  height: var(--code-labelHeight);
  margin-left: max(50%, 100% - var(--code-labelWidth));
  padding: 3px 8px;
  font:
    var(--code-labelSize)/1.5 NaiNoteMono,
    NaiNoteBody,
    NaiNoteEmoji,
    monospace;
  text-align: center;
  color: var(--code-label);
  background: var(--code-background);
  border: 1px solid var(--code-labelBorder);
  border-radius: 4px;
  box-shadow: 0 1px 1px #20394642;
}
.md .code-language::placeholder {
  color: var(--code-label);
}
.md ::highlight(nn-keyword) {
  color: var(--code-keyword);
}
.md ::highlight(nn-string) {
  color: var(--code-string);
}
.md ::highlight(nn-value) {
  color: var(--code-value);
}
.md ::highlight(nn-comment) {
  color: var(--code-comment);
}
.md .equation {
  max-width: 100%;
  vertical-align: middle;
  cursor: text;
}
.md .display {
  display: block;
  margin: 0 auto;
}
.md [role='alert'] {
  color: #a34922;
}
.md .selected-object + .embedded {
  outline: 2px solid Highlight;
}
.md .embedded {
  display: block;
  cursor: default;
}
.md .cm-content {
  font:
    15px/1.7 Consolas,
    monospace;
  min-height: var(--writing-height);
}
.md .cm-editor.cm-focused {
  outline: none;
}
</style>
