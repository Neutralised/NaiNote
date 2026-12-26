<script setup lang="ts">
import { nextTick, computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { layoutChapter } from './layout'
import { loadPdf, type Pdf } from './pdf'
import type { Chapter, Client, Edit } from './types'
const props = defineProps<{
  flush: () => Promise<boolean>
  chapter: Chapter
  client: Client
  version: number[]
  frozen: boolean
  busy: boolean
  save: (edit: Edit) => Promise<boolean>
}>()
const emit = defineEmits<{ handwrite: [] }>()
const writing = ref(false),
  pending = ref(false),
  saving = ref(false),
  issue = ref(''),
  missing = ref(false),
  pdf = shallowRef<Pdf>()
const active = computed(() => writing.value && !!props.chapter.layout)
const stale = computed(
  () => props.chapter.layout && props.chapter.sourceHash !== props.chapter.layout.sourceHash,
)
let controller: AbortController | undefined
onBeforeUnmount(() => controller?.abort())
watch(
  () => (active.value ? props.chapter.layout?.hash : null),
  async (key, _, cleanup) => {
    pdf.value = undefined
    missing.value = false
    if (!key) return
    let live = true,
      opened: Pdf | undefined
    cleanup(() => {
      live = false
      void opened?.destroy()
    })
    try {
      opened = await loadPdf(await props.client.layoutAsset(key))
      if (!live) return void opened.destroy()
      if (opened.numPages !== props.chapter.layout?.count) throw Error('页数不符')
      pdf.value = opened
    } catch {
      if (live) missing.value = true
    }
  },
)
async function clearOverflow(page: string) {
  if (confirm('删除这张余页及其笔迹？可以撤销。')) await props.save({ type: 'clearOverflow', page })
}
async function switchMode(rebuild = false) {
  if (!(await props.flush())) return
  const { chapter, version } = props
  if (active.value && !rebuild) {
    writing.value = false
    issue.value = ''
    return
  }
  if (
    props.client.writable &&
    stale.value &&
    !confirm('原稿或排版规则已更新。重新排版会保留原页码和坐标的笔迹，文字位置可能变化。继续排版？')
  )
    return
  issue.value = ''
  if (props.client.writable && (rebuild || !chapter.layout || stale.value)) {
    pending.value = true
    const job = new AbortController()
    controller = job
    try {
      const result = await layoutChapter(
        chapter.blocks,
        (key) => props.client.image(key),
        job.signal,
      )
      if (job.signal.aborted) return
      saving.value = true
      const hash = await props.client.storeLayout(result.pdf)
      if (job.signal.aborted) return
      if (
        !(await props.save({
          type: 'markdown',
          version,
          edit: {
            op: 'publish',
            id: chapter.id,
            sourceHash: chapter.sourceHash,
            hash,
            count: result.count,
          },
        }))
      )
        return
      if (result.warnings) issue.value = `${result.warnings} 处公式无法排版，已显示源码`
      if (rebuild) {
        writing.value = false
        await nextTick()
      }
    } catch (e) {
      if (!job.signal.aborted) issue.value = String(e)
      return
    } finally {
      saving.value = false
      pending.value = false
      controller = undefined
    }
  }
  writing.value = true
  if (props.client.writable) emit('handwrite')
}
</script>
<template>
  <div class="mode-row">
    <button v-if="saving" class="switch" disabled>正在保存…</button>
    <button v-else-if="pending" class="switch" @click="controller?.abort()">正在排版 · 取消</button>
    <button
      v-else
      class="switch"
      :disabled="frozen || (!active && !client.writable && !chapter.layout)"
      @click="switchMode()"
    >
      <template v-if="client.writable">{{
        active ? '编辑 Markdown' : stale ? '重新排版并手写' : '切换到手写'
      }}</template>
      <template v-else>{{ active ? '查看 Markdown' : '查看手写页' }}</template>
    </button>
    <slot name="actions" />
  </div>
  <p v-if="issue" role="status">{{ issue }}</p>
  <template v-if="active">
    <p v-if="stale" role="status">当前手写页沿用上次排版，原稿或排版规则已更新。</p>
    <p v-if="missing" role="alert">
      {{ client.writable ? '底图暂缺，仍可手写。' : '底图暂缺，仅显示笔迹。'
      }}<button v-if="client.writable" :disabled="busy || pending" @click="switchMode(true)">
        重新排版
      </button>
    </p>
    <p v-else-if="!pdf">正在打开手写页…</p>
    <template v-for="(sheet, i) in chapter.sheets" :key="sheet.id">
      <div v-if="sheet.pdf !== null || sheet.ink.some((s) => s.paths.length)" class="fixed-page">
        <small>{{ sheet.pdf === null ? '重排后保留的笔迹' : '手写页' }} · {{ i + 1 }}</small>
        <button
          v-if="sheet.pdf === null"
          :disabled="busy || pending"
          @click="clearOverflow(sheet.id)"
        >
          删除余页
        </button>
        <slot name="paper" :sheet="sheet" :pdf="pdf" />
      </div>
    </template>
  </template>
  <slot v-else />
</template>
<style scoped>
.mode-row {
  display: flex;
  gap: 8px;
  align-items: center;
  position: absolute;
  right: clamp(10px, 2vw, 26px);
  top: 10px;
  color: #526862;
  font-size: 13px;
  height: 38px;
  z-index: 5;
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
  padding: 8px;
  background: #edf3f1;
  margin-top: 8px;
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
