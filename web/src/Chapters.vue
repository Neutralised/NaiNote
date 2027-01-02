<script setup lang="ts">
import Menu from './markdown/Menu.vue'
import { Ellipsis, Trash2 } from 'lucide-vue-next'
import { defineAsyncComponent } from 'vue'
import ChapterMode from './ChapterMode.vue'
import Paper from './Paper.vue'
import type { PenEdit } from './types'

import type { Client, Chapter, View, Edit, Intent } from './types'
import type { ChaptersSession } from './useChapters'
const Editor = defineAsyncComponent(() => import('./markdown/Editor.vue'))
const props = defineProps<{
  session: ChaptersSession
  paperProps: Omit<InstanceType<typeof Paper>['$props'], 'page' | 'pdf'>
  pens: Map<string, PenEdit[]>
  onHandwrite: () => void
  writable: boolean
  client: Client
  pen: boolean
  width: number
  color: number
  thinning: number
  multiply: boolean
  chapter?: Chapter
  insert: boolean
  create: (anchor: string | null) => void
  view: View
  numbers: Map<string, number>
  anchor: string | null | undefined
  frozen: boolean
  busy: boolean
  error: string
  retry?: () => Promise<boolean>
  save: (e: Edit) => Promise<boolean>
}>()
const emit = defineEmits<{ drawing: [boolean] }>()
function send(action: Intent, version: number[]) {
  if (action.op === 'undo' || action.op === 'redo') return props.save({ type: action.op })
  return props.save({ type: 'markdown', edit: { ...action, id: props.chapter!.id }, version })
}
async function fold(event: MouseEvent, id: string) {
  const details = (event.currentTarget as HTMLElement).closest('details')!
  if (details.open && props.session.state.active === id && !(await props.session.change())) return
  details.open = !details.open
}
</script>
<template>
  <div class="chapters" :class="{ editing: chapter && session.state.active === chapter.id }">
    <component v-if="chapter" :is="chapter.standalone ? 'section' : 'details'"
      :open="chapter.standalone ? undefined : true" :data-chapter="chapter.id">
      <summary v-if="!chapter.standalone" @click.prevent="fold($event, chapter.id)">
        {{ anchor === undefined ? '页间批注' : !anchor ? '篇首批注' : `第 ${numbers.get(anchor)} 页批注` }}
        <span class="fold"></span>
      </summary>
      <ChapterMode
        :session="session"
        :writable="writable"
        :chapter="chapter"
        :numbers="numbers"
        :client="client"
        :frozen="frozen"
        :save="save"
        :busy="busy"
        @handwrite="onHandwrite"
      >
        <template #paper="{ sheet, pdf }"
          ><Paper v-bind="paperProps" :page="sheet" :pdf="pdf" :pens="pens.get(sheet.id)"
        /></template>
        <template #actions>
          <Menu :label="chapter.standalone ? '页面选项' : '批注选项'" right>
            <template #label><Ellipsis /></template>
            <button
              class="danger"
              :disabled="busy || session.locked"
              @click="session.remove(chapter.id)"
            >
              <Trash2 />{{ chapter.standalone ? '删除 Markdown 页面' : '删除批注' }}
            </button>
          </Menu>
        </template>
        <Editor
          :key="chapter.id"
          :ref="(el) => session.attach(chapter!.id, el as InstanceType<typeof Editor> | null)"
          :client="client"
          :writable="writable"
          :undo="view.undo"
          :redo="view.redo"
          :blocks="chapter.blocks"
          :version="view.entry.version"
          :error="error"
          :retry="retry"
          :busy="busy"
          :pen="pen"
          :width="width"
          :color="color"
          :thinning="thinning"
          :multiply="multiply"
          :idle="session.idle"
          :send="send"
          @dirty="session.state.dirty = $event"
          @drawing="emit('drawing', $event)"
        />
      </ChapterMode>
    </component>
    <div v-if="insert" class="chapter-actions">
      <button class="insert" :disabled="busy || session.locked" @click="create(anchor ?? null)">
        ＋ {{ !anchor ? '篇首批注' : '页后批注' }}
      </button>
    </div>
  </div>
</template>
<style scoped>
.chapters {
  width: 100%;
  margin: auto;
  color: #263b37;
}
.chapters.editing {
  max-width: 910px;
}
.chapter-actions {
  display: flex;
  justify-content: center;
}
.insert {
  color: var(--green);
  font-size: 13px;
}
[data-chapter] {
  background: white;
  border-radius: 14px;
  --chapter-gutter: clamp(10px, 2vw, 26px);
  padding: 10px var(--chapter-gutter) 16px;
  position: relative;
  container-type: inline-size;
  margin-bottom: 8px;
  box-shadow: inset 0 0 0 1px var(--line);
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
