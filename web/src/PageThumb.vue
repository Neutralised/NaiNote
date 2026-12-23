<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import type { Client, DeletedSheet, Ink } from './types'
import { buildStroke, draw, pageSpace, type CachedStroke } from './ink'
import type { Pdf } from './pdf'
import { requestPdfThumb } from './thumbs'

const props = defineProps<{
  docId: string
  height: number
  rotation: number
  pdfIndex: number | null
  ink?: Ink[]
  deleted?: DeletedSheet
  loadDeleted?: Client['deletedInk']
  pdf?: Pdf
  rootEl?: HTMLElement
}>()

const box = ref<HTMLDivElement>()
const backCanvas = ref<HTMLCanvasElement>()
const inkCanvas = ref<HTMLCanvasElement>()
const near = ref(false)
const inkFailed = ref(false)
const space = computed(() => pageSpace(props.height, props.rotation))
const aspect = computed(() => space.value.displayWidth / space.value.displayHeight)
const thumbStyle = computed(() => {
  const r = aspect.value
  // Fit neatly inside a 64x84 thumbnail slot while preserving exact rotated aspect ratio.
  const maxW = 64,
    maxH = 84
  const w = r >= maxW / maxH ? maxW : Math.max(28, Math.round(maxH * r))
  const h = Math.max(28, Math.round(w / r))
  return { width: `${w}px`, height: `${h}px` }
})

let observer: IntersectionObserver | undefined
let timer: number | undefined
let abort: AbortController | undefined
let strokeCache = new Map<string, CachedStroke>()

function cancelPdf() {
  if (timer !== undefined) {
    clearTimeout(timer)
    timer = undefined
  }
  abort?.abort()
  abort = undefined
}

onMounted(() => {
  if (!box.value) return
  const root = props.rootEl ?? (box.value.closest('.panel-list') as HTMLElement | null)
  observer = new IntersectionObserver(
    ([entry]) => {
      near.value = entry.isIntersecting
      if (!entry.isIntersecting) strokeCache.clear()
    },
    { root, rootMargin: '240px 0px' },
  )
  observer.observe(box.value)
})

onUnmounted(() => {
  observer?.disconnect()
  cancelPdf()
  strokeCache.clear()
})

function thumbPixels(): [number, number] {
  const ratio = space.value.displayHeight / space.value.displayWidth
  const w = Math.max(1, Math.min(160, Math.round(160 / Math.max(1, ratio))))
  return [w, Math.max(1, Math.ceil(w * ratio))]
}

function paintInk(canvas: HTMLCanvasElement, list: Ink[], cachePaths: boolean) {
  const [cw, ch] = thumbPixels()
  if (canvas.width !== cw || canvas.height !== ch) {
    canvas.width = cw
    canvas.height = ch
  }
  const nextCache = new Map<string, CachedStroke>()
  const strokes = list.map((s) => {
    const built = buildStroke(s, strokeCache.get(s.id))
    if (cachePaths) nextCache.set(s.id, built)
    return built
  })
  strokeCache = nextCache
  draw(canvas, strokes, space.value)
}

watch(
  [near, () => props.ink, () => props.deleted, () => props.rotation, () => props.height],
  ([isNear, ink, deleted], _, onCleanup) => {
    inkFailed.value = false
    const canvas = inkCanvas.value
    if (!isNear || !canvas) return
    if (ink) return paintInk(canvas, ink, true)
    const load = props.loadDeleted
    if (!deleted?.strokes || !load) return
    // Skip fast scrolls. Keep only the small canvas after drawing a deleted page.
    let stale = false
    const delay = window.setTimeout(async () => {
      try {
        const strokes = await load(deleted.id)
        if (!stale) paintInk(canvas, strokes, false)
      } catch {
        if (!stale) inkFailed.value = true
      }
    }, 60)
    onCleanup(() => {
      stale = true
      clearTimeout(delay)
    })
  },
  { flush: 'post' },
)

// Debounced, serialized, abortable PDF thumbnail rendering with LRU cache.
watch(
  [near, () => props.docId, () => props.pdfIndex, () => props.rotation, () => props.pdf],
  ([isNear]) => {
    cancelPdf()
    if (!isNear || props.pdfIndex === null || !props.pdf) return
    const pdf = props.pdf
    const pageIndex = props.pdfIndex
    const docId = props.docId
    const rotation = props.rotation
    const [cw] = thumbPixels()
    timer = window.setTimeout(() => {
      timer = undefined
      const ctrl = new AbortController()
      abort = ctrl
      void requestPdfThumb(docId, pdf, pageIndex, cw, rotation, ctrl.signal)
        .then((src) => {
          if (ctrl.signal.aborted || !backCanvas.value || !src.width || !src.height) return
          backCanvas.value.width = src.width
          backCanvas.value.height = src.height
          const ctx = backCanvas.value.getContext('2d', { willReadFrequently: true })!
          ctx.setTransform(1, 0, 0, 1, 0, 0)
          ctx.clearRect(0, 0, src.width, src.height)
          ctx.drawImage(src, 0, 0)
        })
        .catch(() => {
          // Ignore aborted thumbnail renders during fast scrolling.
        })
    }, 60)
  },
  { flush: 'post' },
)
</script>
<template>
  <div ref="box" class="thumb-box" :style="thumbStyle">
    <template v-if="near">
      <canvas v-if="pdfIndex !== null" ref="backCanvas" />
      <canvas
        v-if="ink?.length || deleted?.strokes"
        ref="inkCanvas"
        class="thumb-ink"
      />
      <span v-if="inkFailed" style="position: relative; background: white">笔迹预览失败</span>
    </template>
  </div>
</template>
