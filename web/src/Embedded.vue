<script setup lang="ts">
import { ref, watch, watchEffect, onUnmounted } from 'vue'
import type { Client, Paragraph, BlockEdit, Point } from './types'
import { buildStroke, draw, drawPreviewSegment, pageSpace, pressureOf } from './ink'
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
  thinning: number
  multiply: boolean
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
  preview = ref<HTMLCanvasElement>(),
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
type Brush = Pick<typeof props, 'width' | 'color' | 'thinning' | 'multiply'>
let gesture: (Brush & { id: number; samples: Point[] }) | undefined
function down(e: PointerEvent) {
  if (gesture || e.pointerType === 'touch' || !props.writable || !props.pen || props.busy || e.button !== 0) return
  const { color, width, thinning, multiply } = props
  gesture = { id: e.pointerId, samples: [], color, width, thinning, multiply }
  const el = canvas.value!, layer = preview.value!
  el.setPointerCapture(e.pointerId)
  layer.width = el.width
  layer.height = el.height
  // Composite the opaque incremental path once, including at self-intersections.
  layer.style.opacity = String((color >>> 24) / 255)
  layer.style.mixBlendMode = multiply ? 'multiply' : 'normal'
  emit('drawing', true)
  move(e)
}
function move(e: PointerEvent) {
  if (gesture?.id !== e.pointerId) return
  const { samples, width, color, thinning } = gesture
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
  drawPreviewSegment(
    preview.value!, samples.slice(start), width, color | 0xff000000,
    pageSpace(props.block.style.height!), thinning, false,
  )
}
async function end(commit: boolean, e?: PointerEvent) {
  if (!gesture || (e && gesture.id !== e.pointerId)) return
  const { samples, width, color, thinning, multiply } = gesture
  gesture = undefined
  emit('drawing', false)
  try {
    if (commit) await props.save({ op: 'draw', samples, width, color, thinning, multiply })
  } finally {
    if (preview.value && !gesture) preview.value.width = 0
  }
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
    <div v-if="block.style.height" class="ink-block">
      <canvas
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
      <canvas ref="preview" class="preview" aria-hidden="true" width="0" />
    </div>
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
.ink-block {
  position: relative;
  isolation: isolate;
  background: white;
  outline: 1px dashed #b5c9c5;
}
canvas {
  width: 100%;
  display: block;
}
.preview {
  position: absolute;
  inset: 0;
  height: 100%;
  pointer-events: none;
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
