<script setup lang="ts">
import { ChevronDown } from 'lucide-vue-next'
import { ref, onBeforeUnmount } from 'vue'
const props = defineProps<{ label: string; right?: boolean }>()
const root = ref<HTMLElement>(),
  trigger = ref<HTMLButtonElement>(),
  opened = ref(false)
function outside(e: Event) {
  if (!root.value?.contains(e.target as Node)) close()
}
function close() {
  opened.value = false
  document.removeEventListener('pointerdown', outside, true)
  document.removeEventListener('focusin', outside, true)
}
function toggle() {
  if (opened.value) return close()
  opened.value = true
  document.addEventListener('pointerdown', outside, true)
  document.addEventListener('focusin', outside, true)
}
function escape() {
  close()
  trigger.value?.focus()
}
onBeforeUnmount(close)
</script>
<template>
  <div ref="root" class="md-menu" @keydown.esc.stop="escape">
    <button ref="trigger" type="button" :aria-label="label" :aria-expanded="opened" @click="toggle">
      <slot name="label">{{ props.label }}<ChevronDown :size="13" /></slot>
    </button>
    <div
      v-if="opened"
      class="md-options"
      :class="{ right }"
      @click="($event.target as Element).closest('button') && close()"
      @change="close"
    >
      <slot />
    </div>
  </div>
</template>
<style>
.md-menu {
  position: relative;
  flex: none;
}
.md-menu > button,
.md-options button {
  font: inherit;
  display: flex;
  gap: 5px;
  align-items: center;
  justify-content: flex-start;
  white-space: nowrap;
  background: none;
  border: 0;
  padding: 0 9px;
  min-height: 36px;
  color: inherit;
  cursor: pointer;
  border-radius: 6px;
}
.md-menu > button[aria-expanded='true'],
.md-menu button:enabled:hover {
  background: #edf4f2;
  color: #00685c;
}
.md-menu > button svg {
  width: 14px;
  height: 14px;
}
.md-options {
  position: absolute;
  top: calc(100% + 4px);
  left: 0;
  min-width: 148px;
  background: white;
  border: 1px solid #dfe7e5;
  box-shadow: 0 6px 22px #142f2820;
  border-radius: 10px;
  z-index: 6;
  padding: 5px;
  font:
    14px/1.5 system-ui,
    sans-serif;
  color: #253735;
  max-height: min(46vh, 380px);
  overflow: auto;
}
.md-options.right {
  left: auto;
  right: 0;
}
.md-options button {
  width: 100%;
  gap: 12px;
  min-height: 36px;
}
.md-options svg {
  width: 16px;
  height: 16px;
  color: #59726c;
}
.md-options label {
  display: flex;
  align-items: center;
  padding: 8px;
  gap: 8px;
  white-space: nowrap;
}
.md-options select {
  font: inherit;
  max-width: 115px;
}
.md-options button.danger {
  color: #b34034;
}
</style>
