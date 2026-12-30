// Use the exact glyph contours and transforms from MathJax. Type 3 fonts let
// stretched variants of a single Unicode symbol have different outlines.
import svgpath from 'svgpath'
import { liteAdaptor } from 'mathjax-full/js/adaptors/liteAdaptor.js'
const adapter = liteAdaptor()
const number = (x) => String(Math.round(x * 10000) / 10000)
function procedure(path) {
  const ops = ['1000 0 d0']
  svgpath(path)
    .abs()
    .unshort()
    .unarc()
    .iterate(([op, a, b, c, d, e, f], _, x, y) => {
      switch (op) {
        case 'M':
          ops.push(`${a} ${b} m`)
          break
        case 'L':
          ops.push(`${a} ${b} l`)
          break
        case 'H':
          ops.push(`${a} ${y} l`)
          break
        case 'V':
          ops.push(`${x} ${a} l`)
          break
        case 'Q':
          ops.push(
            [
              x + ((a - x) * 2) / 3,
              y + ((b - y) * 2) / 3,
              c + ((a - c) * 2) / 3,
              d + ((b - d) * 2) / 3,
              c,
              d,
            ]
              .map(number)
              .join(' ') + ' c',
          )
          break
        case 'C':
          ops.push([a, b, c, d, e, f].map(number).join(' ') + ' c')
          break
        case 'Z':
          ops.push('h')
          break
        default:
          throw Error('invalid MathJax path')
      }
    })
  return ops.join('\n') + '\nf\n'
}
export function mathFonts() {
  const fonts = [],
    glyphs = new Map()
  function glyph(doc, code, path) {
    const key = code + ':' + path
    if (glyphs.has(key)) return glyphs.get(key)
    let font = fonts.at(-1)
    if (!font || font.codes.length === 255) {
      const cmap = doc.ref(),
        names = [1],
        procs = {},
        widths = []
      const ref = doc.ref({
        Type: 'Font',
        Subtype: 'Type3',
        FontBBox: [-3000, -3000, 5000, 5000],
        FontMatrix: [0.001, 0, 0, 0.001, 0, 0],
        CharProcs: procs,
        Encoding: { Type: 'Encoding', Differences: names },
        FirstChar: 1,
        Widths: widths,
        ToUnicode: cmap,
        Resources: {},
      })
      font = { name: 'Math' + fonts.length, ref, cmap, names, procs, widths, codes: [] }
      fonts.push(font)
    }
    const index = font.codes.length + 1,
      name = 'g' + index,
      bytes = index.toString(16).padStart(2, '0')
    const unicode = Buffer.from(String.fromCodePoint(parseInt(code, 16)), 'utf16le')
      .swap16()
      .toString('hex')
    font.codes.push(`<${bytes}> <${unicode}>`)
    font.names.push(name)
    font.widths.push(1000)
    const proc = doc.ref()
    proc.end(procedure(path))
    font.procs[name] = proc
    const result = { font, bytes }
    glyphs.set(key, result)
    return result
  }
  function finalize() {
    for (const f of fonts) {
      let map =
        '/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /NaiMath def\n/CMapType 2 def\n1 begincodespacerange\n<00> <ff>\nendcodespacerange\n'
      for (let i = 0; i < f.codes.length; i += 100) {
        const group = f.codes.slice(i, i + 100)
        map += `${group.length} beginbfchar\n${group.join('\n')}\nendbfchar\n`
      }
      f.cmap.end(map + 'endcmap\nCMapName currentdict /CMap defineresource pop\nend end\n')
      f.ref.data.LastChar = f.codes.length
      f.ref.end()
    }
  }
  function math(doc, svg, x, y, scale) {
    const root = adapter.tags(adapter.body(adapter.parse(svg)), 'svg')[0]
    // Unusual SVG constructs (e.g. fallback text) use the shared SVG renderer.
    if (
      !root ||
      /<(?!\/?(?:svg|g|path|rect)\b)|\b(?:style|fill|stroke)="(?!currentColor|vertical-align)/.test(
        svg,
      )
    )
      return false
    for (const [, transform] of svg.matchAll(/\btransform="([^"]*)"/g)) {
      if (transform.replace(/(?:translate|scale)\([^()]*\)/g, '').replace(/[,\s]/g, ''))
        return false
    }
    function paint(node) {
      const a = node.attributes
      doc.save()
      for (const [, op, args] of (a.transform || '').matchAll(/(translate|scale)\(([^)]+)\)/g)) {
        const [u, v] = args
          .trim()
          .split(/[,\s]+/)
          .map(Number)
        if (op === 'scale') doc.scale(u, v ?? u)
        else doc.translate(u, v ?? 0)
      }
      if (node.kind === 'svg') {
        const [left, top, w, h] = a.viewBox.split(/[ ,]+/).map(Number)
        if (node === root) doc.translate(-left, 0) // y is already the baseline.
        else {
          // MathJax stretches delimiters with nested, clipped SVG viewports.
          const width = +a.width, height = +a.height
          const fit = Math.min(width / w, height / h)
          doc.translate(+a.x || 0, +a.y || 0).rect(0, 0, width, height).clip()
          doc.translate((width - w * fit) / 2, (height - h * fit) / 2).scale(fit).translate(-left, -top)
        }
      }
      if (node.kind === 'path' && a.d) {
        if (a['data-c']) {
          const { font, bytes } = glyph(doc, a['data-c'], a.d)
          doc.page.fonts[font.name] = font.ref
          doc.addContent(`BT /${font.name} 1000 Tf <${bytes}> Tj ET`)
        } else doc.path(a.d).fill()
      }
      if (node.kind === 'rect') doc.rect(+a.x || 0, +a.y || 0, +a.width, +a.height).fill()
      for (const child of node.children) paint(child)
      doc.restore()
    }
    doc.save().translate(x, y).scale(scale).fillColor('black')
    paint(root)
    doc.restore()
    return true
  }
  return { math, finalize }
}
