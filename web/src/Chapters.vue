<script setup lang="ts">
import { nextTick, onBeforeUnmount } from 'vue'
import Menu from './markdown/Menu.vue'
import { Ellipsis, Trash2 } from 'lucide-vue-next'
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
const kinds: Record<string, string> = {
  codeBlock: '代码块',
  mathBlock: '公式块',
  imageBlock: '图片',
  inkBlock: '手写块',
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
      <button v-if="s.deleted" :disabled="busy" @click="send({ op: 'restore', id: s.id })">
        恢复批注 · {{ s.blocks[0]?.text.slice(0, 18) }}
      </button>
      <details v-else open @toggle="flush">
        <summary>
          {{ index < 0 ? '篇首批注' : `第 ${index + 1} 页批注` }}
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
              <button
                v-for="r in s.removed"
                :key="r.id"
                :disabled="busy"
                @click="send({ op: 'restoreBlock', id: s.id, target: r.id })"
              >
                恢复{{ kinds[r.kind] }}
              </button>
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
    <button class="insert" :disabled="busy" @click="create">
      ＋ {{ index < 0 ? '篇首批注' : '页后批注' }}
    </button>
  </div>
</template>
<style scoped>
.chapters {
  max-width: 910px;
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
  padding: 10px clamp(10px, 2vw, 26px) 16px;
  position: relative;
  container-type: inline-size;
  margin-bottom: 8px;
  border: 1px solid var(--line);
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
