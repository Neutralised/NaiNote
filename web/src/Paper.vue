<script setup lang="ts">
import { computed, nextTick, ref, watch, onMounted, onUnmounted } from 'vue'
import type { PenEdit, EraseBatch, InkDelta, Point, SelectedItem, Sheet } from './types'
import type { useEditor } from './useEditor'
import {
  appendStroke,
  buildStroke,
  clampTranslation,
  pressureOf,
  clearCanvas,
  displayRectToIntrinsic,
  draw,
  drawDetail,
  drawEraserCursor,
  drawLassoMovePreview,
  drawLassoPath,
  drawPreviewSegment,
  intrinsicBoundsToDisplay,
  pageSpace,
  repair,
  repairDetail,
  strokeDamage,
  toIntrinsic,
  unionBounds,
  type Bounds,
  type CachedStroke,
  type HiddenParts,
  type PageSpace,
} from './ink'
import { openExternal } from './links'
import { isBrushTool, type EraseFilter } from './palette'
import { readLinks, renderPage, renderCrop, type Link, type Pdf } from './pdf'

async function followLink(target: string) {
  try {
    await openExternal(target)
  } catch {
    window.alert('无法打开链接，请检查系统默认应用')
  }
}
const props = defineProps<{
  page: Sheet
  pdf?: Pdf
  tool: string
  color: number
  width: number
  thinning: number
  multiply: boolean
  eraserDiameter: number
  eraseFilter: EraseFilter
  zoom: number
  readerEl?: HTMLElement
  disabled: boolean
  canStart: () => boolean
  pens?: PenEdit[]
  beginErase: ReturnType<typeof useEditor>['beginErase']
  lassoSelect: ReturnType<typeof useEditor>['lassoSelect']
  onTranslate: ReturnType<typeof useEditor>['translate']
}>()
const emit = defineEmits<{
  pen: [PenEdit]
  drawing: [boolean]
  jump: [number]
  pdfError: []
}>()

const surface = ref<HTMLDivElement>(),
  back = ref<HTMLCanvasElement>(),
  ink = ref<HTMLCanvasElement>(),
  queued = ref<HTMLCanvasElement>(),
  preview = ref<HTMLCanvasElement>(),
  detailPdf = ref<HTMLCanvasElement>(),
  detailInk = ref<HTMLCanvasElement>()
const width = ref(0),
  near = ref(false),
  warning = ref(''),
  detailWarning = ref(''),
  links = ref<Link[]>([])

const detailStyle = ref<Record<string, string> | null>(null)
const detailActive = ref(false)
const detailReady = ref(false)
const previewStyle = ref<Record<string, string> | null>(null)
const hasInk = ref(false)
const space = computed(() => pageSpace(props.page.height, props.page.rotation))
const selection = ref<{ items: SelectedItem[]; bounds: Bounds } | null>(null)
const moving = ref(false)
let pendingTranslate = false
let lassoTicket = 0

function selectionToHidden(items: SelectedItem[]): HiddenParts {
  const hidden: HiddenParts = new Map()
  for (const item of items) {
    hidden.set(item.id, item.whole ? null : new Set(item.indices))
  }
  return hidden
}

const selectionStyle = computed<Record<string, string> | null>(() => {
  if (!selection.value || moving.value || props.tool !== 'lasso') return null
  const sp = space.value
  const [l, t, r, b] = intrinsicBoundsToDisplay(sp, selection.value.bounds)
  return {
    left: `${(l / sp.displayWidth) * 100}%`,
    top: `${(t / sp.displayHeight) * 100}%`,
    width: `${((r - l) / sp.displayWidth) * 100}%`,
    height: `${((b - t) / sp.displayHeight) * 100}%`,
  }
})

function refreshSelectionBounds() {
  if (!selection.value) return
  const kept: SelectedItem[] = []
  let bounds: Bounds | undefined
  for (const item of selection.value.items) {
    // Drop partial-component selections on external/history ink mutations so stale spans never desync.
    if (!item.whole) continue
    const idx = strokeIndex.get(item.id)
    if (idx === undefined) continue
    const stroke = renderedStrokes[idx]
    if (!stroke.bounds || !stroke.parts.length) continue
    kept.push(item)
    bounds = unionBounds(bounds, stroke.bounds)
  }
  selection.value = kept.length && bounds ? { items: kept, bounds } : null
}

watch([() => props.tool, () => props.disabled, () => props.page.id], ([tool, disabled, pageId], [, , prevPageId]) => {
  if (tool !== 'lasso' || disabled || pageId !== prevPageId) {
    lassoTicket++
    selection.value = null
  }
})

type CropMetrics = {
  rotation: number
  leftF: number
  topF: number
  rightF: number
  bottomF: number
  fullW: number
  cropX: number
  cropY: number
  cropW: number
  cropH: number
  style: Record<string, string>
}

let renderedStrokes: CachedStroke[] = []
let hasMultiply = false
let backdrop: HTMLCanvasElement | undefined
let strokeIndex = new Map<string, number>()
let previewDirty = false
let detailTimer: number | undefined
let detailAbort: AbortController | undefined
let lastDetailCrop: CropMetrics | null = null

const resize = new ResizeObserver(([box]) => {
  cancelIfMoved()
  if (!gesture) width.value = box.contentRect.width
})
let visibilityObserver: IntersectionObserver | undefined

onMounted(() => {
  if (surface.value) {
    resize.observe(surface.value)
    visibilityObserver = new IntersectionObserver(
      ([entry]) => {
        if (!entry.isIntersecting) cancel()
        near.value = entry.isIntersecting
      },
      { root: props.readerEl ?? null, rootMargin: '600px 0px' },
    )
    visibilityObserver.observe(surface.value)
  }
})
onUnmounted(() => {
  resize.disconnect()
  visibilityObserver?.disconnect()
  cancelDetail()
  cancel()
})

function updateHasInk() {
  hasInk.value = renderedStrokes.some((s) => s.parts.length > 0)
}

function syncStrokes(list: Sheet['ink'], previous: Sheet['ink']) {
  renderedStrokes = list.map((s) => {
    const index = strokeIndex.get(s.id)
    if (index === undefined) return buildStroke(s)
    const cached = renderedStrokes[index]
    return previous[index] === s ? cached : buildStroke(s, cached)
  })
  strokeIndex = new Map(renderedStrokes.map((s, i) => [s.id, i]))
  hasMultiply = renderedStrokes.some((s) => s.multiply)
  updateHasInk()
  if (!pendingTranslate) refreshSelectionBounds()
}

function clearPreview() {
  if (previewDirty && preview.value) {
    clearCanvas(preview.value)
    previewDirty = false
  }
  previewStyle.value = null
}

function ensureSize(canvas: HTMLCanvasElement, w: number, h: number): boolean {
  if (canvas.width === w && canvas.height === h) return false
  canvas.width = w
  canvas.height = h
  return true
}

function pageSize(w: number): [number, number] {
  const ratio = space.value.displayHeight / space.value.displayWidth
  const size = Math.max(1, Math.floor(Math.min(w * devicePixelRatio, 2048, 2048 / ratio)))
  return [size, Math.max(1, Math.ceil(size * ratio))]
}

function computeViewportCrop(rect: DOMRect, pad = 32, maxDim = 4096): CropMetrics | null {
  if (!rect.width || !rect.height) return null
  const vp = props.readerEl?.getBoundingClientRect() ?? {
    left: 0,
    top: 0,
    right: window.innerWidth,
    bottom: window.innerHeight,
  }
  const visL = Math.max(rect.left, vp.left - pad)
  const visT = Math.max(rect.top, vp.top - pad)
  const visR = Math.min(rect.right, vp.right + pad)
  const visB = Math.min(rect.bottom, vp.bottom + pad)
  if (visL >= visR || visT >= visB) return null

  const leftF = (visL - rect.left) / rect.width
  const topF = (visT - rect.top) / rect.height
  const rightF = (visR - rect.left) / rect.width
  const bottomF = (visB - rect.top) / rect.height

  const rawFullW = rect.width * devicePixelRatio
  const rawFullH = rect.height * devicePixelRatio
  const rawCropW = (rightF - leftF) * rawFullW
  const rawCropH = (bottomF - topF) * rawFullH
  const cap = Math.min(1, maxDim / Math.max(1, rawCropW, rawCropH))
  const fullW = rawFullW * cap
  const cropX = Math.floor(leftF * fullW)
  const cropY = Math.floor(topF * rawFullH * cap)
  const cropW = Math.max(1, Math.ceil(rawCropW * cap))
  const cropH = Math.max(1, Math.ceil(rawCropH * cap))

  return {
    rotation: space.value.rotation,
    leftF,
    topF,
    rightF,
    bottomF,
    fullW,
    cropX,
    cropY,
    cropW,
    cropH,
    style: {
      left: `${leftF * 100}%`,
      top: `${topF * 100}%`,
      width: `${(rightF - leftF) * 100}%`,
      height: `${(bottomF - topF) * 100}%`,
    },
  }
}

function needsHighResDetail(w: number): boolean {
  if (!near.value || !w) return false
  if ((props.page.pdf === null || !props.pdf) && !hasInk.value) return false
  const [baseW] = pageSize(w)
  return w * devicePixelRatio > baseW + 2
}

function activeHidden(hidden?: HiddenParts): HiddenParts | undefined {
  if (hidden) return hidden
  if (gesture?.type === 'move') return gesture.hidden
  return pendingTranslate && selection.value ? selectionToHidden(selection.value.items) : undefined
}

function paintDetailInk(crop: CropMetrics, hidden?: HiddenParts) {
  if (!detailInk.value) return
  ensureSize(detailInk.value, crop.cropW, crop.cropH)
  const sp = space.value
  const viewBounds = displayRectToIntrinsic(
    sp,
    crop.leftF * sp.displayWidth,
    crop.topF * sp.displayHeight,
    crop.rightF * sp.displayWidth,
    crop.bottomF * sp.displayHeight,
  )
  drawDetail(detailInk.value, renderedStrokes, sp, crop.fullW, crop.cropX, crop.cropY, viewBounds,
    hasMultiply ? detailPdf.value : undefined, activeHidden(hidden))
}

function redrawInk(hidden?: HiddenParts) {
  if (ink.value && near.value) {
    draw(ink.value, renderedStrokes, space.value, hasMultiply ? backdrop : undefined, activeHidden(hidden))
  }
}

// Single watcher for ink canvas sizing + rendering (no double-draw).
watch(
  [width, near, () => props.page],
  ([w, isNear, page], [, wasNear, prev]) => {
    if (!isNear) {
      releaseHeld()
      renderedStrokes = []
      strokeIndex.clear()
      hasInk.value = false
      return
    }
    if (!w || !ink.value || !preview.value) return
    const [cw, ch] = pageSize(w)
    const resized = ensureSize(ink.value, cw, ch)
    const append = !resized && wasNear && prev.id === page.id && prev.rotation === page.rotation &&
      prev.ink.length === renderedStrokes.length && page.ink.length === prev.ink.length + 1 &&
      prev.ink.every((stroke, i) => stroke === page.ink[i])
    if (append) {
      const stroke = buildStroke(page.ink[prev.ink.length])
      const firstHighlight = stroke.multiply && !hasMultiply
      strokeIndex.set(stroke.id, renderedStrokes.length)
      renderedStrokes.push(stroke)
      hasMultiply ||= stroke.multiply
      hasInk.value ||= stroke.parts.length > 0
      // The first highlight on a PDF changes the transparent layer into a composite.
      if (firstHighlight && backdrop) redrawInk()
      else appendStroke(ink.value, stroke, space.value)
    } else {
      syncStrokes(page.ink, prev.ink)
      redrawInk()
    }
    // Immediately keep detailInk in sync on stroke commit / undo / redo without waiting 120ms.
    if (detailReady.value && lastDetailCrop && needsHighResDetail(w)) {
      if (lastDetailCrop.rotation === space.value.rotation) {
        paintDetailInk(lastDetailCrop)
      } else {
        hideDetail()
      }
    }
  },
  { flush: 'post' },
)

// A single pending pen can stay in the crisp pointer preview. Only allocate a
// second canvas when the next stroke needs that preview before the save returns.
const held = ref(false)
function releaseHeld() {
  if (!held.value) return
  held.value = false
  clearPreview()
}
watch([() => props.pens, width, queued], ([list, w, canvas]) => {
  if (!list?.length) return releaseHeld()
  if (!canvas || !w) return
  const [cw, ch] = pageSize(w)
  if (!ensureSize(canvas, cw, ch)) clearCanvas(canvas)
  // Tool changes are locked while saving, so all queued pens share a blend mode.
  canvas.style.mixBlendMode = list[0].multiply ? 'multiply' : 'normal'
  for (const p of list) {
    drawPreviewSegment(canvas, p.samples, p.width, p.color, space.value, p.thinning, p.multiply)
  }
}, { flush: 'post' })

// Dedicated watcher for base PDF background rendering only.
watch(
  [width, near, () => props.page.id, () => props.page.pdf, () => props.page.rotation, () => props.pdf],
  async ([w, isNear], _, onCleanup) => {
    links.value = []
    warning.value = ''
    if (backdrop) {
      backdrop = undefined
      if (hasMultiply) redrawInk()
    }
    if (!isNear || !w) return
    const pdf = props.pdf
    const canvas = back.value
    if (props.page.pdf === null || !pdf || !canvas) return
    const [size] = pageSize(w)
    const abort = new AbortController()
    onCleanup(() => abort.abort())
    try {
      const rendered = await renderPage(
        pdf,
        props.page.pdf,
        size,
        canvas,
        abort.signal,
        props.page.rotation,
        props.page.source,
      )
      if (abort.signal.aborted || canvas !== back.value) return
      // The bitmap is usable even if resolving a link destination later fails.
      backdrop = canvas
      if (hasMultiply) redrawInk()
      const result = await readLinks(pdf, rendered, abort.signal)
      if (abort.signal.aborted) return
      links.value = result.links
      if (result.warning) warning.value = '部分批注缺少外观，请查看原件'
    } catch (e) {
      if (abort.signal.aborted) return
      if (backdrop === canvas) {
        warning.value = '链接或批注解析失败 · ' + e
      } else {
        warning.value = '底图渲染失败 · ' + e
        emit('pdfError')
      }
    }
  },
  { flush: 'post' },
)

// Debounced viewport-cropped 1:1 physical-pixel detail rendering whenever display exceeds base size.
function cancelDetail() {
  if (detailTimer !== undefined) {
    clearTimeout(detailTimer)
    detailTimer = undefined
  }
  detailAbort?.abort()
  detailAbort = undefined
}

function hideDetail() {
  cancelDetail()
  if (detailPdf.value) detailPdf.value.width = detailPdf.value.height = 0
  detailWarning.value = ''
  detailActive.value = false
  detailReady.value = false
  detailStyle.value = null
  lastDetailCrop = null
}

function scheduleDetail(delay = 120) {
  cancelDetail()
  if (!needsHighResDetail(width.value)) return hideDetail()
  if (delay <= 0) {
    void renderDetail()
    return
  }
  detailTimer = window.setTimeout(() => {
    detailTimer = undefined
    void renderDetail()
  }, delay)
}

async function renderDetail() {
  if (!needsHighResDetail(width.value) || !surface.value) return
  const crop = computeViewportCrop(surface.value.getBoundingClientRect(), 32, 4096)
  if (!crop) {
    hideDetail()
    return
  }
  lastDetailCrop = crop
  detailStyle.value = crop.style
  detailActive.value = true
  detailReady.value = false
  const { pdf, page: { pdf: index, rotation } } = props
  const abort = new AbortController()
  detailAbort = abort

  // Wait for v-if detail canvases to mount if newly activated.
  await nextTick()
  if (abort.signal.aborted || props.pdf !== pdf || props.page.pdf !== index || props.page.rotation !== rotation) return

  if (index !== null && pdf && detailPdf.value) {
    try {
      await renderCrop(
        pdf,
        index,
        crop.fullW,
        crop.cropX,
        crop.cropY,
        crop.cropW,
        crop.cropH,
        detailPdf.value,
        abort.signal,
        rotation,
        props.page.source,
      )
      if (!abort.signal.aborted) detailWarning.value = ''
    } catch (e) {
      if (abort.signal.aborted) return
      hideDetail()
      detailWarning.value = '高清底图渲染失败 · ' + e
      return
    }
  }
  if (abort.signal.aborted) return
  paintDetailInk(crop)
  detailReady.value = true
}

// Only nearby sheets need viewport detail updates during scrolling.
watch([near, () => props.readerEl], ([isNear, reader], _, onCleanup) => {
  if (!isNear || !reader) return
  const scroll = () => {
    cancelIfMoved()
    scheduleDetail()
  }
  reader.addEventListener('scroll', scroll)
  onCleanup(() => reader.removeEventListener('scroll', scroll))
})

watch(
  [
    width,
    near,
    hasInk,
    () => props.zoom,
    () => props.page.id,
    () => props.page.rotation,
    () => props.pdf,
    () => props.page.pdf,
  ],
  ([w, isNear, inkNow], [, , prevInk, , prevId, prevRot, prevPdf, prevIndex]) => {
    if (!isNear || !needsHighResDetail(w)) {
      hideDetail()
    } else if (props.page.id !== prevId || props.page.rotation !== prevRot || props.pdf !== prevPdf || props.page.pdf !== prevIndex) {
      hideDetail()
      scheduleDetail(120)
    } else if (inkNow && !prevInk && (props.page.pdf === null || !props.pdf)) {
      // First stroke on a blank page: activate high-res detail immediately without 120ms blur.
      scheduleDetail(0)
    } else {
      scheduleDetail(120)
    }
  },
  { flush: 'post' },
)

type PreviewViewport = {
  fullW: number
  cropX: number
  cropY: number
}
type PenGesture = {
  type: 'pen'
  pointer: number
  rect: DOMRect
  vp: PreviewViewport
  space: PageSpace
  page: string
  multiply: boolean
  thinning: number
  color: number
  width: number
  samples: Point[]
}
type EraseGesture = {
  type: 'erase'
  pointer: number
  rect: DOMRect
  vp: PreviewViewport
  space: PageSpace
  batch: EraseBatch
  eraser: ReturnType<typeof props.beginErase>
  prevFlushed?: Point
  raf: number
  inflight: boolean
}
type LassoGesture = {
  type: 'lasso'
  pointer: number
  rect: DOMRect
  vp: PreviewViewport
  space: PageSpace
  page: string
  points: [number, number][]
}
type MoveGesture = {
  type: 'move'
  pointer: number
  rect: DOMRect
  vp: PreviewViewport
  space: PageSpace
  page: string
  items: SelectedItem[]
  hidden: HiddenParts
  bounds: Bounds
  startX: number
  startY: number
  dx: number
  dy: number
}
type Gesture = PenGesture | EraseGesture | LassoGesture | MoveGesture

let gesture: Gesture | undefined

function applyDeltas(deltas: InkDelta[], eraseHint?: { samples: Point[]; radius: number }) {
  if (!deltas.length || !ink.value) return
  let dirty: Bounds | undefined
  for (const d of deltas) {
    if (d.page !== props.page.id) continue
    const idx = strokeIndex.get(d.id)
    if (idx === undefined) continue
    const prev = renderedStrokes[idx]
    const next = buildStroke({ id: prev.id, color: prev.color, multiply: prev.multiply, paths: d.paths }, prev)
    dirty = unionBounds(dirty, strokeDamage(prev, next, eraseHint))
    renderedStrokes[idx] = next
  }
  if (dirty) {
    updateHasInk()
    const sp = space.value
    repair(ink.value, renderedStrokes, sp, dirty, hasMultiply ? backdrop : undefined)
    if (detailReady.value && lastDetailCrop && detailInk.value) {
      repairDetail(
        detailInk.value,
        renderedStrokes,
        sp,
        lastDetailCrop.fullW,
        lastDetailCrop.cropX,
        lastDetailCrop.cropY,
        dirty,
        hasMultiply ? detailPdf.value : undefined,
      )
    }
  }
}

function scheduleEraseFlush(g: EraseGesture) {
  if (g.raf || g.inflight) return
  g.raf = requestAnimationFrame(() => {
    g.raf = 0
    const samples = g.batch.samples
    g.batch.samples = []
    const hintSamples = g.prevFlushed ? [g.prevFlushed, ...samples] : samples
    g.prevFlushed = samples[samples.length - 1]
    g.inflight = true
    g.eraser.preview({ ...g.batch, samples }, (deltas) => {
      applyDeltas(deltas, g.batch.partial ? { samples: hintSamples, radius: g.batch.radius } : undefined)
      g.inflight = false
      if (gesture === g && g.batch.samples.length) scheduleEraseFlush(g)
    })
  })
}

function restoreInk(g: EraseGesture) {
  if (gesture === g) endGesture(g)
  if (!near.value) return
  syncStrokes(props.page.ink, [])
  redrawInk()
  if (detailReady.value && lastDetailCrop) paintDetailInk(lastDetailCrop)
}

function preparePreviewViewport(rect: DOMRect): PreviewViewport {
  const c = preview.value!
  const crop = computeViewportCrop(rect, 64, 4096)
  if (crop) {
    previewStyle.value = crop.style
    ensureSize(c, crop.cropW, crop.cropH)
    return { fullW: crop.fullW, cropX: crop.cropX, cropY: crop.cropY }
  }
  previewStyle.value = null
  const [cw, ch] = pageSize(rect.width)
  ensureSize(c, cw, ch)
  return { fullW: cw, cropX: 0, cropY: 0 }
}

function eraseWindow(rect: DOMRect, sp: PageSpace): [number, number, number, number] | undefined {
  const crop = computeViewportCrop(rect, 0, 4096)
  if (!crop) return undefined
  const [il, it, ir, ib] = displayRectToIntrinsic(
    sp,
    crop.leftF * sp.displayWidth,
    crop.topF * sp.displayHeight,
    crop.rightF * sp.displayWidth,
    crop.bottomF * sp.displayHeight,
  )
  const l = Math.max(0, il)
  const t = Math.max(0, it)
  const r = Math.min(1, ir)
  const b = Math.min(props.page.height, ib)
  return l < r && t < b ? [l, t, r, b] : undefined
}

// Chromium determines touch-action before pointerdown. A hovering pen must disable panning first.
const stylus = ref(false)
function penHover(e: PointerEvent, inside: boolean) {
  if (e.pointerType === 'pen') stylus.value = inside
}
function start(e: PointerEvent) {
  if (
    gesture ||
    !props.canStart() ||
    e.button !== 0 ||
    e.pointerType === 'touch' ||
    props.tool === 'read'
  )
    return
  const box = surface.value
  if (!box || !preview.value) return
  const rect = box.getBoundingClientRect()
  if (!rect.width) return
  const page = props.page.id
  ;(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId)
  e.preventDefault()
  releaseHeld()
  const vp = preparePreviewViewport(rect)
  const sp = space.value
  if (isBrushTool(props.tool)) {
    const multiply = props.multiply
    // Composite the whole stroke once so self-overlaps retain the selected opacity.
    previewStyle.value = {
      ...previewStyle.value,
      opacity: String((props.color >>> 24) / 255),
      mixBlendMode: multiply ? 'multiply' : 'normal',
    }
    gesture = {
      type: 'pen',
      pointer: e.pointerId,
      rect,
      vp,
      space: sp,
      page,
      color: props.color >>> 0,
      width: props.width,
      thinning: props.thinning,
      multiply,
      samples: [],
    }
  } else if (props.tool === 'lasso') {
    if (pendingTranslate) return
    const i = ((e.clientX - rect.left) / rect.width) * sp.displayWidth
    const j = ((e.clientY - rect.top) / rect.width) * sp.displayWidth
    const [x, y] = toIntrinsic(sp, i, j)
    const sel = selection.value
    const pad = 0.015
    if (
      sel &&
      x >= sel.bounds[0] - pad &&
      x <= sel.bounds[2] + pad &&
      y >= sel.bounds[1] - pad &&
      y <= sel.bounds[3] + pad
    ) {
      const hidden = selectionToHidden(sel.items)
      moving.value = true
      redrawInk(hidden)
      if (detailReady.value && lastDetailCrop) paintDetailInk(lastDetailCrop, hidden)
      gesture = {
        type: 'move',
        pointer: e.pointerId,
        rect,
        vp,
        space: sp,
        page,
        items: sel.items,
        hidden,
        bounds: sel.bounds,
        startX: x,
        startY: y,
        dx: 0,
        dy: 0,
      }
    } else {
      lassoTicket++
      selection.value = null
      gesture = {
        type: 'lasso',
        pointer: e.pointerId,
        rect,
        vp,
        space: sp,
        page,
        points: [],
      }
    }
  } else {
    // Keep detail-layer active at 1:1 native DPR during erasing; applyDeltas repairs detailInk directly.
    const g: EraseGesture = {
      type: 'erase',
      pointer: e.pointerId,
      rect,
      vp,
      space: sp,
      batch: {
        page,
        partial: props.tool === 'partial',
        filter: props.eraseFilter,
        radius: props.eraserDiameter / 2 / rect.width * sp.displayWidth,
        window: eraseWindow(rect, sp),
        samples: [],
      },
      eraser: props.beginErase(() => restoreInk(g)),
      raf: 0,
      inflight: false,
    }
    gesture = g
  }
  emit('drawing', true)
  sample(e)
}


function cancelIfMoved() {
  if (!gesture || !surface.value) return
  const before = gesture.rect
  const now = surface.value.getBoundingClientRect()
  if (before.left !== now.left || before.top !== now.top || before.width !== now.width || before.height !== now.height) cancel()
}

function sample(e: PointerEvent) {
  cancelIfMoved()
  if (!gesture || gesture.pointer !== e.pointerId) return
  const c = preview.value!
  const { rect, vp, space: sp } = gesture
  const events = e.getCoalescedEvents?.()
  const list = events?.length ? events : [e]
  if (gesture.type === 'pen') {
    const startIdx = gesture.samples.length
    for (const p of list) {
      const i = ((p.clientX - rect.left) / rect.width) * sp.displayWidth
      const j = ((p.clientY - rect.top) / rect.width) * sp.displayWidth
      const [x, y] = toIntrinsic(sp, i, j)
      gesture.samples.push([x, y, pressureOf(p)])
    }
    previewDirty = true
    drawPreviewSegment(
      c,
      gesture.samples.slice(Math.max(0, startIdx - 1)),
      gesture.width,
      gesture.color | 0xff000000,
      sp,
      gesture.thinning,
      false,
      vp.fullW,
      vp.cropX,
      vp.cropY,
    )
  } else if (gesture.type === 'lasso') {
    for (const p of list) {
      const i = ((p.clientX - rect.left) / rect.width) * sp.displayWidth
      const j = ((p.clientY - rect.top) / rect.width) * sp.displayWidth
      gesture.points.push(toIntrinsic(sp, i, j))
    }
    previewDirty = true
    drawLassoPath(c, gesture.points, sp, vp.fullW, vp.cropX, vp.cropY)
  } else if (gesture.type === 'move') {
    const p = list[list.length - 1]
    const i = ((p.clientX - rect.left) / rect.width) * sp.displayWidth
    const j = ((p.clientY - rect.top) / rect.width) * sp.displayWidth
    const [x, y] = toIntrinsic(sp, i, j)
    const [dx, dy] = clampTranslation(
      gesture.bounds,
      props.page.height,
      x - gesture.startX,
      y - gesture.startY,
    )
    gesture.dx = dx
    gesture.dy = dy
    previewDirty = true
    drawLassoMovePreview(
      c,
      renderedStrokes,
      gesture.hidden,
      gesture.bounds,
      dx,
      dy,
      sp,
      vp.fullW,
      vp.cropX,
      vp.cropY,
    )
  } else {
    let lastX = 0,
      lastY = 0
    for (const p of list) {
      const i = ((p.clientX - rect.left) / rect.width) * sp.displayWidth
      const j = ((p.clientY - rect.top) / rect.width) * sp.displayWidth
      const [x, y] = toIntrinsic(sp, i, j)
      gesture.batch.samples.push([x, y, pressureOf(p)])
      lastX = x
      lastY = y
    }
    previewDirty = true
    drawEraserCursor(
      c,
      lastX,
      lastY,
      gesture.batch.radius,
      rect.width,
      sp,
      vp.fullW,
      vp.cropX,
      vp.cropY,
    )
    scheduleEraseFlush(gesture)
  }
}

function endGesture(g: Gesture) {
  gesture = undefined
  if (g.type === 'erase' && g.raf) cancelAnimationFrame(g.raf)
  clearPreview()
  emit('drawing', false)
}

function cancel(e?: PointerEvent) {
  if (!gesture || (e && gesture.pointer !== e.pointerId)) return
  const g = gesture
  endGesture(g)
  if (surface.value) width.value = surface.value.getBoundingClientRect().width
  if (g.type === 'erase' && g.prevFlushed) g.eraser.cancel(applyDeltas)
  if (g.type === 'move') {
    moving.value = false
    redrawInk()
    if (detailReady.value && lastDetailCrop) paintDetailInk(lastDetailCrop)
  }
}

function finish(e: PointerEvent) {
  if (!gesture || gesture.pointer !== e.pointerId) return
  sample(e)
  if (!gesture) return
  const g = gesture
  if (g.type === 'pen') {
    gesture = undefined
    if (props.pens?.length) clearPreview()
    else held.value = true
    emit('drawing', false)
    emit('pen', {
      type: 'pen',
      page: g.page,
      samples: g.samples,
      color: g.color,
      thinning: g.thinning,
      multiply: g.multiply,
      width: g.width,
    })
  } else if (g.type === 'lasso') {
    endGesture(g)
    if (g.points.length >= 3) {
      const ticket = ++lassoTicket
      void props.lassoSelect(g.page, g.points).then(
        (hit) => {
          if (ticket !== lassoTicket || props.tool !== 'lasso' || props.page.id !== g.page) return
          selection.value = hit.items.length && hit.bounds ? { items: hit.items, bounds: hit.bounds } : null
        },
        () => {},
      )
    }
  } else if (g.type === 'move') {
    gesture = undefined
    emit('drawing', false)
    if (g.dx === 0 && g.dy === 0) {
      clearPreview()
      moving.value = false
      redrawInk()
      if (detailReady.value && lastDetailCrop) paintDetailInk(lastDetailCrop)
      return
    }
    // Keep the moved preview held until the translate transaction settles (zero flicker / safe rollback on error).
    pendingTranslate = true
    held.value = true
    const ticket = lassoTicket
    props.onTranslate(
      {
        type: 'translate',
        page: g.page,
        items: g.items,
        dx: g.dx,
        dy: g.dy,
      },
      (rebound) => {
        pendingTranslate = false
        moving.value = false
        releaseHeld()
        if (ticket === lassoTicket) {
          if (rebound) {
            selection.value =
              rebound.items.length && rebound.bounds
                ? { items: rebound.items, bounds: rebound.bounds }
                : null
          } else {
            refreshSelectionBounds()
          }
          redrawInk()
          if (detailReady.value && lastDetailCrop) paintDetailInk(lastDetailCrop)
        }
      },
    )
  } else {
    endGesture(g)
    g.eraser.finish(g.batch)
  }
}
</script>
<template>
  <div
    class="sheet"
    ref="surface"
    :style="{ aspectRatio: String(space.displayWidth / space.displayHeight) }"
  >
    <template v-if="near">
      <canvas v-if="page.pdf !== null && pdf" ref="back" />
      <canvas
        ref="ink"
        aria-label="已保存笔迹"
        :style="{ visibility: hasInk ? 'visible' : 'hidden' }"
        @contextlost.prevent
        @contextrestored="redrawInk"
      />
      <div
        v-if="detailActive && detailStyle"
        v-show="detailReady"
        class="detail-layer"
        :class="{ blank: page.pdf === null || !pdf }"
        :style="detailStyle"
      >
        <canvas v-if="page.pdf !== null && pdf" ref="detailPdf" />
        <canvas ref="detailInk" :style="{ visibility: hasInk ? 'visible' : 'hidden' }" />
      </div>
      <canvas v-if="pens?.length && !held" ref="queued" aria-label="待保存笔迹" />
      <canvas
        ref="preview"
        class="preview-canvas"
        :style="previewStyle ?? undefined"
      />
      <div
        v-if="selectionStyle"
        class="lasso-box"
        aria-label="套索选区"
        :style="selectionStyle"
      />
      <div
        class="input-layer"
        aria-label="手写画布"
        :class="{ active: tool !== 'read' && !disabled, stylus }"
        @pointerenter="penHover($event, true)"
        @pointerleave="penHover($event, false)"
        @pointerdown="start"
        @pointermove="sample"
        @pointerup="finish"
        @lostpointercapture="cancel"
        @pointercancel="cancel"
      />
      <template v-if="tool === 'read'">
        <template v-for="(link, i) in links" :key="i">
          <a
            v-if="typeof link.target === 'string'"
            :style="link.style"
            :href="link.target"
            @click.prevent="followLink(link.target)"
            target="_blank"
            rel="noopener noreferrer"
            aria-label="打开链接"
          />
          <button
            v-else
            :style="link.style"
            @click="emit('jump', link.target)"
            aria-label="跳转到原件页"
          />
        </template>
      </template>
      <span class="pdf-warning" v-if="warning || detailWarning">{{ warning || detailWarning }}</span>
    </template>
  </div>
</template>
