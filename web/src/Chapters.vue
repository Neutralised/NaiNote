<script setup lang="ts">
import { nextTick, ref, shallowRef } from 'vue'
import { argbToCss } from './ink'
import ChapterMode from './ChapterMode.vue'
import Paper from './Paper.vue'
import type { PenEdit } from './types'
import Embedded from './Embedded.vue'
import type { Client, Chapter, View, Paragraph, Edit, Intent } from './types'
const props = defineProps<{
  paperProps: Omit<InstanceType<typeof Paper>['$props'], 'page' | 'pdf'>
  pens: Map<string, PenEdit[]>
  onHandwrite: () => void
  client: Client
  pen: boolean
  width: number
  color: number
  items: Chapter[]
  view: View
  index: number
  frozen: boolean
  busy: boolean
  error: string
  retry?: () => Promise<boolean>
  save: (e: Edit) => Promise<boolean>
}>()
const emit = defineEmits<{ drawing: [boolean] }>()
const kind = ref(''),
  content = ref(''),
  lang = ref(''),
  image = ref<File>(),
  loading = ref(false),
  issue = ref('')
const kinds: Record<string, string> = {
  codeBlock: '代码块',
  mathBlock: '公式块',
  imageBlock: '图片',
  inkBlock: '手写块',
}
async function embed() {
  const t = target.value
  if (!t || loading.value || props.busy) return
  const offset = area.value!.selectionStart
  issue.value = ''
  loading.value = true
  try {
    const source =
      kind.value === 'imageBlock' ? await props.client.importImage(image.value!) : undefined
    if (target.value === t)
      await submit({
        op: 'embed',
        offset,
        content: { kind: kind.value, text: content.value, language: lang.value, source },
      })
  } catch (e) {
    issue.value = String(e)
  } finally {
    loading.value = false
  }
}
const dialog = ref<HTMLDialogElement>(),
  area = ref<HTMLTextAreaElement>(),
  draft = ref(''),
  link = ref('')
const target = shallowRef<{
  id?: string
  block?: number
  original?: Paragraph
  version: number[]
}>()
const styles = {
  paragraph: '正文',
  h1: '标题 1',
  h2: '标题 2',
  h3: '标题 3',
  h4: '标题 4',
  h5: '标题 5',
  h6: '标题 6',
  bullet: '无序列表',
  ordered: '有序列表',
  task: '任务',
  quote: '引用',
}
const marks = {
  bold: '粗体',
  italic: '斜体',
  strikethrough: '删除线',
  highlight: '高亮',
  code: '代码',
  math: '公式',
  link: '链接',
}
const mark = ref('bold')
function open(s?: Chapter, block = 0) {
  const original = s?.blocks[block]
  target.value = {
    id: s?.id,
    block,
    original,
    version: props.view.entry.version,
  }
  draft.value = original?.text ?? ''
  link.value = ''
  mark.value = 'bold'
  kind.value = ''
  content.value = ''
  lang.value = ''
  image.value = undefined
  issue.value = ''
  void nextTick(() => dialog.value?.showModal())
}
function send(edit: Intent, version = props.view.entry.version) {
  return props.save({ type: 'markdown', version, edit })
}
async function submit(edit: Intent) {
  const t = target.value
  if (!t || props.busy) return
  if (await send({ id: t.id, block: t.block, ...edit }, t.version)) dialog.value?.close()
}
function format(clear: boolean) {
  const a = area.value!
  void submit({
    op: 'mark',
    start: a.selectionStart,
    end: a.selectionEnd,
    mark: mark.value,
    value: clear ? null : mark.value === 'link' ? link.value : 'on',
  })
}
function runs(b: Paragraph) {
  const out = []
  let pos = 0
  for (const span of b.spans) {
    if (span.start > pos) out.push({ text: b.text.slice(pos, span.start), attrs: {} })
    out.push({ text: span.preview ?? b.text.slice(span.start, span.end), attrs: span.attrs })
    pos = span.end
  }
  if (pos < b.text.length) out.push({ text: b.text.slice(pos), attrs: {} })
  return out as { text: string; attrs: Paragraph['spans'][number]['attrs'] }[]
}
</script>
<template>
  <div class="chapters">
    <template v-for="s in items" :key="s.id">
      <button v-if="s.deleted" :disabled="busy" @click="send({ op: 'restore', id: s.id })">
        恢复批注 · {{ s.blocks[0]?.text.slice(0, 18) }}
      </button>
      <details v-else open>
        <summary>
          {{ index < 0 ? '篇首批注' : `第 ${index + 1} 页批注` }}
        </summary>
        <ChapterMode
          :chapter="s"
          :client="client"
          :version="view.entry.version"
          :frozen="frozen"
          :save="save"
          :busy="busy"
          @handwrite="onHandwrite"
        >
          <template #paper="{ sheet, pdf }"
            ><Paper v-bind="paperProps" :page="sheet" :pdf="pdf" :pens="pens.get(sheet.id)"
          /></template>
          <template #actions>
            <select
              aria-label="移动批注"
              :value="s.after ?? ''"
              :disabled="busy"
              @change="
                send({
                  op: 'move',
                  id: s.id,
                  after: ($event.target as HTMLSelectElement).value || null,
                })
              "
            >
              <option value="">篇首</option>
              <option v-for="(p, i) in view.pages" :key="p.id" :value="p.id">
                第 {{ i + 1 }} 页后
              </option>
            </select>
            <button :disabled="busy" @click="send({ op: 'delete', id: s.id })">删除批注</button>
          </template>
          <button
            v-for="r in s.removed"
            :key="r.id"
            :disabled="busy"
            @click="send({ op: 'restoreBlock', id: s.id, target: r.id })"
          >
            恢复{{ kinds[r.kind] }}
          </button>
          <template v-for="(b, i) in s.blocks" :key="b.id ?? i">
            <Embedded
              v-if="b.kind !== 'textBlock'"
              :block="b"
              :client="client"
              :busy="busy"
              :pen="pen"
              :width="width"
              :color="color"
              @drawing="emit('drawing', $event)"
              @edit="open(s, i)"
              :save="(edit) => send({ id: s.id, block: i, ...edit })"
            />
            <div v-else class="line" :style="{ paddingLeft: (b.style.depth ?? 0) * 16 + 'px' }">
              <input
                v-if="b.style.listKind === 'task'"
                aria-label="完成任务"
                type="checkbox"
                :disabled="busy"
                :checked="b.checked"
                @click.prevent="send({ op: 'check', id: s.id, block: i, checked: !b.checked })"
              />
              <span v-if="b.style.listKind === 'bullet'">•</span
              ><span v-if="b.style.listKind === 'ordered'">{{ b.style.start }}.</span>
              <div
                class="body"
                :class="{ quote: b.style.quoteDepth }"
                :style="
                  b.style.level ? { fontSize: 30 - 2 * b.style.level + 'px', fontWeight: 600 } : {}
                "
              >
                <span
                  v-for="({ text, attrs: a }, j) in runs(b)"
                  :key="j"
                  :title="String(a.link ?? '')"
                  :style="{
                    fontWeight: a.bold ? 'bold' : undefined,
                    fontStyle: a.italic ? 'italic' : undefined,
                    textDecoration: a.strikethrough
                      ? 'line-through'
                      : a.link
                        ? 'underline'
                        : undefined,
                    background:
                      typeof a.highlight === 'number'
                        ? argbToCss(a.highlight)
                        : a.code
                          ? '#e9efef'
                          : undefined,
                    fontFamily: a.code || a.math ? 'monospace' : undefined,
                    color: a.link ? 'var(--green)' : undefined,
                  }"
                  >{{ text }}</span
                >
              </div>
              <button v-if="b.kind === 'textBlock'" :disabled="busy" @click="open(s, i)">
                编辑
              </button>
            </div></template
          >
        </ChapterMode>
      </details></template
    >
    <button class="insert" :disabled="busy" @click="open()">
      ＋ {{ index < 0 ? '篇首批注' : '页后批注' }}
    </button>
    <dialog v-if="target" ref="dialog" @close="target = undefined">
      <h3>{{ target?.id ? '编辑段落' : '新建批注' }}</h3>
      <textarea
        ref="area"
        aria-label="批注正文"
        v-model="draft"
        :disabled="busy || loading || !!kind"
        placeholder="# 标题、**粗体**、- [ ] 任务，换行分段"
      />
      <fieldset
        v-if="target.original?.kind === 'textBlock'"
        :disabled="busy || loading || draft !== target.original.text"
      >
        <small>选择文字后应用格式。正文有改动时请先保存。</small>
        <div class="actions">
          <select
            aria-label="段落样式"
            @change="
              submit({
                op: 'style',
                style: ($event.target as HTMLSelectElement).value,
              })
            "
          >
            <option value="">设置段落</option>
            <option v-for="(label, key) in styles" :key="key" :value="key">
              {{ label }}
            </option>
          </select>
          <button v-if="target.block" @click="submit({ op: 'join' })">退格合段</button>
          <select aria-label="行内格式" v-model="mark">
            <option v-for="(label, key) in marks" :key="key" :value="key">
              {{ label }}
            </option>
          </select>
          <input v-if="mark === 'link'" v-model="link" placeholder="https://" />
          <button @click="format(false)">应用</button><button @click="format(true)">移除</button>
        </div>
        <small>在正文光标处插入独立块</small>
        <div class="actions">
          <select v-model="kind" aria-label="插入独立块">
            <option value="">选择类型</option>
            <option v-for="(label, key) in kinds" :key="key" :value="key">{{ label }}</option>
          </select>
          <input v-if="kind === 'codeBlock'" v-model="lang" placeholder="语言" />
          <input
            v-if="kind === 'imageBlock'"
            type="file"
            aria-label="图片原件"
            accept="image/png,image/jpeg,image/webp"
            @change="image = ($event.target as HTMLInputElement).files?.[0]"
          />
          <textarea
            v-if="kind && kind !== 'inkBlock'"
            v-model="content"
            aria-label="独立块内容"
            :placeholder="kind === 'imageBlock' ? '图注' : kind === 'mathBlock' ? 'LaTeX' : '代码'"
          />
          <button
            v-if="kind"
            :disabled="kind === 'imageBlock' && !image"
            class="primary"
            @click="embed"
          >
            插入{{ kinds[kind] }}
          </button>
        </div>
        <p v-if="issue">{{ issue }}</p>
      </fieldset>
      <button
        v-if="retry"
        @click="
          retry().then((ok) => {
            if (ok) dialog?.close()
          })
        "
      >
        重试保存批注
      </button>
      <p role="alert" v-if="error">{{ error }}</p>
      <div class="actions">
        <button @click="dialog?.close()">取消</button
        ><button
          class="primary"
          :disabled="busy || loading || !!kind"
          @click="
            submit(
              target?.id
                ? { op: 'write', text: draft }
                : {
                    op: 'insert',
                    text: draft,
                    after: view.pages[index]?.id ?? null,
                  },
            )
          "
        >
          保存批注
        </button>
      </div>
    </dialog>
  </div>
</template>
<style scoped>
.chapters {
  max-width: 820px;
  width: 100%;
  margin: auto;
  color: #263b37;
}
.insert {
  margin: auto;
  color: var(--green);
  font-size: 13px;
}
details {
  background: white;
  border-radius: 14px;
  padding: 16px 22px;
  margin-bottom: 8px;
  border: 1px solid var(--line);
}
summary {
  cursor: pointer;
  color: var(--green);
  font-weight: 600;
}
.line,
.actions {
  display: flex;
  align-items: center;
  gap: 8px;
}
.body {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  flex: 1;
  min-width: 0;
  line-height: 1.65;
}
.quote {
  padding-left: 14px;
  border-left: 3px solid #72ad9e;
}
.actions {
  justify-content: flex-end;
  flex-wrap: wrap;
  margin: 10px 0;
}
select,
textarea,
input {
  font: inherit;
  border: 1px solid var(--line);
  border-radius: 7px;
  padding: 7px;
}
textarea {
  width: 100%;
  min-height: 160px;
  resize: vertical;
}
dialog {
  width: min(540px, 93vw);
}
fieldset {
  border: 0;
  padding: 0;
}
p {
  color: #a12b13;
}
</style>
