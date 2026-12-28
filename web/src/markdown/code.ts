import { StreamLanguage } from '@codemirror/language'
import { kotlin } from '@codemirror/legacy-modes/mode/clike'
import { parser as cpp } from '@lezer/cpp'
import { parser as javascript } from '@lezer/javascript'
import { parser as python } from '@lezer/python'
import { highlightTree, tagHighlighter, tags } from '@lezer/highlight'

const tokens = tagHighlighter([
  { tag: tags.keyword, class: 'keyword' },
  { tag: [tags.string, tags.character], class: 'string' },
  { tag: [tags.number, tags.bool, tags.typeName], class: 'value' },
  { tag: [tags.comment, tags.meta], class: 'comment' },
])
const typescript = javascript.configure({ dialect: 'ts' })
const kt = StreamLanguage.define(kotlin).parser
const languages = new Map<string, Pick<typeof kt, 'parse'>>([
  ['kt', kt],
  ['kts', kt],
  ['kotlin', kt],
  ['c', cpp],
  ['cpp', cpp],
  ['c++', cpp],
  ['js', javascript],
  ['javascript', javascript],
  ['ts', typescript],
  ['typescript', typescript],
  ['py', python],
  ['python', python],
])

// CSS pixels. The fixed-page renderer converts these to PDF points.
export const codeStyle = {
  background: '#f8f8f9',
  border: '#e3e8ed',
  foreground: '#1c222a',
  keyword: '#9907ac',
  string: '#166749',
  value: '#2043bc',
  comment: '#626e80',
  label: '#384646',
  labelBorder: '#edf0f2',
  size: 16,
  leading: 25.6,
  insetX: 14,
  insetY: 10,
  radius: 5,
  labelSize: 14,
  labelWidth: 140,
  labelHeight: 29,
  gap: 6,
  tabs: 4,
}
export const codeVariables = Object.fromEntries(
  Object.entries(codeStyle).map(([key, value]) => [
    '--code-' + key,
    typeof value === 'number' && key !== 'tabs' ? value + 'px' : value,
  ]),
)

type Token = 'keyword' | 'string' | 'value' | 'comment'
export function highlightCode(
  value: string,
  language: string,
  emit: (from: number, to: number, cls: Token) => void,
) {
  const parser = languages.get(language.trim().toLowerCase())
  if (!parser) return
  // Lexers may color just the digit in a keycap. Keep the whole grapheme in one run.
  const clusters = value.includes('\u20e3')
    ? new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(value)
    : undefined
  function boundary(offset: number) {
    if (!clusters || !/[\ufe0f\u20e3]/.test(value[offset])) return offset
    const item = clusters.containing(offset)
    return item ? item.index + item.segment.length : offset
  }
  highlightTree(parser.parse(value), tokens, (from, to, cls) => {
    const start = boundary(from), end = boundary(to)
    if (end > start) emit(start, end, cls as Token)
  })
}

// Paint ranges without splitting the editable text into spans at every token.
export function codeColors() {
  const painted = new Map<Text, { language: string; value: string; ranges: [Highlight, Range][] }>()
  function remove(text: Text) {
    for (const [layer, range] of painted.get(text)!.ranges) layer.delete(range)
    painted.delete(text)
  }
  function paint(root: HTMLElement) {
    if (!CSS.highlights) return
    // A save elsewhere in the chapter must not reparse unchanged code.
    for (const [text, old] of painted) {
      if (
        !root.contains(text) ||
        text.data !== old.value ||
        text.parentElement?.dataset.language !== old.language
      )
        remove(text)
    }
    for (const block of root.querySelectorAll<HTMLElement>('.fenced')) {
      const language = block.dataset.language ?? ''
      const text = block.firstChild
      if (!(text instanceof Text) || painted.has(text)) continue
      const ranges: [Highlight, Range][] = []
      painted.set(text, { language, value: text.data, ranges })
      highlightCode(text.data, language, (from, to, cls) => {
        const key = 'nn-' + cls
        let layer = CSS.highlights.get(key)
        if (!layer) CSS.highlights.set(key, (layer = new Highlight()))
        const range = new Range()
        range.setStart(text, from)
        range.setEnd(text, to)
        layer.add(range)
        ranges.push([layer, range])
      })
    }
  }
  return {
    paint,
    clear: () => {
      for (const text of painted.keys()) remove(text)
    },
  }
}
