import type { Paragraph, Intent } from '../types'

// Only for a prefix typed since the last projection and the paragraph menu.
// Saved paragraphs carry their canonical delimiters and next marker from Rust.
export function pendingPrefix(line: string) {
  if (/^(?:-(?:[ \t]*-){2,}|\*(?:[ \t]*\*){2,})[ \t]*$/.test(line)) return ''
  return line.match(/^(?:#{1,6} |> |(?:  |\t){0,64}(?:\* |\d+\. |- (?:\[[x ]\] )?))/)?.[0] ?? ''
}
export type Selection = { anchor: number; head: number }
export type Draft = {
  text: string
  selection: Selection
  positions: number[]
  source: boolean
  submitted?: string
}
export type Segment = {
  block: Paragraph
  start: number
  end: number
  syntax: [number, number][]
}
export type Document = { text: string; parts: Segment[] }
export const atomic = (b: Paragraph) => b.kind === 'imageBlock' || b.kind === 'inkBlock'

// Only positions known to the replica are objects. Pasted U+FFFC stays ordinary text.
export function project(blocks: Paragraph[]): Document {
  let text = ''
  const parts = blocks.map((block, i) => {
    if (i) text += '\n'
    const start = text.length,
      syntax: [number, number][] = []
    if (atomic(block)) text += '\ufffc'
    else {
      let cursor = 0
      for (const [at, token] of block.delimiters ?? []) {
        text += block.text.slice(cursor, at)
        syntax.push([text.length, text.length + token.length])
        text += token
        cursor = at
      }
      text += block.text.slice(cursor)
    }
    return { block, start, end: text.length, syntax }
  })
  return { text, parts }
}
// Offsets remain valid after an unrelated page edit only if the same blocks
// still occupy the same ranges of the chapter source.
export function sameSource(a: Document, b: Document) {
  return (
    a === b ||
    (a.text === b.text &&
      a.parts.length === b.parts.length &&
      a.parts.every(({ block, start }, i) => {
        const other = b.parts[i]
        return (
          other.block.id === block.id && other.block.kind === block.kind && other.start === start
        )
      }))
  )
}
export function locate(doc: Document, at: number) {
  const block = doc.parts.findIndex((p) => at <= p.end)
  if (block < 0 || at < 0) throw Error('选区已变化')
  return { block, offset: at - doc.parts[block].start }
}
export function visibleOffset(part: Segment, at: number) {
  return (
    at - part.start - part.syntax.reduce((n, [a, b]) => n + Math.max(0, Math.min(b, at) - a), 0)
  )
}
export function sourceOffset(part: Segment, at: number, right: boolean) {
  let pos = part.start + at
  for (const [a, b] of part.syntax) if (a < pos || (right && a === pos)) pos += b - a
  return pos
}

// Diff on Unicode grapheme boundaries, including combining accents and ZWJ emoji.
const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' })
export function difference(old: string, next: string) {
  let start = 0,
    tail = 0
  while (start < old.length && old[start] === next[start]) start++
  while (
    tail < Math.min(old.length, next.length) - start &&
    old[old.length - 1 - tail] === next[next.length - 1 - tail]
  )
    tail++
  const s = segmenter.segment(old)
  start = s.containing(start)?.index ?? start
  const end = s.containing(old.length - tail)
  if (end && end.index < old.length - tail) tail = old.length - end.index - end.segment.length
  return { start, tail }
}
export function splice(
  doc: Document,
  next: string,
  positions: number[],
): Extract<Intent, { op: 'replace' }> {
  // Two bursts on opposite sides of an embed must never replace the embed.
  let old = doc.text,
    index = 0
  for (const p of doc.parts) {
    if (!atomic(p.block)) continue
    const at = positions[index++]
    if (old.slice(0, p.start) !== next.slice(0, at)) {
      if (p.start === 0) {
        const point = { block: 0, offset: 0 }
        return { op: 'replace', from: point, to: point, text: next.slice(0, at) }
      }
      old = old.slice(0, p.start - 1)
      next = next.slice(0, at - 1)
      break
    }
  }
  const { start, tail } = difference(old, next)
  const from = locate(doc, start),
    to = locate(doc, old.length - tail)
  const text = next.slice(start, next.length - tail)
  // A shared opening delimiter can push a whole-line insertion into the next block.
  // Shift it back only when the original block still starts on its own line.
  const part = doc.parts[from.block]
  if (
    start + tail === old.length &&
    from.offset > 0 &&
    start < part.end &&
    (part.block.kind === 'codeBlock' || part.block.kind === 'mathBlock') &&
    next.endsWith('\n' + old.slice(part.start, start), next.length - tail)
  ) {
    const point = { block: from.block, offset: 0 }
    return {
      op: 'replace',
      from: point,
      to: point,
      text: next.slice(part.start, part.start + text.length),
    }
  }
  if (start === old.length && atomic(part.block) && text.startsWith('\n'))
    return { op: 'replace', from, to, text }
  if (
    atomic(part.block) ||
    atomic(doc.parts[to.block].block) ||
    (text.includes('\ufffc') &&
      doc.parts.slice(from.block, to.block + 1).some((p) => atomic(p.block)))
  )
    throw Error('请用块上的移动或移除按钮操作图片和手写块')
  return { op: 'replace', from, to, text }
}
