<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, shallowRef } from 'vue'
import { CloudDownload } from 'lucide-vue-next'
import type { Client, Entry } from './types'
import {
  expired,
  formats,
  progress,
  type Submission,
  type ExportRecord,
  type Format,
  type Job,
  type ExportChoice,
  type Progress,
} from './exports'

const props = defineProps<{
  client: Client
  entries: Entry[]
  active?: string
  disabled: boolean
  prepare: () => Promise<boolean>
  start: (note: ExportChoice | Submission) => Promise<ExportChoice | undefined>
}>()
const emit = defineEmits<{ visible: [boolean] }>()
const notes = computed(() =>
  props.entries.filter((n) => !n.folder && !n.trashed && n.pages !== undefined),
)
const id = ref('')
const selected = computed(() => notes.value.find((n) => n.id === id.value))
const dialog = ref<HTMLDialogElement>()
const busy = ref(false)
const message = ref('')
const problem = shallowRef<ExportChoice>()
const records = shallowRef<ExportRecord[]>([])
const states = ref<Record<string, Progress | null>>({})
const now = ref(Date.now())
let timer: number | undefined
let generation = 0
const reasons: Record<string, string> = {
  EXPORT_TIMEOUT: '处理超时',
  INVALID_ORIGINAL: '原件无效',
  RENDER_FAILED: '排版失败',
  OUTPUT_ERROR: '写入文件失败',
  STORAGE_ERROR: '云端存储错误',
}
function status(state?: Progress | null) {
  if (state === undefined) return '正在查询…'
  switch (state?.status) {
    case 'queued':
      return '排队中'
    case 'running':
      return '生成中…'
    case 'failed':
      return `导出失败 · ${reasons[state.errorCode] ?? state.errorCode}`
    case 'cancelled':
      return '已取消，笔记已彻底删除'
    case 'unavailable':
      return '任务或成品已不可用'
    case 'completed':
      return state.expiresAt <= now.value
        ? '成品已过期'
        : `已完成 · 有效期至 ${new Date(state.expiresAt).toLocaleString()}`
    default:
      return '无法查询，请联网后刷新'
  }
}
function downloadable(state?: Progress | null) {
  return state?.status === 'completed' && state.expiresAt > now.value
}
async function poll(job: Job, epoch: number) {
  let result: Progress | null = null
  try {
    result = await progress(props.client.exports, job)
  } catch {
    // Keep the saved job ID. A manual refresh can retry even after a restart.
  }
  if (epoch === generation) states.value[job.jobId] = result
}
async function refresh() {
  const epoch = ++generation
  clearInterval(timer)
  try {
    const list = await props.client.exports.list()
    if (epoch !== generation) return
    if (
      problem.value &&
      list.some(
        (r) =>
          'requestId' in r &&
          r.requestId !== problem.value?.previous &&
          r.docId === problem.value?.docId &&
          r.format === problem.value.format,
      )
    )
      problem.value = undefined
    records.value = list.sort((a, b) => b.sentAt - a.sentAt)
    const jobs = list.filter((r): r is Job => 'jobId' in r)
    const pending = new Set<string>()
    function tick(initial = false) {
      now.value = Date.now()
      for (const job of jobs) {
        const key = job.jobId
        const state = states.value[key]?.status
        if (!pending.has(key) && (initial || state === 'queued' || state === 'running')) {
          pending.add(key)
          void poll(job, epoch).finally(() => pending.delete(key))
        }
      }
    }
    tick(true)
    timer = window.setInterval(tick, 2000)
  } catch {
    message.value = '无法读取本机导出记录，请重新打开'
  }
}
async function show() {
  if (!(await props.prepare())) return
  id.value = notes.value.find((n) => n.id === props.active)?.id ?? notes.value[0]?.id ?? ''
  problem.value = undefined
  message.value = ''
  records.value = []
  states.value = {}
  emit('visible', true)
  await nextTick()
  dialog.value?.showModal()
  busy.value = true
  await refresh()
  busy.value = false
}
function close() {
  generation++
  clearInterval(timer)
  emit('visible', false)
}
onUnmounted(close)
async function run(label: string, action: () => Promise<ExportChoice | undefined>) {
  if (busy.value) return
  busy.value = true
  message.value = label
  try {
    problem.value = await action()
    message.value = ''
  } catch (e) {
    message.value = e instanceof Error ? e.message : String(e)
  } finally {
    await refresh()
    busy.value = false
  }
}
function start(note: ExportChoice) {
  return run(note.missing ? '正在补传本机原件…' : '正在同步正文…', () => props.start(note))
}
function create(format: Format) {
  if (selected.value) void start({ docId: id.value, title: selected.value.title, format })
}
async function download(job: Job) {
  busy.value = true
  message.value = '正在下载并校验文件…'
  try {
    const state = await progress(props.client.exports, job)
    states.value[job.jobId] = state
    if (state.status !== 'completed' || state.expiresAt <= Date.now()) throw 'EXPORT_UNAVAILABLE'
    message.value = await props.client.exports.download(job, state)
  } catch (e) {
    if ([404, 410].includes((e as { status?: number }).status ?? 0) || e === 'EXPORT_UNAVAILABLE') {
      states.value[job.jobId] = { status: 'unavailable' }
      message.value = '导出文件已过期或不可用'
    } else message.value = '下载未完成，请稍后重试。已保存的分片可用于续传。'
  } finally {
    busy.value = false
  }
}
</script>
<template>
  <button :disabled="disabled" @click="show"><CloudDownload />云端导出</button>
  <dialog
    ref="dialog"
    aria-label="云端导出"
    @cancel="busy && $event.preventDefault()"
    @close="close"
  >
    <h2>云端导出</h2>
    <template v-if="problem">
      <strong>{{ problem.title }} · {{ formats[problem.format] }}</strong>
      <template v-if="problem.missing">
        <p>云端缺少以下原件。若本机也缺少，请在有原件的设备上同步后重试。</p>
        <code v-for="key in problem.missing" :key="key"
          >{{ entries.find((n) => n.id === problem?.docId)?.asset === key ? '课件 PDF ' : ''
          }}{{ key }}</code
        >
      </template>
      <p v-else>正文版本已变化。确认同步并导出最新版本吗？</p>
      <div class="actions">
        <button :disabled="busy" @click="problem = undefined">取消</button>
        <button :disabled="busy" class="primary" @click="start(problem)">
          {{ problem.missing ? '补传并重试' : '确认导出最新版本' }}
        </button>
      </div>
    </template>
    <template v-else-if="notes.length">
      <select aria-label="导出笔记" v-model="id" :disabled="busy">
        <option v-for="note in notes" :key="note.id" :value="note.id">
          {{ note.title }}
        </option>
      </select>
      <div class="actions">
        <button
          v-for="(name, format) in formats"
          :key="format"
          class="primary"
          :disabled="
            busy ||
            !selected ||
            records.some((r) => 'requestId' in r && r.docId === id && r.format === format)
          "
          @click="create(format)"
        >
          导出 {{ name }}
        </button>
      </div>
    </template>
    <p v-else>请先打开笔记，下载正文。</p>
    <p role="status">{{ message }}</p>
    <div class="actions">
      <strong>本机导出记录</strong><button :disabled="busy" @click="refresh">刷新进度</button>
    </div>
    <p v-if="!records.length">还没有导出记录</p>
    <article v-for="record in records" :key="'jobId' in record ? record.jobId : record.requestId">
      <strong>{{ record.title }} · {{ formats[record.format] }}</strong>
      <small>{{ new Date(record.sentAt).toLocaleString() }}</small>
      <template v-if="'jobId' in record">
        <span>{{ status(states[record.jobId]) }}</span>
        <button
          v-if="downloadable(states[record.jobId])"
          :disabled="busy"
          @click="download(record)"
        >
          下载文件
        </button>
      </template>
      <template v-else-if="expired(record, now)">
        <span>原请求已过 30 天确认期。重新导出会创建新任务。</span>
        <button
          :disabled="busy"
          @click="
            start({
              docId: record.docId,
              title: record.title,
              format: record.format,
              previous: record.requestId,
            })
          "
        >
          确认重新导出
        </button>
      </template>
      <template v-else>
        <span>提交结果未确认。继续原请求只导出当时的版本，不含后续编辑。</span>
        <button :disabled="busy" @click="run('正在找回任务…', () => props.start(record))">
          继续原请求
        </button>
      </template>
    </article>
    <footer>
      <button :disabled="busy" @click="dialog?.close()">关闭</button>
    </footer>
  </dialog>
</template>
<style scoped>
dialog {
  width: min(500px, 94vw);
  max-height: 88vh;
  overflow: auto;
  overflow-wrap: anywhere;
}
select {
  width: 100%;
  padding: 8px;
  color: inherit;
  background: transparent;
  border: 1px solid #9998;
  border-radius: 6px;
}
.actions,
article {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  margin: 10px 0;
}
article {
  border-top: 1px solid #9995;
  padding-top: 12px;
}
article span {
  flex: 1 1 65%;
  font-size: 14px;
}
small,
code {
  display: block;
  color: var(--muted);
  width: 100%;
}
footer {
  text-align: right;
}
</style>
