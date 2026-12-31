<script setup lang="ts">
import { onMounted, ref, shallowRef } from 'vue'
import { Folder, NotebookPen } from 'lucide-vue-next'
import type { Client, PurgePreview } from './types'

const props = defineProps<{ client: Client; target: string; online: boolean }>()
const emit = defineEmits<{ close: []; sync: [] }>()
const dialog = ref<HTMLDialogElement>()
const busy = ref(false),
  message = ref('')
const preview = shallowRef<PurgePreview | null>()
const uncertain = ref(false)

async function prepare() {
  if (!props.online || busy.value) return
  busy.value = true
  uncertain.value = false
  preview.value = undefined
  message.value = '正在核对目录和笔记版本…'
  try {
    preview.value = await props.client.preparePurge(props.target)
    message.value = preview.value ? '' : '目标或子项已被恢复或永久删除，请关闭并查看最新目录。'
  } catch {
    message.value = '无法核对删除范围，请稍后刷新。'
  } finally {
    busy.value = false
  }
}
async function confirm() {
  if (!preview.value || busy.value || !props.online) return
  busy.value = true
  let succeeded = false
  try {
    await props.client.purge(preview.value.body)
    succeeded = true
  } catch (error) {
    if (error === 'VERSION_CHANGED' || (error as { status?: number }).status === 409) {
      preview.value = undefined
      message.value = '目录或笔记已变化。请刷新删除范围，重新确认。'
    } else {
      uncertain.value = true
      message.value = '未确认删除结果。可重试同一请求，或关闭后查看同步结果。'
    }
  } finally {
    busy.value = false
    emit('sync')
    if (succeeded) dialog.value?.close()
  }
}
onMounted(() => {
  dialog.value?.showModal()
  void prepare()
})
</script>
<template>
  <dialog
    ref="dialog"
    aria-label="彻底删除"
    @close="emit('close')"
    @cancel="busy && $event.preventDefault()"
  >
    <strong>彻底删除</strong>
    <template v-if="preview">
      <p>以下 {{ preview.paths.length }} 项将从云端和所有设备的目录中永久删除，无法恢复。</p>
      <ul>
        <li v-for="(item, index) in preview.body.members" :key="item.id">
          <component :is="item.kind === 'folder' ? Folder : NotebookPen" />{{ preview.paths[index] }}
        </li>
      </ul>
    </template>
    <p role="status">{{ online ? message : '仅联网时可以彻底删除' }}</p>
    <footer class="actions">
      <button :disabled="busy" @click="dialog?.close()">取消</button>
      <button v-if="preview" class="danger" :disabled="busy || !online" @click="confirm">
        {{ uncertain ? '重试同一请求' : '确认彻底删除' }}
      </button>
      <button v-else :disabled="busy || !online" @click="prepare">刷新删除范围</button>
    </footer>
  </dialog>
</template>
<style scoped>
ul {
  max-height: 40vh;
  overflow: auto;
  padding: 0;
}
li {
  display: flex;
  gap: 8px;
  padding: 6px 0;
  overflow-wrap: anywhere;
}
svg {
  flex: none;
}
footer {
  justify-content: flex-end;
}
.danger {
  color: #ab3329;
}
</style>
