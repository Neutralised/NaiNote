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
const languages = new Map([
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
      const parser = languages.get(language.trim().toLowerCase())
      const text = block.firstChild
      if (!parser || !(text instanceof Text) || painted.has(text)) continue
      const ranges: [Highlight, Range][] = []
      painted.set(text, { language, value: text.data, ranges })
      highlightTree(parser.parse(text.data), tokens, (from, to, cls) => {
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
