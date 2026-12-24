<script setup lang="ts">
import { nextTick, ref, watch, onMounted, onUnmounted } from 'vue'
import type { Edit, PenEdit, EraseBatch, InkDelta, Point, Sheet } from './types'
import {
  buildStroke,
  clearCanvas,
  draw,
  drawDetail,
  drawEraserCursor,
  drawPreviewSegment,
  repair,
  repairDetail,
  strokeDamage,
  unionBounds,
  type Bounds,
  type CachedStroke,
} from './ink'
import { render, renderCrop, type Link, type Pdf } from './pdf'

const props = defineProps<{
  page: Sheet
  pdf?: Pdf
  tool: string
  color: number
  width: number
  eraserDiameter: number
  zoom: number
  readerEl?: HTMLElement
  disabled: boolean
  canStart: () => boolean
  pens?: PenEdit[]
  erasePreview: (batch: EraseBatch) => Promise<InkDelta[]>
  cancelErase: () => Promise<InkDelta[]>
}>()
const emit = defineEmits<{ edit: [Edit]; drawing: [boolean]; jump: [number]; pdfError: [] }>()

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
  links = ref<Link[]>([])

const detailStyle = ref<Record<string, string> | null>(null)
const detailActive = ref(false)
const previewStyle = ref<Record<string, string> | null>(null)
const hasInk = ref(false)

type CropMetrics = {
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
let strokeIndex = new Map<string, number>()
let committing = false
let previewDirty = false
let detailTimer: number | undefined
let detailAbort: AbortController | undefined
let lastDetailCrop: CropMetrics | null = null

const resize = new ResizeObserver(([box]) => {
  cancelIfMoved()
  if (!gesture && !committing) width.value = box.contentRect.width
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
  updateHasInk()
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
  const size = Math.max(
    1,
    Math.floor(Math.min(w * devicePixelRatio, 2048, 2048 / props.page.height)),
  )
  return [size, Math.max(1, Math.ceil(size * props.page.height))]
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
  if (props.page.pdf === null && !hasInk.value) return false
  const [baseW] = pageSize(w)
  return w * devicePixelRatio > baseW + 2
}

function paintDetailInk(crop: CropMetrics) {
  if (!detailInk.value) return
  ensureSize(detailInk.value, crop.cropW, crop.cropH)
  const viewBounds: Bounds = [
    crop.leftF,
    crop.topF * props.page.height,
    crop.rightF,
    crop.bottomF * props.page.height,
  ]
  drawDetail(detailInk.value, renderedStrokes, crop.fullW, crop.cropX, crop.cropY, viewBounds)
}

function redrawInk() {
  if (ink.value && near.value) draw(ink.value, renderedStrokes)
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
      strokeIndex.set(stroke.id, renderedStrokes.length)
      renderedStrokes.push(stroke)
      hasInk.value ||= stroke.parts.length > 0
    } else syncStrokes(page.ink, prev.ink)

    draw(ink.value, append ? renderedStrokes.slice(-1) : renderedStrokes, append)
    // Immediately keep detailInk in sync on stroke commit / undo / redo without waiting 120ms.
    if (detailActive.value && lastDetailCrop && needsHighResDetail(w)) {
      paintDetailInk(lastDetailCrop)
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
  for (const p of list) drawPreviewSegment(canvas, p.samples, p.width, p.color)
}, { flush: 'post' })

// Dedicated watcher for base PDF background rendering only.
watch(
  [width, near, () => props.page.id, () => props.page.pdf, () => props.pdf],
  async ([w, isNear], _, onCleanup) => {
    links.value = []
    warning.value = ''
    if (!isNear || !w || props.page.pdf === null) return
    if (!props.pdf) {
      warning.value = 'PDF 原件暂不可用，仍可阅读笔迹'
      return
    }
    if (!back.value) return
    const [size] = pageSize(w)
    const abort = new AbortController()
    onCleanup(() => abort.abort())
    try {
      const result = await render(props.pdf, props.page.pdf, size, back.value, abort.signal)
      if (!abort.signal.aborted) {
        links.value = result.links
        if (result.warning) warning.value = '部分批注缺少外观，请查看原件'
      }
    } catch (e) {
      if (!abort.signal.aborted) {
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
  detailActive.value = false
  detailStyle.value = null
  lastDetailCrop = null
}

function scheduleDetail(delay = 120) {
  cancelDetail()
  if (!needsHighResDetail(width.value) || !surface.value || gesture) {
    if (!needsHighResDetail(width.value)) hideDetail()
    return
  }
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
  if (!needsHighResDetail(width.value) || !surface.value || gesture) return
  const crop = computeViewportCrop(surface.value.getBoundingClientRect(), 32, 4096)
  if (!crop) {
    hideDetail()
    return
  }
  lastDetailCrop = crop
  detailStyle.value = crop.style
  detailActive.value = true
  const abort = new AbortController()
  detailAbort = abort

  // Wait for v-if detail canvases to mount if newly activated.
  await nextTick()
  if (abort.signal.aborted) return

  paintDetailInk(crop)
  if (props.page.pdf !== null && props.pdf && detailPdf.value) {
    try {
      await renderCrop(
        props.pdf,
        props.page.pdf,
        crop.fullW,
        crop.cropX,
        crop.cropY,
        crop.cropW,
        crop.cropH,
        detailPdf.value,
        abort.signal,
      )
    } catch {
      // Ignore cancelled crop renders; base PDF remains visible underneath.
    }
  }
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
  [width, near, hasInk, () => props.zoom, () => props.page.id, () => props.pdf],
  ([w, isNear, inkNow], [, , prevInk, , prevId]) => {
    if (!isNear || !needsHighResDetail(w)) {
      hideDetail()
    } else if (props.page.id !== prevId) {
      hideDetail()
      scheduleDetail(120)
    } else if (inkNow && !prevInk && props.page.pdf === null) {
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
  page: string
  color: number
  width: number
  samples: Point[]
}
type EraseGesture = {
  type: 'erase'
  pointer: number
  rect: DOMRect
  vp: PreviewViewport
  page: string
  partial: boolean
  radius: number
  window: [number, number, number, number] | undefined
  pending: Point[]
  last: Point | undefined
  prevFlushed: Point | undefined
  raf: number
  inflight: Promise<void> | undefined
  started: boolean
}
type Gesture = PenGesture | EraseGesture

let gesture: Gesture | undefined

function applyDeltas(deltas: InkDelta[], eraseHint?: { samples: Point[]; radius: number }) {
  if (!deltas.length || !ink.value) return
  let dirty: Bounds | undefined
  for (const d of deltas) {
    if (d.page !== props.page.id) continue
    const idx = strokeIndex.get(d.id)
    if (idx === undefined) continue
    const prev = renderedStrokes[idx]
    const next = buildStroke({ id: prev.id, color: prev.color, paths: d.paths }, prev)
    dirty = unionBounds(dirty, strokeDamage(prev, next, eraseHint))
    renderedStrokes[idx] = next
  }
  if (dirty) {
    updateHasInk()
    repair(ink.value, renderedStrokes, dirty)
    if (detailActive.value && lastDetailCrop && detailInk.value) {
      repairDetail(
        detailInk.value,
        renderedStrokes,
        lastDetailCrop.fullW,
        lastDetailCrop.cropX,
        lastDetailCrop.cropY,
        dirty,
      )
    }
  }
}

function scheduleEraseFlush(g: EraseGesture) {
  if (g.raf || g.inflight) return
  g.raf = requestAnimationFrame(() => {
    g.raf = 0
    void flushErase(g)
  })
}

async function flushErase(g: EraseGesture) {
  if (gesture !== g || !g.pending.length) return
  const samples = g.pending.splice(0, g.pending.length)
  const hintSamples = g.prevFlushed ? [g.prevFlushed, ...samples] : samples
  g.prevFlushed = samples[samples.length - 1]
  g.started = true
  const run = (async () => {
    const deltas = await props.erasePreview({
      page: g.page,
      samples,
      partial: g.partial,
      radius: g.radius,
      window: g.window,
    })
    applyDeltas(deltas, g.partial ? { samples: hintSamples, radius: g.radius } : undefined)
  })()
  g.inflight = run
  try {
    await run
  } finally {
    if (g.inflight === run) g.inflight = undefined
  }
  if (gesture === g && g.pending.length) {
    scheduleEraseFlush(g)
  }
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

function eraseWindow(rect: DOMRect): [number, number, number, number] | undefined {
  const crop = computeViewportCrop(rect, 0, 4096)
  if (!crop) return undefined
  const l = Math.max(0, crop.leftF)
  const t = Math.max(0, crop.topF * props.page.height)
  const r = Math.min(1, crop.rightF)
  const b = Math.min(props.page.height, crop.bottomF * props.page.height)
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
    committing ||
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
  if (props.tool === 'pen') {
    // Composite the whole stroke once so self-overlaps retain the selected opacity.
    previewStyle.value = { ...previewStyle.value, opacity: String((props.color >>> 24) / 255) }
    gesture = {
      type: 'pen',
      pointer: e.pointerId,
      rect,
      vp,
      page,
      color: props.color >>> 0,
      width: props.width * 0.0045,
      samples: [],
    }
  } else {
    // Keep detail-layer active at 1:1 native DPR during erasing; applyDeltas repairs detailInk directly.
    gesture = {
      type: 'erase',
      pointer: e.pointerId,
      rect,
      vp,
      page,
      partial: props.tool === 'partial',
      radius: props.eraserDiameter / 2 / rect.width,
      window: eraseWindow(rect),
      pending: [],
      last: undefined,
      prevFlushed: undefined,
      raf: 0,
      inflight: undefined,
      started: false,
    }
  }
  emit('drawing', true)
  sample(e)
}

function pressureOf(e: PointerEvent): number {
  if (e.pointerType !== 'pen') return 0.5
  return Number.isFinite(e.pressure) ? Math.min(1, Math.max(0, e.pressure)) : 0.5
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
  const { rect, vp } = gesture
  const events = e.getCoalescedEvents?.()
  const list = events?.length ? events : [e]
  if (gesture.type === 'pen') {
    const startIdx = gesture.samples.length
    for (const p of list) {
      const x = (p.clientX - rect.left) / rect.width
      const y = (p.clientY - rect.top) / rect.width
      gesture.samples.push([x, y, pressureOf(p)])
    }
    previewDirty = true
    drawPreviewSegment(
      c,
      gesture.samples.slice(Math.max(0, startIdx - 1)),
      gesture.width,
      gesture.color | 0xff000000,
      vp.fullW,
      vp.cropX,
      vp.cropY,
    )
  } else {
    let lastX = 0,
      lastY = 0
    for (const p of list) {
      const x = (p.clientX - rect.left) / rect.width
      const y = (p.clientY - rect.top) / rect.width
      const pt: Point = [x, y, pressureOf(p)]
      gesture.pending.push(pt)
      gesture.last = pt
      lastX = x
      lastY = y
    }
    previewDirty = true
    drawEraserCursor(c, lastX, lastY, gesture.radius, rect.width, vp.fullW, vp.cropX, vp.cropY)
    scheduleEraseFlush(gesture)
  }
}

function cancel(e?: PointerEvent) {
  if (!gesture || (e && gesture.pointer !== e.pointerId)) return
  const g = gesture
  gesture = undefined
  if (g.type === 'erase' && g.raf) {
    cancelAnimationFrame(g.raf)
    g.raf = 0
  }
  clearPreview()
  if (surface.value) width.value = surface.value.getBoundingClientRect().width
  if (g.type === 'erase' && (g.started || g.inflight)) {
    committing = true
    void (async () => {
      try {
        await g.inflight
        const deltas = await props.cancelErase()
        applyDeltas(deltas)
      } finally {
        committing = false
        emit('drawing', false)
        scheduleDetail()
      }
    })()
  } else {
    emit('drawing', false)
    scheduleDetail()
  }
}

function finish(e: PointerEvent) {
  if (!gesture || gesture.pointer !== e.pointerId) return
  sample(e)
  if (!gesture) return
  const g = gesture
  gesture = undefined
  if (g.type === 'pen') {
    if (props.pens?.length) clearPreview()
    else held.value = true
    emit('drawing', false)
    emit('edit', {
      type: 'pen',
      page: g.page,
      samples: g.samples,
      color: g.color,
      width: g.width,
    })
  } else {
    if (g.raf) {
      cancelAnimationFrame(g.raf)
      g.raf = 0
    }
    clearPreview()
    committing = true
    void (async () => {
      try {
        await g.inflight
        const samples = g.pending.length ? g.pending : g.last ? [g.last] : []
        committing = false
        emit('drawing', false)
        if (samples.length) {
          emit('edit', {
            type: 'erase',
            page: g.page,
            samples,
            partial: g.partial,
            radius: g.radius,
            window: g.window,
          })
        } else {
          scheduleDetail()
        }
      } catch {
        committing = false
        emit('drawing', false)
        scheduleDetail()
      }
    })()
  }
}
</script>
<template>
  <div class="sheet" ref="surface" :style="{ aspectRatio: String(1 / page.height) }">
    <template v-if="near">
      <canvas v-if="page.pdf !== null" ref="back" />
      <canvas
        ref="ink"
        aria-label="已保存笔迹"
        :style="{ visibility: hasInk ? 'visible' : 'hidden' }"
        @contextlost.prevent
        @contextrestored="redrawInk"
      />
      <div
        v-if="detailActive && detailStyle"
        class="detail-layer"
        :class="{ blank: page.pdf === null }"
        :style="detailStyle"
      >
        <canvas v-if="page.pdf !== null" ref="detailPdf" />
        <canvas ref="detailInk" :style="{ visibility: hasInk ? 'visible' : 'hidden' }" />
      </div>
      <canvas v-if="pens?.length && !held" ref="queued" aria-label="待保存笔迹" />
      <canvas
        ref="preview"
        class="preview-canvas"
        :style="previewStyle ?? undefined"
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
      <template v-if="tool === 'read' || disabled">
        <template v-for="(link, i) in links" :key="i">
          <a
            v-if="typeof link.target === 'string'"
            :style="link.style"
            :href="link.target"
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
      <span class="pdf-warning" v-if="warning">{{ warning }}</span>
    </template>
  </div>
</template>
