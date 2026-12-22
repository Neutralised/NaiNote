<script setup lang="ts">
import { ref, watch, onMounted, onUnmounted } from 'vue'
import type { Edit, Point, Sheet } from './types'
import { draw } from './ink'
import { render, type Link, type Pdf } from './pdf'
const props = defineProps<{
  page: Sheet
  pdf?: Pdf
  tool: string
  color: string
  width: number
  disabled: boolean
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
  if (!gesture) width.value = box.contentRect.width
})
onMounted(() => resize.observe(surface.value!))
onUnmounted(() => {
  resize.disconnect()
  cancel()
})
watch(
  [width, () => props.page.id, () => props.pdf],
  async ([w], _, onCleanup) => {
    links.value = []
    warning.value = ''
    if (!w) return
    const size = Math.max(1, Math.floor(Math.min(w * devicePixelRatio, 4096, 4096 / props.page.height)))
    for (const canvas of [ink.value!, preview.value!]) {
      canvas.width = size
      canvas.height = Math.ceil(size * props.page.height)
    }
    draw(ink.value!, props.page)
    back.value!.width = 1
    if (props.page.pdf === null) return
    if (!props.pdf) {
      warning.value = 'PDF 原件暂不可用，仍可阅读笔迹'
      return
    }
    const abort = new AbortController()
    onCleanup(() => abort.abort())
    try {
      const result = await render(props.pdf, props.page.pdf, size, back.value!, abort.signal)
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
watch(
  () => props.page,
  (p) => {
    if (ink.value) draw(ink.value, p)
  },
  { flush: 'post' },
)
let gesture: { pointer: number; rect: DOMRect; action: Extract<Edit, { samples: Point[] }> } | undefined
function start(e: PointerEvent) {
  if (gesture || props.disabled || e.button !== 0 || e.pointerType === 'touch' || props.tool === 'read')
    return
  const canvas = preview.value!,
    rect = canvas.getBoundingClientRect(),
    page = props.page.id
  canvas.setPointerCapture(e.pointerId)
  gesture = {
    pointer: e.pointerId,
    rect,
    action:
      props.tool === 'pen'
        ? {
            type: 'pen',
            samples: [],
            color: 0xff000000 + parseInt(props.color.slice(1), 16),
            width: props.width * 0.0045,
            page,
          }
        : {
            type: 'erase',
            samples: [],
            partial: props.tool === 'partial',
            radius: 12 / rect.width,
            page,
          },
  }
  emit('drawing', true)
  sample(e)
}
function sample(e: PointerEvent) {
  if (!gesture || gesture.pointer !== e.pointerId) return
  const { rect, action } = gesture,
    c = preview.value!,
    ctx = c.getContext('2d')!
  const events = e.getCoalescedEvents?.()
  ctx.setTransform(c.width, 0, 0, c.width, 0, 0)
  for (const p of events?.length ? events : [e]) {
    const x = (p.clientX - rect.left) / rect.width,
      y = (p.clientY - rect.top) / rect.width
    const prev = action.samples.at(-1)
    action.samples.push([x, y, p.pointerType === 'pen' ? p.pressure : 0.5])
    ctx.beginPath()
    if (action.type === 'pen') {
      ctx.strokeStyle = props.color
      ctx.lineWidth = action.width
      ctx.lineCap = 'round'
      ctx.moveTo(prev?.[0] ?? x, prev?.[1] ?? y)
      ctx.lineTo(x, y)
    } else {
      ctx.clearRect(0, 0, 1, c.height / c.width)
      ctx.strokeStyle = '#107b73'
      ctx.lineWidth = 1.5 / rect.width
      ctx.arc(x, y, action.radius, 0, 2 * Math.PI)
    }
    ctx.stroke()
  }
}
function cancel(e?: PointerEvent) {
  if (!gesture || (e && gesture.pointer !== e.pointerId)) return
  gesture = undefined
  emit('drawing', false)
  const c = preview.value
  if (c) {
    c.getContext('2d')!.clearRect(0, 0, 1, c.height / c.width)
    width.value = surface.value!.getBoundingClientRect().width
  }
}
function finish(e: PointerEvent) {
  if (gesture?.pointer !== e.pointerId) return
  sample(e)
  const { action } = gesture
  cancel()
  emit('edit', action)
}
</script>
<template>
  <div class="sheet" ref="surface" :style="{ aspectRatio: String(1 / page.height) }">
    <canvas ref="back" />
    <canvas ref="ink" aria-label="已保存笔迹" />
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
