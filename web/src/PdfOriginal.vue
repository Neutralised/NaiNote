<script setup lang="ts">
import { ref } from 'vue'
import { FileText, X } from 'lucide-vue-next'
import type { View } from './types'

const props = defineProps<{ view: View; issue: string; disabled: boolean }>()
const emit = defineEmits<{ recover: [id: string, file?: File] }>()
const dialog = ref<HTMLDialogElement>()
const picker = ref<HTMLInputElement>()
const pages = ref('')
const deleted = ref(0)

function show() {
  pages.value = props.view.pages.flatMap((p, i) => (p.pdf === null ? [] : [i + 1])).join('、')
  deleted.value = props.view.deleted.filter((p) => p.pdf !== null).length
  dialog.value?.showModal()
}
function recover(file?: File) {
  dialog.value?.close()
  emit('recover', props.view.entry.id, file)
}
function pick() {
  const file = picker.value?.files?.[0]
  picker.value!.value = ''
  if (file) recover(file)
}
</script>

<template>
  <button :disabled="disabled" :class="{ missing: issue }" title="PDF 原件" @click="show">
    <FileText />
    <span v-if="issue"><span class="wide">底图暂缺 · </span>补回原件</span>
  </button>
  <dialog ref="dialog" aria-label="PDF 原件">
    <button class="close" title="关闭" @click="dialog?.close()"><X /></button>
    <h2>PDF 原件</h2>
    <p v-if="issue" class="missing">{{ issue }}笔迹会保留在原页面上。</p>
    <p>请选择导入时的同一份 PDF。文件名可以不同，内容必须完全一致。</p>
    <small>SHA-256</small>
    <code>{{ view.entry.asset }}</code>
    <p v-if="pages">关联页码　{{ pages }}</p>
    <p v-if="deleted">已删除页面中另有 {{ deleted }} 页</p>
    <div class="options">
      <button :disabled="disabled" @click="recover()">
        {{ issue ? '重试加载' : '检查原件' }}
      </button>
      <button class="primary" :disabled="disabled" @click="picker?.click()">选择原件</button>
    </div>
    <input ref="picker" hidden type="file" accept="application/pdf,.pdf" @change="pick" />
  </dialog>
</template>

<style scoped>
.missing {
  background: #fff1de;
  color: #874322;
  font-size: 13px;
  padding: 8px;
  border-radius: 8px;
}
.close {
  float: right;
}
dialog {
  overflow-wrap: anywhere;
}
code {
  user-select: all;
  font-size: 13px;
}
p {
  margin: 12px 0;
  max-height: 20vh;
  overflow: auto;
}
.options {
  margin-top: 20px;
  display: flex;
  justify-content: flex-end;
  gap: 12px;
}
@media (max-width: 620px) {
  button.missing svg,
  .wide {
    display: none;
  }
}
</style>
