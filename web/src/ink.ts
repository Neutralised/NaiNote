import type { Point, Sheet } from './types'
// All coordinates and tip radii, including interpolated cut ends, come from Rust.
// The two outer tangents and round caps fill the convex hull of adjacent tips.
function component(path: Path2D, tips: Point[]) {
  for (let i = 0; i < tips.length; i++) {
    const [x, y, r] = tips[i]
    path.moveTo(x + r, y)
    path.arc(x, y, r, 0, 2 * Math.PI)
    if (!i) continue
    const [a, b, s] = tips[i - 1],
      dx = x - a,
      dy = y - b,
      d = Math.hypot(dx, dy)
    if (d <= Math.abs(s - r)) continue
    const theta = Math.atan2(dy, dx),
      angle = Math.acos((s - r) / d)
    const u = Math.cos(theta - angle),
      v = Math.sin(theta - angle),
      w = Math.cos(theta + angle),
      z = Math.sin(theta + angle)
    path.moveTo(a + s * u, b + s * v)
    path.lineTo(x + r * u, y + r * v)
    path.lineTo(x + r * w, y + r * z)
    path.lineTo(a + s * w, b + s * z)
    path.closePath()
  }
}
export function draw(canvas: HTMLCanvasElement, page: Sheet) {
  const ctx = canvas.getContext('2d')!
  ctx.setTransform(canvas.width, 0, 0, canvas.width, 0, 0)
  ctx.clearRect(0, 0, 1, canvas.height / canvas.width)
  for (const stroke of page.ink) {
    const path = new Path2D()
    for (const tips of stroke.paths) component(path, tips)
    const argb = stroke.color.toString(16).padStart(8, '0')
    ctx.fillStyle = '#' + argb.slice(2) + argb.slice(0, 2)
    ctx.fill(path)
  }
}
