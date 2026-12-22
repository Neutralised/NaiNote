<script setup lang="ts">
import { ref, watch, onMounted, onUnmounted } from 'vue'
import type { Edit, EraseBatch, Ink, InkDelta, Point, Sheet } from './types'
import {
  clearCanvas,
  draw,
  drawEraserCursor,
  drawPreview,
  pathsBounds,
  repair,
  type Bounds,
} from './ink'
import { render, type Link, type Pdf } from './pdf'

const props = defineProps<{
  page: Sheet
  pdf?: Pdf
  tool: string
  color: string
  width: number
  disabled: boolean
  erasePreview: (batch: EraseBatch) => Promise<InkDelta[]>
  cancelErase: () => Promise<InkDelta[]>
}>()
const emit = defineEmits<{ edit: [Edit]; drawing: [boolean]; jump: [number] }>()

const surface = ref<HTMLDivElement>(),
  back = ref<HTMLCanvasElement>(),
  ink = ref<HTMLCanvasElement>(),
  preview = ref<HTMLCanvasElement>()
const width = ref(0),
  warning = ref(''),
  links = ref<Link[]>([])

const resize = new ResizeObserver(([box]) => {
  if (!gesture && !committing) width.value = box.contentRect.width
})
onMounted(() => resize.observe(surface.value!))
onUnmounted(() => {
  resize.disconnect()
  cancel()
})

let renderedStrokes: Ink[] = []
let strokeIndex = new Map<string, number>()
let holdingPreview = false
let committing = false
let previewDirty = false
const hasInk = ref(false)

function updateHasInk() {
  hasInk.value = renderedStrokes.some((s) => s.paths.length > 0)
}

function syncStrokes(list: Ink[]) {
  renderedStrokes = list.map((s) => ({ ...s }))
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
  if (ink.value) draw(ink.value, renderedStrokes)
}

// Single watcher for ink canvas sizing + rendering (no double-draw).
watch(
  [width, () => props.page],
  ([w, page]) => {
    syncStrokes(page.ink)
    if (!w || !ink.value || !preview.value) return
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

// Dedicated watcher for PDF background rendering only.
watch(
  [width, () => props.page.id, () => props.page.pdf, () => props.pdf],
  async ([w], _, onCleanup) => {
    links.value = []
    warning.value = ''
    if (!w || props.page.pdf === null) return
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
  raf: number
  inflight: Promise<void> | undefined
  started: boolean
}
type Gesture = PenGesture | EraseGesture

let gesture: Gesture | undefined

function applyDeltas(deltas: InkDelta[]) {
  if (!deltas.length || !ink.value) return
  let dirty: Bounds | undefined
  for (const d of deltas) {
    if (d.page !== props.page.id) continue
    const idx = strokeIndex.get(d.id)
    if (idx === undefined) continue
    const prev = renderedStrokes[idx]
    const b1 = pathsBounds(prev.paths, dirty)
    if (b1) dirty = b1
    const b2 = pathsBounds(d.paths, dirty)
    if (b2) dirty = b2
    renderedStrokes[idx] = { ...prev, paths: d.paths }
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
  g.started = true
  const run = (async () => {
    const deltas = await props.erasePreview({
      page: g.page,
      samples,
      partial: g.partial,
      radius: g.radius,
    })
    applyDeltas(deltas)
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
    gesture = {
      type: 'erase',
      pointer: e.pointerId,
      rect,
      page,
      partial: props.tool === 'partial',
      radius: 12 / rect.width,
      pending: [],
      last: undefined,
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
      }
    })()
  } else {
    emit('drawing', false)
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
        }
      } catch {
        committing = false
        emit('drawing', false)
      }
    })()
  }
}
</script>
<template>
  <div class="sheet" ref="surface" :style="{ aspectRatio: String(1 / page.height) }">
    <canvas v-if="page.pdf !== null" ref="back" />
    <canvas
      ref="ink"
      aria-label="已保存笔迹"
      :style="{ visibility: hasInk ? 'visible' : 'hidden' }"
      @contextlost.prevent
      @contextrestored="redrawInk"
    />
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
  </div>
</template>
