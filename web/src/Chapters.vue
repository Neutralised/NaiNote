<script setup lang="ts">
import { computed, ref, nextTick, onBeforeUnmount } from 'vue'
import Menu from './markdown/Menu.vue'
import { Ellipsis, Trash2, X, RotateCcw } from 'lucide-vue-next'
import Editor from './markdown/Editor.vue'
import ChapterMode from './ChapterMode.vue'
import Paper from './Paper.vue'
import type { PenEdit } from './types'

import type { Client, Chapter, View, Edit, Intent } from './types'
const props = defineProps<{
  paperProps: Omit<InstanceType<typeof Paper>['$props'], 'page' | 'pdf'>
  pens: Map<string, PenEdit[]>
  onHandwrite: () => void
  writable: boolean
  flushAll: () => Promise<boolean>
  client: Client
  pen: boolean
  width: number
  color: number
  dirtyChapters: Set<string>
  register: (flush: () => Promise<boolean>) => () => void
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
const trash = ref<HTMLDialogElement>()
const browsing = ref(false)
const deleted = computed(() => (props.index === -1 ? props.items.filter((s) => s.deleted) : []))
function browse() {
  browsing.value = true
  trash.value?.showModal()
}
async function restore(id: string) {
  if (await send({ op: 'restore', id })) trash.value?.close()
}
const editors = new Map<string, InstanceType<typeof Editor>>()
async function send(edit: Intent, version?: number[]) {
  if (!version && !(await props.flushAll())) return false
  version ??= props.view.entry.version
  if (edit.op === 'undo' || edit.op === 'redo') return props.save({ type: edit.op })
  return props.save({ type: 'markdown', edit, version })
}
async function create() {
  if (
    await send({
      op: 'insert',
      text: '',
      after: props.view.pages[props.index]?.id ?? null,
    })
  ) {
    await nextTick()
    const id = props.items.at(-1)?.id
    if (id) editors.get(id)?.focus()
  }
}
const dirty = new Set<string>()
function mark(id: string, value: boolean) {
  if (value) {
    dirty.add(id)
    props.dirtyChapters.add(id)
  } else {
    dirty.delete(id)
    props.dirtyChapters.delete(id)
  }
}
async function flush() {
  for (const id of dirty) if (!(await editors.get(id)?.flush())) return false
  return true
}
const off = props.register(flush)
onBeforeUnmount(() => {
  off()
  for (const id of dirty) props.dirtyChapters.delete(id)
})
</script>
<template>
  <div class="chapters">
    <template v-for="s in items" :key="s.id">
      <details v-if="!s.deleted" open @toggle="flush">
        <summary>
          {{ index < 0 ? '篇首批注' : `第 ${index + 1} 页批注` }}
          <span class="fold"></span>
        </summary>
        <ChapterMode
          :flush="flushAll"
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
            <Menu label="批注选项" right>
              <template #label><Ellipsis /></template>
              <label
                >移至<select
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
                </select></label
              >
              <button class="danger" :disabled="busy" @click="send({ op: 'delete', id: s.id })">
                <Trash2 />删除批注
              </button>
            </Menu>
          </template>
          <Editor
            :ref="
              (el) => {
                if (el) editors.set(s.id, el as InstanceType<typeof Editor>)
                else editors.delete(s.id)
              }
            "
            :client="client"
            :writable="writable"
            :undo="view.undo"
            :redo="view.redo"
            :blocks="s.blocks"
            :version="view.entry.version"
            :error="error"
            :retry="retry"
            :busy="busy"
            :pen="pen"
            :width="width"
            :color="color"
            :send="(action, version) => send({ ...action, id: s.id }, version)"
            @dirty="mark(s.id, $event)"
            @drawing="emit('drawing', $event)"
          />
        </ChapterMode></details
    ></template>
    <div class="chapter-actions">
      <button class="insert" :disabled="busy" @click="create">
        ＋ {{ index < 0 ? '篇首批注' : '页后批注' }}
      </button>
      <button v-if="deleted.length" class="insert" @click="browse">
        <Trash2 :size="15" />批注回收站（{{ deleted.length }}）
      </button>
    </div>
    <dialog v-if="index === -1" ref="trash" @close="browsing = false" aria-label="批注回收站">
      <div class="trash-head">
        <strong>批注回收站</strong
        ><button aria-label="关闭回收站" @click="trash?.close()"><X /></button>
      </div>
      <div v-if="browsing" class="trash-list">
        <div v-for="r in deleted" :key="r.id" class="trash-row">
          <div>
            <strong>{{
              r.blocks.find((b) => b.text.trim())?.text.slice(0, 48) || '空白批注'
            }}</strong><small
              >{{
                r.after ? `第 ${view.pages.findIndex((p) => p.id === r.after) + 1} 页后` : '篇首'
              }}
              · {{ r.blocks.length }} 个段落</small
            >
          </div>
          <button :disabled="busy" @click="restore(r.id)"><RotateCcw />恢复</button>
        </div>
      </div>
      <p v-if="error" role="alert">{{ error }}</p>
    </dialog>
  </div>
</template>
<style scoped>
.chapters {
  max-width: 910px;
  width: 100%;
  margin: auto;
  color: #263b37;
}
.chapter-actions,
.trash-head,
.trash-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.chapter-actions {
  justify-content: center;
  flex-wrap: wrap;
}
dialog {
  width: min(470px, 94vw);
  padding: 18px 22px;
}
.trash-list {
  max-height: 55dvh;
  overflow: auto;
  margin-top: 10px;
}
.trash-row {
  padding: 12px 0;
  border-top: 1px solid var(--line);
}
.trash-row div {
  min-width: 0;
}
.trash-row strong,
.trash-row small {
  display: block;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.trash-row small {
  color: var(--muted);
  margin-top: 4px;
}
.trash-row button {
  color: var(--green);
  background: var(--soft);
}
.insert {
  color: var(--green);
  font-size: 13px;
}
details {
  background: white;
  border-radius: 14px;
  padding: 10px clamp(10px, 2vw, 26px) 16px;
  position: relative;
  container-type: inline-size;
  margin-bottom: 8px;
  border: 1px solid var(--line);
}
summary .fold::after {
  content: ' · 展开';
}
details[open] > summary .fold::after {
  content: ' · 收起';
}
summary {
  cursor: pointer;
  color: #536561;
  width: fit-content;
  font-size: 13px;
  line-height: 38px;
  font-weight: 500;
}
</style>
