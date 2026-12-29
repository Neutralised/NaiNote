<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { ChevronRight } from 'lucide-vue-next'
import type { Entry } from './types'
const props = defineProps<{ folders: Map<string, Entry>; current: string | null }>()
const emit = defineEmits<{ enter: [id: string | null] }>()
const trail = computed(() => {
  const path: Entry[] = []
  let id = props.current
  while (id) {
    const folder = props.folders.get(id)
    if (!folder) break
    path.push(folder)
    id = folder.parent
  }
  return path.reverse()
})
const bar = ref<HTMLElement>()
watch(
  trail,
  () => {
    if (bar.value) bar.value.scrollLeft = bar.value.scrollWidth
  },
  { flush: 'post', immediate: true },
)
</script>
<template>
  <section class="trail" ref="bar" aria-label="文件夹路径">
    <button @click="emit('enter', null)">根目录</button>
    <template v-for="folder in trail" :key="folder.id">
      <ChevronRight />
      <button :title="folder.title" @click="emit('enter', folder.id)">{{ folder.title }}</button>
    </template>
  </section>
</template>
<style scoped>
.trail {
  display: flex;
  align-items: center;
  overflow-x: auto;
  scrollbar-width: thin;
  color: var(--muted);
  font-size: 13px;
  flex-shrink: 0;
}
.trail button {
  display: block;
  flex: none;
  max-width: 155px;
  overflow: hidden;
  text-overflow: ellipsis;
}
.trail button:last-child {
  color: var(--green);
  font-weight: 600;
}
.trail svg {
  width: 14px;
}
</style>
