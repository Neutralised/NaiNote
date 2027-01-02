import { rowCells, runs } from './runs'
import { Schema } from '@milkdown/prose/model'
import { EditorState, TextSelection } from '@milkdown/prose/state'
import { Decoration, DecorationSet, EditorView } from '@milkdown/prose/view'
import { StateField, EditorState as CodeState } from '@codemirror/state'
import {
  EditorView as CodeView,
  Decoration as CodeDecoration,
  WidgetType,
  keymap,
  drawSelection,
} from '@codemirror/view'
import { defaultKeymap } from '@codemirror/commands'
import { markdown } from '@codemirror/lang-markdown'
import { codeColors } from './code'
import { typeset } from '../math'
import {
  atomic,
  pendingPrefix,
  sourceOffset,
  type Document,
  type Selection,
  type Segment,
} from './document'

export type Surface = {
  caretTop: () => number | undefined
  positions: () => number[]
  read: () => string
  selection: () => Selection
  insert: (from: number, to: number, text: string, selection: Selection) => void
  refresh: (doc: Document) => void
  focus: () => void
  destroy: () => void
}
export type DisplayMathEnter = 'newline' | 'exit'
type Options = {
  root: HTMLElement
  doc: Document
  selection: Selection
  writable: boolean
  displayMathEnter?: DisplayMathEnter
  boundary: () => void
  input: (text: string) => void
  object: (index: number) => HTMLElement
  check: (id: string, checked: boolean) => void
  protected: () => void
}
// One linear source coordinate system in both engines. ProseMirror decorations
// project the core's styles without serializing through normalized CommonMark.
const schema = new Schema({
  nodes: {
    doc: { content: 'body' },
    body: { content: 'text*', code: true, toDOM: () => ['div', 0] },
    text: {},
  },
})
// Each embed occupies a whole line. Map its known position with the editor's
// transaction, never infer identity from a pasted object replacement character.
function mapObjects(o: Options, positions: number[], text: string, map: (p: number, side: number) => number) {
  const next = positions.map((p) => map(p, 1))
  if (next.some((p, i) =>
    map(positions[i] + 1, -1) !== p + 1 || text[p] !== '\ufffc' ||
    (p > 0 && text[p - 1] !== '\n') || (p + 1 < text.length && text[p + 1] !== '\n'),
  )) {
    o.protected()
    return undefined
  }
  return next
}
export function instant(o: Options): Surface {
  let positions = o.doc.parts.filter((p) => atomic(p.block)).map((p) => p.start)
  const body = schema.node('body', null, o.doc.text ? schema.text(o.doc.text) : undefined)
  const doc = schema.node('doc', null, body)
  const range = (s: Selection) => TextSelection.create(doc, s.anchor + 1, s.head + 1)
  const colors = codeColors()
  let decorations = DecorationSet.empty
  type Formula = { from: number; to: number; display: boolean; last?: HTMLImageElement }
  let editing: Formula | undefined
  let arrow = false
  let bubble: HTMLElement | undefined
  function positionBubble() {
    if (!bubble) return
    const source =
      view.dom.querySelector('.inline-source') ?? view.dom.querySelector('.inline-delimiter')
    if (!source) return
    const host = o.root.getBoundingClientRect()
    const box = source.getBoundingClientRect()
    const center = (box.left + box.right) / 2 - host.left
    const left = Math.max(
      0,
      Math.min(center - bubble.offsetWidth / 2, host.width - bubble.offsetWidth),
    )
    bubble.style.left = `${left}px`
    bubble.style.setProperty('--pointer', `${center - left}px`)
    bubble.style.top = `${box.bottom - host.top + 8}px`
  }
  const resize = new ResizeObserver(positionBubble)
  function inlineAtCaret() {
    if (!o.writable || editing?.display || !view.hasFocus() || !view.state.selection.empty) return
    const pos = view.state.selection.head
    const range = decorations
      .find(pos - 2, pos + 2, (s) => s.inlineMath)
      .find((d) => d.from - d.spec.inlineMath <= pos && pos <= d.to + d.spec.inlineMath)
    if (!range) return
    if (editing?.from === range.from && editing.to === range.to) return
    editing = { from: range.from, to: range.to, display: false }
    redraw()
  }
  let activeRow: Decoration | undefined
  function selectedRow() {
    const { head } = view.state.selection
    return o.writable && view.hasFocus()
      ? decorations.find(head, head, (s) => s.table).find((d) => head < d.to || d.spec.last)
      : undefined
  }
  let visible = decorations
  function withSelection({ doc, selection: { from, to } }: EditorState) {
    if (to !== from + 1 || !positions.includes(from - 1)) return visible
    return visible.add(doc, [Decoration.inline(from, to, { class: 'selected-object' })])
  }
  const formulas = new Map<string, ReturnType<typeof typeset>>()
  let frame = 0
  function image(tex: string, display: boolean, img = document.createElement('img')) {
    const key = display + tex
    const result =
      formulas.get(key) ??
      (editing?.display === display && previewSource === tex ? liveResult : undefined) ??
      typeset(tex, display)
    img.alt = tex
    // MathJax uses 1000 SVG units per em. Intrinsic SVG ex sizes in <img>
    // are otherwise independent of the editor's font and accessibility zoom.
    img.style.width = `${result.w / 1000}em`
    img.style.aspectRatio = `${result.w} / ${result.h}`
    img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(result.svg)
    return { img, result, key }
  }
  function finish(nextLine = false) {
    if (!editing) return
    const end = editing.to + delimiterSize(editing)
    stopEditing()
    const tr = view.state.tr
    if (nextLine && tr.doc.textContent[end - 1] !== '\n') tr.insertText('\n', end, end)
    view.dispatch(
      tr.setSelection(TextSelection.create(tr.doc, nextLine ? end + 1 : end)).scrollIntoView(),
    )
    view.focus()
  }
  function finishLastLine(v: EditorView, from: number, to: number) {
    if (!editing?.display) return false
    if (from === editing.from && to === editing.to) from = to
    if (from !== to) return false
    const text = v.state.doc.textContent
    if (
      !text.slice(editing.from - 1, from - 1).trim() ||
      text.slice(from - 1, editing.to - 1).trim()
    )
      return false
    finish(true)
    return true
  }
  function delimiterSize(f: Formula) {
    return f.display || view.state.doc.textContent.slice(f.from - 3, f.from - 1) === '\\(' ? 2 : 1
  }
  // Preserve the live widget across keystrokes and the following autosave projection.
  let activePreview: HTMLElement | undefined
  let liveResult: ReturnType<typeof typeset> | undefined
  let previewSource: string | undefined
  function previewFor(f: Formula, tex: string) {
    if (activePreview && previewSource === tex) return activePreview
    const preview = activePreview ?? document.createElement('span')
    if (!preview.className) {
      preview.className = f.display ? 'live-math block-preview' : 'live-math'
      preview.setAttribute('aria-label', '公式预览')
    }
    activePreview = preview
    liveResult = undefined
    previewSource = tex
    if (!tex.trim()) {
      f.last = undefined
      preview.textContent = '输入 LaTeX 公式'
      return preview
    }
    const current = preview.querySelector('img') ?? undefined
    preview.querySelector('mark')?.remove()
    try {
      // Update the same SVG image without detaching the preview or moving the caret.
      const rendered = image(tex, f.display, current)
      liveResult = rendered.result
      f.last = rendered.img
      f.last.removeAttribute('title')
      if (!current) preview.replaceChildren(f.last)
    } catch (e) {
      if (!current) {
        preview.replaceChildren()
        if (f.last) {
          const last = f.last.cloneNode() as HTMLImageElement
          last.className = ''
          preview.append(last)
        }
      }
      const message = document.createElement('mark')
      message.className = 'math-error'
      message.setAttribute('role', 'status')
      message.textContent =
        (f.last ? '上次预览 · ' : '') +
        'Error: ' +
        (e instanceof Error ? e.message : '公式无法排版')
      preview.append(message)
    }
    return preview
  }
  // Only the active formula changes between frames. Neither its preview nor
  // diagnostic text enters the document, undo stack or sync payload.
  function present() {
    if (bubble && bubble !== activePreview) {
      resize.disconnect()
      bubble.remove()
      bubble = undefined
    }
    visible = decorations
    activeRow = selectedRow()
    if (activeRow) {
      const { from, to, spec } = activeRow
      visible = decorations
        .remove([activeRow])
        .add(view.state.doc, [
          Decoration.inline(
            from,
            to - (spec.last ? 0 : 1),
            { class: 'table-source' },
            { inclusiveStart: true, inclusiveEnd: true },
          ),
          ...(!spec.last ? [Decoration.inline(to - 1, to, { class: 'fence' })] : []),
        ])
    }
    if (editing) {
      const { from, to, display } = editing
      const text = view.state.doc.textContent
      const length = delimiterSize(editing)
      const start = from - length,
        end = to + length
      if (end <= text.length + 1 && start >= 1) {
        const tex = text.slice(from - 1, to - 1)
        const preview = previewFor(editing, tex)
        const inside = decorations
          .find(start, end)
          .filter(
            (d) =>
              d.from >= start &&
              d.to <= end &&
              (d.from !== d.to || (d.from > start && d.from < end)),
          )
        const active: Decoration[] = []
        if (!display) {
          // Keep the preview outside contenteditable. Its caret stops must be exactly
          // the same as in plain text, including both sides of the delimiters.
          active.push(
            Decoration.inline(start, from, { class: 'inline-delimiter' }),
            Decoration.inline(to, end, { class: 'inline-delimiter' }),
          )
          if (from < to) active.push(Decoration.inline(from, to, { class: 'inline-source' }))
          bubble = preview
          bubble.classList.add('inline-preview')
          if (!bubble.isConnected) {
            o.root.append(bubble)
            resize.observe(o.root)
            resize.observe(bubble)
          }
        } else {
          active.push(
            Decoration.inline(start, end, { class: 'live-source block-source' }),
            Decoration.widget(end, preview, {
              side: 1,
              ignoreSelection: true,
              stopEvent: () => true,
              key: 'display-preview',
            }),
          )
          const done = document.createElement('button')
          done.className = 'math-done'
          done.textContent = '公式  ✓'
          done.setAttribute('aria-label', '完成公式编辑')
          done.onmousedown = (e) => e.preventDefault()
          done.onclick = () => finish()
          done.title =
            (o.displayMathEnter ?? 'newline') === 'exit'
              ? '完成公式编辑 (Ctrl+Enter)，Shift+Enter 在公式内换行'
              : '完成公式编辑 (Ctrl+Enter)，Enter 在公式内换行'
          active.push(
            Decoration.widget(start, done, {
              side: -1,
              ignoreSelection: true,
              stopEvent: () => true,
              key: 'math-done',
            }),
          )
        }
        visible = decorations.remove(inside).add(view.state.doc, active)
      }
    }
    view.setProps({ decorations: withSelection })
    positionBubble()
  }
  function redraw() {
    cancelAnimationFrame(frame)
    frame = requestAnimationFrame(() => {
      // Transaction mapping already moved both widgets and the source span.
      if (editing?.display && activePreview?.isConnected) {
        previewFor(editing, view.state.doc.textContent.slice(editing.from - 1, editing.to - 1))
      } else present()
    })
  }
  function stopEditing() {
    if (!editing) return
    editing = undefined
    activePreview = undefined
    liveResult = undefined
    previewSource = undefined
    redraw()
  }
  // An unfinished fence has no decoration yet. Respect longer and mixed fences.
  function inFence(text: string, at: number) {
    let fence = ''
    for (const [, ticks, info] of text.slice(0, at).matchAll(/^[ \t]*(`{3,}|~{3,})([^`\n]*)$/gm)) {
      if (!fence) fence = ticks
      else if (ticks.startsWith(fence) && !info.trim()) fence = ''
    }
    return !!fence
  }
  function paragraphKey(v: EditorView, from: number, to: number, back: boolean) {
    if (from !== to || editing?.display) return false
    const text = v.state.doc.textContent,
      at = from - 1
    const start = at ? text.lastIndexOf('\n', at - 1) + 1 : 0
    const end = text.indexOf('\n', at)
    const line = text.slice(start, end < 0 ? undefined : end)
    if (
      decorations
        .find(from, from, (s) => s.code || s.table || s.display)
        .some((d) => d.from <= from && from < d.to)
    )
      return false
    const marker = decorations
      .find(start + 1, start + 1, (s) => s.prefix)
      .find((d) => d.from === start + 1 && line.startsWith(d.spec.prefix))
    const prefix: string = marker?.spec.prefix ?? pendingPrefix(line)
    const body = start + prefix.length
    if (back && at === start && start >= 2 && positions.includes(start - 2)) {
      // The object is a protected one-character source range. Select it before
      // any attempt to join across it, without ever deleting its identity.
      v.dispatch(v.state.tr.setSelection(TextSelection.create(v.state.doc, from - 2, from - 1)))
      return true
    }
    if (!prefix || (back && at > body) || (!marker && inFence(text, start))) return false
    function replace(a: number, z: number, value: string, caret = a + value.length) {
      const tr = v.state.tr.insertText(value, a + 1, z + 1)
      v.dispatch(tr.setSelection(TextSelection.create(tr.doc, caret + 1)).scrollIntoView())
      return true
    }
    if (back) {
      const step = prefix.startsWith('  ') ? 2 : prefix.startsWith('\t') ? 1 : prefix.length
      return replace(start, start + step, '', body - step)
    }
    if (at < body || prefix.startsWith('#') || prefix.startsWith('>')) return false
    if (!line.slice(prefix.length).trim()) return replace(start, start + line.length, '')
    let next = marker?.spec.continuation
    if (!marker) {
      // Rapid input may span several new lines before an autosave. Keep the
      // pending textual marker local until the core projects that paragraph.
      const order = prefix.match(/^(\s*)(\d+)\. $/)
      if (order && (order[2].length > 19 || BigInt(order[2]) >= 9223372036854775807n)) return false
      next = order ? `${order[1]}${BigInt(order[2]) + 1n}. ` : prefix.replace('[x]', '[ ]')
    }
    return next ? replace(at, at, '\n' + next) : false
  }
  function openDisplay(v: EditorView, from: number, to: number) {
    if (editing || from !== to) return false
    const text = v.state.doc.textContent
    const at = from - 1
    const open = text.slice(Math.max(0, at - 2), at)
    if (
      (open !== '$$' && open !== '\\[') ||
      (at > 2 && text[at - 3] !== '\n') ||
      (at < text.length && text[at] !== '\n')
    )
      return false
    if (decorations.find(from - 2, from, (s) => s.code || s.display).length) return false
    if (inFence(text, at)) return false
    const tr = v.state.tr.insertText('\n\n' + (open === '$$' ? '$$' : '\\]'), from, to)
    tr.setSelection(TextSelection.create(tr.doc, from + 1))
    v.dispatch(tr.scrollIntoView())
    editing = { from, to: from + 2, display: true }
    redraw()
    return true
  }
  const view = new EditorView(o.root, {
    state: EditorState.create({ doc, selection: range(o.selection) }),
    editable: () => o.writable,
    attributes: (state) => ({
      'data-empty': String(state.doc.content.size === 2),
      'aria-label': '即时编辑正文',
      role: 'textbox',
      'aria-multiline': 'true',
    }),
    decorations: withSelection,
    handleDOMEvents: {
      pointerdown(v, event) {
        arrow = false
        if (
          editing &&
          !(event.target as Element).closest(
            '.live-source,.live-math,.math-done,.inline-source,.inline-delimiter',
          )
        )
          stopEditing()
        const code = (event.target as Element).closest('.fenced')
        if (code && code.textContent === '\n') {
          event.preventDefault()
          v.dispatch(
            v.state.tr.setSelection(
              TextSelection.create(v.state.doc, v.posAtDOM(code.firstChild!, 0)),
            ),
          )
          v.focus()
          document.getSelection()?.collapse(code.firstChild!, 0)
          return true
        }
        // Chromium snaps clicks below the last line into zero-size TeX source.
        // Put the caret past the closing delimiter without editing on click.
        if (
          o.writable &&
          event.target === v.dom &&
          event.clientY >= v.dom.firstElementChild!.getBoundingClientRect().bottom
        ) {
          event.preventDefault()
          v.dispatch(
            v.state.tr.setSelection(
              TextSelection.create(v.state.doc, v.state.doc.content.size - 1),
            ),
          )
          v.focus()
          return true
        }
        return false
      },
      focus() {
        if (selectedRow()) redraw()
        inlineAtCaret()
        return false
      },
      blur() {
        if (activeRow) redraw()
        stopEditing()
        return false
      },
      beforeinput(v, e) {
        if (!o.writable || e.isComposing || v.composing || !e.cancelable) return false
        if (
          e.inputType === 'deleteContentBackward' ||
          e.inputType === 'insertParagraph' ||
          e.inputType === 'insertLineBreak' ||
          (e.inputType === 'insertText' && e.data)
        ) {
          // Android can update the native selection before ProseMirror sees selectionchange.
          // Use the input event's actual replacement range after IME confirmation.
          const target = e.getTargetRanges?.()[0]
          const clamp = (p: number) => Math.max(1, Math.min(p, v.state.doc.content.size - 1))
          const from = target
            ? clamp(v.posAtDOM(target.startContainer, target.startOffset))
            : v.state.selection.from
          const to = target
            ? clamp(v.posAtDOM(target.endContainer, target.endOffset))
            : v.state.selection.to
          if (e.inputType === 'deleteContentBackward') {
            // Native deletion ranges include the preceding grapheme. A real
            // user selection must still follow the normal selection path.
            if (!v.state.selection.empty || !paragraphKey(v, to, to, true)) return false
            e.preventDefault()
            return true
          }
          const text = e.data?.replace(/\r\n?/g, '\n') || '\n'
          e.preventDefault()
          if (e.inputType === 'insertParagraph' && finishLastLine(v, from, to)) return true
          if (
            (e.inputType === 'insertParagraph' || e.inputType === 'insertLineBreak') &&
            paragraphKey(v, from, to, false)
          )
            return true
          if (text === '\n' && openDisplay(v, from, to)) return true
          const tr = v.state.tr.insertText(text, from, to)
          v.dispatch(
            tr.setSelection(TextSelection.create(tr.doc, from + text.length)).scrollIntoView(),
          )
          return true
        }
        return false
      },
    },
    handleKeyDown(v, e) {
      if (e.isComposing || v.composing || e.keyCode === 229 || !o.writable) return false
      arrow = e.key.startsWith('Arrow') && !e.shiftKey
      if (
        arrow &&
        !editing &&
        v.state.selection.empty &&
        (e.key === 'ArrowLeft' || e.key === 'ArrowRight')
      ) {
        const head = v.state.selection.head
        const left = e.key === 'ArrowLeft'
        const block = decorations
          .find(head - 2, head + 2, (s) => s.display)
          .find((d) => (left ? d.to + 2 === head : d.from - 2 === head))
        if (block) {
          arrow = false
          editing = { from: block.from, to: block.to, display: true }
          v.dispatch(
            v.state.tr
              .setSelection(TextSelection.create(v.state.doc, left ? block.to : block.from))
              .scrollIntoView(),
          )
          redraw()
          return true
        }
      }
      // Chromium's native Ctrl+Home can clear the selection entirely when
      // the first DOM child is an uneditable attachment.
      if ((e.ctrlKey || e.metaKey) && (e.key === 'Home' || e.key === 'End')) {
        const head = e.key === 'Home' ? 1 : v.state.doc.content.size - 1
        const anchor = e.shiftKey ? v.state.selection.anchor : head
        v.dispatch(
          v.state.tr.setSelection(TextSelection.create(v.state.doc, anchor, head)).scrollIntoView(),
        )
        v.focus()
        return true
      }
      if (e.key === 'Backspace' && !e.ctrlKey && !e.metaKey && !e.altKey)
        return paragraphKey(v, v.state.selection.from, v.state.selection.to, true)
      if (e.key !== 'Enter') return false
      const code = visible.find(v.state.selection.from, v.state.selection.to, (s) => s.code)[0]
      if (code && (e.ctrlKey || e.metaKey)) {
        const after = code.to + code.spec.fence
        const tr = v.state.tr
        if (tr.doc.textContent[after - 1] !== '\n') tr.insertText('\n', after, after)
        v.dispatch(tr.setSelection(TextSelection.create(tr.doc, after + 1)).scrollIntoView())
        return true
      }
      if (editing && (e.ctrlKey || e.metaKey)) {
        finish()
        return true
      }
      if (
        (o.displayMathEnter ?? 'newline') === 'exit' &&
        !e.shiftKey &&
        finishLastLine(v, v.state.selection.from, v.state.selection.to)
      )
        return true
      if (!editing?.display && !e.shiftKey && paragraphKey(v, v.state.selection.from, v.state.selection.to, false))
        return true
      if (openDisplay(v, v.state.selection.from, v.state.selection.to)) return true
      v.dispatch(v.state.tr.insertText('\n').scrollIntoView())
      return true
    },
    handlePaste(v, e) {
      if (!o.writable) return true
      const text = e.clipboardData?.getData('text/plain')
      if (text) v.dispatch(v.state.tr.insertText(text.replace(/\r\n?/g, '\n')).scrollIntoView())
      return true
    },
    handleDrop: () => true,
    dispatchTransaction(tr) {
      const end = view.state.doc.content.size - 1
      const { head, empty } = view.state.selection
      // A collapsed display formula owns its whole line. Keep newly typed or pasted
      // text outside it even if the next paragraph already exists.
      if (
        tr.docChanged &&
        !editing &&
        empty &&
        head >= 5 &&
        tr.mapping.map(head, -1) === head &&
        tr.mapping.map(head, 1) > head &&
        decorations.find(head - 2, head - 2, (s) => s.display).some((d) => d.to === head - 2) &&
        tr.doc.textBetween(head, head + 1) !== '\n'
      ) {
        tr.insertText('\n', head, head)
      }
      if (
        tr.docChanged &&
        editing?.display &&
        empty &&
        ((head === editing.from && tr.mapping.mapResult(head, -1).deleted) ||
          (head === editing.to && tr.mapping.mapResult(head, 1).deleted))
      ) {
        view.updateState(view.state)
        return
      }
      if (tr.docChanged) {
        // Typing at an exposed edge creates the missing neighbouring paragraph.
        if (empty && tr.mapping.map(head, 1) > head && tr.mapping.map(head, -1) === head) {
          const right = tr.mapping.map(head, 1)
          if (head === 1 && positions.includes(0) && tr.doc.textContent[right - 2] !== '\n') {
            tr.insertText('\n', right, right)
            tr.setSelection(TextSelection.create(tr.doc, right))
          } else if (head === end && positions.includes(end - 2) && tr.doc.textContent[head - 1] !== '\n') {
            tr.insertText('\n', head, head)
          }
        }
        const next = mapObjects(o, positions, tr.doc.textContent, (p, side) => tr.mapping.map(p + 1, side) - 1)
        if (!next) {
          view.updateState(view.state)
          return
        }
        positions = next
      }
      if (!editing && !arrow && !tr.docChanged && tr.selectionSet && tr.selection.empty) {
        const pos = tr.selection.head
        const block = decorations.find(pos - 1, pos + 1, (s) => s.display)[0]
        if (block && block.to + 2 <= end)
          tr.setSelection(TextSelection.create(tr.doc, block.to + 2))
      }
      if (!tr.docChanged && tr.selectionSet && !tr.selection.eq(view.state.selection)) o.boundary()
      if (tr.docChanged) {
        const base = decorations
        decorations = base.map(tr.mapping, tr.doc)
        visible = visible === base ? decorations : visible.map(tr.mapping, tr.doc)
      }
      if (editing) {
        const len = delimiterSize(editing)
        editing = {
          ...editing,
          from: tr.mapping.map(editing.from, -1),
          to: tr.mapping.map(editing.to, 1),
        }
        const padding = editing.display ? 0 : len
        if (
          tr.selection.from < editing.from - padding ||
          tr.selection.to > editing.to + padding ||
          editing.from <= len ||
          editing.to + len > tr.doc.content.size - 1
        )
          stopEditing()
        else if (tr.docChanged) redraw()
      }
      view.updateState(view.state.apply(tr))
      if ((tr.docChanged || tr.selectionSet) && (activeRow || selectedRow())) redraw()
      if (tr.docChanged) o.input(tr.doc.textContent)
      else if (tr.selectionSet && tr.selection.empty && !editing) inlineAtCaret()
      if (arrow && o.writable && !editing && tr.selectionSet && tr.selection.empty) {
        arrow = false
        const { node } = view.domAtPos(tr.selection.head)
        const span = (node instanceof Element ? node : node.parentElement)?.closest('.tex-source')
        const previous = span?.previousElementSibling
        const img = previous?.classList.contains('display-row')
          ? previous.firstElementChild
          : previous
        if (span && img?.matches('.equation,.math-error')) {
          const from = view.posAtDOM(span, 0)
          editing = {
            from,
            to: from + (span.textContent?.length ?? 0),
            display: img.classList.contains('display'),
            last: img instanceof HTMLImageElement ? img : undefined,
          }
          redraw()
        }
      }
    },
  })
  function refresh(projection: Document) {
    if (view.state.doc.textContent !== projection.text) return
    const items: Decoration[] = []
    const used = new Set<string>()
    function inline(a: number, b: number, cls: string, style = '', title = '') {
      if (a < b)
        items.push(
          Decoration.inline(
            a + 1,
            b + 1,
            { class: cls, style, title },
            {
              display: cls === 'tex-source display-tex',
              inlineMath:
                cls === 'tex-source' ? (projection.text.slice(a - 2, a) === '\\(' ? 2 : 1) : 0,
            },
          ),
        )
    }
    function widget(at: number, element: HTMLElement, key: string) {
      items.push(
        Decoration.widget(at + 1, element, {
          key,
          side: -1,
          stopEvent: () => true,
          ignoreSelection: true,
        }),
      )
    }
    function equation(a: number, b: number, tex: string, display: boolean) {
      let element: HTMLElement
      try {
        if (display && !tex.trim()) throw Error('输入 LaTeX 公式')
        const rendered = image(tex, display)
        element = rendered.img
        element.className = display ? 'equation display' : 'equation'
        formulas.set(rendered.key, rendered.result)
        used.add(rendered.key)
      } catch (err) {
        element = document.createElement('mark')
        element.className = display ? 'math-error display' : 'math-error'
        element.textContent = !tex.trim()
          ? '输入 LaTeX 公式'
          : 'Error: ' + (err instanceof Error ? err.message : '公式无法排版')
      }
      const hit = display ? document.createElement('span') : element
      if (display) {
        hit.className = 'display-row'
        hit.append(element)
      }
      hit.title = '点击编辑公式'
      hit.onmousedown = (e) => {
        e.preventDefault()
        if (!o.writable) return
        stopEditing()
        const pos = view.posAtDOM(
          hit.parentNode!,
          Array.prototype.indexOf.call(hit.parentNode!.childNodes, hit),
        )
        const tr = view.state.tr
        view.dispatch(tr.setSelection(TextSelection.create(tr.doc, pos, pos + tex.length)))
        view.focus()
        editing = {
          from: pos,
          to: pos + tex.length,
          display,
          last: element instanceof HTMLImageElement ? element : undefined,
        }
        redraw()
      }
      inline(a, b, display ? 'tex-source display-tex' : 'tex-source')
      widget(a, hit, `math:${display}:${tex}:${a}`)
    }
    let align: NonNullable<Segment['block']['style']['align']> = []
    projection.parts.forEach((p, i) => {
      const { block: b, start, end } = p
      if (b.style.cells || b.style.type === 'tableDelimiter') {
        const last = end === projection.text.length
        items.push(
          Decoration.inline(
            start + 1,
            end + (last ? 1 : 2),
            { class: 'fence' },
            { table: true, last, inclusiveStart: true, inclusiveEnd: last },
          ),
        )
        if (!b.style.cells) return
        if (b.style.align) align = b.style.align
        const row = document.createElement('span')
        row.className = 'table-row' + (b.style.align ? ' table-head' : '')
        row.style.gridTemplateColumns = `repeat(${Math.min(12, align.length)}, minmax(0, 1fr))`
        const contents = rowCells(b)
        let token = 0,
          skipped = 0
        for (const [col, parts] of contents.entries()) {
          const cell = document.createElement('span')
          cell.style.textAlign = align[col]
          cell.title = '点击编辑这一行'
          for (const { start: a, end: z, attrs } of parts) {
            const value = b.text.slice(a, z)
            const el = document.createElement('span')
            el.className = Object.keys(attrs).join(' ')
            el.title = String(attrs.link ?? attrs.relative ?? '')
            if (attrs.lineBreak) el.append(document.createElement('br'))
            else if (attrs.math && !attrs.code) {
              try {
                const rendered = image(value, false)
                used.add(rendered.key)
                formulas.set(rendered.key, rendered.result)
                el.append(rendered.img)
              } catch {
                el.textContent = value
                el.className = 'math-error'
              }
            } else el.textContent = value
            cell.append(el)
          }
          const at = b.style.cells[col][0]
          while (token < p.syntax.length && p.syntax[token][0] <= start + at + skipped) {
            const [a, z] = p.syntax[token++]
            skipped += z - a
          }
          const offset = at + skipped
          cell.onmousedown = (e) => e.preventDefault()
          cell.onclick = () => {
            if (!o.writable) return
            const pos = view.posAtDOM(
              row.parentNode!,
              Array.prototype.indexOf.call(row.parentNode!.childNodes, row),
            )
            const tr = view.state.tr
            view.dispatch(
              tr.setSelection(
                TextSelection.create(tr.doc, Math.min(pos + offset, tr.doc.content.size - 1)),
              ),
            )
            view.focus()
            redraw()
          }
          row.append(cell)
        }
        widget(
          start,
          row,
          JSON.stringify([
            'row',
            b.style,
            b.text,
            b.spans,
            b.delimiters,
            align.slice(0, contents.length),
            align.length,
          ]),
        )
        return
      }
      if (atomic(b)) {
        inline(start, end, 'syntax')
        // Leave the text anchor before the non-editable widget for Chromium IMEs.
        widget(end, o.object(i), 'object:' + b.id)
        return
      }
      if (b.kind === 'codeBlock') {
        // Include the closing line break so even an empty block owns a real caret stop.
        const from = p.syntax[0][1],
          to = p.syntax[1][0] + 1
        const tilde = projection.text.slice(start, from).trimStart().startsWith('~')
        let language = b.style.language ?? ''
        inline(start, from, 'syntax fence')
        inline(to, end, 'syntax fence')
        items.push(
          Decoration.inline(
            from + 1,
            to + 1,
            { class: 'fenced', 'data-language': language },
            { code: true, fence: end - to, inclusiveStart: true },
          ),
        )
        const label = document.createElement('input')
        label.className = 'code-language'
        label.setAttribute('aria-label', '代码语言')
        label.placeholder = '纯文本'
        label.title = '代码语言 · Ctrl+Enter 离开代码块'
        label.value = language
        label.readOnly = !o.writable
        label.onkeydown = (e) => {
          if (e.isComposing) return
          if (e.key === 'Escape') label.value = language
          if (e.key === 'Escape' || e.key === 'Enter') label.blur()
        }
        label.onchange = () => {
          if (!o.writable || label.value === language) return
          if (label.value.includes('`') || (tilde && label.value.startsWith('~'))) {
            label.value = language
            return
          }
          const pos = view.posAtDOM(
            label.parentNode!,
            Array.prototype.indexOf.call(label.parentNode!.childNodes, label),
          )
          const code = decorations.find(pos - (end - to), pos, (s) => s.code)[0]
          if (!code) return
          view.dispatch(
            view.state.tr.insertText(label.value, code.from - 1 - language.length, code.from - 1),
          )
          // The widget can receive another change before the save refreshes decorations.
          language = label.value
        }
        widget(end, label, `language:${b.id}:${tilde}:${language}:${end - to}`)
        return
      }
      for (const [a, z] of p.syntax) {
        if (
          a === start &&
          (b.style.level || b.style.listKind || b.style.quoteDepth) &&
          b.kind === 'textBlock'
        ) {
          items.push(
            Decoration.inline(
              a + 1,
              z + 1,
              { class: 'syntax' },
              {
                prefix: projection.text.slice(a, z),
                continuation: b.continuation,
              },
            ),
          )
        } else inline(a, z, 'syntax')
      }
      if (b.kind === 'mathBlock') {
        equation(start + 2, end - 2, b.text, true)
        return
      }
      if (b.style.type === 'rule' || b.style.type === 'setext') {
        inline(start, end, b.style.type === 'rule' ? 'md-rule' : 'syntax')
        return
      }
      if (b.style.level) inline(start, end, 'heading', `font-size:${30 - b.style.level * 2}px`)
      if (b.style.quoteDepth) inline(start, end, 'quote')
      if (b.style.listKind) {
        const task = b.style.listKind === 'task'
        const el = document.createElement(task ? 'input' : 'span')
        if (el instanceof HTMLInputElement) {
          el.type = 'checkbox'
          el.setAttribute('aria-label', '完成任务')
          el.disabled = !o.writable
          el.checked = b.checked
          el.onchange = () => o.check(b.id!, !b.checked)
        } else el.textContent = b.style.listKind === 'ordered' ? `${b.style.start}. ` : '• '
        el.style.marginInlineStart = `${Math.min(150, (b.style.depth ?? 0) * 16) / 12}em`
        widget(
          start,
          el,
          `list:${b.id}:${b.checked}:${i}:${b.style.listKind}:${b.style.start}:${b.style.depth}`,
        )
      }
      for (const span of runs(b)) {
        if (!Object.keys(span.attrs).length) continue
        const a = sourceOffset(p, span.start, true),
          z = sourceOffset(p, span.end, false)
        if (span.attrs.lineBreak) {
          inline(a, z, 'syntax')
          widget(a, document.createElement('br'), 'break:' + a)
        } else if (span.attrs.hidden) inline(a, z, 'syntax')
        else if (span.attrs.math && !span.attrs.code)
          equation(a, z, b.text.slice(span.start, span.end), false)
        else
          inline(
            a,
            z,
            Object.keys(span.attrs).join(' '),
            '',
            String(span.attrs.link ?? span.attrs.relative ?? ''),
          )
      }
    })
    for (const key of formulas.keys()) if (!used.has(key)) formulas.delete(key)
    if (
      editing &&
      !editing.display &&
      !items.some((d) => d.spec.inlineMath && d.from === editing!.from && d.to === editing!.to)
    )
      stopEditing()
    // create consumes the input array, replacing nested decorations with null.
    decorations = DecorationSet.create(view.state.doc, items)
    inlineAtCaret()
    cancelAnimationFrame(frame)
    present()
    colors.paint(view.dom)
  }
  refresh(o.doc)
  return {
    caretTop: () => view.coordsAtPos(view.state.selection.head).top,
    positions: () => positions,
    read: () => view.state.doc.textContent,
    refresh,
    selection() {
      // Keyboard selection can change before the browser posts selectionchange.
      const sel = view.dom.ownerDocument.getSelection()
      if (
        sel?.anchorNode &&
        sel.focusNode &&
        view.dom.contains(sel.anchorNode) &&
        view.dom.contains(sel.focusNode)
      ) {
        const anchor = view.posAtDOM(sel.anchorNode, sel.anchorOffset) - 1
        const head = view.posAtDOM(sel.focusNode, sel.focusOffset) - 1
        if (
          Math.min(anchor, head) >= 0 &&
          Math.max(anchor, head) <= view.state.doc.content.size - 2
        )
          return { anchor, head }
      }
      return { anchor: view.state.selection.anchor - 1, head: view.state.selection.head - 1 }
    },
    insert(from, to, text, s) {
      const tr = view.state.tr.insertText(text, from + 1, to + 1)
      view.dispatch(
        tr.setSelection(TextSelection.create(tr.doc, s.anchor + 1, s.head + 1)).scrollIntoView(),
      )
      if (text.startsWith('\n$$') || (text.startsWith('$') && text.endsWith('$'))) {
        editing = { from: s.anchor + 1, to: s.head + 1, display: text.startsWith('\n$$') }
        redraw()
      }
    },
    focus: () => view.focus(),
    destroy: () => {
      cancelAnimationFrame(frame)
      resize.disconnect()
      bubble?.remove()
      colors.clear()
      view.destroy()
    },
  }
}
class ObjectWidget extends WidgetType {
  constructor(private el: HTMLElement) {
    super()
  }
  toDOM() {
    return this.el
  }
}
export function source(o: Options): Surface {
  const objects = CodeDecoration.set(
    o.doc.parts.flatMap((p, i) =>
      atomic(p.block)
        ? [
            CodeDecoration.replace({
              widget: new ObjectWidget(o.object(i)),
            }).range(p.start, p.end),
          ]
        : [],
    ),
  )
  const field = StateField.define<typeof objects>({
    create: () => objects,
    update: (old, tr) => old.map(tr.changes),
    provide: (f) => [
      CodeView.decorations.from(f),
      CodeView.atomicRanges.of((v) => v.state.field(f)),
    ],
  })
  function positions(state: CodeState) {
    const result: number[] = []
    for (const it = state.field(field).iter(); it.value; it.next()) result.push(it.from)
    return result
  }
  const view = new CodeView({
    parent: o.root,
    doc: o.doc.text,
    selection: o.selection,
    extensions: [
      CodeState.changeFilter.of(
        (tr) =>
          !tr.docChanged ||
          !!mapObjects(o, positions(tr.startState), tr.newDoc.toString(), (p, side) => tr.changes.mapPos(p, side)),
      ),
      CodeState.readOnly.of(!o.writable),
      CodeView.editable.of(o.writable),
      CodeView.lineWrapping,
      markdown(),
      drawSelection(),
      keymap.of(defaultKeymap),
      CodeView.contentAttributes.of({ 'aria-label': 'Markdown 源码' }),
      field,
      CodeView.updateListener.of((u) => {
        if (u.docChanged) o.input(u.state.doc.toString())
        else if (u.selectionSet) o.boundary()
      }),
    ],
  })
  return {
    caretTop: () => view.coordsAtPos(view.state.selection.main.head)?.top,
    positions: () => positions(view.state),
    read: () => view.state.doc.toString(),
    selection: () => view.state.selection.main,
    insert(from, to, text, selection) {
      view.dispatch({
        changes: { from, to, insert: text },
        selection,
        scrollIntoView: true,
      })
    },
    refresh: () => {},
    focus: () => view.focus(),
    destroy: () => view.destroy(),
  }
}
