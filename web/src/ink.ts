import type { Ink, Point } from './types'

// Matches shared-core::Pen::default().thinning() and Android Freehand.
const THINNING = 5 / 9

export type Bounds = [number, number, number, number]

export type CachedPart = {
  tips: Point[]
  bounds: Bounds
  path: Path2D
  maxRadius: number
}

export type CachedStroke = {
  id: string
  color: number
  cssColor: string
  opaque: boolean
  parts: CachedPart[]
  bounds: Bounds | null
  maxRadius: number
  combined: Path2D | null
}

function ctx2d(canvas: HTMLCanvasElement): CanvasRenderingContext2D {
  return canvas.getContext('2d', { willReadFrequently: true })!
}

export function tipRadius(width: number, pressure: number): number {
  const clamped = Math.min(1, Math.max(0.00001, width))
  const gain = Math.min(2, Math.max(0.08, 1 + THINNING * (2 * pressure - 1)))
  return (clamped * gain) / 2
}

export function argbToCss(color: number): string {
  const argb = (color >>> 0).toString(16).padStart(8, '0')
  return '#' + argb.slice(2) + argb.slice(0, 2)
}

function addDisk(path: Path2D, x: number, y: number, r: number) {
  path.moveTo(x + r, y)
  path.arc(x, y, r, 0, 2 * Math.PI)
}

export function intersectsBounds(a: Bounds, b: Bounds): boolean {
  return a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

export function unionBounds(a: Bounds | undefined, b: Bounds | null): Bounds | undefined {
  if (!b) return a
  if (!a) return [b[0], b[1], b[2], b[3]]
  return [
    Math.min(a[0], b[0]),
    Math.min(a[1], b[1]),
    Math.max(a[2], b[2]),
    Math.max(a[3], b[3]),
  ]
}

function intersectBounds(a: Bounds, b: Bounds): Bounds | null {
  const l = Math.max(a[0], b[0])
  const t = Math.max(a[1], b[1])
  const r = Math.min(a[2], b[2])
  const bt = Math.min(a[3], b[3])
  return l <= r && t <= bt ? [l, t, r, bt] : null
}

// The sweep of linearly interpolated disks is the convex hull of the endpoint disks.
// Resolves both outer tangent normals algebraically without trigonometric calls.
function component(path: Path2D, tips: Point[]) {
  if (!tips.length) return
  const [x0, y0, r0Init] = tips[0]
  addDisk(path, x0, y0, r0Init)
  for (let i = 1; i < tips.length; i++) {
    const [ax, ay, r0] = tips[i - 1]
    const [bx, by, r1] = tips[i]
    const dx = bx - ax
    const dy = by - ay
    const d2 = dx * dx + dy * dy
    const dr = r0 - r1
    if (d2 <= dr * dr) {
      if (r1 > r0) addDisk(path, bx, by, r1)
      continue
    }
    const along = dr / d2
    const across = Math.sqrt(d2 - dr * dr) / d2
    const x1 = dx * along - dy * across
    const y1 = dy * along + dx * across
    const x2 = dx * along + dy * across
    const y2 = dy * along - dx * across
    // Order vertices clockwise in Y-down canvas coordinates to match arc(..., false)
    // so overlapping disks and tangent quads never cancel under nonzero winding fill.
    path.moveTo(ax + x2 * r0, ay + y2 * r0)
    path.lineTo(bx + x2 * r1, by + y2 * r1)
    path.lineTo(bx + x1 * r1, by + y1 * r1)
    path.lineTo(ax + x1 * r0, ay + y1 * r0)
    path.closePath()
    addDisk(path, bx, by, r1)
  }
}

export function sameTips(a: Point[], b: Point[]): boolean {
  const n = a.length
  if (n !== b.length) return false
  if (n === 0) return true
  const a0 = a[0],
    b0 = b[0]
  if (a0[0] !== b0[0] || a0[1] !== b0[1] || a0[2] !== b0[2]) return false
  const al = a[n - 1],
    bl = b[n - 1]
  return al[0] === bl[0] && al[1] === bl[1] && al[2] === bl[2]
}

function buildPart(tips: Point[]): CachedPart | null {
  if (!tips.length) return null
  let l = Infinity,
    t = Infinity,
    r = -Infinity,
    b = -Infinity,
    maxRadius = 0
  for (const [x, y, rad] of tips) {
    if (x - rad < l) l = x - rad
    if (y - rad < t) t = y - rad
    if (x + rad > r) r = x + rad
    if (y + rad > b) b = y + rad
    if (rad > maxRadius) maxRadius = rad
  }
  const path = new Path2D()
  component(path, tips)
  return { tips, bounds: [l, t, r, b], path, maxRadius }
}

export function buildStroke(ink: Ink, prev?: CachedStroke): CachedStroke {
  const prevParts = prev?.parts ?? []
  const parts: CachedPart[] = []
  let bounds: Bounds | undefined
  let maxRadius = 0
  let cursor = 0
  for (const tips of ink.paths) {
    let reused: CachedPart | undefined
    for (let j = cursor; j < prevParts.length; j++) {
      if (sameTips(prevParts[j].tips, tips)) {
        reused = prevParts[j]
        cursor = j + 1
        break
      }
    }
    const part = reused ?? buildPart(tips)
    if (!part) continue
    parts.push(part)
    bounds = unionBounds(bounds, part.bounds)
    if (part.maxRadius > maxRadius) maxRadius = part.maxRadius
  }
  const cssColor = prev && prev.color === ink.color ? prev.cssColor : argbToCss(ink.color)
  return {
    id: ink.id,
    color: ink.color,
    cssColor,
    opaque: (ink.color >>> 24) === 255,
    parts,
    bounds: bounds ?? null,
    maxRadius,
    combined: parts.length === 1 ? parts[0].path : null,
  }
}

export function strokeDamage(
  prev: CachedStroke,
  next: CachedStroke,
  eraseHint?: { samples: Point[]; radius: number },
): Bounds | null {
  if (eraseHint && eraseHint.samples.length && prev.bounds) {
    let l = Infinity,
      t = Infinity,
      r = -Infinity,
      b = -Infinity
    for (const [x, y] of eraseHint.samples) {
      if (x < l) l = x
      if (y < t) t = y
      if (x > r) r = x
      if (y > b) b = y
    }
    // Pad by eraser radius plus round-cap compensation margin.
    const pad = eraseHint.radius + Math.max(prev.maxRadius, next.maxRadius) * 3
    const hintBox: Bounds = [l - pad, t - pad, r + pad, b + pad]
    const clipped = intersectBounds(prev.bounds, hintBox)
    if (clipped) return clipped
  }
  let dirty: Bounds | undefined
  for (const p of prev.parts) {
    if (!next.parts.some((q) => sameTips(p.tips, q.tips))) {
      dirty = unionBounds(dirty, p.bounds)
    }
  }
  for (const q of next.parts) {
    if (!prev.parts.some((p) => sameTips(p.tips, q.tips))) {
      dirty = unionBounds(dirty, q.bounds)
    }
  }
  return dirty ?? null
}

function combinedPath(stroke: CachedStroke): Path2D {
  if (stroke.combined) return stroke.combined
  const path = new Path2D()
  for (const part of stroke.parts) path.addPath(part.path)
  stroke.combined = path
  return path
}

function drawCachedStroke(ctx: CanvasRenderingContext2D, stroke: CachedStroke, clip?: Bounds) {
  if (!stroke.parts.length || (stroke.color >>> 24) === 0) return
  ctx.fillStyle = stroke.cssColor
  if (stroke.opaque && stroke.parts.length > 1 && clip) {
    for (const part of stroke.parts) {
      if (intersectsBounds(part.bounds, clip)) ctx.fill(part.path)
    }
    return
  }
  ctx.fill(combinedPath(stroke))
}

export function draw(canvas: HTMLCanvasElement, strokes: CachedStroke[]) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  if (!strokes.length) return
  ctx.setTransform(canvas.width, 0, 0, canvas.width, 0, 0)
  for (const stroke of strokes) drawCachedStroke(ctx, stroke)
}

export function repair(canvas: HTMLCanvasElement, strokes: CachedStroke[], dirty: Bounds) {
  repairDetail(canvas, strokes, canvas.width, 0, 0, dirty)
}

export function drawDetail(
  canvas: HTMLCanvasElement,
  strokes: CachedStroke[],
  pagePxWidth: number,
  cropX: number,
  cropY: number,
  viewBounds: Bounds,
) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  if (!strokes.length) return
  ctx.setTransform(pagePxWidth, 0, 0, pagePxWidth, -cropX, -cropY)
  for (const stroke of strokes) {
    if (stroke.bounds && intersectsBounds(stroke.bounds, viewBounds)) {
      drawCachedStroke(ctx, stroke, viewBounds)
    }
  }
}

export function repairDetail(
  canvas: HTMLCanvasElement,
  strokes: CachedStroke[],
  pagePxWidth: number,
  cropX: number,
  cropY: number,
  dirty: Bounds,
) {
  const scale = Math.max(1, pagePxWidth)
  // Snap clip and clearRect to exact integer device pixels in identity space so
  // Skia uses an exact pixel scissor with zero anti-aliased 1px boundary seams.
  const pxL = Math.max(0, Math.floor(dirty[0] * scale - cropX) - 3)
  const pxT = Math.max(0, Math.floor(dirty[1] * scale - cropY) - 3)
  const pxR = Math.min(canvas.width, Math.ceil(dirty[2] * scale - cropX) + 3)
  const pxB = Math.min(canvas.height, Math.ceil(dirty[3] * scale - cropY) + 3)
  if (pxL >= pxR || pxT >= pxB) return
  const ctx = ctx2d(canvas)
  ctx.save()
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.beginPath()
  ctx.rect(pxL, pxT, pxR - pxL, pxB - pxT)
  ctx.clip()
  ctx.clearRect(pxL, pxT, pxR - pxL, pxB - pxT)
  ctx.setTransform(scale, 0, 0, scale, -cropX, -cropY)
  const geoClip: Bounds = [
    (pxL + cropX - 1) / scale,
    (pxT + cropY - 1) / scale,
    (pxR + cropX + 1) / scale,
    (pxB + cropY + 1) / scale,
  ]
  for (const stroke of strokes) {
    if (stroke.bounds && intersectsBounds(stroke.bounds, geoClip)) {
      drawCachedStroke(ctx, stroke, geoClip)
    }
  }
  ctx.restore()
}

export function drawPreview(
  canvas: HTMLCanvasElement,
  samples: Point[],
  width: number,
  color: number,
  pagePxWidth = canvas.width,
  cropX = 0,
  cropY = 0,
) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  if (!samples.length || (color >>> 24) === 0) return
  ctx.setTransform(pagePxWidth, 0, 0, pagePxWidth, -cropX, -cropY)
  const tips: Point[] = samples.map(([u, v, p]) => [u, v, tipRadius(width, p)])
  const path = new Path2D()
  component(path, tips)
  ctx.fillStyle = argbToCss(color)
  ctx.fill(path)
}

export function drawPreviewSegment(
  canvas: HTMLCanvasElement,
  samples: Point[],
  width: number,
  color: number,
  pagePxWidth = canvas.width,
  cropX = 0,
  cropY = 0,
) {
  if (!samples.length || (color >>> 24) === 0) return
  const ctx = ctx2d(canvas)
  ctx.setTransform(pagePxWidth, 0, 0, pagePxWidth, -cropX, -cropY)
  const tips: Point[] = samples.map(([u, v, p]) => [u, v, tipRadius(width, p)])
  const path = new Path2D()
  component(path, tips)
  ctx.fillStyle = argbToCss(color)
  ctx.fill(path)
}

export function drawEraserCursor(
  canvas: HTMLCanvasElement,
  x: number,
  y: number,
  radius: number,
  rectWidth: number,
  pagePxWidth = canvas.width,
  cropX = 0,
  cropY = 0,
) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  ctx.setTransform(pagePxWidth, 0, 0, pagePxWidth, -cropX, -cropY)
  ctx.beginPath()
  ctx.strokeStyle = '#107b73'
  ctx.lineWidth = 1.5 / Math.max(1, rectWidth)
  ctx.arc(x, y, radius, 0, 2 * Math.PI)
  ctx.stroke()
}

export function clearCanvas(canvas: HTMLCanvasElement) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
}
