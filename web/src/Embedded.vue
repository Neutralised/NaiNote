<script setup lang="ts">
import { ref, watch, watchEffect, onUnmounted } from 'vue'
import type { Client, Paragraph, BlockEdit, Point } from './types'
import { buildStroke, DEFAULT_THINNING, draw, drawPreviewSegment, pageSpace, pressureOf } from './ink'
const props = defineProps<{
  index: number
  count: number
  save: (edit: BlockEdit) => Promise<boolean>
  block: Paragraph
  client: Pick<Client, 'image'> & Partial<Pick<Client, 'importImage'>>
  pickImage?: (expected?: string) => Promise<import('./types').ImageSource | undefined>
  writable: boolean
  busy: boolean
  pen: boolean
  width: number
  color: number
  thinning?: number
  multiply?: boolean
}>()
const emit = defineEmits<{ edit: []; drawing: [boolean] }>()
const picker = ref<HTMLInputElement>()
const failure = ref('')
const restoring = ref(false)
const revision = ref(0)
function assetRestored(event: Event) {
  if (!url.value && (event as CustomEvent).detail === props.block.style.source?.hash) revision.value++
}
window.addEventListener('asset-restored', assetRestored)
onUnmounted(() => window.removeEventListener('asset-restored', assetRestored))
async function restore(file?: File) {
  const hash = props.block.style.source?.hash
  if (!hash || restoring.value || !props.writable || (!file && !props.pickImage)) return
  failure.value = ''
  restoring.value = true
  try {
    const source = file
      ? await props.client.importImage?.(file, hash)
      : await props.pickImage?.(hash)
    if (source?.hash === hash) revision.value++
  } catch (e) {
    failure.value = String(e)
  } finally {
    restoring.value = false
    if (picker.value) picker.value.value = ''
  }
}
const url = ref(''),
  canvas = ref<HTMLCanvasElement>(),
  missing = ref(false)
watch(
  [() => props.block.style.source?.hash, revision],
  async ([key], _, cleanup) => {
    if (!key) return
    let alive = true
    missing.value = false
    cleanup(() => {
      alive = false
      if (url.value) URL.revokeObjectURL(url.value)
      url.value = ''
    })
    try {
      const bytes = await props.client.image(key, props.block.style.source)
      if (alive) url.value = URL.createObjectURL(new Blob([bytes]))
    } catch {
      if (alive) missing.value = true
    }
  },
  { immediate: true },
)
function paint() {
  const el = canvas.value
  if (!el) return
  draw(
    el,
    (props.block.ink ?? []).map((s) => buildStroke(s)),
    pageSpace(props.block.style.height!),
  )
}
watchEffect(paint, { flush: 'post' })
const stylus = ref(false)
let id: number | undefined,
  samples: Point[] = []
function down(e: PointerEvent) {
  if (id !== undefined || e.pointerType === 'touch' || !props.writable || !props.pen || props.busy || e.button !== 0) return
  id = e.pointerId
  canvas.value!.setPointerCapture(id)
  emit('drawing', true)
  move(e)
}
function move(e: PointerEvent) {
  if (id !== e.pointerId) return
  const el = canvas.value!,
    rect = el.getBoundingClientRect()
  const events = e.getCoalescedEvents?.() ?? []
  const start = Math.max(0, samples.length - 1)
  for (const v of events.length ? events : [e]) {
    if (samples.length >= Math.floor(1048576 / 12)) break
    samples.push([
      (v.clientX - rect.left) / rect.width,
      (v.clientY - rect.top) / rect.width,
      pressureOf(v),
    ])
  }
  const thinning = props.thinning ?? DEFAULT_THINNING
  const multiply = !!props.multiply
  const needsFull = multiply || (props.color >>> 24) < 255
  if (needsFull) paint()
  drawPreviewSegment(
    el,
    needsFull ? samples : samples.slice(start),
    props.width,
    props.color,
    pageSpace(props.block.style.height!),
    thinning,
    multiply,
  )
}
function end(commit: boolean, e?: PointerEvent) {
  if (id === undefined || (e && id !== e.pointerId)) return
  id = undefined
  emit('drawing', false)
  // Keep the preview until the committed projection replaces it.
  if (commit)
    void props
      .save({
        op: 'draw',
        samples,
        width: props.width,
        color: props.color,
        thinning: props.thinning ?? DEFAULT_THINNING,
        multiply: !!props.multiply,
      })
      .then((ok) => {
        if (!ok) paint()
      })
  else paint()
  samples = []
}
onUnmounted(() => end(false))
</script>
<template>
  <section>
    <figure v-if="block.style.source">
      <img
        v-if="url"
        :src="url"
        :alt="block.text"
        :style="{ width: block.style.widthRatio! * 100 + '%' }"
        @error="missing = true"
      />
      <div v-if="missing">
        <small>图片原件不可用</small>
        <button
          v-if="writable"
          :disabled="busy || restoring"
          @click="pickImage ? restore() : picker?.click()"
        >
          补回原图
        </button>
        <input
          v-if="!pickImage && writable"
          hidden
          ref="picker"
          type="file"
          accept="image/png,image/jpeg,image/webp"
          aria-label="补回图片原件"
          @change="restore(picker?.files?.[0])"
        />
        <small v-if="failure" role="alert">{{ failure }}</small>
      </div>
      <figcaption>{{ block.text }}</figcaption>
    </figure>
    <canvas
      v-if="block.style.height"
      ref="canvas"
      aria-label="批注手写块"
      :width="1024"
      :height="Math.round(1024 * block.style.height)"
      :style="{ touchAction: pen && stylus ? 'none' : 'pan-x pan-y' }"
      @pointerenter="stylus = $event.pointerType === 'pen'"
      @pointerleave="stylus = false"
      @pointerdown="down"
      @pointermove="move"
      @pointerup="end(true, $event)"
      @lostpointercapture="end(false, $event)"
      @pointercancel="end(false, $event)"
    />
    <footer>
      <small v-if="block.style.height">选笔刷书写 · 撤销可退回上一笔</small>
      <input
        v-if="block.style.height || block.style.source"
        type="range"
        aria-label="块尺寸"
        :disabled="busy"
        :min="block.style.height ? 0.15 : 0.1"
        :max="block.style.height ? 4 : 1"
        step="0.05"
        :value="block.style.height ?? block.style.widthRatio"
        @change="
          save({
            op: 'resize',
            size: ($event.target as HTMLInputElement).valueAsNumber,
          })
        "
      />
      <button :disabled="busy || index === 0" @click="save({ op: 'moveBlock', before: index - 1 })">
        上移
      </button>
      <button
        :disabled="busy || index + 1 === count"
        @click="save({ op: 'moveBlock', before: index + 2 })"
      >
        下移
      </button>
      <button v-if="!block.style.height" :disabled="busy" @click="emit('edit')">编辑内容</button
      ><button :disabled="busy" @click="save({ op: 'removeBlock' })">移除块</button>
    </footer>
  </section>
</template>
<style scoped>
section {
  margin: 8px 0;
  min-width: 0;
}
canvas {
  width: 100%;
  display: block;
  background: white;
  outline: 1px dashed #b5c9c5;
}
footer {
  display: flex;
  justify-content: flex-end;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}
figure {
  text-align: center;
  margin: 0;
  overflow-wrap: anywhere;
}
figcaption {
  color: var(--muted);
}
</style>
