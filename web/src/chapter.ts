import { runs, rowCells } from './markdown/runs'
import { externalLink } from './links'
import PDFDocument from 'pdfkit'
import svgToPdf from '@pdfmake/svg-to-pdfkit'
import { codeStyle as code, highlightCode } from './markdown/code'
import { typeset } from './math'
import type { Paragraph } from './types'

// Match the pixel rounding of the published canvas when placing vector ink and images.
export function inkSize(height: number) {
  const width = Math.min(1200, Math.floor(4096 / height))
  return { width, height: Math.round(width * height) }
}

export function imageSize(width: number, height: number) {
  const scale = Math.min(1, 1800 / Math.max(width, height))
  return {
    width: Math.max(1, Math.round(width * scale)),
    height: Math.max(1, Math.round(height * scale)),
  }
}

type LayoutOptions = {
  size?: [number, number]
  reflow?: boolean
  collectNavigation?: boolean
  targets?: ReadonlySet<string>
  picture: (
    block: Paragraph,
  ) => Promise<{ canvas: OffscreenCanvas; jpeg: boolean } | { width: number; height: number }>
  math?: (doc: PDFKit.PDFDocument, svg: string, x: number, y: number, scale: number) => boolean
  finalize?: () => void
}

type Attributes = Paragraph['spans'][number]['attrs']
type Box = {
  width: number
  above: number
  below: number
  paint: (x: number, baseline: number) => void
}

// All dimensions are PDF points. Buffer at most one page of code or a single line of prose.
export async function layout(
  blocks: Paragraph[],
  font: ArrayBuffer,
  mono: ArrayBuffer | undefined,
  emoji: ArrayBuffer | undefined,
  options: LayoutOptions,
) {
  const page = options.size ?? [595, 842]
  const margin = options.reflow ? Math.min(48, page[0] / 8, page[1] / 8) : 48,
    width = page[0] - 2 * margin,
    bottom = page[1] - margin
  const anchors: [number, number, number][] = [],
    pictures: [number, number, number, number, number, number][] = []
  const headings: string[] = []
  const links: [number, string, number, number, number, number][] = []
  let index = 0
  function anchor() {
    if (options.collectNavigation) anchors[index] ??= [count - 1, margin + indent, y]
  }
  const doc = new PDFDocument({ size: page, margin: 0, font: '' })
  doc.registerFont('body', new Uint8Array(font)).font('body')
  if (mono) doc.registerFont('mono', new Uint8Array(mono))
  if (emoji) doc.registerFont('emoji', new Uint8Array(emoji))
  const segmenter = emoji && new Intl.Segmenter(undefined, { granularity: 'grapheme' })
  let mixed = false
  function fontFor(cluster: string, code = false) {
    if (mixed && (/^(?![\x00-\x7f])\p{Emoji}/u.test(cluster) || cluster.includes('\u20e3')))
      return 'emoji'
    return code && cluster.charCodeAt(0) < 128 ? 'mono' : 'body'
  }
  function* clusters(value: string) {
    if (!mixed || !segmenter) {
      yield* value
      return
    }
    for (const item of segmenter.segment(value)) yield item.segment
  }
  function* words(value: string) {
    if (!mixed) {
      for (const [token] of value.matchAll(/\n|\w{1,128}|[^\n\w]/gu)) yield token
      return
    }
    let word = ''
    for (const char of clusters(value)) {
      if (/^\w$/.test(char) && word.length < 128) {
        word += char
        continue
      }
      if (word) yield word
      word = ''
      yield char
    }
    if (word) yield word
  }
  const chunks: Uint8Array<ArrayBuffer>[] = []
  doc.on('data', (chunk) => chunks.push(chunk))
  let count = 1
  doc.on('pageAdded', () => count++)
  let y = margin,
    indent = 0,
    size = 12,
    used = 0,
    line: Box[] = [],
    warnings = 0
  function reserve(height: number) {
    if (y + height > bottom) {
      doc.addPage()
      y = margin
    }
    anchor()
  }
  type CellLine = { boxes: Box[]; above: number; height: number; used: number }
  let cell: CellLine[] | undefined
  let measure = width
  function flush(center = false) {
    if (!line.length) return
    const above = Math.max(size, ...line.map((b) => b.above)),
      below = Math.max(size * 0.3, ...line.map((b) => b.below))
    if (cell) {
      cell.push({ boxes: line, above, height: above + below + size * 0.42, used })
      used = 0
      line = []
      return
    }
    reserve(above + below)
    let x = margin + indent + (center ? (width - indent - used) / 2 : 0)
    for (const box of line) {
      box.paint(x, y + above)
      x += box.width
    }
    y += above + below + size * 0.42
    line = []
    used = 0
  }
  function place(box: Box) {
    if (used + box.width > measure - indent) flush()
    line.push(box)
    used += box.width
  }
  function linkFor(attrs: Attributes) {
    // The export position table carries original targets. Only the client
    // PDF preview uses the reader's launch policy.
    const target = typeof attrs.link === 'string' ? attrs.link : undefined
    const internal = target?.startsWith('#') ? target : undefined
    const link = options.targets ? (internal ? undefined : target) : externalLink(target)
    const destination = link ?? (internal && options.targets?.has(internal) ? internal : undefined)
    const linked = !!(destination || (!options.targets && (internal || attrs.relative)))
    return { linked, destination }
  }
  function linkArea(target: string | undefined, x: number, y: number, w: number, h: number) {
    if (!target) return
    if (options.targets) links.push([count - 1, target, x, y, w, h])
    else doc.link(x, y, w, h, target)
  }
  function text(value: string, attrs: Attributes = {}) {
    const script = attrs.sup || attrs.sub
    const em = script ? size * 0.75 : size
    doc.font('body').fontSize(em)
    const { linked, destination } = linkFor(attrs)
    let face = 'body'
    let run = '',
      length = 0
    function commit() {
      if (!run) return
      const token = run,
        font = face,
        advance = length
      place({
        width: advance,
        above: size,
        below: size * 0.3,
        paint(x, baseline) {
          if (script) baseline += attrs.sup ? -size * 0.38 : size * 0.2
          linkArea(destination, x, baseline - em, advance, em * 1.3)
          const color = linked ? '#007060' : '#26312f'
          if (attrs.highlight || attrs.code)
            doc
              .rect(x, baseline - size, advance, size * 1.3)
              .fill(attrs.code ? '#eef3f3' : '#fff0ab')
          doc
            .font(font)
            .fontSize(em)
            .fillColor(color)
            .strokeColor(color)
            .lineWidth(0.36)
            .text(token, x, baseline, {
              lineBreak: false,
              baseline: 'alphabetic',
              oblique: !!attrs.italic,
              fill: true,
              stroke: !!attrs.bold || heading,
              underline: linked || !!attrs.underline,
              strike: !!attrs.strikethrough,
            })
        },
      })
      run = ''
      length = 0
    }
    function append(token: string) {
      const next = fontFor(token)
      if (face !== next) commit()
      face = next
      const advance = (mixed ? doc.font(face) : doc).widthOfString(token)
      if (advance > measure - indent && /^\w{2,}$/.test(token)) {
        for (const c of token) append(c)
        return
      }
      if (used + length + advance > measure - indent) {
        commit()
        flush()
      }
      run += token
      length += advance
    }
    for (const token of words(value)) {
      if (token === '\n') {
        commit()
        if (!line.length) y += size * 1.72
        flush()
      } else append(token)
    }
    commit()
  }
  function codeBlock(value: string, language: string) {
    const pt = 0.75,
      inset = (code.insetX + 1) * pt,
      pad = (code.insetY + 1) * pt
    const step = code.leading * pt,
      label = (code.gap + code.labelHeight) * pt
    const left = margin + indent,
      w = width - indent,
      limit = w - inset * 2
    const cell = doc
      .font('mono')
      .fontSize(code.size * pt)
      .widthOfString(' ')
    type Run = { x: number; text: string; font: string; color: string }
    let rows: Run[][] = [[]],
      x = 0
    y += 3
    // Keep the language tag with the last row. Page breaks never bisect text.
    reserve(2 * pad + step + label)
    function paint(last: boolean) {
      const height = 2 * pad + rows.length * step
      doc
        .lineWidth(pt)
        .roundedRect(left, y, w, height, code.radius * pt)
        .fillAndStroke(code.background, code.border)
      doc.fontSize(code.size * pt)
      for (const [i, row] of rows.entries()) {
        for (const run of row) {
          doc
            .font(run.font)
            .fillColor(run.color)
            .text(run.text, left + inset + run.x, y + pad + (i + 0.73) * step, {
              lineBreak: false,
              baseline: 'alphabetic',
            })
        }
      }
      y += height
      if (last) {
        const tag = language || '纯文本',
          tw = code.labelWidth * pt,
          th = code.labelHeight * pt
        const tx = left + w - tw
        y += code.gap * pt
        doc.roundedRect(tx, y + pt, tw, th, 3).fill('#ced4d5')
        doc.roundedRect(tx, y, tw, th, 3).fillAndStroke(code.background, code.labelBorder)
        doc
          .font(/[^ -~]/.test(tag) ? 'body' : 'mono')
          .fontSize(code.labelSize * pt)
          .fillColor(code.label)
        doc.text(tag, tx + 6, y + th * 0.67, {
          baseline: 'alphabetic',
          width: tw - 12,
          height: th,
          align: 'center',
          ellipsis: true,
        })
        y += th
      }
    }
    function newline() {
      if (y + pad * 2 + (rows.length + 1) * step + label > bottom) {
        paint(false)
        doc.addPage()
        y = margin
        rows = []
      }
      rows.push([])
      x = 0
    }
    function append(part: string, color: string) {
      for (const char of clusters(part)) {
        if (char === '\n') {
          newline()
          continue
        }
        if (char === '\t') {
          gap = true
          x = (Math.floor(x / (code.tabs * cell) + 1e-6) + 1) * code.tabs * cell
          continue
        }
        const font = fontFor(char, true)
        const advance = font === 'mono' ? cell : doc.font(font).widthOfString(char)
        if (x + advance > limit) newline()
        const row = rows[rows.length - 1]
        const prev = row.at(-1)
        if (prev && prev.font === font && prev.color === color && !gap) prev.text += char
        else row.push({ x, text: char, font, color })
        gap = false
        x += advance
      }
    }
    let cursor = 0,
      gap = false
    highlightCode(value, language, (from, to, cls) => {
      append(value.slice(cursor, from), code.foreground)
      append(value.slice(from, to), code[cls])
      cursor = to
    })
    append(value.slice(cursor), code.foreground)
    paint(true)
    doc.font('body')
  }
  function equation(tex: string, display: boolean, attrs: Attributes = {}) {
    if (display) flush()
    const box = prepareEquation(tex, display, linkFor(attrs).destination)
    if (box) place(box)
    else {
      warnings++
      text(tex, { ...attrs, code: true })
    }
    if (display) flush(true)
  }
  function prepareEquation(tex: string, display: boolean, target?: string): Box | undefined {
    try {
      const { svg, top, w, h } = typeset(tex, display)
      const scale = Math.min(
        (size * (display ? 1.25 : 1)) / 1000,
        (measure - indent) / w,
        (bottom - margin - size * 2) / h,
      )
      const image = svg.replace(/(width|height)="[^" ]+ex"/g, '$1="100%"')
      return {
        width: w * scale,
        above: -top * scale,
        below: (top + h) * scale,
        paint(x, baseline) {
          linkArea(target, x, baseline + top * scale, w * scale, h * scale)
          if (options.math?.(doc, svg, x, baseline, scale)) return
          svgToPdf(doc as unknown as typeof PDFDocument, image, x, baseline + top * scale, {
            width: w * scale,
            height: h * scale,
            assumePt: true,
            fontCallback: () => 'body',
          })
        },
      }
    } catch {
      return undefined
    }
  }
  function prose(value: string, a: Attributes = {}) {
    if (a.lineBreak) {
      if (line.length) flush()
      else if (cell) cell.push({ boxes: [], above: size, height: size * 1.72, used: 0 })
      else y += size * 1.72
      return
    }
    if (a.code) return text(value, a)
    if (a.math) return equation(value, false, a)
    text(value, a)
  }
  // Collect just one row. Paint synchronized line bands so a tall cell can
  // continue on the next sheet without clipping its neighbours or their links.
  let columns: NonNullable<Paragraph['style']['align']> = []
  let repeatHeader: (() => void) | undefined
  function tableRow(block: Paragraph) {
    const header = block.style.align
    if (header) {
      columns = header
      repeatHeader = undefined
    }
    const n = Math.min(columns.length, 12),
      w = width / n,
      pad = 6
    measure = w - 2 * pad
    size = 12
    heading = !!header
    const parts = rowCells(block)
    for (let offset = 0; offset < parts.length; offset += n) {
      const lines = parts.slice(offset, offset + n).map((parts) => {
        cell = []
        for (const s of parts) prose(block.text.slice(s.start, s.end), s.attrs)
        flush()
        const result = cell
        cell = undefined
        return result
      })
      const count = Math.max(1, ...lines.map((c) => c.length))
      const heights = Array.from({ length: count }, (_, i) =>
        Math.max(size * 1.72, ...lines.map((c) => c[i]?.height ?? 0)),
      )
      const total = heights.reduce((sum, h) => sum + h, 2 * pad)
      function paint(first: number, end: number, height: number) {
        if (!header || !repeatHeader) anchor()
        if (header) doc.rect(margin, y, width, height).fill('#eff5f4')
        doc.lineWidth(0.65).strokeColor('#c9d5d3').rect(margin, y, width, height).stroke()
        for (let col = 0; col < n; col++) {
          const left = margin + col * w
          if (col)
            doc
              .moveTo(left, y)
              .lineTo(left, y + height)
              .stroke('#c9d5d3')
          let top = y + pad
          const align = columns[col + offset]
          for (let i = first; i < end; i++) {
            const l = lines[col]?.[i]
            if (l) {
              let x =
                left +
                pad +
                (w - 2 * pad - l.used) * (align === 'center' ? 0.5 : align === 'right' ? 1 : 0)
              for (const box of l.boxes) {
                box.paint(x, top + l.above)
                x += box.width
              }
            }
            top += heights[i]
          }
        }
        y += height
      }
      let first = 0
      while (first < count) {
        const required =
          first === 0 && total <= bottom - margin - 100 ? total : 2 * pad + heights[first]
        if (y + required > bottom) {
          doc.addPage()
          y = margin
          if (required <= bottom - margin - 100) repeatHeader?.()
        }
        let height = 2 * pad,
          end = first
        while (end < count && (end === first || y + height + heights[end] <= bottom))
          height += heights[end++]
        paint(first, end, height)
        first = end
      }
      if (header && total <= 100 && columns.length <= n)
        repeatHeader = () => {
          heading = true
          paint(0, count, total)
          heading = false
        }
    }
    measure = width
  }
  let heading = false
  for (const [i, block] of blocks.entries()) {
    index = i
    mixed = !!block.emoji
    const { style, kind } = block
    heading = !!style.level
    size = style.level ? (30 - 2 * style.level) * 0.75 : 12
    indent = Math.min(150, (style.depth ?? 0) * 16 + (style.quoteDepth ? 16 : 0))
    if (style.type === 'setext' || style.type === 'tableDelimiter') {
      if (options.collectNavigation && anchors[i - 1]) anchors[i] = anchors[i - 1]
      else anchor()
      continue
    }
    if (
      options.reflow &&
      heading &&
      i + 1 < blocks.length &&
      y + size * 1.72 + 6 + 12 * 3.44 > bottom &&
      y > margin
    ) {
      doc.addPage()
      y = margin
    }
    if (style.cells) {
      tableRow(block)
      continue
    }
    if (columns.length) {
      y += 6
      columns = []
      repeatHeader = undefined
    }
    if (style.type === 'rule') {
      reserve(20)
      doc
        .lineWidth(0.75)
        .moveTo(margin, y + 10)
        .lineTo(margin + width, y + 10)
        .stroke('#bac5c3')
      y += 20
    } else if (kind === 'mathBlock') equation(block.text, true)
    else if (kind === 'codeBlock') codeBlock(block.text, style.language ?? '')
    else if (kind === 'textBlock') {
      if (style.listKind)
        text(
          style.listKind === 'task'
            ? block.checked
              ? '[x] '
              : '[ ] '
            : style.listKind === 'ordered'
              ? `${style.start ?? 1}. `
              : '• ',
        )
      let start = 0
      let title = ''
      const collectTitle = options.collectNavigation && heading
      const visible = (value: string, attrs: Attributes = {}) => {
        if (collectTitle) title += attrs.lineBreak ? ' ' : value
        prose(value, attrs)
      }
      for (const span of runs(block)) {
        visible(block.text.slice(start, span.start))
        if (!span.attrs.hidden) visible(block.text.slice(span.start, span.end), span.attrs)
        start = span.end
      }
      visible(block.text.slice(start))
      if (collectTitle) headings.push(title)
      if (!block.text) {
        if (options.reflow) reserve(size)
        y += size
      }
    } else {
      const picture = await options.picture(block)
      const dims = 'canvas' in picture ? picture.canvas : picture
      const ratio = dims.height / dims.width
      const w = Math.min(width * (style.widthRatio ?? 1), (bottom - margin) / ratio)
      reserve(w * ratio)
      if ('canvas' in picture) {
        const { canvas, jpeg } = picture
        try {
          const blob = await canvas.convertToBlob(
            jpeg ? { type: 'image/jpeg', quality: 0.9 } : undefined,
          )
          doc.image(await blob.arrayBuffer(), margin + (width - w) / 2, y, {
            width: w,
          })
        } finally {
          canvas.width = canvas.height = 0
        }
      } else pictures.push([index, count - 1, margin + (width - w) / 2, y, w, w * ratio])
      y += w * ratio
      if (style.source && block.text) text(block.text)
    }
    flush()
    anchor()
    y += 6
  }
  const end = new Promise<void>((resolve, reject) => {
    doc.on('end', resolve)
    doc.on('error', reject)
  })
  options.finalize?.()
  doc.end()
  await end
  const pdf = await new Blob(chunks).arrayBuffer()
  return { anchors, pictures, links, headings, pdf, warnings, count }
}
