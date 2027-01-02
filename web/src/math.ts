import { mathjax } from 'mathjax-full/js/mathjax.js'
import { TeX } from 'mathjax-full/js/input/tex.js'

import 'mathjax-full/js/input/tex/ams/AmsConfiguration.js'
import 'mathjax-full/js/input/tex/noundefined/NoUndefinedConfiguration.js'
import { SVG } from 'mathjax-full/js/output/svg.js'
import { liteAdaptor } from 'mathjax-full/js/adaptors/liteAdaptor.js'
import { RegisterHTMLHandler } from 'mathjax-full/js/handlers/html.js'
const adaptor = liteAdaptor()
RegisterHTMLHandler(adaptor)
const math = mathjax.document('', {
  InputJax: new TeX({
    packages: ['base', 'ams', 'noundefined'],
    maxBuffer: 8192,
    maxMacros: 500,
  }),
  OutputJax: new SVG({ fontCache: 'none' }),
})
const TOP_LEVEL_DISPLAY_ENVS = new Set([
  'align',
  'align*',
  'gather',
  'gather*',
  'equation',
  'equation*',
  'multline',
  'multline*',
  'eqnarray',
  'eqnarray*',
  'flalign',
  'flalign*',
  'alignat',
  'alignat*',
])

function readEnvName(tex: string, afterCommand: number): { name: string; end: number } | undefined {
  let i = afterCommand
  while (i < tex.length && /\s/.test(tex[i])) i++
  if (tex[i] !== '{') return undefined
  const close = tex.indexOf('}', i + 1)
  if (close < 0) return undefined
  return { name: tex.slice(i + 1, close).trim(), end: close + 1 }
}

function shouldWrapLineBreaks(tex: string): boolean {
  let depth = 0
  let brace = 0
  let hasTopLevelBreak = false
  for (let i = 0; i < tex.length; ) {
    const ch = tex[i]
    if (ch === '%') {
      const nl = tex.indexOf('\n', i + 1)
      i = nl < 0 ? tex.length : nl + 1
      continue
    }
    if (ch === '\\') {
      const next = tex[i + 1]
      if (next === undefined) break
      if (next === '\\') {
        if (depth === 0 && brace === 0) hasTopLevelBreak = true
        i += 2
        continue
      }
      if (!/[a-zA-Z]/.test(next)) {
        i += 2
        continue
      }
      let j = i + 1
      while (j < tex.length && /[a-zA-Z]/.test(tex[j])) j++
      const cmd = tex.slice(i + 1, j)
      if (cmd === 'begin') {
        const env = readEnvName(tex, j)
        if (env) {
          if (depth === 0 && TOP_LEVEL_DISPLAY_ENVS.has(env.name)) return false
          depth++
          i = env.end
          continue
        }
      } else if (cmd === 'end') {
        const env = readEnvName(tex, j)
        if (env) {
          depth = Math.max(0, depth - 1)
          i = env.end
          continue
        }
      }
      i = j
      continue
    }
    if (ch === '{') brace++
    else if (ch === '}') brace = Math.max(0, brace - 1)
    i++
  }
  return hasTopLevelBreak
}

function render(tex: string, display: boolean) {
  const node = adaptor.tags(math.convert(tex, { display }), 'svg')[0]
  const error = adaptor.tags(node, 'g').find((g) => adaptor.getAttribute(g, 'data-mjx-error'))
  if (error) throw Error(String(adaptor.getAttribute(error, 'data-mjx-error')))
  const svg = adaptor.outerHTML(node)
  const [, top, w, h] = String(adaptor.getAttribute(node, 'viewBox')).split(/\s+/).map(Number)
  if (
    !Number.isFinite(top + w + h) ||
    !(w > 0 && h > 0) ||
    svg.includes('data-mml-node="merror"')
  ) {
    throw Error('公式无法排版')
  }
  return { svg, top, w, h }
}

export function typeset(tex: string, display: boolean) {
  if (display && shouldWrapLineBreaks(tex)) {
    try {
      return render(`\\begin{gathered}\n${tex}\n\\end{gathered}`, true)
    } catch {
      // Fall back to the original TeX so malformed/custom structures keep native diagnostics.
    }
  }
  return render(tex, display)
}
