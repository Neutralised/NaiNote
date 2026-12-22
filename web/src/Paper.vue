<script setup lang="ts">
import { nextTick, ref, watch, onMounted, onUnmounted } from 'vue'
import type { Edit, EraseBatch, InkDelta, Point, Sheet } from './types'
import {
  buildStroke,
  clearCanvas,
  draw,
  drawDetail,
  drawEraserCursor,
  drawPreview,
  repair,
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
  color: string
  width: number
  zoom: number
  scrollTick: number
  readerEl?: HTMLElement
  disabled: boolean
  erasePreview: (batch: EraseBatch) => Promise<InkDelta[]>
  cancelErase: () => Promise<InkDelta[]>
}>()
const emit = defineEmits<{ edit: [Edit]; drawing: [boolean]; jump: [number] }>()

const surface = ref<HTMLDivElement>(),
  back = ref<HTMLCanvasElement>(),
  ink = ref<HTMLCanvasElement>(),
  preview = ref<HTMLCanvasElement>(),
  detailPdf = ref<HTMLCanvasElement>(),
  detailInk = ref<HTMLCanvasElement>()
const width = ref(0),
  near = ref(true),
  warning = ref(''),
  links = ref<Link[]>([])

const detailStyle = ref<Record<string, string> | null>(null)
const detailActive = ref(false)
const hasInk = ref(false)

let renderedStrokes: CachedStroke[] = []
let strokeIndex = new Map<string, number>()
let holdingPreview = false
let committing = false
let previewDirty = false
let detailTimer: number | undefined
let detailAbort: AbortController | undefined

const resize = new ResizeObserver(([box]) => {
  if (!gesture && !committing) width.value = box.contentRect.width
})
let visibilityObserver: IntersectionObserver | undefined

onMounted(() => {
  if (surface.value) {
    resize.observe(surface.value)
    visibilityObserver = new IntersectionObserver(
      ([entry]) => {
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

function syncStrokes(list: Sheet['ink']) {
  const prevById = new Map(renderedStrokes.map((s) => [s.id, s]))
  renderedStrokes = list.map((s) => buildStroke(s, prevById.get(s.id)))
  strokeIndex = new Map(renderedStrokes.map((s, i) => [s.id, i]))
  updateHasInk()
}

function clearPreview() {
  if (!previewDirty || !preview.value) return
  clearCanvas(preview.value)
  previewDirty = false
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

function redrawInk() {
  if (ink.value && near.value) draw(ink.value, renderedStrokes)
}

// Single watcher for ink canvas sizing + rendering (no double-draw).
watch(
  [width, near, () => props.page],
  ([w, isNear, page]) => {
    syncStrokes(page.ink)
    if (!isNear || !w || !ink.value || !preview.value) return
    const [cw, ch] = pageSize(w)
    ensureSize(ink.value, cw, ch)
    if (ensureSize(preview.value, cw, ch)) {
      previewDirty = false
    }
    draw(ink.value, renderedStrokes)
    if (holdingPreview && !gesture) {
      clearPreview()
      holdingPreview = false
    }
  },
  { flush: 'post' },
)

// Clear held preview if an edit failed without updating props.page.
watch(
  () => props.disabled,
  (disabled, wasDisabled) => {
    if (wasDisabled && !disabled && holdingPreview && !gesture) {
      clearPreview()
      holdingPreview = false
    }
  },
)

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
      if (!abort.signal.aborted) warning.value = '底图渲染失败 · ' + e
    }
  },
  { flush: 'post' },
)

// Debounced viewport-cropped high-res detail rendering when zoomed > 100%.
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
}

function scheduleDetail() {
  cancelDetail()
  if (!near.value || props.zoom <= 100 || !width.value || !surface.value || gesture) {
    detailActive.value = false
    detailStyle.value = null
    return
  }
  const [baseW] = pageSize(width.value)
  const targetFullW = width.value * devicePixelRatio
  if (targetFullW <= baseW + 4) {
    detailActive.value = false
    detailStyle.value = null
    return
  }
  detailTimer = window.setTimeout(() => {
    detailTimer = undefined
    void renderDetail()
  }, 120)
}

async function renderDetail() {
  if (!near.value || props.zoom <= 100 || !surface.value || gesture) return
  const rect = surface.value.getBoundingClientRect()
  if (!rect.width || !rect.height) return
  const vp = props.readerEl?.getBoundingClientRect() ?? {
    left: 0,
    top: 0,
    right: window.innerWidth,
    bottom: window.innerHeight,
  }
  const pad = 32
  const visL = Math.max(rect.left, vp.left - pad)
  const visT = Math.max(rect.top, vp.top - pad)
  const visR = Math.min(rect.right, vp.right + pad)
  const visB = Math.min(rect.bottom, vp.bottom + pad)
  if (visL >= visR || visT >= visB) {
    detailActive.value = false
    detailStyle.value = null
    return
  }
  const leftF = (visL - rect.left) / rect.width
  const topF = (visT - rect.top) / rect.height
  const rightF = (visR - rect.left) / rect.width
  const bottomF = (visB - rect.top) / rect.height

  const rawFullW = rect.width * devicePixelRatio
  const rawFullH = rect.height * devicePixelRatio
  const rawCropW = (rightF - leftF) * rawFullW
  const rawCropH = (bottomF - topF) * rawFullH
  const cap = Math.min(1, 2048 / Math.max(1, rawCropW, rawCropH))
  const fullW = rawFullW * cap
  const cropX = Math.floor(leftF * fullW)
  const cropY = Math.floor(topF * rawFullH * cap)
  const cropW = Math.max(1, Math.ceil(rawCropW * cap))
  const cropH = Math.max(1, Math.ceil(rawCropH * cap))

  detailStyle.value = {
    left: `${leftF * 100}%`,
    top: `${topF * 100}%`,
    width: `${(rightF - leftF) * 100}%`,
    height: `${(bottomF - topF) * 100}%`,
  }
  detailActive.value = true
  const abort = new AbortController()
  detailAbort = abort

  // Wait for v-if detail canvases to mount if newly activated.
  await nextTick()
  if (abort.signal.aborted) return

  if (detailInk.value) {
    ensureSize(detailInk.value, cropW, cropH)
    const viewBounds: Bounds = [
      leftF,
      topF * props.page.height,
      rightF,
      bottomF * props.page.height,
    ]
    drawDetail(detailInk.value, renderedStrokes, fullW, cropX, cropY, viewBounds)
  }
  if (props.page.pdf !== null && props.pdf && detailPdf.value) {
    try {
      await renderCrop(
        props.pdf,
        props.page.pdf,
        fullW,
        cropX,
        cropY,
        cropW,
        cropH,
        detailPdf.value,
        abort.signal,
      )
    } catch {
      // Ignore cancelled crop renders; base PDF remains visible underneath.
    }
  }
}

watch(
  [width, near, () => props.zoom, () => props.scrollTick, () => props.page, () => props.pdf],
  ([, , , , nextPage], [, , , , prevPage]) => {
    if (props.zoom <= 100 || !near.value) {
      hideDetail()
    } else {
      if (nextPage !== prevPage) hideDetail()
      scheduleDetail()
    }
  },
  { flush: 'post' },
)

type PenGesture = {
  type: 'pen'
  pointer: number
  rect: DOMRect
  page: string
  color: number
  width: number
  samples: Point[]
}
type EraseGesture = {
  type: 'erase'
  pointer: number
  rect: DOMRect
  page: string
  partial: boolean
  radius: number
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

function start(e: PointerEvent) {
  if (
    gesture ||
    committing ||
    props.disabled ||
    e.button !== 0 ||
    e.pointerType === 'touch' ||
    props.tool === 'read'
  )
    return
  const canvas = preview.value!
  const rect = canvas.getBoundingClientRect()
  if (!rect.width) return
  const page = props.page.id
  canvas.setPointerCapture(e.pointerId)
  holdingPreview = false
  if (props.tool === 'pen') {
    gesture = {
      type: 'pen',
      pointer: e.pointerId,
      rect,
      page,
      color: (0xff000000 + parseInt(props.color.slice(1), 16)) >>> 0,
      width: props.width * 0.0045,
      samples: [],
    }
  } else {
    // Hide detail overlay while actively erasing so live base-layer repairs show immediately.
    hideDetail()
    gesture = {
      type: 'erase',
      pointer: e.pointerId,
      rect,
      page,
      partial: props.tool === 'partial',
      radius: 12 / rect.width,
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

function sample(e: PointerEvent) {
  if (!gesture || gesture.pointer !== e.pointerId) return
  const c = preview.value!
  const { rect } = gesture
  const events = e.getCoalescedEvents?.()
  const list = events?.length ? events : [e]
  if (gesture.type === 'pen') {
    for (const p of list) {
      const x = (p.clientX - rect.left) / rect.width
      const y = (p.clientY - rect.top) / rect.width
      gesture.samples.push([x, y, pressureOf(p)])
    }
    previewDirty = true
    drawPreview(c, gesture.samples, gesture.width, gesture.color)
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
    drawEraserCursor(c, lastX, lastY, gesture.radius, rect.width)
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
  const g = gesture
  gesture = undefined
  if (g.type === 'pen') {
    // Keep preview painted until props.page updates with the committed stroke.
    holdingPreview = true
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
      <div v-if="detailActive && detailStyle" class="detail-layer" :style="detailStyle">
        <canvas v-if="page.pdf !== null" ref="detailPdf" />
        <canvas ref="detailInk" :style="{ visibility: hasInk ? 'visible' : 'hidden' }" />
      </div>
      <canvas
        ref="preview"
        aria-label="手写画布"
        :class="{ active: tool !== 'read' && !disabled }"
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
