<script setup lang="ts">
import { computed, onMounted, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { hasInk, needsLayout, type ChaptersSession } from './useChapters'
import { loadPdf, type Pdf } from './pdf'
import type { Chapter, Client, Edit } from './types'
const props = defineProps<{
  session: ChaptersSession
  writable: boolean
  numbers: Map<string, number>
  chapter: Chapter
  client: Client
  frozen: boolean
  busy: boolean
  save: (edit: Edit) => Promise<boolean>
}>()
const emit = defineEmits<{ handwrite: [] }>()
const row = ref<HTMLElement>(),
  near = ref(false),
  expanded = ref(true)
const revision = ref(0),
  missing = ref(false),
  pdf = shallowRef<Pdf>()
const editing = computed(() => props.session.state.active === props.chapter.id)
const pending = computed(() => props.session.state.working === props.chapter.id)
const issue = computed(() => props.session.state.issues.get(props.chapter.id))
const stale = computed(() => needsLayout(props.chapter))
const visible = computed(() => near.value && expanded.value && !editing.value)
let observer: IntersectionObserver
function toggle() {
  expanded.value = props.chapter.standalone || !!row.value?.closest('details')?.open
}
onMounted(() => {
  const card = row.value!.closest('[data-chapter]')!
  card.addEventListener('toggle', toggle)
  observer = new IntersectionObserver(
    ([entry]) => {
      near.value = entry.isIntersecting
    },
    { root: card.closest('.reader'), rootMargin: '250px' },
  )
  observer.observe(card)
  toggle()
})
onBeforeUnmount(() => {
  observer?.disconnect()
  row.value?.closest('[data-chapter]')?.removeEventListener('toggle', toggle)
})
watch(
  () =>
    visible.value &&
    stale.value &&
    props.writable &&
    !props.session.locked &&
    !props.frozen &&
    !props.session.state.active &&
    !issue.value &&
    !hasInk(props.chapter),
  (ready, _, cleanup) => {
    if (!ready) return
    const timer = setTimeout(() => props.session.generate(props.chapter.id, true), 150)
    cleanup(() => clearTimeout(timer))
  },
  { immediate: true },
)
watch(
  [() => (visible.value ? props.chapter.layout?.hash : null), revision],
  async ([key], _, cleanup) => {
    pdf.value = undefined
    missing.value = false
    if (!key) return
    let live = true,
      opened: Pdf | undefined
    cleanup(() => {
      live = false
      void opened?.loadingTask.destroy()
    })
    try {
      const bytes = await props.client.layoutAsset(key)
      if (!live) return
      opened = await loadPdf(bytes)
      if (!live) return void opened.loadingTask.destroy()
      if (opened.numPages !== props.chapter.layout?.count) throw Error('页数不符')
      pdf.value = opened
    } catch {
      if (live) {
        void opened?.loadingTask.destroy()
        opened = undefined
        missing.value = true
      }
    }
  },
)
function assetRestored(event: Event) {
  if (!pdf.value && (event as CustomEvent).detail === props.chapter.layout?.hash) revision.value++
}
window.addEventListener('asset-restored', assetRestored)
onBeforeUnmount(() => window.removeEventListener('asset-restored', assetRestored))
async function regenerate() {
  if ((await props.session.generate(props.chapter.id)) && missing.value) revision.value++
}
async function clearOverflow(page: string) {
  if (confirm('删除这张余页及其笔迹？可以撤销。')) await props.save({ type: 'clearOverflow', page })
}
async function switchMode() {
  if (!editing.value) await props.session.change(props.chapter.id)
  else if ((await props.session.change()) && props.writable) emit('handwrite')
}
</script>
<template>
  <div class="mode-row" :class="{ standalone: chapter.standalone }" ref="row">
    <button class="switch" :disabled="frozen || session.locked" @click="switchMode">
      {{
        pending
          ? '正在保存 Markdown 修改…'
          : editing
            ? writable
              ? '完成编辑'
              : '返回展示'
            : writable
              ? '编辑 Markdown'
              : '查看 Markdown'
      }}
    </button>
    <slot name="actions" />
  </div>
  <p v-if="issue" role="status">{{ issue }}</p>
  <div v-if="editing" :inert="session.locked"><slot /></div>
  <template v-else-if="expanded">
    <p v-if="stale || missing" role="status">
      {{
        !chapter.layout
          ? pending
            ? '正在生成手写页…'
            : '尚未排版'
          : stale
            ? '当前手写页为上次排版'
            : '底图暂缺，仍可手写'
      }}
      <button v-if="writable && !session.locked" :disabled="busy" @click="regenerate">
        重新排版
      </button>
    </p>
    <template v-for="sheet in chapter.sheets" :key="sheet.id">
      <div
        v-if="sheet.pdf !== null || sheet.ink.some((s) => s.paths.length)"
        class="fixed-page reading-slot"
        :data-sheet="sheet.id"
      >
        <small
          >{{ sheet.pdf === null ? '重排后保留的笔迹' : '手写页' }} ·
          {{ numbers.get(sheet.id) }}</small
        >
        <button
          v-if="sheet.pdf === null"
          :disabled="busy || pending"
          @click="clearOverflow(sheet.id)"
        >
          删除余页
        </button>
        <div :inert="sheet.pdf !== null && !pdf && !missing">
          <slot name="paper" :sheet="sheet" :pdf="pdf" />
        </div>
      </div>
    </template>
  </template>
</template>
<style scoped>
.mode-row {
  display: flex;
  gap: 8px;
  align-items: center;
  position: absolute;
  right: var(--chapter-gutter);
  top: 10px;
  color: #526862;
  font-size: 13px;
  height: 38px;
  z-index: 5;
}
.mode-row.standalone {
  position: relative;
  inset: auto;
}
.switch {
  margin-right: auto;
  color: var(--green);
  background: transparent;
  font-weight: 500;
}
@container (max-width: 280px) {
  .mode-row {
    position: relative;
    top: auto;
    right: auto;
  }
}
.fixed-page {
  /* Keep the chapter controls inset, but align the paper with ordinary pages. */
  margin-inline: calc(-1 * var(--chapter-gutter));
  padding-block: 8px;
  background: #edf3f1;
  margin-top: 8px;
}
small,
.fixed-page > button {
  margin-inline: 8px;
}
small {
  display: block;
  margin-bottom: 6px;
  color: #46635e;
}
p {
  color: #934320;
}
</style>
