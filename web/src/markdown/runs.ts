import type { Paragraph } from '../types'

type Span = Paragraph['spans'][number]
// Merge the core's derived markup with existing rich text, without changing source offsets.
export function runs(block: Paragraph): Span[] {
  const { marks, cells } = block.style
  if (!marks && !cells) return block.spans
  const events: [number, string, string | boolean | undefined][] = []
  const edges = new Set([0, block.text.length])
  for (const [start, end, key, value] of marks ?? []) {
    events.push([start, key, value], [end, key, undefined])
    edges.add(start).add(end)
  }
  for (const s of block.spans) edges.add(s.start).add(s.end)
  for (const [a, z] of cells ?? []) edges.add(a).add(z)
  // Outer markup may be recognized after its children. At a shared boundary
  // close the previous range before opening the next range of the same kind.
  events.sort((a, b) => a[0] - b[0] || Number(b[2] === undefined) - Number(a[2] === undefined))
  const active: Span['attrs'] = {},
    result: Span[] = []
  let start = 0,
    i = 0,
    j = 0
  for (const end of [...edges].sort((a, b) => a - b)) {
    if (!end) continue
    while (i < events.length && events[i][0] === start) {
      const [, key, value] = events[i++]
      if (value === undefined) delete active[key]
      else active[key] = value
    }
    while (j < block.spans.length && block.spans[j].end <= start) j++
    const s = block.spans[j]
    result.push({ start, end, attrs: { ...(s && s.start <= start ? s.attrs : {}), ...active } })
    start = end
  }
  return result
}

export function rowCells(block: Paragraph) {
  const parts = runs(block)
  let index = 0
  return block.style.cells!.map(([a, z]) => {
    const content: Span[] = []
    while (index < parts.length && parts[index].start < z) {
      const part = parts[index++]
      if (part.start >= a && !part.attrs.hidden) content.push(part)
    }
    return content
  })
}
