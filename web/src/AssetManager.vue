<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import { Paperclip } from 'lucide-vue-next'
import type { Client, Entry, Quota, Release, Unused } from './types'
const props = defineProps<{
  client: Client
  entries: Entry[]
  active?: string
  disabled: boolean
  prepare: () => Promise<boolean>
  manage: (id: string, clear: boolean) => Promise<number | boolean>
}>()
const emit = defineEmits<{ visible: [boolean]; released: [] }>()
const dialog = ref<HTMLDialogElement>()
const visible = ref(false)
const notes = computed(() =>
  props.entries.filter((n) => !n.folder && !n.trashed && n.pages !== undefined),
)
const titles = computed(() => new Map(props.entries.map((n) => [n.id, n.title])))
const id = ref(''),
  message = ref(''),
  busy = ref(false)
const quota = ref<Quota>(),
  unused = ref<Unused[]>(),
  selected = ref<string[]>([])
const pending = ref<Release>()
const hasNote = computed(() => notes.value.some((n) => n.id === id.value))
function size(bytes: number) {
  return bytes < 1024
    ? `${bytes} B`
    : bytes < 1048576
      ? `${(bytes / 1024).toFixed(1)} KiB`
      : `${(bytes / 1048576).toFixed(1)} MiB`
}
async function load(showUnused: boolean) {
  busy.value = true
  selected.value = []
  pending.value = undefined
  unused.value = undefined
  quota.value = undefined
  try {
    quota.value = await props.client.quota()
    if (showUnused) unused.value = (await props.client.unused()).assets
  } catch {
    message.value += ' 请联网后刷新云端数据。'
  } finally {
    busy.value = false
  }
}
function refresh() {
  message.value = ''
  return load(true)
}
async function show() {
  if (!(await props.prepare())) return
  id.value = notes.value.find((n) => n.id === props.active)?.id ?? notes.value[0]?.id ?? ''
  message.value = ''
  visible.value = true
  emit('visible', true)
  await nextTick()
  dialog.value?.showModal()
  await load(false)
}
function close() {
  visible.value = false
  pending.value = undefined
  unused.value = undefined
  selected.value = []
  emit('visible', false)
}
async function local(clear: boolean) {
  busy.value = true
  message.value = clear ? '正在核对云端原件…' : '正在下载附件…'
  try {
    const result = await props.manage(id.value, clear)
    message.value =
      typeof result === 'number'
        ? result
          ? `已清理 ${result} 个本机附件`
          : '没有可清理的独占缓存。共用、使用中和待同步的附件会保留。'
        : result
          ? '本篇所需附件已在本机'
          : '部分附件尚未就绪，请稍后重试'
  } catch (e) {
    message.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}
function confirmSelection() {
  const hashes = new Set(selected.value)
  const assets = (unused.value ?? [])
    .filter((a) => hashes.has(a.hash))
    .map(({ hash, hiddenRefs }) => ({ hash, hiddenRefs }))
  pending.value = { requestId: crypto.randomUUID(), assets }
  message.value = ''
}
async function release() {
  if (!pending.value) return
  busy.value = true
  try {
    await props.client.releaseAssets(pending.value)
    message.value = '已释放选中的云端附件'
    emit('released')
  } catch (e) {
    if ((e as { status?: number }).status !== 409 && e !== 'VERSION_CHANGED') {
      message.value = '未确认释放结果。可重试同一请求，或刷新清单。'
      return
    }
    message.value = '引用已变化，请重新选择并确认。'
  } finally {
    busy.value = false
  }
  await load(true)
}
</script>
<template>
  <button :disabled="disabled" @click="show"><Paperclip />附件管理</button>
  <dialog
    v-if="visible"
    ref="dialog"
    aria-label="附件管理"
    @cancel="busy && $event.preventDefault()"
    @close="close"
  >
    <h2>附件管理</h2>
    <template v-if="!pending">
      <h3>本机缓存</h3>
      <select
        v-if="notes.length"
        aria-label="选择笔记"
        v-model="id"
        :disabled="busy"
        @change="message = ''"
      >
        <option v-for="note in notes" :key="note.id" :value="note.id">{{ note.title }}</option>
      </select>
      <small v-else>请先打开笔记，下载正文。</small>
      <div v-if="notes.length" class="actions">
        <button :disabled="busy || !hasNote" @click="local(false)">下载全部附件</button>
        <button :disabled="busy || !hasNote || id === active" @click="local(true)">
          清理本机已同步附件缓存
        </button>
      </div>
      <small
        >点击侧栏顶部的 NaiNote 关闭笔记后即可清理。清理只影响本机，离线时可能无法查看附件。</small
      >
    </template>
    <h3>云端空间</h3>
    <p v-if="quota">
      已用 {{ size(quota.usedBytes) }} / {{ size(quota.quotaBytes) }}，上传预留
      {{ size(quota.reservedBytes) }}
    </p>
    <button :disabled="busy" @click="refresh">
      {{ unused ? '刷新清单' : '查看未使用附件' }}
    </button>
    <p v-if="unused && !unused.length">没有可释放的云端附件</p>
    <section v-if="unused?.length">
      <label v-for="a in unused.filter((a) => !pending || selected.includes(a.hash))" :key="a.hash">
        <input
          v-if="!pending"
          type="checkbox"
          v-model="selected"
          :value="a.hash"
          :disabled="busy"
        />
        <span
          >{{ size(a.size) }} <code :title="a.hash">{{ a.hash.slice(0, 16) }}…</code>
          <small v-for="r in a.hiddenRefs" :key="JSON.stringify(r)"
            >隐藏引用，{{ titles.get(r.docId) ?? r.docId }}，页面 {{ r.unitId
            }}{{ r.blockId ? `，图片 ${r.blockId}` : '' }}</small
          >
        </span>
      </label>
    </section>
    <p v-if="pending">
      将永久释放这 {{ pending.assets.length }} 个云端原件。恢复已删除内容时可能缺少附件。
    </p>
    <p role="status">{{ message || (busy ? '处理中…' : '') }}</p>
    <footer class="actions">
      <button :disabled="busy" @click="dialog?.close()">关闭</button>
      <button v-if="pending" :disabled="busy" class="danger" @click="release">确认释放</button>
      <button
        v-else-if="unused?.length"
        :disabled="busy || !selected.length"
        @click="confirmSelection"
      >
        释放所选 ({{ selected.length }})
      </button>
    </footer>
  </dialog>
</template>
<style scoped>
dialog {
  width: min(510px, 94vw);
  max-height: 88vh;
  overflow: auto;
}
h3 {
  font-size: 15px;
  margin: 18px 0 8px;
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
label {
  display: flex;
  gap: 8px;
  align-items: center;
  flex-wrap: wrap;
  margin: 10px 0;
}
label {
  cursor: pointer;
  flex-wrap: nowrap;
}
section {
  max-height: 28vh;
  overflow: auto;
}
small {
  display: block;
  color: var(--muted);
  overflow-wrap: anywhere;
}
footer {
  justify-content: flex-end;
}
.danger {
  color: #c34136;
}
</style>
