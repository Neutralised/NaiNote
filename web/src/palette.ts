export type ColorSlotDef = {
  key: string
  label: string
  defaultArgb: number
}

// Matches Android Stroke.kt ColorSlot defaults verbatim.
export const COLOR_SLOTS: readonly ColorSlotDef[] = [
  { key: 'Black', label: '墨黑', defaultArgb: 0xff242b38 },
  { key: 'Blue', label: '靛蓝', defaultArgb: 0xff3553cd },
  { key: 'Red', label: '朱红', defaultArgb: 0xffce3843 },
  { key: 'Green', label: '松绿', defaultArgb: 0xff007665 },
  { key: 'Orange', label: '橙黄', defaultArgb: 0xfff58b19 },
  { key: 'Purple', label: '紫罗兰', defaultArgb: 0xff8047ca },
] as const

const STORAGE_KEY = 'nainote:ink_palette'

export function sanitizeArgb(value: unknown, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback >>> 0
  const u = value >>> 0
  // Never allow 0% invisible ink; keep RGB visible like Android InkPalette.
  return (u >>> 24) === 0 ? (u | 0xff000000) >>> 0 : u
}

export function loadPalette(): number[] {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (raw) {
      const parsed = JSON.parse(raw) as Record<string, unknown>
      return COLOR_SLOTS.map((s) => sanitizeArgb(parsed[s.key], s.defaultArgb))
    }
  } catch {
    // Fall back to defaults if localStorage is unavailable or corrupted.
  }
  return COLOR_SLOTS.map((s) => s.defaultArgb >>> 0)
}

export function savePalette(colors: number[]): void {
  const payload: Record<string, number> = {}
  COLOR_SLOTS.forEach((s, i) => {
    payload[s.key] = sanitizeArgb(colors[i], s.defaultArgb)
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
