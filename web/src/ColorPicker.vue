<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { argbToCss } from './ink'
import { argbToHex6, hsvToRgb, rgbToHsv } from './palette'

const props = defineProps<{
  initial: number
}>()
const emit = defineEmits<{
  confirm: [number]
  cancel: []
}>()

const [initH, initS, initV] = rgbToHsv(props.initial & 0xffffff)
const hue = ref(initH)
const sat = ref(initS)
const val = ref(initV)
const alpha = ref(Math.max(1, (props.initial >>> 24) & 0xff))
const hexInput = ref(argbToHex6(props.initial))
const pctInput = ref(String(Math.max(1, Math.round((alpha.value * 100) / 255))))

watch(
  () => props.initial,
  (next) => {
    const [h, s, v] = rgbToHsv(next & 0xffffff)
    hue.value = h
    sat.value = s
    val.value = v
    alpha.value = Math.max(1, (next >>> 24) & 0xff)
    hexInput.value = argbToHex6(next)
    pctInput.value = String(Math.max(1, Math.round((alpha.value * 100) / 255)))
  },
)

const validHex = computed(() => /^[0-9A-F]{6}$/.test(hexInput.value))
const validAlpha = computed(() => {
  if (!/^\d{1,3}$/.test(pctInput.value)) return false
  const n = Number(pctInput.value)
  return n >= 1 && n <= 100
})

const currentArgb = computed(() => {
  const rgb = validHex.value ? parseInt(hexInput.value, 16) : hsvToRgb(hue.value, sat.value, val.value)
  return (((alpha.value & 0xff) << 24) | (rgb & 0xffffff)) >>> 0
})

const pureHueCss = computed(() => argbToCss((0xff000000 | hsvToRgb(hue.value, 1, 1)) >>> 0))
const opaqueCurrentCss = computed(() => argbToCss((0xff000000 | (currentArgb.value & 0xffffff)) >>> 0))
const initialCss = computed(() => argbToCss(props.initial))
const currentCss = computed(() => argbToCss(currentArgb.value))

function syncHexFromHsv() {
  hexInput.value = argbToHex6(hsvToRgb(hue.value, sat.value, val.value))
}

function onHexChange(e: Event) {
  const raw = (e.target as HTMLInputElement).value.trim().replace(/^#/, '')
  if (raw.length <= 6 && /^[0-9a-fA-F]*$/.test(raw)) {
    hexInput.value = raw.toUpperCase()
    if (hexInput.value.length === 6) {
      const [h, s, v] = rgbToHsv(parseInt(hexInput.value, 16))
      if (s > 0) hue.value = h
      sat.value = s
      val.value = v
    }
  } else {
    ;(e.target as HTMLInputElement).value = hexInput.value
  }
}

function updateOpacity(text: string) {
  pctInput.value = text
  if (/^\d{1,3}$/.test(text)) {
    const n = Number(text)
    if (n >= 1 && n <= 100) {
      alpha.value = Math.floor((n * 255 + 50) / 100)
    }
  }
}

function onPctChange(e: Event) {
  const raw = (e.target as HTMLInputElement).value.trim()
  if (raw.length <= 3 && /^\d*$/.test(raw)) {
    updateOpacity(raw)
  } else {
    ;(e.target as HTMLInputElement).value = pctInput.value
  }
}

function bindDrag(e: PointerEvent, update: (x: number, y: number) => void) {
  const target = e.currentTarget as HTMLElement
  target.setPointerCapture(e.pointerId)
  const apply = (ev: PointerEvent) => {
    const rect = target.getBoundingClientRect()
    if (!rect.width || !rect.height) return
    const x = Math.min(1, Math.max(0, (ev.clientX - rect.left) / rect.width))
    const y = Math.min(1, Math.max(0, (ev.clientY - rect.top) / rect.height))
    update(x, y)
  }
  apply(e)
  const move = (ev: PointerEvent) => {
    if (ev.pointerId === e.pointerId) apply(ev)
  }
  const end = (ev: PointerEvent) => {
    if (ev.pointerId !== e.pointerId) return
    target.removeEventListener('pointermove', move)
    target.removeEventListener('pointerup', end)
    target.removeEventListener('pointercancel', end)
  }
  target.addEventListener('pointermove', move)
  target.addEventListener('pointerup', end)
  target.addEventListener('pointercancel', end)
}

function onSvDown(e: PointerEvent) {
  bindDrag(e, (x, y) => {
    sat.value = x
    val.value = 1 - y
    syncHexFromHsv()
  })
}

function onHueDown(e: PointerEvent) {
  bindDrag(e, (x) => {
    hue.value = x * 360
    syncHexFromHsv()
  })
}

function onAlphaDown(e: PointerEvent) {
  bindDrag(e, (x) => {
    const pct = Math.max(1, Math.round(x * 100))
    updateOpacity(String(pct))
  })
}

function confirm() {
  if (!validHex.value || !validAlpha.value) return
  emit('confirm', currentArgb.value)
}
</script>
<template>
  <div class="color-picker" role="dialog" aria-label="调色板" @pointerdown.stop>
    <div class="cp-head">
      <strong>调色板</strong>
      <div class="cp-compare checker">
        <span :style="{ background: initialCss }" />
        <span :style="{ background: currentCss }" />
      </div>
    </div>
    <div
      class="cp-sv"
      aria-label="饱和度与明度"
      :style="{ backgroundColor: pureHueCss }"
      @pointerdown="onSvDown"
    >
      <div class="cp-sv-white" />
      <div class="cp-sv-black" />
      <i
        class="cp-thumb"
        :style="{ left: `${sat * 100}%`, top: `${(1 - val) * 100}%` }"
      />
    </div>
    <div class="cp-track cp-hue" aria-label="色相" @pointerdown="onHueDown">
      <i class="cp-thumb" :style="{ left: `${(hue / 360) * 100}%`, top: '50%' }" />
    </div>
    <div class="cp-track checker" aria-label="不透明度" @pointerdown="onAlphaDown">
      <div
        class="cp-alpha-grad"
        :style="{ background: `linear-gradient(90deg, transparent, ${opaqueCurrentCss})` }"
      />
      <i class="cp-thumb" :style="{ left: `${(alpha / 255) * 100}%`, top: '50%' }" />
    </div>
    <div class="cp-fields">
      <label :class="{ invalid: !validHex }">
        <span>Hex</span>
        <div class="cp-input-wrap">
          <b>#</b>
          <input
            aria-label="Hex"
            :value="hexInput"
            spellcheck="false"
            @input="onHexChange"
          />
        </div>
      </label>
      <label :class="{ invalid: !validAlpha }">
        <span>{{ validAlpha ? 'Alpha' : '1–100' }}</span>
        <div class="cp-input-wrap">
          <input
            aria-label="不透明度百分比"
            :value="pctInput"
            maxlength="3"
            inputmode="numeric"
            @input="onPctChange"
          />
          <b>%</b>
        </div>
      </label>
    </div>
    <div class="cp-actions">
      <button type="button" @click="emit('cancel')">取消</button>
      <button type="button" class="primary" :disabled="!validHex || !validAlpha" @click="confirm">
        确定
      </button>
    </div>
  </div>
</template>
