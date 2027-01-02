export type ColorSlotDef = {
  key: string
  label: string
  defaultArgb: number
}

export type BrushPresetId = 'pen' | 'ballpoint' | 'highlighter'
export type EraseFilter = 'all' | 'normal' | 'multiply'

export type BrushPreset = {
  width: number
  pressure: boolean
  multiply: boolean
  slot: number | null
  color: number
}

export const BASE_BRUSH_WIDTH = 0.0045
export const BRUSH_MIN_WIDTH = 0.25
export const BRUSH_MAX_WIDTH = 8

// Matches Android Stroke.kt ColorSlot defaults verbatim.
export const COLOR_SLOTS: readonly ColorSlotDef[] = [
  { key: 'Black', label: '墨黑', defaultArgb: 0xff242b38 },
  { key: 'Blue', label: '靛蓝', defaultArgb: 0xff3553cd },
  { key: 'Red', label: '朱红', defaultArgb: 0xffce3843 },
  { key: 'Green', label: '松绿', defaultArgb: 0xff007665 },
  { key: 'Orange', label: '橙黄', defaultArgb: 0xfff58b19 },
  { key: 'Purple', label: '紫罗兰', defaultArgb: 0xff8047ca },
] as const

export const BRUSH_PRESETS: readonly { id: BrushPresetId; label: string; defaults: BrushPreset }[] = [
  {
    id: 'pen',
    label: '压感笔',
    defaults: { width: 1, pressure: true, multiply: false, slot: 1, color: 0xff3553cd },
  },
  {
    id: 'ballpoint',
    label: '圆珠笔',
    defaults: { width: 1, pressure: false, multiply: false, slot: 0, color: 0xff242b38 },
  },
  {
    id: 'highlighter',
    label: '荧光笔',
    defaults: {
      width: 0.025 / BASE_BRUSH_WIDTH,
      pressure: false,
      multiply: true,
      slot: null,
      color: 0x80ffeb3b,
    },
  },
] as const

export function isBrushTool(tool: string): tool is BrushPresetId {
  return tool === 'pen' || tool === 'ballpoint' || tool === 'highlighter'
}

export function defaultBrushPresets(): Record<BrushPresetId, BrushPreset> {
  return {
    pen: { ...BRUSH_PRESETS[0].defaults },
    ballpoint: { ...BRUSH_PRESETS[1].defaults },
    highlighter: { ...BRUSH_PRESETS[2].defaults },
  }
}

const STORAGE_KEY = 'nainote:ink_palette'
const PRESETS_KEY = 'nainote:brush_presets'

export function loadBrushPresets(): Record<BrushPresetId, BrushPreset> {
  const result = defaultBrushPresets()
  try {
    const raw = localStorage.getItem(PRESETS_KEY)
    if (!raw) return result
    const parsed = JSON.parse(raw) as Record<string, Partial<BrushPreset>>
    for (const { id, defaults } of BRUSH_PRESETS) {
      const saved = parsed[id]
      if (!saved || typeof saved !== 'object') continue
      const width =
        typeof saved.width === 'number' &&
        Number.isFinite(saved.width) &&
        saved.width >= BRUSH_MIN_WIDTH &&
        saved.width <= BRUSH_MAX_WIDTH
          ? saved.width
          : defaults.width
      const pressure = typeof saved.pressure === 'boolean' ? saved.pressure : defaults.pressure
      const multiply = typeof saved.multiply === 'boolean' ? saved.multiply : defaults.multiply
      const slot =
        saved.slot === null ||
        (typeof saved.slot === 'number' && Number.isInteger(saved.slot) && saved.slot >= 0 && saved.slot < COLOR_SLOTS.length)
          ? saved.slot
          : defaults.slot
      const color =
        typeof saved.color === 'number' && Number.isInteger(saved.color) && saved.color >= 0x01000000 && saved.color <= 0xffffffff
          ? saved.color >>> 0
          : defaults.color
      result[id] = { width, pressure, multiply, slot, color }
    }
  } catch {
    // Fall back to defaults if localStorage is unavailable or corrupted.
  }
  return result
}

export function saveBrushPresets(presets: Record<BrushPresetId, BrushPreset>): void {
  try {
    localStorage.setItem(PRESETS_KEY, JSON.stringify(presets))
  } catch {
    // Ignore storage quota errors in private browsing.
  }
}

export function loadPalette(): number[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (raw) {
      const parsed = JSON.parse(raw) as Record<string, unknown>
      return COLOR_SLOTS.map(({ key, defaultArgb }) => {
        const value = parsed[key]
        return typeof value === 'number' && Number.isInteger(value) && value >= 0x03000000 && value <= 0xffffffff
          ? value : defaultArgb
      })
    }
  } catch {
    // Fall back to defaults if localStorage is unavailable or corrupted.
  }
  return COLOR_SLOTS.map((s) => s.defaultArgb >>> 0)
}

export function savePalette(colors: number[]): void {
  const payload: Record<string, number> = {}
  COLOR_SLOTS.forEach((s, i) => {
    payload[s.key] = colors[i]
  })
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(payload))
  } catch {
    // Ignore storage quota errors in private browsing.
  }
}

export function argbToHex6(argb: number): string {
  return (argb & 0xffffff).toString(16).padStart(6, '0').toUpperCase()
}

export function argbToHex8(argb: number): string {
  return (argb >>> 0).toString(16).padStart(8, '0').toUpperCase()
}

export function rgbToHsv(rgb: number): [number, number, number] {
  const r = ((rgb >>> 16) & 0xff) / 255
  const g = ((rgb >>> 8) & 0xff) / 255
  const b = (rgb & 0xff) / 255
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  const d = max - min
  let h = 0
  if (d > 0) {
    if (max === r) h = 60 * (((g - b) / d) % 6)
    else if (max === g) h = 60 * ((b - r) / d + 2)
    else h = 60 * ((r - g) / d + 4)
    if (h < 0) h += 360
  }
  const s = max === 0 ? 0 : d / max
  return [h, s, max]
}

export function hsvToRgb(h: number, s: number, v: number): number {
  const c = v * s
  const hp = (((h % 360) + 360) % 360) / 60
  const x = c * (1 - Math.abs((hp % 2) - 1))
  let r = 0,
    g = 0,
    b = 0
  if (hp < 1) [r, g, b] = [c, x, 0]
  else if (hp < 2) [r, g, b] = [x, c, 0]
  else if (hp < 3) [r, g, b] = [0, c, x]
  else if (hp < 4) [r, g, b] = [0, x, c]
  else if (hp < 5) [r, g, b] = [x, 0, c]
  else [r, g, b] = [c, 0, x]
  const m = v - c
  const ri = Math.round((r + m) * 255) & 0xff
  const gi = Math.round((g + m) * 255) & 0xff
  const bi = Math.round((b + m) * 255) & 0xff
  return (ri << 16) | (gi << 8) | bi
}
