<script setup lang="ts">
import { ref } from 'vue'
import { Copy } from 'lucide-vue-next'
import type { Client, Entry } from './types'
const props = defineProps<{
  client: Client
  disabled: boolean
  email: string
}>()
const dialog = ref<HTMLDialogElement>()
const notes = ref<Entry[]>([]),
  selected = ref<string[]>([]),
  error = ref(''),
  busy = ref(false)
async function show() {
  busy.value = true
  error.value = ''
  selected.value = []
  notes.value = []
  dialog.value?.showModal()
  try {
    notes.value = (await props.client.localNotes()).filter((n) => !n.trashed)
  } catch (e) {
    error.value = String(e)
  } finally {
    busy.value = false
  }
}
async function copy() {
  busy.value = true
  error.value = ''
  try {
    for (const id of [...selected.value]) {
      await props.client.copyLocal(id)
      selected.value = selected.value.filter((key) => key !== id)
      notes.value = notes.value.filter((n) => n.id !== id)
    }
    dialog.value?.close()
  } catch (e) {
    error.value = String(e)
  } finally {
    busy.value = false
  }
}
</script>
<template>
  <button :disabled="disabled" @click="show"><Copy />复制本地笔记</button>
  <dialog ref="dialog" @cancel="busy && $event.preventDefault()" aria-label="复制本地笔记">
    <h2>复制本地笔记</h2>
    <p>将所选笔记和可用附件复制到 {{ email }}。本地原件会保留。</p>
    <p v-if="error" role="alert">{{ error }}</p>
    <p v-else-if="busy">处理中…</p>
    <p v-else-if="!notes.length">本地没有可复制的笔记</p>
    <section>
      <label v-for="note in notes" :key="note.id">
        <input type="checkbox" v-model="selected" :value="note.id" :disabled="busy" />
        <span
          >{{ note.title }}<small>{{ new Date(note.modified).toLocaleString() }}</small></span
        >
      </label>
    </section>
    <footer>
      <button :disabled="busy" @click="dialog?.close()">取消</button>
      <button class="primary" :disabled="busy || !selected.length" @click="copy">
        复制所选 ({{ selected.length }})
      </button>
    </footer>
  </dialog>
</template>
<style scoped>
section {
  max-height: 45vh;
  overflow: auto;
  margin: 12px 0;
}
label,
footer {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 0;
}
label {
  cursor: pointer;
  overflow-wrap: anywhere;
}
footer {
  justify-content: flex-end;
}
small {
  display: block;
  color: var(--muted);
}
</style>
