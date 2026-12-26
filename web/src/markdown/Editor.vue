<script setup lang="ts">
import { computed, nextTick, onMounted, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import type { Client, Intent, Paragraph } from '../types'
import Embedded from '../Embedded.vue'
import { atomic, project, locate, visibleOffset, splice, type Selection } from './document'
import { instant, source, type Surface } from './surface'
const props = defineProps<{
  pickImage?: () => Promise<import('../types').ImageSource | undefined>
  blocks: Paragraph[]
  version: number[]
  writable: boolean
  client: Pick<Client, 'image'> & Partial<Pick<Client, 'importImage'>>
  send: (action: Intent, version: number[]) => Promise<boolean>
  retry?: () => Promise<boolean>
  busy: boolean
  pen: boolean
  color: number
  width: number
  error: string
}>()
const emit = defineEmits<{ drawing: [boolean]; dirty: [boolean] }>()
const host = ref<HTMLElement>(),
  mode = ref(false),
  issue = ref(''),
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
let base: number[] | undefined,
  failed: string | undefined,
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
    check(i) {
      void act({ op: 'check', block: i, checked: !props.blocks[i].checked })
    },
  })
  objects.value = nodes
  if (focus) editor.focus()
}
function changed(value: boolean) {
  if (dirty.value === value) return
  dirty.value = value
  emit('dirty', value)
}
function input(text: string) {
  clearTimeout(timer)
  if (!dirty.value) base = props.version
  changed(composing || text !== doc.value.text || saving.value)
  if (!composing && dirty.value && failed === undefined)
    timer = window.setTimeout(() => void flush(), 180)
}
function compositionStart() {
  if (dirty.value) void flush()
  composing = true
  if (!dirty.value) base = props.version
  changed(true)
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
async function persist() {
  if (!editor || composing) return false
  while (dirty.value && !disposed) {
    if (failed !== undefined && !props.retry && doc.value.text === failed) {
      base = props.version
      failed = undefined
      issue.value = ''
      if (editor.read() === doc.value.text) editor.refresh(doc.value)
    }
    const value = editor.read()
    if (value === doc.value.text && failed === undefined) {
      changed(false)
      break
    }
    let submitted = failed ?? value
    saving.value = true
    try {
      if (failed !== undefined && props.retry) {
        if (!(await props.retry())) return false
      } else {
        const action = splice(doc.value, value, editor.positions())
        const tail = doc.value.parts[action.to.block].start + action.to.offset
        const start = doc.value.parts[action.from.block].start + action.from.offset
        submitted = doc.value.text.slice(0, start) + action.text + doc.value.text.slice(tail)
        if (!(await props.send(action, base ?? props.version))) {
          if (props.retry) failed = submitted
          issue.value = props.error || '尚未保存，请重试'
          return false
        }
      }
      await nextTick()

      failed = undefined
      issue.value = ''
      base = props.version
      if (disposed) return true
      if (composing) return false
      if (editor.read() === submitted) {
        changed(false)
        if (editor.read() !== doc.value.text)
          mount(editor.selection(), host.value!.contains(document.activeElement))
        else editor.refresh(doc.value)
      }
    } catch (e) {
      issue.value = String(e)
      return false
    } finally {
      saving.value = false
    }
  }
  return !dirty.value
}
function flush(): Promise<boolean> {
  clearTimeout(timer)
  return (pending ??= persist().finally(() => (pending = undefined)))
}
async function act(action: Intent) {
  if (await flush()) {
    const ok = await props.send(action, props.version)
    issue.value = ok ? '' : props.error || '操作未保存，请重试'
    return ok
  }
  return false
}
async function switchMode(next: boolean) {
  if (mode.value === next || !(await flush()) || !editor) return
  const sel = editor.selection(),
    pos = editor.caretTop()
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
  const n = text.slice(start).match(/^(?:#{1,6} |[>*] |\d+\. |- (?:\[[x ]\] )?)/)?.[0].length ?? 0
  const pos = Math.max(start + prefix.length, head + prefix.length - n)
  editor.insert(start, start + n, prefix, { anchor: pos, head: pos })
  editor.focus()
  void flush()
}
const field = ref<HTMLInputElement>(),
  draft = ref(''),
  target = ref<number | 'link'>()
async function editField(index: number | 'link') {
  target.value = index
  draft.value = index === 'link' ? '' : props.blocks[index].text
  await nextTick()
  field.value?.focus()
}
function confirmField() {
  if (target.value === 'link') {
    const url = draft.value.trim()
    if (!/^(?:https?:\/\/|mailto:|#(?:unit|block):)\S+$/.test(url)) {
      issue.value = '请输入有效的链接地址'
      return
    }
    wrap('[', `](${url})`, '链接文字')
  } else if (target.value !== undefined)
    void act({ op: 'write', block: target.value, text: draft.value })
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
    const content = source ? { kind: 'imageBlock', text: '', source } : { kind: 'inkBlock' }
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
function setParagraph(event: Event) {
  const select = event.target as HTMLSelectElement
  paragraph(select.value)
  select.selectedIndex = 0
}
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
onMounted(() => mount())
onBeforeUnmount(() => {
  disposed = true
  clearTimeout(timer)
  editor?.destroy()
  editor = undefined
})
defineExpose({ flush, focus: () => editor?.focus() })
</script>
<template>
  <section class="md" @keydown.capture="key">
    <nav @mousedown.prevent>
      <button :aria-pressed="!mode" @click="switchMode(false)">即时编辑</button
      ><button :aria-pressed="mode" @click="switchMode(true)">源码</button>
      <template v-if="writable">
        <select aria-label="段落样式" @mousedown.stop @change="setParagraph">
          <option disabled selected>段落样式</option>
          <option value="">正文</option>
          <option v-for="n in 6" :key="n" :value="'#'.repeat(n) + ' '">标题 {{ n }}</option>
          <option value="> ">引用</option>
          <option value="- ">无序列表</option>
          <option value="1. ">有序列表</option>
          <option value="- [ ] ">任务</option>
        </select>
        <button
          v-for="[name, token] in [
            ['粗体', '**'],
            ['斜体', '*'],
            ['高亮', '=='],
            ['删除线', '~~'],
            ['代码', '`'],
            ['行内公式', '$'],
          ]"
          :key="name"
          @click="wrap(token, token, name)"
        >
          {{ name }}
        </button>
        <button @click="editField('link')">链接</button
        ><button @click="wrap('\n```\n', '\n```\n', '代码')">代码块</button
        ><button @click="wrap('\n$$', '$$\n', 'x^2')">独立公式</button>
        <button @click="pickImage ? embed(true) : file?.click()">图片</button
        ><input
          hidden
          ref="file"
          aria-label="图片原件"
          type="file"
          accept="image/png,image/jpeg,image/webp"
          @change="chooseFile"
        />
        <button @click="embed()">手写块</button>
      </template>
    </nav>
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
      @click.self="editor?.focus()"
      @focusout="flush"
    />
    <div role="alert" v-if="issue">{{ issue }} <button @click="flush">重试保存批注</button></div>
    <Teleport v-for="{ i, b, el } in embeds" :key="b.id!" :to="el">
      <Embedded
        :index="i"
        :count="blocks.length"
        :client="client"
        :busy="busy"
        :block="b"
        :pen="pen"
        :color="color"
        :width="width"
        @drawing="emit('drawing', $event)"
        :save="(edit) => act({ ...edit, block: i })"
        @edit="editField(i)"
      />
    </Teleport>
  </section>
</template>
<style>
.md {
  font:
    16px/1.75 system-ui,
    sans-serif;
  color: #203b36;
  min-width: 0;
  overflow-wrap: anywhere;
}
.md nav {
  display: flex;
  gap: 4px;
  align-items: center;
  flex-wrap: wrap;
  border-block: 1px solid #dce8e5;
  padding: 6px 0;
}
.md nav :is(button, select) {
  font: inherit;
  font-size: 13px;
  border: 0;
  padding: 5px 8px;
  border-radius: 6px;
  color: #375d54;
  background: #f1f6f5;
  cursor: pointer;
}
.md nav button[aria-pressed='true'] {
  background: #196454;
  color: white;
}
.md nav button:hover {
  box-shadow: inset 0 0 0 1px #519887;
}
.md .editing-area {
  padding: 14px 4px;
  cursor: text;
  min-height: 90px;
}
.md .ProseMirror {
  position: relative;
  white-space: pre-wrap;
  outline: none;
  min-height: 72px;
  word-break: break-word;
}
.md .syntax,
.md .tex-source {
  font-size: 0 !important;
  line-height: 0;
  color: transparent;
}
.md .editing-tex + .tex-source {
  font: 16px monospace !important;
  color: #095e50;
  background: #e8f5f3;
}
.md img.equation.editing-tex {
  display: none;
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
.md .code,
.md .fenced {
  background: #edf3f1;
  font-family: monospace;
}
.md .fenced {
  display: inline-block;
  min-width: 90%;
  padding: 10px;
}
.md .equation {
  max-width: 100%;
  vertical-align: middle;
  cursor: text;
}
.md .display {
  display: block;
  margin: 8px auto;
}
.md .invalid-formula,
.md [role='alert'] {
  color: #a34922;
}
.md .embedded {
  display: block;
  cursor: default;
}
.md .cm-content {
  min-height: 72px;
}
.md .cm-editor.cm-focused {
  outline: none;
}
</style>
