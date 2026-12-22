import type { Ink, Point } from './types'

// Matches shared-core::Pen::default().thinning() and Android Freehand.
const THINNING = 5 / 9

export type Bounds = [number, number, number, number]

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

function intersectsDisk(clip: Bounds, x: number, y: number, r: number): boolean {
  return x + r >= clip[0] && x - r <= clip[2] && y + r >= clip[1] && y - r <= clip[3]
}

export function intersectsBounds(a: Bounds, b: Bounds): boolean {
  return a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

export function pathsBounds(paths: Point[][], out?: Bounds): Bounds | null {
  let l = out ? out[0] : Infinity
  let t = out ? out[1] : Infinity
  let r = out ? out[2] : -Infinity
  let b = out ? out[3] : -Infinity
  let found = !!out
  for (const tips of paths) {
    for (const [x, y, rad] of tips) {
      if (x - rad < l) l = x - rad
      if (y - rad < t) t = y - rad
      if (x + rad > r) r = x + rad
      if (y + rad > b) b = y + rad
      found = true
    }
  }
  if (!found || !Number.isFinite(l)) return null
  if (out) {
    out[0] = l
    out[1] = t
    out[2] = r
    out[3] = b
    return out
  }
  return [l, t, r, b]
}

// The sweep of linearly interpolated disks is the convex hull of the endpoint disks.
// Resolves both outer tangent normals algebraically without trigonometric calls.
function component(path: Path2D, tips: Point[], clip?: Bounds) {
  if (!tips.length) return
  const [x0, y0, r0Init] = tips[0]
  if (!clip || intersectsDisk(clip, x0, y0, r0Init)) {
    addDisk(path, x0, y0, r0Init)
  }
  for (let i = 1; i < tips.length; i++) {
    const [ax, ay, r0] = tips[i - 1]
    const [bx, by, r1] = tips[i]
    if (
      clip &&
      ((ax + r0 < clip[0] && bx + r1 < clip[0]) ||
        (ax - r0 > clip[2] && bx - r1 > clip[2]) ||
        (ay + r0 < clip[1] && by + r1 < clip[1]) ||
        (ay - r0 > clip[3] && by - r1 > clip[3]))
    ) {
      continue
    }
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

function ctx2d(canvas: HTMLCanvasElement): CanvasRenderingContext2D {
  return canvas.getContext('2d', { willReadFrequently: true })!
}

function drawStroke(ctx: CanvasRenderingContext2D, stroke: Ink, clip?: Bounds) {
  if (!stroke.paths.length || (stroke.color >>> 24) === 0) return
  const path = new Path2D()
  for (const tips of stroke.paths) component(path, tips, clip)
  ctx.fillStyle = argbToCss(stroke.color)
  ctx.fill(path)
}

export function draw(canvas: HTMLCanvasElement, strokes: Ink[]) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  if (!strokes.length) return
  ctx.setTransform(canvas.width, 0, 0, canvas.width, 0, 0)
  for (const stroke of strokes) drawStroke(ctx, stroke)
}

export function repair(canvas: HTMLCanvasElement, strokes: Ink[], dirty: Bounds) {
  const ctx = ctx2d(canvas)
  const pixel = 1 / Math.max(1, canvas.width)
  const pad = 3 * pixel
  const l = Math.max(0, dirty[0] - pad)
  const t = Math.max(0, dirty[1] - pad)
  const r = Math.min(1, dirty[2] + pad)
  const b = Math.min(canvas.height / Math.max(1, canvas.width), dirty[3] + pad)
  if (l >= r || t >= b) return
  ctx.save()
  ctx.setTransform(canvas.width, 0, 0, canvas.width, 0, 0)
  ctx.beginPath()
  ctx.rect(l, t, r - l, b - t)
  ctx.clip()
  ctx.clearRect(l, t, r - l, b - t)
  const geoClip: Bounds = [l - pixel, t - pixel, r + pixel, b + pixel]
  for (const stroke of strokes) {
    const bounds = pathsBounds(stroke.paths)
    if (bounds && intersectsBounds(bounds, geoClip)) {
      drawStroke(ctx, stroke, geoClip)
    }
  }
  ctx.restore()
}

export function drawPreview(
  canvas: HTMLCanvasElement,
  samples: Point[],
  width: number,
  color: number,
) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  if (!samples.length || (color >>> 24) === 0) return
  ctx.setTransform(canvas.width, 0, 0, canvas.width, 0, 0)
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
) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  ctx.setTransform(canvas.width, 0, 0, canvas.width, 0, 0)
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
