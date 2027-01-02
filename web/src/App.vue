<script setup lang="ts">
import { computed, watch, nextTick, ref, shallowRef, onMounted, onUnmounted } from 'vue'
import {
  Plus,
  Folder,
  FolderPlus,
  FolderInput,
  FileUp,
  FileText,
  Search,
  PanelLeft,
  Undo2,
  Redo2,
  PenLine,
  Highlighter,
  Eraser,
  Lasso,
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
  RotateCw,
  Pencil,
  Layers,
  ArrowUp,
  ArrowDown,
} from 'lucide-vue-next'
import { useSync } from './sync'
import PurgeDialog from './PurgeDialog.vue'
import FolderPath from './FolderPath.vue'
import CopyLocal from './CopyLocal.vue'
import { connect } from '@host'
import type { Account } from './account'
import AccountMenu from './AccountMenu.vue'
import ExportManager from './ExportManager.vue'
import AssetManager from './AssetManager.vue'
import type { Chapter, Client, DeletedSheet, Edit, EditResult, Entry, Ink, View } from './types'
import { useEditor } from './useEditor'
import { loadPdf, inspect, type Pdf } from './pdf'
import { argbToCss, DEFAULT_THINNING } from './ink'
import {
  argbToHex8,
  BASE_BRUSH_WIDTH,
  BRUSH_MAX_WIDTH,
  BRUSH_MIN_WIDTH,
  BRUSH_PRESETS,
  COLOR_SLOTS,
  isBrushTool,
  loadBrushPresets,
  loadPalette,
  HIGHLIGHTER_COLOR,
  saveBrushPreset,
  savePalette,
  type BrushPreset,
  type BrushPresetId,
  type EraseFilter,
} from './palette'
import { clearThumbCache } from './thumbs'
import ColorPicker from './ColorPicker.vue'
import PageThumb from './PageThumb.vue'
import { useChapters } from './useChapters'
import Chapters from './Chapters.vue'
import Paper from './Paper.vue'
import PdfOriginal from './PdfOriginal.vue'
const { account } = defineProps<{ account: Account }>()
const desktop = import.meta.env.MODE === 'desktop'
const entries = ref<Entry[]>([]),
  current = shallowRef<View>(),
  pdf = shallowRef<Pdf>()
const pdfIssue = ref('')
let client: Client
const {
  busy,
  retry,
  writing,
  writable,
  status,
  error,
  disabled,
  canStart,
  frozen,
  pensByPage,
  autosaving,
  run,
  waitForWork,
  saveAgain,
  pen,
  translate,
  lassoSelect,
  beginErase,
} = useEditor(
  () => client,
  applyEdit,
  async () => {
    await show(await client.retry())
    entries.value = await client.list()
    ready.value = true
  },
)
// Showing or clearing an inline error moves the paper and cancels pointer capture.
const unsavedPresets = ref(new Set<BrushPresetId>())
const presetWarning = computed(() =>
  unsavedPresets.value.size ? '无法保存笔刷设置，本次更改仅在当前窗口生效。' : '',
)
const alertMessage = computed<string>((shown) =>
  writing.value ? (shown ?? '') : error.value || presetWarning.value,
)
const sidebar = ref(innerWidth > 850),
  pagePanel = ref(false),
  query = ref(''),
  ready = ref(false)
const recoveries = computed(() => new Set(entries.value.filter((n) => n.recovery).map((n) => n.id)))
const { sync, syncDirectory, changed, message: syncMessage, cloud, manageFiles, exportNote } = useSync(
  account,
  ready,
  () => client,
  () => current.value?.entry.id,
  (id) => recoveries.value.has(id),
  refresh,
)
const page = ref(0),
  zoom = ref(100),
  tool = ref('pen'),
  lastBrush = ref<BrushPresetId>('pen'),
  presets = ref<Record<BrushPresetId, BrushPreset>>(loadBrushPresets()),
  eraserDiameter = ref(20),
  eraseFilter = ref<EraseFilter>('all'),
  palette = ref<number[]>(loadPalette()),
  editingSlot = ref<number | null>(null),
  editingPreset = ref<BrushPresetId | null>(null),
  pickerPos = ref<{ left: string; top: string }>({ left: '16px', top: '120px' })
const activeBrushId = computed<BrushPresetId>(() =>
  isBrushTool(tool.value) ? tool.value : lastBrush.value,
)
const activeBrush = computed(() => presets.value[activeBrushId.value])
const brushProps = computed(() => {
  const b = activeBrush.value
  return {
    color: b.slot === null ? HIGHLIGHTER_COLOR : palette.value[b.slot],
    width: b.width * BASE_BRUSH_WIDTH,
    thinning: b.pressure ? DEFAULT_THINNING : 0,
    multiply: b.multiply,
  }
})
const activeWidth = computed({
  get: () => activeBrush.value.width,
  set: (v: number) => updatePreset(activeBrushId.value, { width: v }),
})
function updatePreset(id: BrushPresetId, patch: Partial<BrushPreset>) {
  const next = { ...presets.value[id], ...patch }
  presets.value[id] = next
  try {
    saveBrushPreset(id, next)
    unsavedPresets.value.delete(id)
  } catch {
    unsavedPresets.value.add(id)
  }
}
function resetPreset(id: BrushPresetId) {
  const def = BRUSH_PRESETS.find((p) => p.id === id)!.defaults
  updatePreset(id, { ...def })
}
const dialog = ref<HTMLDialogElement>(),
  file = ref<HTMLInputElement>(),
  title = ref(''),
  markdownNote = ref(false),
  blankPages = ref(1),
  reader = ref<HTMLElement>(),
  pageWrap = ref<HTMLElement>(),
  panelList = ref<HTMLElement>()
const validBlankPages = computed(
  () =>
    markdownNote.value ||
    (Number.isInteger(blankPages.value) && blankPages.value >= 1 && blankPages.value <= 100),
)
let chapterTarget: string | undefined
let anchorTop = 0
// Explicit jumps align the top. After a scroll, keep the reading point within the sheet.
let focusFraction: number | undefined
const focusLine = 0.35
function syncPage() {
  const container = reader.value
  const slots = pageWrap.value?.getElementsByClassName('reading-slot')
  if (!container) return
  // Keep the requested page on short sheets, unless the user has scrolled further.
  if (container.scrollTop === anchorTop) return
  anchorTop = container.scrollTop
  chapterTarget = undefined
  if (!slots?.length) return
  const rect = container.getBoundingClientRect()
  const focusY = rect.top + rect.height * focusLine
  // Slots are ordered vertically. Compare adjacent edges in the gap between pages.
  let lo = 0, hi = slots.length - 1
  while (lo < hi) {
    const mid = (lo + hi) >>> 1
    if (slots[mid].getBoundingClientRect().bottom < focusY) lo = mid + 1
    else hi = mid
  }
  const sheet = slots[lo].getBoundingClientRect()
  const prev = slots[lo - 1]?.getBoundingClientRect()
  const usePrev = prev && focusY < (prev.bottom + sheet.top) / 2
  const active = usePrev ? prev : sheet
  focusFraction = Math.max(0, Math.min(1, (focusY - active.top) / active.height))
  const id = (slots[usePrev ? lo - 1 : lo] as HTMLElement).dataset.sheet!
  const number = numbers.value.get(id)
  if (number) page.value = number - 1
}
function onReaderWheel(e: WheelEvent) {
  if (!e.ctrlKey && !e.metaKey) return
  e.preventDefault()
  if (writing.value || frozen.value) return
  const step = e.deltaY < 0 ? 25 : -25
  zoom.value = Math.min(400, Math.max(50, zoom.value + step))
}
function inkLabel(ink: Ink[]) {
  const visible = ink.reduce((count, stroke) => count + Number(stroke.paths.length > 0), 0)
  return visible ? `· ${visible} 笔` : ''
}
function rotateCurrent() {
  syncPage()
  const p = reading.value[page.value]
  if (p?.chapter) return
  if (!p) return
  edit({ type: 'rotate', page: p.id, rotation: (p.rotation + 90) % 360 })
}
function movePage(id: string, to: number) {
  edit({ type: 'move', page: id, to })
}
const trash = ref(false),
  renaming = ref('')
const purgeTarget = ref<string>()
const discardDialog = ref<HTMLDialogElement>()
const selected = computed(() => entries.value.find((n) => n.id === current.value?.entry.id))
const folder = ref<string | null>(null)
const folders = computed(
  () => new Map(entries.value.filter((n) => n.folder && !n.trashed).map((n) => [n.id, n])),
)
const folderName = ref(false)
const movingId = ref<string>()
const moving = computed(() => {
  const id = movingId.value
  return id ? entries.value.find((n) => n.id === id && !n.trashed) : undefined
})
const destination = ref<string | null>(null)
const moveDialog = ref<HTMLDialogElement>()
const targets = computed(() =>
  Array.from(folders.value.values()).filter(
    (n) => n.parent === destination.value && n.id !== movingId.value,
  ),
)
watch(folders, (available) => {
  if (folder.value && !available.has(folder.value)) enter(null)
  if (
    movingId.value &&
    (!moving.value || (destination.value && !available.has(destination.value)))
  )
    moveDialog.value?.close()
})
function enter(id: string | null) {
  folder.value = id
  query.value = ''
}
function chooseDestination(n: Entry) {
  movingId.value = n.id
  destination.value = null
  moveDialog.value?.showModal()
}
async function move() {
  const item = moving.value
  if (!item) return
  const parent = destination.value
  moveDialog.value?.close()
  await waitForWork()
  void run(async () => {
    await client.change({ type: 'move', id: item.id, parent })
    entries.value = await client.list()
    status.value = '已移动'
  })
}
const live = computed(() =>
  entries.value.filter((n) => !n.folder && !n.trashed).sort((a, b) => b.modified - a.modified),
)
const filtered = computed(() => {
  const text = query.value.trim().toLowerCase()
  return entries.value.filter(
    (n) =>
      n.trashed === trash.value &&
      (text ? n.title.toLowerCase().includes(text) : trash.value || n.parent === folder.value),
  )
})
const tools = [
  ['read', '阅读与链接', MousePointer2],
  ['pen', '压感笔', PenLine],
  ['ballpoint', '圆珠笔', Pencil],
  ['highlighter', '荧光笔', Highlighter],
  ['partial', '局部擦除', Eraser, '局部'],
  ['whole', '整笔擦除', Eraser, '整笔'],
  ['lasso', '套索', Lasso],
] as const
const eraseFilters: readonly [EraseFilter, string][] = [
  ['all', '全部'],
  ['normal', '仅普通'],
  ['multiply', '仅正片叠底'],
]
const date = new Intl.DateTimeFormat('zh-CN', {
  month: 'short',
  day: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
})
let checkedPdf = false
async function diagnosePdf() {
  const key = current.value?.entry.asset
  if (!key || checkedPdf) return
  checkedPdf = true
  try {
    await client.asset(key, 'check')
  } catch (e) {
    if (current.value?.entry.asset === key && checkedPdf) pdfIssue.value = String(e)
  }
}
// A remote edit can move the page above the viewport. Anchor to the DOM
// element being read, including an expanded editor without a fixed sheet.
function readingAnchor() {
  const pane = reader.value
  if (!pane) return
  const rect = pane.getBoundingClientRect()
  const element = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height * focusLine)
    ?.closest<HTMLElement>('[data-sheet], [data-chapter]')
  if (!element || !pane.contains(element)) return
  const top = element.getBoundingClientRect().top
  return () => {
    if (element.isConnected) pane.scrollTop += element.getBoundingClientRect().top - top
  }
}
async function show(view: View, remote = false) {
  const restore = remote && readingAnchor()
  const selectedId = reading.value[page.value]?.id
  const changed = current.value?.entry.id !== view.entry.id
  current.value = view
  writable.value = client.writable
  if (changed) {
    clearThumbCache()
    page.value = 0
    focusFraction = undefined
    anchorTop = 0
    chapterTarget = undefined
    reader.value?.scrollTo(0, 0)
    zoom.value = 100
    pagePanel.value = false
    tool.value = view.entry.asset ? 'read' : 'pen'
    const old = pdf.value
    pdf.value = undefined
    await old?.loadingTask.destroy()
    pdfIssue.value = ''
    if (view.entry.asset) await readOriginal(view.entry.asset)
    if (innerWidth <= 850) sidebar.value = false
  } else {
    const index = reading.value.findIndex((p) => p.id === selectedId)
    if (remote) {
      page.value = index >= 0 ? index : Math.max(0, Math.min(page.value, reading.value.length - 1))
      await nextTick()
      if (restore) restore()
    } else if (index >= 0) go(index, focusFraction, false)
    else if (reading.value.length) go(Math.min(page.value, reading.value.length - 1), undefined, false)
    else page.value = 0
  }
  status.value = writable.value ? '已保存到本机' : '只读 · 其他标签页正在编辑'
}
// A background can arrive after its note. Keep the live writer, page selection and history.
async function readOriginal(key: string, mode: 'open' | 'check' | 'recover' = 'open', replacement?: File) {
  // If the selection is rejected the previous background must remain usable.
  let bytes = replacement && (await client.restoreAsset(key, replacement))
  try {
    checkedPdf = mode !== 'open'
    bytes ??= await client.asset(key, mode)
    if (mode !== 'check') {
      const old = pdf.value
      pdf.value = await loadPdf(bytes)
      if (old) {
        clearThumbCache()
        await old.loadingTask.destroy()
      }
    }
    pdfIssue.value = ''
  } catch (e) {
    const old = pdf.value
    pdf.value = undefined
    clearThumbCache()
    console.warn('PDF 原件不可用', e)
    pdfIssue.value = bytes ? '无法解析 PDF。' : '本机原件缺失、无法读取或校验失败。'
    if (bytes) await diagnosePdf()
    await old?.loadingTask.destroy()
  }
}
function recoverPdf(id: string, file?: File, mode: 'check' | 'recover' = file || !pdf.value ? 'recover' : 'check') {
  const entry = current.value?.entry
  if (entry?.id !== id || !entry.asset) return
  const key = entry.asset
  void run(async () => {
    await readOriginal(key, mode, file)
    if (pdfIssue.value) error.value = pdfIssue.value + '已保留笔记和批注。'
    if (!writable.value) status.value = '只读 · 其他标签页正在编辑'
    else if (pdfIssue.value) status.value = '已保存到本机'
    else status.value = file ? '已补回 PDF 原件' : 'PDF 原件校验通过'
  })
}
let restoredAsset: string | undefined
function restored(hash: string) {
  chapters.refreshLayout(hash)
  window.dispatchEvent(new CustomEvent('asset-restored', {detail:hash}))
  if (current.value?.entry.asset !== hash) return
  if (frozen.value) {
    restoredAsset = hash
    return
  }
  recoverPdf(current.value.entry.id, undefined, 'recover')
}
let refreshPending = false
let refreshing = false
watch(frozen, (locked) => {
  if (!locked && restoredAsset) {
    const hash = restoredAsset
    restoredAsset = undefined
    restored(hash)
  }
  if (!locked && refreshPending) void refresh()
})
async function refresh() {
  refreshPending = true
  if (frozen.value || refreshing) return
  refreshPending = false
  const id = current.value?.entry.id
  if (id && !client.writable) {
    await run(async () => {
      entries.value = await client.list()
      await show(await client.open(id), true)
    })
    return
  }
  // Reading the catalog must not block pointer input or overwrite a newer local edit.
  refreshing = true
  const before = entries.value
  try {
    const next = await client.list()
    if (frozen.value || entries.value !== before) refreshPending = true
    else entries.value = next
  } catch (e) {
    if (!retry.value) error.value = String(e)
  } finally {
    refreshing = false
    if (refreshPending) void refresh()
  }
}
async function open(id: string) {
  if (id === current.value?.entry.id || !(await chapters.change())) return
  void run(async () => {
    try {
      const view = await client.open(id)
      entries.value = entries.value.map((n) => (n.id === id ? { ...n, ...view.entry } : n))
      await show(view)
    } catch (e) {
      await home()
      throw e
    }
  })
}
function anchorPopover(e: MouseEvent, popW = 280, popH = 260) {
  const rect = (e.currentTarget as HTMLElement).getBoundingClientRect()
  const left = Math.max(12, Math.min(window.innerWidth - popW - 12, rect.left - popW / 3))
  const top = Math.min(window.innerHeight - popH - 12, rect.bottom + 8)
  pickerPos.value = { left: `${left}px`, top: `${Math.max(64, top)}px` }
}
function selectTool(id: string, e?: MouseEvent) {
  editingSlot.value = null
  if (isBrushTool(id)) {
    if (tool.value === id) {
      if (editingPreset.value === id) {
        editingPreset.value = null
      } else {
        if (e) anchorPopover(e, 272, 240)
        editingPreset.value = id
      }
      return
    }
    lastBrush.value = id
  }
  editingPreset.value = null
  tool.value = id
}
function clickSlot(index: number, e: MouseEvent) {
  editingPreset.value = null
  const currentBrush = isBrushTool(tool.value)
  const targetId = activeBrushId.value
  if (currentBrush && presets.value[targetId].slot === index) {
    if (editingSlot.value === index) {
      editingSlot.value = null
      return
    }
    anchorPopover(e, 320, 360)
    editingSlot.value = index
  } else {
    updatePreset(targetId, { slot: index })
    tool.value = targetId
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
  return isBrushTool(tool.value) && activeBrush.value.slot === index ? `${name}（再次点击调色）` : name
}
const creationParent = ref<string | null>(null)
const destinationLost = computed(() => !!creationParent.value && !folders.value.has(creationParent.value))
function chooseFile() {
  creationParent.value = trash.value ? null : folder.value
  file.value?.click()
}
async function create(parent: string | null, file?: File) {
  if (!(await chapters.change())) return
  void run(async () => {
    const name = (file ? file.name.replace(/\.(pdf|md)$/i, '') : title.value).trim() || '未命名笔记'
    const markdown = file ? /\.md$/i.test(file.name) : markdownNote.value
    let text = ''
    if (markdown && file) {
      if (file.size > 1024 * 1024) throw Error('Markdown 文件超过 1 MiB，请拆分后导入')
      try {
        text = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer())
      } catch {
        throw Error('无法读取文件，请选择 UTF-8 编码的 Markdown 文件')
      }
    }
    const pages = file && !markdown ? await inspect(file) : []
    const view = await client.create(
      {
        title: name,
        parent,
        pages,
        blankPages: file || markdown ? undefined : blankPages.value,
        markdown: markdown ? text : undefined,
      },
      markdown ? undefined : file,
    )
    await show(view)
    if (markdown) chapters.state.active = view.sections[0].id
    trash.value = false
    enter(parent)
    entries.value = await client.list()
  })
}
async function pick() {
  const selected = file.value?.files?.[0]
  file.value!.value = ''
  if (!selected) return
  const parent = creationParent.value
  await waitForWork()
  if (parent && !folders.value.has(parent)) {
    error.value = '目标文件夹不可用，请重新选择导入位置'
    return
  }
  create(parent, selected)
}
function newNote(asFolder = false) {
  creationParent.value = trash.value ? null : folder.value
  folderName.value = asFolder
  editingSlot.value = null
  editingPreset.value = null
  renaming.value = ''
  title.value = ''
  markdownNote.value = false
  blankPages.value = 1
  dialog.value?.showModal()
}
function rename(note: Entry) {
  folderName.value = note.folder
  editingSlot.value = null
  editingPreset.value = null
  renaming.value = note.id
  title.value = note.title
  dialog.value?.showModal()
}
async function submit() {
  if (!renaming.value && !folderName.value && !validBlankPages.value) return
  dialog.value?.close()
  const parent = destinationLost.value ? null : creationParent.value
  if (!renaming.value && !folderName.value) return create(parent)
  await waitForWork()
  void run(async () => {
    if (renaming.value)
      await client.change({ type: 'rename', id: renaming.value, title: title.value })
    else {
      await client.change({ type: 'folder', parent, title: title.value })
      query.value = ''
    }
    entries.value = await client.list()
    status.value = '已保存到本机'
  })
}
function switchList() {
  trash.value = !trash.value
  query.value = ''
}
async function takeover() {
  if (!(await chapters.change())) return
  void run(async () => {
    await client.takeover()
    await show(await client.open(current.value!.entry.id))
    changed()
  })
}
async function preparePurge(id: string) {
  if (account.online.value && (await chapters.change())) purgeTarget.value = id
}
async function saveRecovery() {
  const copy = selected.value
  if (!copy?.recovery || !(await chapters.change())) return
  await run(async () => {
    const id = await client.saveRecovery(copy.id)
    entries.value = await client.list()
    await show(await client.open(id))
    trash.value = false
    enter(null)
    void sync()
  })
}
async function discardRecovery() {
  const copy = selected.value
  discardDialog.value?.close()
  if (!copy?.recovery || !(await chapters.change())) return
  await run(async () => {
    await home()
    await client.discardRecovery(copy.id)
    entries.value = await client.list()
  })
}
async function toggleTrash(n: Entry) {
  if (!(await chapters.change())) return
  void run(async () => {
    // A different tab may already have trashed the open note.
    let parent = selected.value?.trashed ? null : selected.value?.parent
    while (parent && parent !== n.id) parent = folders.value.get(parent)?.parent
    await client.change({ type: 'trash', id: n.id, trashed: !n.trashed })
    entries.value = await client.list()
    if (!n.trashed && (n.id === current.value?.entry.id || (parent === n.id && selected.value?.trashed)))
      await home()
    status.value = '已保存到本机'
  })
}
function alignPage() {
  const pane = reader.value
  const target = reading.value[page.value]
  const sheet = (
    (chapterTarget ? pageWrap.value?.querySelector(`[data-chapter="${chapterTarget}"]`) : null) ??
    pageWrap.value?.querySelector(`[data-sheet="${target?.id}"]`) ??
    pageWrap.value?.querySelector(`[data-chapter="${target?.chapter?.id}"]`)
  )?.getBoundingClientRect()
  if (!pane || !sheet) return
  const rect = pane.getBoundingClientRect()
  const offset =
    focusFraction === undefined
      ? -pane.clientTop - parseFloat(getComputedStyle(pane).paddingTop)
      : sheet.height * focusFraction - rect.height * focusLine
  pane.scrollTop += sheet.top - rect.top + offset
  anchorTop = pane.scrollTop
}
// The scroll position may already have changed before the browser dispatches scroll.
// Read the anchor with the old geometry, then align it after the resize.
watch([zoom, sidebar, pagePanel], () => {
  syncPage()
  void nextTick(alignPage)
})
function go(n: number, fraction?: number, reveal = true) {
  if (writing.value || !current.value || n < 0 || n >= reading.value.length) return
  chapterTarget = undefined
  const owner = reading.value[n].chapter
  if (owner && reveal) expand(owner.id)
  page.value = n
  focusFraction = fraction
  void nextTick(alignPage)
}
async function applyEdit(result: EditResult) {
  if ('pages' in result) {
    const previous = new Map(current.value!.pages.map((p) => [p.id, p]))
    const pages = result.pages.map((p) => {
      if (p.ink) return { ...p, ink: p.ink }
      const old = previous.get(p.id)!
      return old.rotation === p.rotation ? old : { ...old, rotation: p.rotation }
    })
    await show({ ...result, sections: result.sections ?? current.value!.sections, pages })
  } else {
    const { entry, undo, redo } = result
    const id =
      'appended' in result ? result.page : 'changed' in result ? result.changed[0]?.page : undefined
    const parent = id
      ? current.value!.sections.find((s) => s.sheets.some((p) => p.id === id))
      : undefined
    const pages = parent
      ? parent.sheets.slice()
      : 'sections' in result
        ? current.value!.pages
        : current.value!.pages.slice()
    let sections = 'sections' in result ? result.sections : current.value!.sections
    if ('patch' in result) {
      const { id, start, deleteCount, blocks, sourceHash } = result.patch
      sections = sections.map((chapter) => {
        if (chapter.id !== id) return chapter
        const next = chapter.blocks.slice()
        next.splice(start, deleteCount, ...blocks)
        return { ...chapter, blocks: next, sourceHash }
      })
    }
    if ('added' in result) {
      const index = result.order.slice(0, result.order.findIndex(u => u.id === result.added.id)).filter(u => !u.deleted && u.sheets === null).length
      pages.splice(index, 0, result.added)
    } else if ('chapter' in result) {
      const byId = new Map(sections.map(s => [s.id,s]))
      byId.set(result.chapter.id,result.chapter)
      sections = result.order.flatMap(u => byId.get(u.id) ?? [])
    }
    else if ('appended' in result) {
      const i = pages.findIndex((p) => p.id === result.page)
      pages[i] = { ...pages[i], ink: [...pages[i].ink, result.appended] }
    } else if ('changed' in result && result.changed.length) {
      const i = pages.findIndex((p) => p.id === result.changed[0].page)
      // Hidden strokes keep their place so undo restores the original stacking order.
      // Newly split strokes are inserted right after their source/predecessor stroke.
      const ink = pages[i].ink.slice()
      const indexById = new Map(ink.map((stroke, idx) => [stroke.id, idx]))
      for (const d of result.changed) {
        const existingIdx = indexById.get(d.id)
        if (existingIdx !== undefined) {
          ink[existingIdx] = { ...ink[existingIdx], paths: d.paths }
        } else if (d.color !== undefined) {
          const created: Ink = {
            id: d.id,
            color: d.color,
            multiply: d.multiply ?? false,
            paths: d.paths,
          }
          const anchor = d.after !== undefined ? indexById.get(d.after) : undefined
          if (anchor !== undefined) {
            ink.splice(anchor + 1, 0, created)
            for (let k = anchor + 1; k < ink.length; k++) indexById.set(ink[k].id, k)
          } else {
            indexById.set(d.id, ink.length)
            ink.push(created)
          }
        }
      }
      pages[i] = { ...pages[i], ink }
    }
    const selectedId = reading.value[page.value]?.id
    current.value = {
      ...current.value!,
      order: 'order' in result ? result.order : current.value!.order,
      pages: parent ? current.value!.pages : pages,
      sections: parent
        ? sections.map((s) => (s === parent ? { ...s, sheets: pages } : s))
        : sections,
      entry,
      undo,
      redo,
    }
    if ('order' in result || parent) {
      const index = numbers.value.get(selectedId)
      page.value = index ? index - 1 : Math.max(0, Math.min(page.value, reading.value.length - 1))
    }
  }
  // A server purge can remove the entry while the local writer still holds the note.
  if (selected.value) {
    entries.value = entries.value.map((n) =>
      n.id === result.entry.id ? { ...n, ...result.entry } : n,
    )
  }
  status.value = '已保存到本机'
}
async function retryAll() {
  if (await retryChapter()) await chapters.flush()
}
async function retryChapter() {
  await saveAgain()
  return !retry.value && !error.value
}
async function saveChapter(action: Edit) {
  let ok = false
  if (writable.value)
    await run(
      async () => {
        await applyEdit(await client.edit(action))
        ok = true
      },
      action.type === 'markdown' && action.edit.op === 'replace',
    )
  return ok
}
const effectiveTool = computed(() => writable.value ? tool.value : 'read')
watch(writable, (enabled) => {
  if (!enabled) {
    editingSlot.value = null
    editingPreset.value = null
  }
})
const paperProps = computed(() => ({
  ...brushProps.value,
  eraseFilter: eraseFilter.value,
  eraserDiameter: eraserDiameter.value,
  zoom: zoom.value,
  readerEl: reader.value,
  disabled: disabled.value,
  canStart,
  tool: effectiveTool.value,
  beginErase,
  lassoSelect,
  onDrawing: (value: boolean) => (writing.value = value),
  onPen: pen,
  onTranslate: translate,
}))
const chapters = useChapters(current, () => client, frozen, retry, writable, saveChapter)
const accountMenuOpen = ref(false),
  copyOpen = ref(false),
  cloudToolsOpen = ref(false)
const navigationLocked = computed(
  () =>
    !!purgeTarget.value ||
    copyOpen.value ||
    cloudToolsOpen.value ||
    accountMenuOpen.value ||
    chapters.state.switching ||
    (frozen.value && !autosaving.value),
)
function copied() {
  void refresh()
  void sync()
}
async function leaveNote() {
  if (await chapters.change()) await run(home)
}
const addDialog = ref<HTMLDialogElement>()
const choosingPage = ref(false)
const insertAfter = ref<string | null>(null)
function choosePage() {
  choosingPage.value = true
  insertAfter.value = null
  addDialog.value?.showModal()
}
async function addPage(markdown: boolean) {
  addDialog.value?.close()
  const after = insertAfter.value
  if (!markdown) return edit({type:'add', after})
  let id: string | undefined
  const changed = await chapters.change(async () => {
    if (writable.value) await run(async () => {
      const result = await client.edit({type:'addMarkdown', after})
      await applyEdit(result)
      if ('chapter' in result) id = result.chapter.id
    })
    return id
  })
  if (changed && id) jump(id)
}
async function createChapter(after: string | null) {
  await chapters.change(async () => {
    const known = new Set(current.value!.sections.map((s) => s.id))
    if (
      !(await saveChapter({
        type: 'markdown',
        version: current.value!.entry.version,
        edit: { op: 'insert', text: '', after },
      }))
    )
      return
    return current.value!.sections.find((s) => !known.has(s.id))?.id
  })
}
const chapterProps = computed(() => ({
  create: createChapter,
  numbers: numbers.value,
  session: chapters,
  writable: writable.value,
  paperProps: paperProps.value,
  frozen: navigationLocked.value,
  pens: pensByPage.value,
  onHandwrite: () => {
    if (tool.value === 'read') tool.value = lastBrush.value
  },
  client,
  pen: isBrushTool(effectiveTool.value),
  ...brushProps.value,
  view: current.value!,
  save: saveChapter,
  retry: retry.value ? retryChapter : undefined,
  busy: navigationLocked.value || !writable.value,
  error: error.value,
}))
const units = computed(() => {
  const view = current.value
  if (!view) return []
  const pages = new Map(view.pages.map((p) => [p.id, p]))
  let anchor: string | null | undefined = null
  const sections = new Map(view.sections.map((s) => [s.id, s]))
  return view.order
    .filter((u) => !u.deleted)
    .map((u) => {
      const chapter = sections.get(u.id)
      const sheets = chapter
        ? chapter.sheets.filter((p) => p.pdf !== null || p.ink.some((s) => s.paths.length))
        : [pages.get(u.id)!]
      if (chapter?.standalone) anchor = undefined
      else if (!chapter) anchor = u.id
      return { id: u.id, chapter, sheets, anchor }
    })
})
const reading = computed(() =>
  units.value.flatMap((u) =>
    u.sheets.map(({ id, pdf, rotation }) => ({ id, pdf, rotation, chapter: u.chapter })),
  ),
)
const numbers = computed(() => new Map(reading.value.map((p, i) => [p.id, i + 1])))
function chapterRange(sheets: { id: string }[]) {
  if (!sheets.length) return '尚未排版'
  const first = numbers.value.get(sheets[0].id)
  const last = numbers.value.get(sheets[sheets.length - 1].id)
  return first === last ? `第 ${first} 页` : `第 ${first}–${last} 页`
}
function chapterTitle(s: Chapter) {
  const text = s.blocks.find(b => b.text.trim())?.text.trim().slice(0, 48)
  if (text) return text
  const embed = s.blocks.find(b => b.kind === 'imageBlock' || b.kind === 'inkBlock')
  if (embed) return embed.kind === 'imageBlock' ? '图片' : '手写块'
  if (s.layout) return `已排版 ${s.layout.count} 页`
  return s.standalone ? '空白 Markdown 页面' : '空白批注'
}
const removed = computed(() => {
  const view = current.value
  if (!view) return []
  const byId = new Map<string, Chapter | DeletedSheet>()
  for (const p of view.deleted) byId.set(p.id, p)
  for (const s of view.sections) if (s.deleted) byId.set(s.id, s)
  return view.order.flatMap(u => byId.get(u.id) ?? [])
})
function expand(id: string) {
  const card = pageWrap.value?.querySelector<HTMLElement>(`[data-chapter="${id}"]`)
  if (card instanceof HTMLDetailsElement && !card.open) {
    card.open = true
    card.dispatchEvent(new Event('toggle'))
  }
  return card
}
function jump(id: string) {
  const number = numbers.value.get(id)
  if (number) return go(number - 1)
  if (!expand(id)) return
  chapterTarget = id
  focusFraction = undefined
  const index = reading.value.findIndex((p) => p.chapter?.id === id)
  if (index >= 0) page.value = index
  void nextTick(alignPage)
}
async function chapterAction(id: string, op: 'delete' | 'restore') {
  if (op === 'delete') return chapters.remove(id)
  if (await chapters.change())
    await saveChapter({ type: 'markdown', version: current.value!.entry.version, edit: { op, id } })
}
async function edit(action: Edit) {
  if (
    chapters.state.switching ||
    !(await (action.type === 'undo' || action.type === 'redo'
      ? chapters.flush()
      : chapters.change()))
  )
    return
  if (!writable.value) return
  void run(async () => {
    const result = await client.edit(action)
    await applyEdit(result)
    if ('added' in result) jump(result.added.id)
    else if (action.type === 'move') jump(action.page)
  })
}
async function home() {
  clearThumbCache()
  await client.close()
  writable.value = false
  current.value = undefined
  void pdf.value?.loadingTask.destroy()
  pdf.value = undefined
  pdfIssue.value = ''
  status.value = account.profile ? '账号工作区' : '仅本机'
  sidebar.value = true
}
function key(e: KeyboardEvent) {
  if (e.key === 'Escape' && (editingSlot.value !== null || editingPreset.value !== null)) {
    editingSlot.value = null
    editingPreset.value = null
    return
  }
  if (
    (e.target instanceof HTMLElement && e.target.isContentEditable) ||
    e.target instanceof HTMLInputElement ||
    e.target instanceof HTMLTextAreaElement ||
    e.target instanceof HTMLSelectElement ||
    document.querySelector('dialog[open]') ||
    frozen.value ||
    !current.value
  )
    return
  if ((e.ctrlKey || e.metaKey) && ['z', 'y'].includes(e.key.toLowerCase())) {
    e.preventDefault()
    edit({ type: e.shiftKey || e.key === 'y' ? 'redo' : 'undo' })
  } else if (e.key === 'PageDown' || e.key === 'PageUp') {
    e.preventDefault()
    go(page.value + (e.key === 'PageDown' ? 1 : -1))
  }
}
// Only the short, local commit crosses the editor barrier. An in-flight
// pull must never interrupt a stroke, a draft or an IME composition.
const mergingBlocked = computed(() => frozen.value || chapters.state.dirty || chapters.locked)
const deferred = new Set<string>()
watch(mergingBlocked, (blocked) => {
  if (blocked) return
  for (const id of deferred) changed(id)
  deferred.clear()
})
async function merge(id: string, commit: () => Promise<View | undefined>) {
  if (mergingBlocked.value) {
    deferred.add(id)
    return false
  }
  busy.value = true
  try {
    const view = await commit()
    if (view && current.value?.entry.id === id) {
      clearThumbCache()
      await show(view, true)
    }
    return true
  } finally {
    busy.value = false
  }
}
function leave(e: BeforeUnloadEvent) {
  if (copyOpen.value || chapters.locked || frozen.value || chapters.state.dirty) {
    void chapters.flush()
    e.preventDefault()
  }
}
onMounted(async () => {
  window.addEventListener('resize', alignPage)
  window.addEventListener('keydown', key)
  window.addEventListener('beforeunload', leave)
  try {
    client = await connect(account, {
      sync,
      syncDirectory,
      changed,
      merge,
      refresh,
      restored,
      canYield: () =>
        !chapters.state.dirty &&
        !chapters.locked &&
        !frozen.value &&
        !document.querySelector('dialog[open]'),
      readOnly: () => {
        writable.value = false
        status.value = '当前标签页只读'
      },
    })
    if (account.workspace.recover) {
      // The Windows host retained a failed write across a WebView reload.
      busy.value = false
      retry.value = true
      await saveAgain()
    } else {
      entries.value = await client.list()
      ready.value = true
      status.value = account.profile ? '账号工作区' : '仅本机'
    }
  } catch (e) {
    error.value = String(e)
    status.value = '本地存储不可用'
  } finally {
    busy.value = false
  }
})
onUnmounted(() => {
  clearThumbCache()
  void pdf.value?.loadingTask.destroy()
  window.removeEventListener('resize', alignPage)
  window.removeEventListener('keydown', key)
  window.removeEventListener('beforeunload', leave)
})
</script>
<template>
  <div class="app" :class="{ collapsed: !sidebar, autosaving }">
    <aside v-if="sidebar">
      <button class="brand" @click="leaveNote" :disabled="navigationLocked || !ready">
        <img src="../src-tauri/icons/icon.png" alt="" />
        NaiNote
      </button>
      <div class="actions">
        <button class="primary" @click="newNote()" :disabled="navigationLocked || !ready">
          <Plus />
          新建笔记
        </button>
        <button
          v-if="!trash"
          class="square"
          title="新建文件夹"
          :disabled="navigationLocked || !ready"
          @click="newNote(true)"
        >
          <FolderPlus />
        </button>
        <button
          class="square"
          @click="chooseFile"
          :disabled="navigationLocked || !ready"
          title="导入 PDF 或 Markdown"
        >
          <FileUp />
        </button>
      </div>
      <label class="search">
        <Search />
        <input placeholder="搜索笔记和文件夹" v-model="query" />
      </label>
      <FolderPath v-if="!trash && folder" :current="folder" :folders="folders" @enter="enter" />
      <div class="label">
        {{ query.trim() ? '搜索结果' : trash ? '回收站' : folder ? '当前文件夹' : '我的笔记' }}
        <span>{{ filtered.length }}</span>
      </div>
      <nav>
        <div v-for="n in filtered" :key="n.id" class="note-row">
          <button
            class="entry"
            :title="n.title"
            :disabled="navigationLocked"
            @click="n.recovery ? open(n.id) : trash ? toggleTrash(n) : n.folder ? enter(n.id) : open(n.id)"
            :class="{ selected: n.id === current?.entry.id }"
          >
            <component
              :is="n.folder ? Folder : trash && !n.recovery ? RotateCcw : n.asset ? FileText : NotebookPen"
            />
            <span>
              {{ n.title }}
              <small>
                {{ n.recovery ? '本机恢复副本 · ' : trash ? '点击恢复 · ' : '' }}
                <template v-if="n.folder">文件夹</template>
                <template v-else-if="n.pages === undefined">正文未下载</template>
                <template v-else>
                  {{ n.pages ? `${n.pages} 页` : '笔记' }} · {{ date.format(n.modified) }}
                </template>
              </small>
            </span>
          </button>
          <button v-if="trash && !n.recovery && account.profile" :title="`彻底删除「${n.title}」`"
            :disabled="navigationLocked || !account.online.value" @click="preparePurge(n.id)">
            <Trash2 />
          </button>
          <div v-if="!trash" :class="{ 'entry-actions': n.folder || n.pages === undefined }">
            <button :title="`移动「${n.title}」`" :disabled="navigationLocked" @click="chooseDestination(n)">
              <FolderInput />
            </button>
            <template v-if="n.folder || n.pages === undefined">
              <button :title="`重命名「${n.title}」`" :disabled="navigationLocked" @click="rename(n)">
                <Pencil />
              </button>
              <button :title="`将「${n.title}」移入回收站`" :disabled="navigationLocked" @click="toggleTrash(n)">
                <Trash2 />
              </button>
            </template>
          </div>
        </div>
        <p v-if="!filtered.length">
          {{
            query
              ? '没有匹配的笔记或文件夹'
              : trash
                ? '回收站为空'
                : folder
                  ? '文件夹为空'
                  : '新建的笔记会出现在这里'
          }}
        </p>
      </nav>
      <template v-if="account.profile && ready">
        <button :disabled="!account.online.value" @click="sync">
          <RotateCw />{{ account.online.value ? syncMessage : '目录同步已暂停' }}
        </button>
        <ExportManager :client="client" :entries="entries" :active="current?.entry.id"
          :start="exportNote" :online="account.online.value" :disabled="navigationLocked || chapters.locked"
          :prepare="() => chapters.change()" @visible="cloudToolsOpen = $event" />
        <AssetManager :client="client" :entries="entries" :active="current?.entry.id"
          :manage="manageFiles" :disabled="navigationLocked || chapters.locked"
          :prepare="() => chapters.change()" @visible="cloudToolsOpen = $event" @released="sync" />
        <CopyLocal
          :client="client"
          :email="account.profile.email"
          :prepare="() => chapters.change()"
          @visible="copyOpen = $event"
          @copied="copied"
          :disabled="navigationLocked || chapters.locked"
        />
      </template>
      <button class="bin" :disabled="frozen" @click="switchList">
        <Trash2 />
        {{ trash ? '返回笔记列表' : '回收站' }}
        <small v-if="!trash && recoveries.size">{{ recoveries.size }} 份恢复副本</small>
      </button>
      <AccountMenu
        :account="account"
        :disabled="navigationLocked || chapters.locked"
        :prepare="() => chapters.change()"
        @visible="accountMenuOpen = $event"
      />
    </aside>
    <main>
      <header>
        <button :disabled="writing" title="切换侧栏" @click="sidebar = !sidebar">
          <PanelLeft />
        </button>
        <strong v-if="selected?.recovery">云端已永久删除 · 本机恢复副本 · 修改仅存本机 · {{ selected.title }}</strong>
        <strong v-else>{{ selected?.title ?? (current ? '云端已永久删除，修改仅保存在本机' : '笔记库') }}</strong>
        <template v-if="selected?.recovery">
          <button :disabled="navigationLocked || !writable" @click="saveRecovery">另存为新笔记</button>
          <button :disabled="navigationLocked || !writable" @click="discardDialog?.showModal()">丢弃副本</button>
        </template>
        <template v-else-if="selected">
          <button title="重命名" :disabled="frozen" @click="rename(selected)"><Pencil /></button>
          <button
            :title="selected.trashed ? '恢复笔记' : '移入回收站'"
            :disabled="frozen"
            @click="toggleTrash(selected)"
          >
            <RotateCcw v-if="selected.trashed" />
            <Trash2 v-else />
          </button>
        </template>
        <PdfOriginal
          v-if="current?.entry.asset"
          :key="current.entry.id"
          :view="current"
          :issue="pdfIssue"
          :disabled="frozen"
          @recover="recoverPdf"
        />
        <div class="status">
          <Check v-if="current && writable && !frozen && !chapters.state.dirty && !error" />
          {{ chapters.state.dirty && !error && status === '已保存到本机' ? '原稿待保存' : status }}
        </div>
        <button v-if="current && writable && account.profile && selected && !selected.recovery" class="status" @click="sync">{{ cloud }}</button>
        <button v-if="current && !writable" class="primary" :disabled="frozen" @click="takeover">
          在此页编辑
        </button>
      </header>
      <div role="alert" v-if="alertMessage">
        {{ alertMessage }}
        <button v-if="retry" :disabled="writing" @click="retryAll">重试保存</button>
        <button v-else-if="error" @click="error = ''"><X /></button>
        <button v-else aria-label="关闭笔刷提示" @click="unsavedPresets.clear()"><X /></button>
      </div>
      <div v-if="!current" class="library">
        <section>
          <div class="intro">
            <div>
              <div class="eyebrow">
                <BookOpen />
                {{ account.profile?.email ?? '本地笔记库' }}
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
            <button :disabled="navigationLocked || !ready" @click="newNote()">
              <span><FilePlus2 /></span>
              <div>
                新建空白笔记
                <small>A4 画布或 Markdown</small>
              </div>
              <ArrowUpRight />
            </button>
            <button :disabled="navigationLocked || !ready" @click="chooseFile">
              <span><Files /></span>
              <div>
                导入 PDF 或 Markdown
                <small>PDF 课件或 UTF-8 .md 文件</small>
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
              <small>{{ n.pages ? `${n.pages} 页` : '笔记' }}</small>
              <small>{{ n.pages === undefined ? '正文未下载' : date.format(n.modified) }}</small>
              <ChevronRight />
            </button>
          </template>
          <p class="hint">
            <HardDrive />
            <template v-if="account.profile">目录和正文自动同步，打开笔记时按需下载附件。</template>
            <template v-else>
              内容仅保存在{{ desktop ? '此电脑' : '当前浏览器，清除站点数据将移除本地笔记' }}。
            </template>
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
              v-for="[id, label, icon, short] in tools"
              :key="id"
              :class="{ on: effectiveTool === id }"
              :aria-pressed="effectiveTool === id"
              :aria-label="label"
              :title="label"
              @click="selectTool(id, $event)"
            >
              <component :is="icon" />
              <span class="tool-label">{{ label }}</span>
              <span v-if="short" class="tool-short">{{ short }}</span>
            </button>
            <template v-if="isBrushTool(effectiveTool)">
              <i />
              <div class="color-slots" role="radiogroup" aria-label="笔刷色位">
                <button
                  v-for="(def, idx) in COLOR_SLOTS"
                  :key="def.key"
                  type="button"
                  class="swatch-btn"
                  role="radio"
                  :aria-checked="activeBrush.slot === idx"
                  :aria-label="slotTitle(idx)"
                  :title="slotTitle(idx)"
                  :class="{ selected: activeBrush.slot === idx }"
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
                  :min="BRUSH_MIN_WIDTH"
                  :max="BRUSH_MAX_WIDTH"
                  step="0.05"
                  v-model.number="activeWidth"
                />
                <span>{{ activeWidth.toFixed(2) }}×</span>
              </label>
            </template>
            <template v-else-if="effectiveTool === 'partial' || effectiveTool === 'whole'">
              <i />
              <div class="erase-filter-group" role="radiogroup" aria-label="擦除筛选">
                <button
                  v-for="[id, label] in eraseFilters"
                  :key="id"
                  type="button"
                  role="radio"
                  :aria-checked="eraseFilter === id"
                  :class="{ on: eraseFilter === id }"
                  @click="eraseFilter = id"
                >
                  {{ label }}
                </button>
              </div>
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
            <button title="添加页面" @mousedown.prevent @click="choosePage"><FilePlus2 /></button>
            <button
              title="顺时针旋转当前页"
              :disabled="!reading[page] || !!reading[page].chapter"
              @click="rotateCurrent"
            >
              <RotateCw />
            </button>
          </fieldset>
          <button
            title="页面管理"
            @mousedown.prevent
            :disabled="navigationLocked"
            :class="{ on: pagePanel }"
            @click="pagePanel = !pagePanel"
          >
            <Layers />
            <span>页面</span>
          </button>
        </div>
        <div v-if="editingSlot !== null" class="picker-backdrop" @pointerdown="editingSlot = null">
          <div class="picker-anchor" :style="pickerPos">
            <ColorPicker
              :initial="palette[editingSlot]"
              @confirm="updateSlotColor"
              @cancel="editingSlot = null"
            />
          </div>
        </div>
        <div
          v-if="editingPreset !== null"
          class="picker-backdrop"
          @pointerdown="editingPreset = null"
        >
          <div class="picker-anchor" :style="pickerPos" @pointerdown.stop>
            <div class="brush-popover" role="dialog" aria-label="笔刷设置">
              <div class="brush-popover-head">
                <strong>{{ BRUSH_PRESETS.find((p) => p.id === editingPreset)?.label }}</strong>
                <button type="button" @click="resetPreset(editingPreset)">恢复默认</button>
              </div>
              <label class="brush-row">
                <span>粗细</span>
                <input
                  type="range"
                  aria-label="预设粗细"
                  :min="BRUSH_MIN_WIDTH"
                  :max="BRUSH_MAX_WIDTH"
                  step="0.05"
                  :value="presets[editingPreset].width"
                  @input="updatePreset(editingPreset, { width: ($event.target as HTMLInputElement).valueAsNumber })"
                />
                <span>{{ presets[editingPreset].width.toFixed(2) }}×</span>
              </label>
              <label class="brush-toggle">
                <input
                  type="checkbox"
                  :checked="presets[editingPreset].pressure"
                  @change="updatePreset(editingPreset, { pressure: ($event.target as HTMLInputElement).checked })"
                />
                <span>启用压感</span>
              </label>
              <label class="brush-toggle">
                <input
                  type="checkbox"
                  :checked="presets[editingPreset].multiply"
                  @change="updatePreset(editingPreset, { multiply: ($event.target as HTMLInputElement).checked })"
                />
                <span>正片叠底</span>
              </label>
              <div class="brush-popover-foot">
                <button type="button" class="primary" @click="editingPreset = null">完成</button>
              </div>
            </div>
          </div>
        </div>
        <div class="workspace-body">
          <div
            class="reader"
            :class="{ writing }"
            ref="reader"
            @scroll="syncPage"
            @wheel="onReaderWheel"
          >
            <div v-if="!units.length" class="empty-pages">
              <p>当前没有可见页面</p>
              <div>
                <button
                  class="primary"
                  :disabled="frozen || !writable"
                  @mousedown.prevent @click="choosePage"
                >
                  <FilePlus2 />
                  添加页面
                </button>
                <button v-if="removed.length" @click="pagePanel = true">
                  <RotateCcw />
                  查看已删除页面（{{ removed.length }}）
                </button>
              </div>
            </div>
            <div ref="pageWrap" :style="{ width: zoom + '%' }" class="page-wrap">
              <Chapters v-if="units.length && (!units[0].chapter || units[0].chapter.standalone)" v-bind="chapterProps" :anchor="null" insert />
              <template v-for="(unit, i) in units" :key="unit.id">
                <div v-if="!unit.chapter" class="page-slot reading-slot" :data-sheet="unit.id">
                  <Paper
                    :page="unit.sheets[0]"
                    :pdf="pdf"
                    v-bind="paperProps"
                    :pens="pensByPage.get(unit.id)"
                    @pdf-error="diagnosePdf()"
                    @jump="(idx) => go(reading.findIndex((s) => !s.chapter && s.pdf === idx))"
                  />
                </div>
                <Chapters
                  v-if="unit.chapter || !units[i + 1]?.chapter || units[i+1].chapter?.standalone"
                  v-bind="chapterProps"
                  @drawing="writing = $event"
                  :chapter="unit.chapter"
                  :anchor="unit.anchor"
                  :insert="unit.anchor !== undefined && (!units[i + 1]?.chapter || !!units[i+1].chapter?.standalone)"
                />
              </template>
            </div>
          </div>
          <section v-if="pagePanel" class="page-panel" aria-label="页面管理">
            <div class="panel-head">
              <strong>页面管理<span v-if="reading.length">（{{ reading.length }}）</span></strong>
              <button :disabled="frozen || !writable" @mousedown.prevent @click="choosePage">添加页面</button>
              <button title="关闭页面管理" @click="pagePanel = false"><X /></button>
            </div>
            <div class="panel-list" ref="panelList">
              <template v-for="(unit, i) in units" :key="unit.id">
                <div v-if="unit.chapter" class="panel-item">
                  <button class="panel-jump" @click="jump(unit.id)">
                    <FileText />
                    <div class="panel-meta">
                      <span>{{
                        chapterTitle(unit.chapter)
                      }}</span>
                      <small
                        >{{ unit.chapter.standalone ? 'Markdown 页面' : 'Markdown 批注' }} ·
                        {{ unit.sheets.length ? `${unit.sheets.length} 页` : '尚未排版' }}</small
                      >
                    </div>
                  </button>
                  <div class="panel-ops">
                    <button
                      title="整章上移"
                      :disabled="frozen || !writable || !i"
                      @click="movePage(unit.id, i - 1)"
                    >
                      <ArrowUp />
                    </button>
                    <button
                      title="整章下移"
                      :disabled="frozen || !writable || i === units.length - 1"
                      @click="movePage(unit.id, i + 1)"
                    >
                      <ArrowDown />
                    </button>
                    <button
                      :title="unit.chapter.standalone ? '删除 Markdown 页面' : '删除整章'"
                      @mousedown.prevent
                      :disabled="navigationLocked || chapters.locked || !writable"
                      @click="chapterAction(unit.id, 'delete')"
                    >
                      <Trash2 />
                    </button>
                  </div>
                </div>
                <div
                  v-for="p in unit.sheets"
                  :key="p.id"
                  class="panel-item"
                  :class="{ current: reading[page]?.id === p.id }"
                  :style="unit.chapter ? { marginLeft: '14px' } : {}"
                >
                  <button class="panel-jump" @click="jump(p.id)">
                    <PageThumb
                      :doc-id="
                        unit.chapter?.layout?.hash ?? current.entry.asset ?? current.entry.id
                      "
                      :height="p.height"
                      :rotation="p.rotation"
                      :pdf-index="p.pdf"
                      :source="p.source"
                      :ink="p.ink"
                      :pdf="unit.chapter ? undefined : pdf"
                      :key="chapters.state.refreshed.get(unit.id)"
                      :load-layout="unit.chapter ? client.layoutAsset : undefined"
                      :root-el="panelList"
                    />
                    <div class="panel-meta">
                      <span>第 {{ numbers.get(p.id) }} 页</span>
                      <small
                        >{{
                          unit.chapter
                            ? p.pdf === null
                              ? '保留笔迹'
                              : '手写页'
                            : p.pdf !== null
                              ? `PDF P.${p.pdf + 1}`
                              : '空白页'
                        }}
                        {{ p.rotation ? `· ${p.rotation}°` : '' }} {{ inkLabel(p.ink) }}</small
                      >
                    </div>
                  </button>
                  <div v-if="!unit.chapter" class="panel-ops">
                    <button
                      title="上移一页"
                      :disabled="frozen || !writable || !i"
                      @click="movePage(p.id, i - 1)"
                    >
                      <ArrowUp />
                    </button>
                    <button
                      title="下移一页"
                      :disabled="frozen || !writable || i === units.length - 1"
                      @click="movePage(p.id, i + 1)"
                    >
                      <ArrowDown />
                    </button>
                    <button
                      title="顺时针旋转 90°"
                      :disabled="frozen || !writable"
                      @click="
                        edit({ type: 'rotate', page: p.id, rotation: (p.rotation + 90) % 360 })
                      "
                    >
                      <RotateCw />
                    </button>
                    <button
                      title="删除此页"
                      :disabled="frozen || !writable"
                      @click="edit({ type: 'deletePage', page: p.id })"
                    >
                      <Trash2 />
                    </button>
                  </div>
                </div>
              </template>
              <div v-if="removed.length" class="panel-divider">已删除页面（{{ removed.length }}）</div>
              <div v-for="d in removed" :key="d.id" class="panel-item deleted">
                <template v-if="'blocks' in d">
                  <div class="panel-jump">
                    <PageThumb v-if="d.layout" :key="chapters.state.refreshed.get(d.id)" :doc-id="d.layout.hash" :height="842 / 595"
                      :rotation="0" :pdf-index="0" :deleted="d" :load-deleted="client.deletedInk"
                      :load-layout="client.layoutAsset" :root-el="panelList" />
                    <div class="panel-meta">
                      <span>{{ chapterTitle(d) }}</span>
                      <small>{{ d.standalone ? 'Markdown 页面' : '批注' }}{{ d.layout && d.layout.sourceHash !== d.sourceHash ? ' · 上次排版' : '' }}</small>
                    </div>
                  </div>
                  <button class="restore-btn" :title="d.standalone ? '恢复 Markdown 页面' : '恢复批注'"
                    :disabled="frozen || !writable" @click="chapterAction(d.id, 'restore')">
                    <RotateCcw />恢复
                  </button>
                </template>
                <template v-else>
                  <div class="panel-jump">
                    <PageThumb
                      :doc-id="current.entry.asset ?? current.entry.id"
                      :height="d.height"
                      :rotation="d.rotation"
                      :pdf-index="d.pdf"
                      :source="d.source"
                      :deleted="d"
                      :load-deleted="client.deletedInk"
                      :pdf="pdf"
                      :root-el="panelList"
                    />
                    <div class="panel-meta">
                      <span>{{ d.pdf !== null ? `PDF 原件第 ${d.pdf + 1} 页` : '空白页' }}</span>
                      <small> {{ d.rotation ? `${d.rotation}° · ` : '' }}{{ d.strokes }} 笔 </small>
                    </div>
                  </div>
                  <button
                    class="restore-btn"
                    title="恢复此页"
                    :disabled="frozen || !writable"
                    @click="edit({ type: 'restorePage', page: d.id })"
                  >
                    <RotateCcw />
                    恢复
                  </button>
                </template>
              </div>
            </div>
          </section>
        </div>
        <fieldset class="pager" :disabled="frozen">
          <template v-if="reading.length">
            <button title="上一页" :disabled="!page" @click="go(page - 1)">
              <ChevronLeft />
            </button>
            {{ page + 1 }} / {{ reading.length }}
            <button
              title="下一页"
              :disabled="page >= reading.length - 1"
              @click="go(page + 1)"
            >
              <ChevronRight />
            </button>
            <i />
          </template>
          <button title="缩小" :disabled="zoom <= 50" @click="zoom -= 25"><Minus /></button>
          <button title="恢复比例" @click="zoom = 100">{{ zoom }}%</button>
          <button title="放大" :disabled="zoom >= 400" @click="zoom += 25"><Plus /></button>
        </fieldset>
      </template>
    </main>
    <input
      hidden
      type="file"
      accept="application/pdf,.pdf,.md,text/markdown"
      ref="file"
      @change="pick"
    />
    <PurgeDialog v-if="purgeTarget" :client="client" :target="purgeTarget" :online="account.online.value"
      @sync="syncDirectory" @close="purgeTarget = undefined" />
    <dialog ref="discardDialog" aria-label="丢弃恢复副本">
      <strong>丢弃《{{ selected?.title }}》的本机恢复副本？</strong>
      <p>本机独有的编辑和附件可能永久丢失。已另存的新笔记不受影响。</p>
      <footer class="actions">
        <button @click="discardDialog?.close()">取消</button>
        <button @click="discardRecovery">确认丢弃</button>
      </footer>
    </dialog>
    <dialog ref="addDialog" @close="choosingPage = false" aria-label="添加页面">
      <form @submit.prevent>
        <h2>添加页面</h2>
        <label v-if="choosingPage && units.length">插入位置
          <select v-model="insertAfter" aria-label="插入位置">
            <option :value="null">文末</option>
            <option v-for="u in units" :value="u.id" :key="u.id">
              {{ u.chapter ? `${chapterRange(u.sheets)} · ${u.chapter.standalone ? 'Markdown 页面' : '批注'} ${chapterTitle(u.chapter).slice(0,16)} · 整章之后` : `第 ${numbers.get(u.id)} 页之后` }}
            </option>
          </select>
        </label>
        <div>
          <button type="button" @click="addDialog?.close()">取消</button>
          <button type="button" @click="addPage(false)">纯手写页</button>
          <button type="button" @click="addPage(true)">Markdown 页面</button>
        </div>
      </form>
    </dialog>
    <dialog ref="moveDialog" aria-label="移动到" @close="movingId = undefined">
      <h2>移动到</h2>
      <p class="moving-title">{{ moving?.title }}</p>
      <FolderPath v-if="moving" :current="destination" :folders="folders" @enter="destination = $event" />
      <section v-if="moving" class="targets">
        <button v-for="n in targets" :key="n.id" @click="destination = n.id">
          <Folder />{{ n.title }}<ChevronRight />
        </button>
        <p v-if="!targets.length">没有可选的子文件夹</p>
      </section>
      <footer>
        <button @click="moveDialog?.close()">取消</button
        ><button
          class="primary"
          :disabled="navigationLocked || moving?.parent === destination"
          @click="move"
        >
          移动到这里
        </button>
      </footer>
    </dialog>
    <dialog ref="dialog">
      <form @submit.prevent="submit">
        <h2>{{ renaming ? '重命名' : folderName ? '新建文件夹' : '新建笔记' }}</h2>
        <label>
          {{ folderName ? '文件夹名称' : '笔记名称' }}
          <input
            autofocus
            v-model="title"
            :placeholder="folderName ? '文件夹名称' : '未命名笔记'"
          />
        </label>
        <p v-if="!renaming && destinationLost">原文件夹已不可用，可改在根目录创建。</p>
        <label v-if="!renaming && !folderName"
          >起始内容
          <select v-model="markdownNote">
            <option :value="false">空白画布</option>
            <option :value="true">Markdown</option>
          </select>
        </label>
        <label v-if="!renaming && !folderName && !markdownNote">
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
          <button
            class="primary"
            :disabled="folderName ? !title.trim() : !renaming && !validBlankPages"
          >
            {{ renaming ? '保存' : destinationLost ? '在根目录创建' : '创建' }}
          </button>
        </div>
      </form>
    </dialog>
  </div>
</template>
