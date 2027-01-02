<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import type { Client, Ink, Source } from './types'
import { buildStroke, draw, pageSpace, type CachedStroke } from './ink'
import { loadPdf, type Pdf } from './pdf'
import { requestPdfThumb } from './thumbs'

const props = defineProps<{
  docId: string
  height: number
  rotation: number
  pdfIndex: number | null
  source?: Source
  ink?: Ink[]
  deleted?: { id: string; strokes?: number }
  loadDeleted?: Client['deletedInk']
  pdf?: Pdf
  loadLayout?: Client['layoutAsset']
  rootEl?: HTMLElement
}>()

const box = ref<HTMLDivElement>()
const backCanvas = ref<HTMLCanvasElement>()
const inkCanvas = ref<HTMLCanvasElement>()
const near = ref(false)
const inkFailed = ref(false)
const pdfFailed = ref(false)
const space = computed(() => pageSpace(props.height, props.rotation))
const thumbStyle = computed(() => {
  const { displayWidth, displayHeight } = space.value
  const scale = Math.min(64 / displayWidth, 84 / displayHeight)
  return { width: displayWidth * scale + 'px', height: displayHeight * scale + 'px' }
})

let observer: IntersectionObserver | undefined
let strokeCache = new Map<string, CachedStroke>()
let composite: CachedStroke[] | undefined

onMounted(() => {
  if (!box.value) return
  const root = props.rootEl ?? (box.value.closest('.panel-list') as HTMLElement | null)
  observer = new IntersectionObserver(
    ([entry]) => {
      near.value = entry.isIntersecting
      if (!entry.isIntersecting) {
        strokeCache.clear()
        composite = undefined
      }
    },
    { root, rootMargin: '240px 0px' },
  )
  observer.observe(box.value)
})

onUnmounted(() => {
  observer?.disconnect()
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
  composite = strokes.some((s) => s.multiply) ? strokes : undefined
  draw(canvas, strokes, space.value, composite ? backCanvas.value : undefined)
}

watch(
  [near, () => props.ink, () => props.deleted, () => props.rotation, () => props.height],
  ([isNear, ink, deleted], _, onCleanup) => {
    inkFailed.value = false
    composite = undefined
    const canvas = inkCanvas.value
    if (!isNear || !canvas) return
    if (ink) return paintInk(canvas, ink, true)
    const load = props.loadDeleted
    if (!deleted || deleted.strokes === 0 || !load) return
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
  ([isNear, docId, pageIndex, rotation, pdf], _, onCleanup) => {
    const canvas = backCanvas.value
    pdfFailed.value = false
    if (!isNear) return
    if (canvas) canvas.width = 0
    if (composite && inkCanvas.value) draw(inkCanvas.value, composite, space.value)
    if (pageIndex === null || !canvas) return
    if (!pdf && !props.loadLayout) return
    const [width] = thumbPixels()
    const ctrl = new AbortController()
    const timer = window.setTimeout(async () => {
      try {
        const src = await requestPdfThumb(
          docId,
          pdf ?? (async () => loadPdf(await props.loadLayout!(docId))),
          pageIndex,
          width,
          rotation,
          ctrl.signal,
          props.source,
        )
        if (ctrl.signal.aborted) return
        canvas.width = src.width
        canvas.height = src.height
        canvas.getContext('2d')!.drawImage(src, 0, 0)
        if (composite && inkCanvas.value) draw(inkCanvas.value, composite, space.value, canvas)
      } catch (error) {
        if (ctrl.signal.aborted || (error instanceof DOMException && error.name === 'AbortError'))
          return
        pdfFailed.value = true
      }
    }, 60)
    onCleanup(() => {
      clearTimeout(timer)
      ctrl.abort()
    })
  },
  { flush: 'post' },
)
</script>
<template>
  <div ref="box" class="thumb-box" :style="thumbStyle">
    <template v-if="near">
      <canvas v-if="pdfIndex !== null && (pdf || loadLayout)" ref="backCanvas" />
      <canvas v-if="ink?.length || (deleted && deleted.strokes !== 0)" ref="inkCanvas" class="thumb-ink" />
    </template>
  </div>
  <small v-if="pdfFailed || inkFailed" role="status"
    >{{ pdfFailed ? 'PDF' : '笔迹' }}预览失败</small
  >
</template>
