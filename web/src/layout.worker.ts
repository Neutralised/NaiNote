import PDFDocument from 'pdfkit'
import svgToPdf from '@pdfmake/svg-to-pdfkit'
import { mathjax } from 'mathjax-full/js/mathjax.js'
import { TeX } from 'mathjax-full/js/input/tex.js'
import { FindTeX } from 'mathjax-full/js/input/tex/FindTeX.js'
import 'mathjax-full/js/input/tex/ams/AmsConfiguration.js'
import { SVG } from 'mathjax-full/js/output/svg.js'
import { liteAdaptor } from 'mathjax-full/js/adaptors/liteAdaptor.js'
import { RegisterHTMLHandler } from 'mathjax-full/js/handlers/html.js'
import { buildStroke, draw, pageSpace } from './ink'
import type { Paragraph } from './types'

const adaptor = liteAdaptor()
RegisterHTMLHandler(adaptor)
const math = mathjax.document('', {
  InputJax: new TeX({
    packages: ['base', 'ams'],
    maxBuffer: 8192,
    maxMacros: 500,
  }),
  OutputJax: new SVG({ fontCache: 'none' }),
})
const delimiters = new FindTeX({
  inlineMath: [['\\(', '\\)']],
  processEnvironments: false,
  processRefs: false,
  processEscapes: false,
})
const margin = 48,
  width = 595 - 2 * margin,
  bottom = 842 - margin

type Attributes = Paragraph['spans'][number]['attrs']
type Box = {
  width: number
  above: number
  below: number
  paint: (x: number, baseline: number) => void
}

// All dimensions are PDF points. Keep only the pending line, never a page bitmap.
async function layout(blocks: Paragraph[], font: ArrayBuffer) {
  const doc = new PDFDocument({ size: [595, 842], margin: 0, font: '' })
  doc.font(new Uint8Array(font))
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
  }
  function flush(center = false) {
    if (!line.length) return
    const above = Math.max(size, ...line.map((b) => b.above)),
      below = Math.max(size * 0.3, ...line.map((b) => b.below))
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
    if (used + box.width > width - indent) flush()
    line.push(box)
    used += box.width
  }
  function text(value: string, attrs: Attributes = {}) {
    doc.fontSize(size)
    let run = '',
      length = 0
    function commit() {
      if (!run) return
      const token = run,
        advance = length
      place({
        width: advance,
        above: size,
        below: size * 0.3,
        paint(x, baseline) {
          const color = attrs.link ? '#007060' : '#18302f'
          if (attrs.highlight || attrs.code)
            doc
              .rect(x, baseline - size, advance, size * 1.3)
              .fill(attrs.code ? '#eef3f3' : '#fff0ab')
          doc.fillColor(color).strokeColor(color).lineWidth(0.36).text(token, x, baseline, {
            lineBreak: false,
            baseline: 'alphabetic',
            oblique: !!attrs.italic,
            fill: true,
            stroke: !!attrs.bold,
            underline: !!attrs.link,
            strike: !!attrs.strikethrough,
          })
        },
      })
      run = ''
      length = 0
    }
    function append(token: string) {
      const advance = doc.widthOfString(token)
      if (advance > width - indent && token.length > 1) {
        for (const c of token) append(c)
        return
      }
      if (used + length + advance > width - indent) {
        commit()
        flush()
      }
      run += token
      length += advance
    }
    for (const [token] of value.matchAll(/\n|\w{1,128}|[^\n\w]/gu)) {
      if (token === '\n') {
        commit()
        if (!line.length) y += size * 1.72
        flush()
      } else append(token)
    }
    commit()
  }
  function equation(tex: string, display: boolean) {
    if (display) flush()
    const box = prepareEquation(tex, display)
    if (box) place(box)
    else {
      warnings++
      text(tex, { code: true })
    }
    if (display) flush(true)
  }
  function prepareEquation(tex: string, display: boolean): Box | undefined {
    try {
      const node = adaptor.tags(math.convert(tex, { display }), 'svg')[0]
      const svg = adaptor.outerHTML(node)
      const [, top, w, h] = String(adaptor.getAttribute(node, 'viewBox')).split(/\s+/).map(Number)
      if (
        !Number.isFinite(top + w + h) ||
        !(w > 0 && h > 0) ||
        svg.includes('data-mml-node="merror"') ||
        svg.includes('<text')
      ) {
        return
      }
      const scale = Math.min(
        (size * (display ? 1.25 : 1)) / 1000,
        (width - indent) / w,
        (bottom - margin - size * 2) / h,
      )
      const image = svg.replace(/(width|height)="[^" ]+ex"/g, '$1="100%"')
      return {
        width: w * scale,
        above: -top * scale,
        below: (top + h) * scale,
        paint(x, baseline) {
          svgToPdf(doc as unknown as typeof PDFDocument, image, x, baseline + top * scale, {
            width: w * scale,
            height: h * scale,
            assumePt: true,
          })
        },
      }
    } catch {
      return undefined
    }
  }
  function prose(value: string, a: Attributes = {}) {
    if (a.code) return text(value, a)
    if (a.math) return equation(value, false)
    let start = 0
    for (const match of delimiters.findMath([value])) {
      text(value.slice(start, match.start.n), a)
      equation(match.math, match.display)
      start = match.end.n!
    }
    text(value.slice(start), a)
  }
  for (const block of blocks) {
    const { style, kind } = block
    size = style.level ? 24 - 2 * style.level : kind === 'codeBlock' ? 10 : 12
    indent = Math.min(150, (style.depth ?? 0) * 16 + (style.quoteDepth ? 16 : 0))
    if (kind === 'mathBlock') equation(block.text, true)
    else if (kind === 'codeBlock') text(block.text.replaceAll('\t', '    '), { code: true })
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
      for (const span of block.spans) {
        prose(block.text.slice(start, span.start))
        prose(block.text.slice(span.start, span.end), span.attrs)
        start = span.end
      }
      prose(block.text.slice(start))
      if (!block.text) y += size
    } else {
      const { canvas, jpeg } = await picture(block)
      const ratio = canvas.height / canvas.width
      const w = Math.min(width * (style.widthRatio ?? 1), (bottom - margin) / ratio)
      reserve(w * ratio)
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
      y += w * ratio
      if (style.source && block.text) text(block.text)
    }
    flush()
    y += 6
  }
  const end = new Promise<void>((resolve, reject) => {
    doc.on('end', resolve)
    doc.on('error', reject)
  })
  doc.end()
  await end
  return { pdf: await new Blob(chunks).arrayBuffer(), warnings, count }
}

async function picture(b: Paragraph) {
  const source = b.style.source
  if (!source) {
    if (!b.style.height) throw Error('无法排版未知块')
    const pixels = Math.min(1200, Math.floor(4096 / b.style.height))
    const canvas = new OffscreenCanvas(pixels, Math.round(pixels * b.style.height))
    draw(
      canvas as unknown as HTMLCanvasElement,
      (b.ink ?? []).map((s) => buildStroke(s)),
      pageSpace(b.style.height),
    )
    return { canvas, jpeg: false }
  }
  const bytes = await new Promise<ArrayBuffer>((resolve) => {
    self.onmessage = (e) => resolve(e.data)
    self.postMessage({ image: source.hash })
  })
  // Let the decoder apply EXIF orientation before determining the aspect ratio.
  const bitmap = await createImageBitmap(new Blob([bytes]))
  try {
    const scale = Math.min(1, 1800 / Math.max(bitmap.width, bitmap.height))
    const canvas = new OffscreenCanvas(
      Math.max(1, Math.round(bitmap.width * scale)),
      Math.max(1, Math.round(bitmap.height * scale)),
    )
    canvas.getContext('2d')!.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
    const header = new Uint8Array(bytes)
    return { canvas, jpeg: header[0] === 0xff && header[1] === 0xd8 }
  } finally {
    bitmap.close()
  }
}
self.onmessage = async ({ data }) => {
  try {
    const result = await layout(data.blocks, data.font)
    self.postMessage(result, { transfer: [result.pdf] })
  } catch (error) {
    self.postMessage({ error: String(error) })
  }
}
