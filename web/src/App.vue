<script setup lang="ts">
import { computed, watch, nextTick, ref, shallowRef, onMounted, onUnmounted } from 'vue'
import {
  Plus,
  FileUp,
  FileText,
  Search,
  PanelLeft,
  Undo2,
  Redo2,
  PenLine,
  Eraser,
  MousePointer2,
  ChevronLeft,
  ChevronRight,
  Minus,
  HardDrive,
  Check,
  NotebookPen,
  BookOpen,
  ArrowUpRight,
  Files,
  X,
  FilePlus2,
  Trash2,
  RotateCcw,
  Pencil,
} from 'lucide-vue-next'
import { connect } from '@host'
import type { Client, PenEdit, EditResult, Entry, EraseBatch, InkDelta, Sheet, View, Edit } from './types'
import { loadPdf, inspect, type Pdf } from './pdf'
import { argbToCss, sameTips } from './ink'
import { argbToHex8, COLOR_SLOTS, loadPalette, savePalette } from './palette'
import ColorPicker from './ColorPicker.vue'
import Paper from './Paper.vue'
const desktop = import.meta.env.MODE === 'desktop'
const entries = ref<Entry[]>([]),
  current = shallowRef<View>(),
  pdf = shallowRef<Pdf>(),
  status = ref('准备本地存储…'),
  error = ref('')
const busy = ref(true),
  retry = ref(false),
  writing = ref(false),
  writable = ref(false),
  sidebar = ref(innerWidth > 850),
  query = ref(''),
  ready = ref(false)
const page = ref(0),
  zoom = ref(100),
  tool = ref('pen'),
  width = ref(1),
  eraserDiameter = ref(20),
  palette = ref<number[]>(loadPalette()),
  slot = ref(1),
  editingSlot = ref<number | null>(null),
  pickerPos = ref<{ left: string; top: string }>({ left: '16px', top: '120px' })
const activeColor = computed(() => palette.value[slot.value])
const dialog = ref<HTMLDialogElement>(),
  file = ref<HTMLInputElement>(),
  title = ref(''),
  blankPages = ref(1),
  reader = ref<HTMLElement>()
const validBlankPages = computed(
  () => Number.isInteger(blankPages.value) && blankPages.value >= 1 && blankPages.value <= 100,
)
const pageEls: (HTMLElement | null)[] = []
let scrollRaf = 0
let manualNavUntil = 0
function setPageEl(index: number, el: HTMLElement | null) {
  pageEls[index] = el
}
function onReaderScroll() {
  if (scrollRaf) return
  scrollRaf = requestAnimationFrame(() => {
    scrollRaf = 0
    if (!reader.value || !current.value || performance.now() < manualNavUntil) return
    const container = reader.value
    const rect = container.getBoundingClientRect()
    const focusY = rect.top + rect.height * 0.35
    // Slots are ordered vertically. Compare adjacent edges in the gap between pages.
    let lo = 0, hi = current.value.pages.length - 1
    if (hi < 0) return
    while (lo < hi) {
      const mid = (lo + hi) >>> 1
      const el = pageEls[mid]
      if (!el) return
      if (el.getBoundingClientRect().bottom < focusY) lo = mid + 1
      else hi = mid
    }
    const top = pageEls[lo]?.getBoundingClientRect().top
    const bottom = pageEls[lo - 1]?.getBoundingClientRect().bottom
    const best = top !== undefined && bottom !== undefined && focusY < (bottom + top) / 2 ? lo - 1 : lo
    if (best !== page.value) page.value = best
  })
}
const pens = shallowRef<PenEdit[]>([])
const pensByPage = computed(() => {
  const groups = new Map<string, PenEdit[]>()
  for (const pen of pens.value) {
    const group = groups.get(pen.page)
    if (group) group.push(pen)
    else groups.set(pen.page, [pen])
  }
  return groups
})
const canStart = () => !writing.value && !busy.value && !retry.value && writable.value
const frozen = computed(() => busy.value || retry.value || writing.value || pens.value.length > 0)
const trash = ref(false),
  renaming = ref('')
const selected = computed(() => entries.value.find((n) => n.id === current.value?.entry.id))
const live = computed(() => entries.value.filter((n) => !n.trashed))
const filtered = computed(() =>
  entries.value.filter(
    (n) => n.trashed === trash.value && n.title.toLowerCase().includes(query.value.trim().toLowerCase()),
  ),
)
const tools = [
  ['read', '阅读与链接', MousePointer2],
  ['pen', '压感笔', PenLine],
  ['partial', '局部擦除', Eraser],
  ['whole', '整笔擦除', Eraser],
] as const
const date = new Intl.DateTimeFormat('zh-CN', {
  month: 'short',
  day: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
})
let client: Client,
  refreshPending = false,
  activeWork: Promise<void> = Promise.resolve()
async function list() {
  entries.value = (await client.list()).sort((a, b) => b.modified - a.modified)
}
function sameSheet(a: Sheet, b: Sheet): boolean {
  if (
    a.id !== b.id ||
    a.rotation !== b.rotation ||
    a.pdf !== b.pdf ||
    a.height !== b.height ||
    a.ink.length !== b.ink.length
  )
    return false
  for (let i = 0; i < a.ink.length; i++) {
    const sa = a.ink[i],
      sb = b.ink[i]
    if (sa.id !== sb.id || sa.color !== sb.color || sa.paths.length !== sb.paths.length) return false
    for (let j = 0; j < sa.paths.length; j++) {
      if (!sameTips(sa.paths[j], sb.paths[j])) return false
    }
  }
  return true
}
let checkedPdf = false
async function verifyPdf(manual = false) {
  const key = current.value?.entry.asset
  if (!key || (!manual && checkedPdf)) return
  checkedPdf = true
  try {
    await client.verifyAsset(key)
    if (manual) status.value = 'PDF 原件校验通过'
  } catch (e) {
    if (current.value?.entry.asset === key && !retry.value) {
      error.value = String(e)
      if (manual) status.value = 'PDF 原件校验失败'
    }
  }
}
async function show(view: View) {
  const prevView = current.value
  const changed = prevView?.entry.id !== view.entry.id
  if (!changed && prevView) {
    const prevById = new Map(prevView.pages.map((p) => [p.id, p]))
    view = {
      ...view,
      pages: view.pages.map((next) => {
        const prev = prevById.get(next.id)
        return prev && sameSheet(prev, next) ? prev : next
      }),
    }
  }
  pageEls.length = view.pages.length
  current.value = view
  writable.value = client.writable
  if (changed) {
    page.value = 0
    zoom.value = 100
    tool.value = view.entry.asset ? 'read' : 'pen'
    const old = pdf.value
    pdf.value = undefined
    await old?.destroy()
    checkedPdf = false
    if (view.entry.asset) {
      let file: Blob | undefined
      try {
        file = await client.asset(view.entry.asset)
        pdf.value = await loadPdf(file)
      } catch (e) {
        error.value = String(e)
        if (file) await verifyPdf()
      }
    }
    if (innerWidth <= 850) sidebar.value = false
    reader.value?.scrollTo(0, 0)
  } else page.value = Math.min(page.value, view.pages.length - 1)
  status.value = writable.value ? '已保存到本机' : '只读 · 其他标签页正在编辑'
}
async function run(work: () => Promise<void>) {
  if (frozen.value) return
  busy.value = true
  error.value = ''
  status.value = '正在处理…'
  const done = Promise.withResolvers<void>()
  activeWork = done.promise
  try {
    await work()
  } catch (e) {
    error.value = String(e)
    retry.value = error.value.includes('SAVE:')
    status.value = retry.value ? '尚未保存' : '操作失败'
  } finally {
    busy.value = false
    done.resolve()
  }
}
watch(frozen, (locked) => {
  if (!locked && refreshPending) refresh()
})
function refresh() {
  if (frozen.value) {
    refreshPending = true
    return
  }
  refreshPending = false
  void run(async () => {
    await list()
    if (current.value && !client.writable) await show(await client.open(current.value.entry.id))
    else status.value = current.value ? '已保存到本机' : '仅本机'
  })
}
function open(id: string) {
  if (id === current.value?.entry.id) return
  void run(async () => {
    try {
      await show(await client.open(id))
    } catch (e) {
      await home()
      throw e
    }
  })
}
function selectTool(id: string) {
  tool.value = id
  editingSlot.value = null
}
function clickSlot(index: number, e: MouseEvent) {
  if (tool.value === 'pen' && slot.value === index) {
    if (editingSlot.value === index) {
      editingSlot.value = null
      return
    }
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect()
    const left = Math.max(12, Math.min(window.innerWidth - 320, rect.left - 120))
    const top = Math.min(window.innerHeight - 360, rect.bottom + 8)
    pickerPos.value = { left: `${left}px`, top: `${Math.max(64, top)}px` }
    editingSlot.value = index
  } else {
    slot.value = index
    tool.value = 'pen'
    editingSlot.value = null
  }
}
function updateSlotColor(color: number) {
  if (editingSlot.value === null) return
  const next = palette.value.slice()
  next[editingSlot.value] = color >>> 0
  palette.value = next
  savePalette(next)
  editingSlot.value = null
}
function slotTitle(index: number): string {
  const def = COLOR_SLOTS[index]
  const value = palette.value[index]
  const name = value === def.defaultArgb ? def.label : `色位 ${index + 1} · #${argbToHex8(value)}`
  return tool.value === 'pen' && slot.value === index ? `${name}（再次点击调色）` : name
}
function create(file?: File) {
  void run(async () => {
    const name = (file ? file.name.replace(/\.pdf$/i, '') : title.value).trim() || '未命名笔记'
    const pages = file ? await inspect(file) : []
    const view = await client.create(
      {
        title: name,
        pages,
        asset: null,
        blankPages: file ? undefined : blankPages.value,
      },
      file,
    )
    await show(view)
    query.value = ''
    trash.value = false
    const created: Entry = { ...view.entry, title: name, trashed: false }
    entries.value = [created, ...entries.value.filter((n) => n.id !== created.id)]
  })
}
async function pick() {
  const selected = file.value?.files?.[0]
  file.value!.value = ''
  if (!selected) return
  while (busy.value) await activeWork
  create(selected)
}
function newNote() {
  editingSlot.value = null
  renaming.value = ''
  title.value = ''
  blankPages.value = 1
  dialog.value?.showModal()
}
function rename() {
  editingSlot.value = null
  renaming.value = selected.value!.id
  title.value = selected.value!.title
  dialog.value?.showModal()
}
function submit() {
  if (!renaming.value && !validBlankPages.value) return
  dialog.value?.close()
  if (!renaming.value) return create()
  void run(async () => {
    await client.change({ type: 'rename', id: renaming.value, title: title.value })
    await list()
    status.value = '已保存到本机'
  })
}
function switchList() {
  trash.value = !trash.value
  query.value = ''
}
function takeover() {
  void run(async () => {
    await client.takeover()
    await show(await client.open(current.value!.entry.id))
  })
}
function toggleTrash(n: Entry) {
  void run(async () => {
    await client.change({ type: 'trash', id: n.id, trashed: !n.trashed })
    await list()
    if (n.id === current.value?.entry.id) await home()
    status.value = '已保存到本机'
  })
}
async function saveAgain() {
  if (writing.value || !retry.value) return
  if (pens.value.length) return drainPens()
  retry.value = false
  await run(async () => {
    await show(await client.retry())
    await list()
  })
}
function go(n: number) {
  if (writing.value || !current.value || n < 0 || n >= current.value.pages.length) return
  page.value = n
  manualNavUntil = performance.now() + 200
  void nextTick(() => {
    const el = pageEls[n]
    if (el && reader.value) {
      const pane = reader.value
      const offset = el.getBoundingClientRect().top - pane.getBoundingClientRect().top
      const padding = parseFloat(getComputedStyle(pane).paddingTop)
      pane.scrollTo({ top: pane.scrollTop + offset - pane.clientTop - padding, behavior: 'instant' })
    }
  })
}
async function applyEdit(result: EditResult) {
  if ('pages' in result) await show(result)
  else {
    const { entry, undo, redo } = result
    const pages = current.value!.pages.slice()
    if ('appended' in result) {
      const i = pages.findIndex((p) => p.id === result.page)
      pages[i] = { ...pages[i], ink: [...pages[i].ink, result.appended] }
    } else if (result.erased.length) {
      const i = pages.findIndex((p) => p.id === result.erased[0].page)
      const hits = new Map(result.erased.map((d) => [d.id, d.paths]))
      const ink = pages[i].ink.flatMap((stroke) => {
        const paths = hits.get(stroke.id)
        if (!paths) return [stroke]
        return paths.length ? [{ ...stroke, paths }] : []
      })
      pages[i] = { ...pages[i], ink }
    }
    current.value = { pages, entry, undo, redo }
  }
  entries.value = [
    { ...selected.value!, ...result.entry },
    ...entries.value.filter((n) => n.id !== result.entry.id),
  ]
  status.value = '已保存到本机'
}
// Only the head may have been applied to the replica. Retry its persistence, never its edit.
async function drainPens() {
  let persistOnly = retry.value
  retry.value = false
  error.value = ''
  while (pens.value.length) {
    status.value = '保存中…'
    let result: EditResult
    try {
      result = persistOnly ? await client.retry() : await client.edit(pens.value[0])
    } catch (e) {
      error.value = String(e)
      if (error.value.includes('SAVE:')) {
        retry.value = true
        status.value = '尚未保存'
        return
      }
      pens.value = pens.value.slice(1)
      status.value = '操作失败'
      continue
    }
    persistOnly = false
    pens.value = pens.value.slice(1)
    await applyEdit(result)
  }
}
function edit(action: Edit) {
  if (!writable.value) return
  if (action.type === 'pen') {
    pens.value = [...pens.value, action]
    if (pens.value.length === 1 && !retry.value) void drainPens()
    return
  }
  void run(async () => {
    await applyEdit(await client.edit(action))
    if (action.type === 'add') go(current.value!.pages.length - 1)
  })
}
async function erasePreview(batch: EraseBatch): Promise<InkDelta[]> {
  if (!writable.value || busy.value || retry.value) return []
  try {
    return await client.erasePreview(batch)
  } catch (e) {
    error.value = String(e)
    return []
  }
}
async function cancelErase(): Promise<InkDelta[]> {
  try {
    return await client.cancelErase()
  } catch (e) {
    error.value = String(e)
    return []
  }
}
async function home() {
  await client.close()
  writable.value = false
  current.value = undefined
  void pdf.value?.destroy()
  pdf.value = undefined
  status.value = '仅本机'
  sidebar.value = true
}
function key(e: KeyboardEvent) {
  if (e.key === 'Escape' && editingSlot.value !== null) {
    editingSlot.value = null
    return
  }
  if (e.target instanceof HTMLInputElement || dialog.value?.open || frozen.value || !current.value)
    return
  if ((e.ctrlKey || e.metaKey) && ['z', 'y'].includes(e.key.toLowerCase())) {
    e.preventDefault()
    edit({ type: e.shiftKey || e.key === 'y' ? 'redo' : 'undo' })
  } else if (e.key === 'PageDown' || e.key === 'PageUp') {
    e.preventDefault()
    go(page.value + (e.key === 'PageDown' ? 1 : -1))
  }
}
function leave(e: BeforeUnloadEvent) {
  if (frozen.value) e.preventDefault()
}
onMounted(async () => {
  window.addEventListener('keydown', key)
  window.addEventListener('beforeunload', leave)
  try {
    client = await connect({
      refresh,
      canYield: () => !frozen.value,
      readOnly: () => {
        writable.value = false
        status.value = '当前标签页只读'
      },
    })
    await list()
    ready.value = true
    status.value = '仅本机'
  } catch (e) {
    error.value = String(e)
    status.value = '本地存储不可用'
  } finally {
    busy.value = false
  }
})
onUnmounted(() => {
  if (scrollRaf) cancelAnimationFrame(scrollRaf)
  window.removeEventListener('keydown', key)
  window.removeEventListener('beforeunload', leave)
})
</script>
<template>
  <div class="app" :class="{ collapsed: !sidebar }">
    <aside v-if="sidebar">
      <button class="brand" @click="run(home)" :disabled="frozen || !ready">
        <img src="../src-tauri/icons/icon.png" alt="" />
        NaiNote
      </button>
      <div class="actions">
        <button class="primary" @click="newNote" :disabled="frozen || !ready">
          <Plus />
          新建笔记
        </button>
        <button class="square" @click="file?.click()" :disabled="frozen || !ready" title="导入 PDF">
          <FileUp />
        </button>
      </div>
      <label class="search">
        <Search />
        <input placeholder="搜索本地笔记" v-model="query" />
      </label>
      <div class="label">
        {{ trash ? '回收站' : '我的笔记' }}
        <span>{{ filtered.length }}</span>
      </div>
      <nav>
        <button
          v-for="n in filtered"
          :key="n.id"
          :disabled="frozen"
          @click="trash ? toggleTrash(n) : open(n.id)"
          :class="{ selected: n.id === current?.entry.id }"
        >
          <component :is="trash ? RotateCcw : n.asset ? FileText : NotebookPen" />
          <span>
            {{ n.title }}
            <small>
              {{ trash ? '点击恢复 · ' : '' }}{{ n.pages }} 页 · {{ date.format(n.modified) }}
            </small>
          </span>
        </button>
        <p v-if="!filtered.length">
          {{ query ? '没有匹配的笔记' : trash ? '回收站为空' : '新建的笔记会出现在这里' }}
        </p>
      </nav>
      <button class="bin" :disabled="frozen" @click="switchList">
        <Trash2 />
        {{ trash ? '返回笔记列表' : '回收站' }}
      </button>
      <footer>
        <HardDrive />
        本地工作区
        <span>{{ desktop ? 'Windows' : 'Web' }}</span>
      </footer>
    </aside>
    <main>
      <header>
        <button :disabled="writing" title="切换侧栏" @click="sidebar = !sidebar"><PanelLeft /></button>
        <strong>{{ selected?.title || '笔记库' }}</strong>
        <template v-if="selected">
          <button v-if="selected.asset" title="校验 PDF 原件" :disabled="frozen" @click="run(() => verifyPdf(true))">
            <FileText />
          </button>
          <button title="重命名" :disabled="frozen" @click="rename"><Pencil /></button>
          <button
            :title="selected.trashed ? '恢复笔记' : '移入回收站'"
            :disabled="frozen"
            @click="toggleTrash(selected)"
          >
            <RotateCcw v-if="selected.trashed" />
            <Trash2 v-else />
          </button>
        </template>
        <div class="status">
          <Check v-if="current && writable && !busy && !retry && !pens.length && !error" />
          {{ status }}
        </div>
        <button v-if="current && !writable" class="primary" :disabled="frozen" @click="takeover">
          在此页编辑
        </button>
      </header>
      <div role="alert" v-if="error">
        {{ error }}
        <button v-if="retry" :disabled="writing" @click="saveAgain">重试保存</button>
        <button v-else @click="error = ''"><X /></button>
      </div>
      <div v-if="!current" class="library">
        <section>
          <div class="intro">
            <div>
              <div class="eyebrow">
                <BookOpen />
                本地笔记库
              </div>
              <h1>{{ live.length ? '继续上次的笔记' : '从一页空白开始' }}</h1>
              <p>
                {{
                  live.length
                    ? '选择一篇笔记继续书写，或导入新的课件。'
                    : '手写一篇笔记，或在 PDF 课件上标注重点。'
                }}
              </p>
            </div>
            <div class="art" aria-hidden="true">
              <div class="book"></div>
              <div class="paper">
                <svg viewBox="0 0 160 120">
                  <path
                    d="M16 79 Q42 14 54 39 T88 65 T111 51 T138 64 M22 96 Q71 85 129 95"
                    fill="none"
                    stroke="#305cb8"
                    stroke-width="4"
                    stroke-linecap="round"
                  />
                </svg>
              </div>
              <div class="pencil"></div>
            </div>
          </div>
          <div class="choices">
            <button :disabled="frozen || !ready" @click="newNote">
              <span><FilePlus2 /></span>
              <div>
                新建空白笔记
                <small>A4 空白画布</small>
              </div>
              <ArrowUpRight />
            </button>
            <button :disabled="frozen || !ready" @click="file?.click()">
              <span><Files /></span>
              <div>
                导入 PDF
                <small>保留原件，独立批注</small>
              </div>
              <ArrowUpRight />
            </button>
          </div>
          <template v-if="live.length">
            <h3>最近编辑</h3>
            <button
              class="recent"
              v-for="n in live.slice(0, 5)"
              :key="n.id"
              :disabled="frozen"
              @click="open(n.id)"
            >
              <component :is="n.asset ? FileText : NotebookPen" />
              <strong>{{ n.title }}</strong>
              <small>{{ n.pages }} 页</small>
              <small>{{ date.format(n.modified) }}</small>
              <ChevronRight />
            </button>
          </template>
          <p class="hint">
            <HardDrive />
            内容仅保存在{{ desktop ? '此电脑' : '当前浏览器，清除站点数据将移除本地笔记' }}。
          </p>
        </section>
      </div>
      <template v-else>
        <div class="bar">
          <fieldset :disabled="frozen || !writable">
            <button title="撤销" :disabled="!current.undo" @click="edit({ type: 'undo' })">
              <Undo2 />
            </button>
            <button title="重做" :disabled="!current.redo" @click="edit({ type: 'redo' })">
              <Redo2 />
            </button>
            <i />
            <button
              v-for="[id, label, icon] in tools"
              :key="id"
              :class="{ on: tool === id }"
              :title="label"
              @click="selectTool(id)"
            >
              <component :is="icon" />
              <span>{{ label }}</span>
            </button>
            <template v-if="tool === 'pen'">
              <i />
              <div class="color-slots" role="radiogroup" aria-label="笔刷色位">
                <button
                  v-for="(def, idx) in COLOR_SLOTS"
                  :key="def.key"
                  type="button"
                  class="swatch-btn"
                  role="radio"
                  :aria-checked="tool === 'pen' && slot === idx"
                  :aria-label="slotTitle(idx)"
                  :title="slotTitle(idx)"
                  :class="{ selected: tool === 'pen' && slot === idx }"
                  @click="clickSlot(idx, $event)"
                >
                  <span class="swatch checker">
                    <span :style="{ background: argbToCss(palette[idx]) }" />
                  </span>
                </button>
              </div>
              <i />
              <label class="size-chip" title="笔刷粗细">
                <input
                  type="range"
                  aria-label="笔刷粗细"
                  min="0.25"
                  max="4"
                  step="0.05"
                  v-model.number="width"
                />
                <span>{{ width.toFixed(2) }}×</span>
              </label>
            </template>
            <template v-else-if="tool === 'partial' || tool === 'whole'">
              <i />
              <label class="size-chip" title="橡皮擦直径">
                <input
                  type="range"
                  aria-label="橡皮擦直径"
                  min="4"
                  max="64"
                  step="1"
                  v-model.number="eraserDiameter"
                />
                <span>{{ eraserDiameter }} px</span>
              </label>
            </template>
            <i />
            <button title="追加空白页" @click="edit({ type: 'add' })"><FilePlus2 /></button>
          </fieldset>
        </div>
        <div
          v-if="editingSlot !== null"
          class="picker-backdrop"
          @pointerdown="editingSlot = null"
        >
          <div class="picker-anchor" :style="pickerPos">
            <ColorPicker
              :initial="palette[editingSlot]"
              @confirm="updateSlotColor"
              @cancel="editingSlot = null"
            />
          </div>
        </div>
        <div class="reader" :class="{ writing }" ref="reader" @scroll="onReaderScroll">
          <div :style="{ width: zoom + '%' }" class="page-wrap">
            <div
              v-for="(p, i) in current.pages"
              :key="p.id"
              :ref="(el) => setPageEl(i, el as HTMLElement | null)"
              class="page-slot"
            >
              <Paper
                :page="p"
                :pdf="pdf"
                :color="activeColor"
                :width="width"
                :eraser-diameter="eraserDiameter"
                :zoom="zoom"
                :reader-el="reader"
                :disabled="busy || retry || !writable"
                :can-start="canStart"
                :pens="pensByPage.get(p.id)"
                @pdf-error="verifyPdf()"
                :tool="tool"
                :erase-preview="erasePreview"
                :cancel-erase="cancelErase"
                @drawing="writing = $event"
                @edit="edit"
                @jump="(idx) => go(current!.pages.findIndex((s) => s.pdf === idx))"
              />
            </div>
          </div>
        </div>
        <fieldset class="pager" :disabled="frozen">
          <button title="上一页" :disabled="!page" @click="go(page - 1)"><ChevronLeft /></button>
          {{ page + 1 }} / {{ current.pages.length }}
          <button title="下一页" :disabled="page === current.pages.length - 1" @click="go(page + 1)">
            <ChevronRight />
          </button>
          <i />
          <button title="缩小" :disabled="zoom <= 50" @click="zoom -= 25"><Minus /></button>
          <button title="恢复比例" @click="zoom = 100">{{ zoom }}%</button>
          <button title="放大" :disabled="zoom >= 400" @click="zoom += 25"><Plus /></button>
        </fieldset>
      </template>
    </main>
    <input hidden type="file" accept="application/pdf,.pdf" ref="file" @change="pick" />
    <dialog ref="dialog">
      <form @submit.prevent="submit">
        <h2>{{ renaming ? '重命名' : '新建笔记' }}</h2>
        <label>
          笔记名称
          <input autofocus v-model="title" placeholder="未命名笔记" />
        </label>
        <label v-if="!renaming">
          空白页数（1–100）
          <input
            type="number"
            aria-label="空白页数"
            min="1"
            max="100"
            step="1"
            v-model.number="blankPages"
          />
        </label>
        <div>
          <button type="button" @click="dialog?.close()">取消</button>
          <button class="primary" :disabled="!renaming && !validBlankPages">
            {{ renaming ? '保存' : '创建' }}
          </button>
        </div>
      </form>
    </dialog>
  </div>
</template>
