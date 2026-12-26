<script setup lang="ts">
import { ref, watch, watchEffect, onUnmounted } from 'vue'
import type { Client, Paragraph, Intent, Point } from './types'
import { buildStroke, draw, drawPreviewSegment, pageSpace } from './ink'
const props = defineProps<{
  save: (edit: Intent) => Promise<boolean>
  block: Paragraph
  client: Client
  busy: boolean
  pen: boolean
  width: number
  color: number
}>()
const emit = defineEmits<{ edit: []; drawing: [boolean] }>()
const url = ref(''),
  canvas = ref<HTMLCanvasElement>(),
  missing = ref(false)
watch(
  () => props.block.style.source?.hash,
  async (key, _, cleanup) => {
    if (!key) return
    let alive = true
    missing.value = false
    cleanup(() => {
      alive = false
      if (url.value) URL.revokeObjectURL(url.value)
      url.value = ''
    })
    try {
      const bytes = await props.client.image(key)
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
let id: number | undefined,
  samples: Point[] = []
function down(e: PointerEvent) {
  if (id !== undefined || !props.pen || props.busy || e.button !== 0) return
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
      v.pointerType === 'mouse' ? 0.5 : v.pressure,
    ])
  }
  drawPreviewSegment(
    el,
    samples.slice(start),
    props.width,
    props.color,
    pageSpace(props.block.style.height!),
  )
}
function end(commit: boolean, e?: PointerEvent) {
  if (id === undefined || (e && id !== e.pointerId)) return
  id = undefined
  emit('drawing', false)
  // Keep the preview until the committed projection replaces it.
  if (commit)
    void props.save({ op: 'draw', samples, width: props.width, color: props.color }).then((ok) => {
      if (!ok) paint()
    })
  else paint()
  samples = []
}
onUnmounted(() => end(false))
</script>
<template>
  <section>
    <pre
      v-if="block.kind === 'codeBlock'"
    ><small>{{block.style.language}}</small><code>{{block.text}}</code></pre>
    <div class="math" v-if="block.kind === 'mathBlock'">{{ block.preview ?? block.text }}</div>
    <figure v-if="block.style.source">
      <img
        v-if="url"
        :src="url"
        :alt="block.text"
        :style="{ width: block.style.widthRatio! * 100 + '%' }"
        @error="missing = true"
      /><small v-if="missing">图片原件不可用</small>
      <figcaption>{{ block.text }}</figcaption>
    </figure>
    <canvas
      v-if="block.style.height"
      ref="canvas"
      aria-label="批注手写块"
      :width="1024"
      :height="Math.round(1024 * block.style.height)"
      :style="{ touchAction: pen ? 'none' : 'auto' }"
      @pointerdown="down"
      @pointermove="move"
      @pointerup="end(true, $event)"
      @lostpointercapture="end(false, $event)"
      @pointercancel="end(false, $event)"
    />
    <footer>
      <small v-if="block.style.height">选压感笔书写 · 撤销可退回上一笔</small>
      <input
        v-if="block.style.height || block.style.source"
        type="range"
        aria-label="块尺寸"
        :disabled="busy"
        :min="block.style.height ? 0.15 : 0.1"
        :max="block.style.height ? 4 : 1"
        step="0.05"
        :value="block.style.height ?? block.style.widthRatio"
        @change="save({ op: 'resize', size: ($event.target as HTMLInputElement).valueAsNumber })"
      />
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
pre,
.math {
  padding: 14px;
  overflow: auto;
  background: #f5f8f7;
  border-radius: 9px;
}
.math {
  text-align: center;
  font:
    italic 22px Georgia,
    serif;
  white-space: pre-wrap;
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
