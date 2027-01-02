import type { Ink, Point } from './types'

export function pressureOf(e: PointerEvent): number {
  if (e.pointerType !== 'pen') return 0.5
  return Number.isFinite(e.pressure) ? Math.min(1, Math.max(0, e.pressure)) : 0.5
}

// Matches shared-core::Pen::default().thinning() and Android Freehand.
export const DEFAULT_THINNING = 5 / 9

export type Bounds = [number, number, number, number]

export type PageSpace = {
  height: number
  rotation: number
  displayWidth: number
  displayHeight: number
  originX: number
  originY: number
}

// Width-based intrinsic coordinates with clockwise extraRotation (0/90/180/270),
// matching docs/data_model.md and Android Document.kt PageSpace verbatim.
export function pageSpace(height: number, rotation = 0): PageSpace {
  const deg = ((rotation % 360) + 360) % 360
  return {
    height,
    rotation: deg,
    displayWidth: deg % 180 === 0 ? 1 : height,
    displayHeight: deg % 180 === 0 ? height : 1,
    originX: deg === 90 ? height : deg === 180 ? 1 : 0,
    originY: deg === 180 ? height : deg === 270 ? 1 : 0,
  }
}

export function toIntrinsic(space: PageSpace, i: number, j: number): [number, number] {
  switch (space.rotation) {
    case 90:
      return [j, space.height - i]
    case 180:
      return [1 - i, space.height - j]
    case 270:
      return [1 - j, i]
    default:
      return [i, j]
  }
}

export function toDisplay(space: PageSpace, u: number, v: number): [number, number] {
  switch (space.rotation) {
    case 90:
      return [space.height - v, u]
    case 180:
      return [1 - u, space.height - v]
    case 270:
      return [v, 1 - u]
    default:
      return [u, v]
  }
}

export function displayRectToIntrinsic(
  space: PageSpace,
  dl: number,
  dt: number,
  dr: number,
  db: number,
): Bounds {
  const [u1, v1] = toIntrinsic(space, dl, dt)
  const [u2, v2] = toIntrinsic(space, dr, db)
  return [Math.min(u1, u2), Math.min(v1, v2), Math.max(u1, u2), Math.max(v1, v2)]
}

export function intrinsicBoundsToDisplay(space: PageSpace, b: Bounds): Bounds {
  const [x1, y1] = toDisplay(space, b[0], b[1])
  const [x2, y2] = toDisplay(space, b[2], b[3])
  return [Math.min(x1, x2), Math.min(y1, y2), Math.max(x1, x2), Math.max(y1, y2)]
}

function enterPage(
  ctx: CanvasRenderingContext2D,
  space: PageSpace,
  dispPxWidth: number,
  cropX = 0,
  cropY = 0,
) {
  const units = Math.max(1, dispPxWidth) / space.displayWidth
  ctx.setTransform(1, 0, 0, 1, -cropX, -cropY)
  ctx.translate(space.originX * units, space.originY * units)
  if (space.rotation) ctx.rotate((space.rotation * Math.PI) / 180)
  ctx.scale(units, units)
}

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
  multiply: boolean
  parts: CachedPart[]
  bounds: Bounds | null
  maxRadius: number
  combined: Path2D | null
}

function ctx2d(canvas: HTMLCanvasElement): CanvasRenderingContext2D {
  return canvas.getContext('2d', { willReadFrequently: true })!
}

export function tipRadius(width: number, pressure: number, thinning: number): number {
  const clamped = Math.min(1, Math.max(0.00001, width))
  const gain = Math.min(2, Math.max(0.08, 1 + thinning * (2 * pressure - 1)))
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

function sameTips(a: Point[], b: Point[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i][0] !== b[i][0] || a[i][1] !== b[i][1] || a[i][2] !== b[i][2]) return false
  }
  return true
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
    multiply: ink.multiply,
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
  // buildStroke retains identical parts by reference, including during cancellation.
  const before = new Set(prev.parts)
  const after = new Set(next.parts)
  for (const part of before) if (!after.has(part)) dirty = unionBounds(dirty, part.bounds)
  for (const part of after) if (!before.has(part)) dirty = unionBounds(dirty, part.bounds)
  return dirty ?? null
}

function combinedPath(stroke: CachedStroke): Path2D {
  if (stroke.combined) return stroke.combined
  const path = new Path2D()
  for (const part of stroke.parts) path.addPath(part.path)
  stroke.combined = path
  return path
}

function fillStroke(ctx: CanvasRenderingContext2D, path: Path2D, multiply: boolean) {
  if (multiply) ctx.globalCompositeOperation = 'multiply'
  ctx.fill(path)
  if (multiply) ctx.globalCompositeOperation = 'source-over'
}

/** Hidden parts per stroke id: `null` hides the whole stroke; `Set<number>` hides only those `parts` indices. */
export type HiddenParts = Map<string, Set<number> | null>

function drawCachedStroke(
  ctx: CanvasRenderingContext2D,
  stroke: CachedStroke,
  clip?: Bounds,
  partFilter?: (index: number) => boolean,
) {
  if (!stroke.parts.length || (stroke.color >>> 24) === 0) return
  ctx.fillStyle = stroke.cssColor
  if (partFilter) {
    const path = new Path2D()
    let any = false
    for (let i = 0; i < stroke.parts.length; i++) {
      if (!partFilter(i)) continue
      const part = stroke.parts[i]
      if (clip && !intersectsBounds(part.bounds, clip)) continue
      path.addPath(part.path)
      any = true
    }
    if (any) fillStroke(ctx, path, stroke.multiply)
    return
  }
  if (!stroke.multiply && (stroke.color >>> 24) === 255 && stroke.parts.length > 1 && clip) {
    for (const part of stroke.parts) {
      if (intersectsBounds(part.bounds, clip)) ctx.fill(part.path)
    }
    return
  }
  // One nonzero fill for the entire object, including overlapping surviving parts.
  fillStroke(ctx, combinedPath(stroke), stroke.multiply)
}

// Multiply needs the actual PDF pixels below the ink. Rebuild the same backdrop
// inside the device-pixel clip when repairing an erased region.
function resetLayer(canvas: HTMLCanvasElement, backdrop?: HTMLCanvasElement) {
  clearCanvas(canvas)
  if (backdrop?.width && backdrop.height) {
    ctx2d(canvas).drawImage(backdrop, 0, 0, canvas.width, canvas.height)
  }
}

export function clampTranslation(
  bounds: Bounds,
  pageHeight: number,
  dx: number,
  dy: number,
): [number, number] {
  const [minX, minY, maxX, maxY] = bounds
  const loX = Math.min(-minX, 1 - maxX)
  const hiX = Math.max(-minX, 1 - maxX)
  const loY = Math.min(-minY, pageHeight - maxY)
  const hiY = Math.max(-minY, pageHeight - maxY)
  return [Math.min(hiX, Math.max(loX, dx)), Math.min(hiY, Math.max(loY, dy))]
}

export function draw(
  canvas: HTMLCanvasElement,
  strokes: CachedStroke[],
  space: PageSpace,
  backdrop?: HTMLCanvasElement,
  hidden?: HiddenParts,
) {
  const ctx = ctx2d(canvas)
  resetLayer(canvas, backdrop)
  if (!strokes.length) return
  enterPage(ctx, space, canvas.width, 0, 0)
  for (const stroke of strokes) {
    const skip = hidden?.get(stroke.id)
    if (skip === null) continue
    drawCachedStroke(ctx, stroke, undefined, skip ? (i) => !skip.has(i) : undefined)
  }
}

export function appendStroke(canvas: HTMLCanvasElement, stroke: CachedStroke, space: PageSpace) {
  const ctx = ctx2d(canvas)
  enterPage(ctx, space, canvas.width)
  drawCachedStroke(ctx, stroke)
}

export function repair(
  canvas: HTMLCanvasElement,
  strokes: CachedStroke[],
  space: PageSpace,
  dirty: Bounds,
  backdrop?: HTMLCanvasElement,
) {
  repairDetail(canvas, strokes, space, canvas.width, 0, 0, dirty, backdrop)
}

export function drawDetail(
  canvas: HTMLCanvasElement,
  strokes: CachedStroke[],
  space: PageSpace,
  pagePxWidth: number,
  cropX: number,
  cropY: number,
  viewBounds: Bounds,
  backdrop?: HTMLCanvasElement,
  hidden?: HiddenParts,
) {
  const ctx = ctx2d(canvas)
  resetLayer(canvas, backdrop)
  if (!strokes.length) return
  enterPage(ctx, space, pagePxWidth, cropX, cropY)
  for (const stroke of strokes) {
    const skip = hidden?.get(stroke.id)
    if (skip !== null && stroke.bounds && intersectsBounds(stroke.bounds, viewBounds)) {
      drawCachedStroke(ctx, stroke, viewBounds, skip ? (i) => !skip.has(i) : undefined)
    }
  }
}

export function drawLassoPath(
  canvas: HTMLCanvasElement,
  points: [number, number][],
  space: PageSpace,
  pagePxWidth: number,
  cropX = 0,
  cropY = 0,
) {
  clearCanvas(canvas)
  if (points.length < 2) return
  const ctx = ctx2d(canvas)
  const units = Math.max(1, pagePxWidth) / space.displayWidth
  const dpr = globalThis.devicePixelRatio || 1
  ctx.save()
  enterPage(ctx, space, pagePxWidth, cropX, cropY)
  ctx.beginPath()
  ctx.moveTo(points[0][0], points[0][1])
  for (let i = 1; i < points.length; i++) ctx.lineTo(points[i][0], points[i][1])
  ctx.closePath()
  ctx.fillStyle = 'rgba(26, 127, 100, 0.08)'
  ctx.fill()
  ctx.strokeStyle = '#1a7f64'
  ctx.lineWidth = (1.75 * dpr) / units
  ctx.setLineDash([(6 * dpr) / units, (4 * dpr) / units])
  ctx.stroke()
  ctx.restore()
}

export function drawLassoMovePreview(
  canvas: HTMLCanvasElement,
  strokes: CachedStroke[],
  selected: HiddenParts,
  bounds: Bounds,
  dx: number,
  dy: number,
  space: PageSpace,
  pagePxWidth: number,
  cropX = 0,
  cropY = 0,
) {
  clearCanvas(canvas)
  const ctx = ctx2d(canvas)
  const units = Math.max(1, pagePxWidth) / space.displayWidth
  const dpr = globalThis.devicePixelRatio || 1
  ctx.save()
  enterPage(ctx, space, pagePxWidth, cropX, cropY)
  ctx.translate(dx, dy)
  for (const stroke of strokes) {
    if (!selected.has(stroke.id)) continue
    const only = selected.get(stroke.id)
    drawCachedStroke(ctx, stroke, undefined, only ? (i) => only.has(i) : undefined)
  }
  const [l, t, r, b] = bounds
  ctx.strokeStyle = '#1a7f64'
  ctx.lineWidth = (1.75 * dpr) / units
  ctx.setLineDash([(6 * dpr) / units, (4 * dpr) / units])
  ctx.strokeRect(l, t, Math.max(0, r - l), Math.max(0, b - t))
  ctx.restore()
}

export function repairDetail(
  canvas: HTMLCanvasElement,
  strokes: CachedStroke[],
  space: PageSpace,
  pagePxWidth: number,
  cropX: number,
  cropY: number,
  dirty: Bounds,
  backdrop?: HTMLCanvasElement,
) {
  const units = Math.max(1, pagePxWidth) / space.displayWidth
  const dispDirty = intrinsicBoundsToDisplay(space, dirty)
  // Snap clip and clearRect to exact integer device pixels in identity space so
  // Skia uses an exact pixel scissor with zero anti-aliased 1px boundary seams.
  const pxL = Math.max(0, Math.floor(dispDirty[0] * units - cropX) - 3)
  const pxT = Math.max(0, Math.floor(dispDirty[1] * units - cropY) - 3)
  const pxR = Math.min(canvas.width, Math.ceil(dispDirty[2] * units - cropX) + 3)
  const pxB = Math.min(canvas.height, Math.ceil(dispDirty[3] * units - cropY) + 3)
  if (pxL >= pxR || pxT >= pxB) return
  const ctx = ctx2d(canvas)
  ctx.save()
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.beginPath()
  ctx.rect(pxL, pxT, pxR - pxL, pxB - pxT)
  ctx.clip()
  resetLayer(canvas, backdrop)
  enterPage(ctx, space, pagePxWidth, cropX, cropY)
  const geoClip = displayRectToIntrinsic(
    space,
    (pxL + cropX - 1) / units,
    (pxT + cropY - 1) / units,
    (pxR + cropX + 1) / units,
    (pxB + cropY + 1) / units,
  )
  for (const stroke of strokes) {
    if (stroke.bounds && intersectsBounds(stroke.bounds, geoClip)) {
      drawCachedStroke(ctx, stroke, geoClip)
    }
  }
  ctx.restore()
}

export function drawPreviewSegment(
  canvas: HTMLCanvasElement,
  samples: Point[],
  width: number,
  color: number,
  space: PageSpace,
  thinning: number,
  multiply: boolean,
  pagePxWidth = canvas.width,
  cropX = 0,
  cropY = 0,
) {
  if (!samples.length || (color >>> 24) === 0) return
  const ctx = ctx2d(canvas)
  enterPage(ctx, space, pagePxWidth, cropX, cropY)
  const tips: Point[] = samples.map(([u, v, p]) => [u, v, tipRadius(width, p, thinning)])
  const path = new Path2D()
  component(path, tips)
  ctx.fillStyle = argbToCss(color)
  fillStroke(ctx, path, multiply)
}

export function drawEraserCursor(
  canvas: HTMLCanvasElement,
  x: number,
  y: number,
  radius: number,
  rectWidth: number,
  space: PageSpace,
  pagePxWidth = canvas.width,
  cropX = 0,
  cropY = 0,
) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
  enterPage(ctx, space, pagePxWidth, cropX, cropY)
  ctx.beginPath()
  ctx.strokeStyle = '#107b73'
  ctx.lineWidth = (1.5 / Math.max(1, rectWidth)) * space.displayWidth
  ctx.arc(x, y, radius, 0, 2 * Math.PI)
  ctx.stroke()
}

export function clearCanvas(canvas: HTMLCanvasElement) {
  const ctx = ctx2d(canvas)
  ctx.setTransform(1, 0, 0, 1, 0, 0)
  ctx.clearRect(0, 0, canvas.width, canvas.height)
}
