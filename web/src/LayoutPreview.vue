<script setup lang="ts">
import { onMounted, onBeforeUnmount, ref } from 'vue'
import { layoutChapter } from './layout'
import { loadPdf, renderThumb, type Pdf } from './pdf'
import type { Paragraph, Client } from './types'
const props = defineProps<{
  blocks: Paragraph[]
  image: Client['image']
  embedded?: boolean
}>()
const emit = defineEmits<{ close: [] }>()
const dialog = ref<HTMLDialogElement>(),
  canvas = ref<HTMLCanvasElement>(),
  scroll = ref<HTMLElement>()
const current = ref(1),
  count = ref(0),
  busy = ref(true),
  issue = ref(''),
  warnings = ref(0),
  zoom = ref(false)
let pdf: Pdf | undefined
const controller = new AbortController()
const { signal } = controller
onBeforeUnmount(() => {
  controller.abort()
  void pdf?.destroy()
})
async function show(index: number) {
  busy.value = true
  try {
    if (!pdf) {
      const result = await layoutChapter(props.blocks, props.image, signal)
      warnings.value = result.warnings
      const loaded = await loadPdf(result.pdf)
      if (signal.aborted) return void loaded.destroy()
      pdf = loaded
      count.value = pdf.numPages
    }
    await renderThumb(pdf, index - 1, 1500, canvas.value!, signal)
    current.value = index
    scroll.value?.scrollTo(0, 0)
  } catch (e) {
    if (!signal.aborted) issue.value = String(e)
  } finally {
    busy.value = false
  }
}
onMounted(() => {
  if (!props.embedded) dialog.value!.showModal()
  void show(1)
})
</script>
<template>
  <dialog
    :open="embedded"
    :class="{ embedded }"
    ref="dialog"
    aria-label="整章排版预览"
    @close="emit('close')"
  >
    <div class="layout-header">
      <strong>整章排版预览</strong>
      <button v-if="!embedded" autofocus @click="emit('close')">
        {{ busy ? '取消预览' : '返回原稿' }}
      </button>
    </div>
    <div class="layout-scroll" ref="scroll" :aria-busy="busy">
      <p v-if="issue" role="alert">{{ issue }}</p>
      <p v-else-if="busy" role="status">
        {{ count ? '正在绘制页面…' : '正在本机排版…' }}
      </p>
      <canvas v-show="!busy && !issue" ref="canvas" aria-label="PDF 页面" :class="{ zoom }" />
    </div>
    <small v-if="warnings">{{ warnings }} 处公式无法排版，已显示源码</small>
    <div class="layout-controls" v-if="count && !issue">
      <button :disabled="busy || current === 1" @click="show(current - 1)">上一页</button>
      <span aria-live="polite">{{ current }} / {{ count }}</span>
      <button :disabled="busy || current === count" @click="show(current + 1)">下一页</button>
      <button :disabled="busy" @click="zoom = !zoom">
        {{ zoom ? '适合页宽' : '放大' }}
      </button>
    </div>
  </dialog>
</template>
<style scoped>
dialog[open] {
  display: flex;
  flex-direction: column;
  width: min(850px, 96vw);
  height: 94dvh;
  border: 0;
  border-radius: 16px;
  padding: 0;
  background: white;
  color: #193c38;
  margin: auto;
  font: 15px system-ui;
}
dialog.embedded[open] {
  position: fixed;
  inset: 0;
  width: 100%;
  height: 100%;
  max-width: none;
  max-height: none;
  border-radius: 0;
  box-sizing: border-box;
}
dialog::backdrop {
  background: #0c292b80;
}
.layout-header,
.layout-controls {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  padding: 8px 14px;
  flex-wrap: wrap;
}
.layout-controls {
  justify-content: center;
  font-variant-numeric: tabular-nums;
}
button {
  font: inherit;
  background: #e6f4ef;
  color: #115947;
  border-radius: 9px;
  border: 0;
  min-height: 42px;
  padding: 6px 12px;
  cursor: pointer;
}
button:disabled {
  opacity: 0.45;
}
.layout-scroll {
  flex: 1;
  overflow: auto;
  background: #e5edeb;
  overscroll-behavior: contain;
  padding: 12px;
  text-align: center;
}
canvas {
  display: block;
  width: 100%;
  box-shadow: 0 2px 7px #153e3924;
}
canvas.zoom {
  width: 180%;
}
small {
  padding: 4px 12px;
  color: #934320;
}
</style>
