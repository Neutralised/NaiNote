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
import { typeset } from '../math'
import { atomic, sourceOffset, type Document, type Selection } from './document'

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
type Options = {
  root: HTMLElement
  doc: Document
  selection: Selection
  writable: boolean
  boundary: () => void
  input: (text: string) => void
  object: (index: number) => HTMLElement
  check: (index: number) => void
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
function track(o: Options) {
  let positions = o.doc.parts.filter((p) => atomic(p.block)).map((p) => p.start)
  return {
    positions: () => positions,
    update(text: string, map: (p: number, side: number) => number) {
      const next = positions.map((p) => map(p, 1))
      if (
        next.some(
          (p, i) =>
            map(positions[i] + 1, -1) !== p + 1 ||
            text[p] !== '\ufffc' ||
            (p > 0 && text[p - 1] !== '\n') ||
            (p + 1 < text.length && text[p + 1] !== '\n'),
        )
      ) {
        o.protected()
        return false
      }
      positions = next
      return true
    },
  }
}
export function instant(o: Options): Surface {
  const objects = track(o)
  const body = schema.node('body', null, o.doc.text ? schema.text(o.doc.text) : undefined)
  const doc = schema.node('doc', null, body)
  const range = (s: Selection) => TextSelection.create(doc, s.anchor + 1, s.head + 1)
  let decorations = DecorationSet.empty
  let editing: { from: number; to: number } | undefined
  const formulas = new Map<string, string>()
  function stopEditing() {
    if (!editing) return
    editing = undefined
    view.dom.querySelectorAll('.editing-tex').forEach((n) => n.classList.remove('editing-tex'))
  }
  const view = new EditorView(o.root, {
    state: EditorState.create({ doc, selection: range(o.selection) }),
    editable: () => o.writable,
    attributes: {
      'aria-label': '即时编辑正文',
      role: 'textbox',
      'aria-multiline': 'true',
    },
    decorations: () => decorations,
    handleDOMEvents: {
      blur() {
        stopEditing()
        return false
      },
      beforeinput(v, e) {
        if (!o.writable || e.isComposing || !e.cancelable) return false
        if (
          e.inputType === 'insertParagraph' ||
          e.inputType === 'insertLineBreak' ||
          (e.inputType === 'insertText' && e.data)
        ) {
          // Android can update the native selection before ProseMirror sees selectionchange.
          // Use the input event's actual replacement range after IME confirmation.
          const target = e.getTargetRanges?.()[0]
          const from = target
            ? v.posAtDOM(target.startContainer, target.startOffset)
            : v.state.selection.from
          const to = target
            ? v.posAtDOM(target.endContainer, target.endOffset)
            : v.state.selection.to
          const text = e.data?.replace(/\r\n?/g, '\n') || '\n'
          e.preventDefault()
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
      if (e.isComposing || v.composing || !o.writable) return false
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
      if (e.key !== 'Enter') return false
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
      if (
        tr.docChanged &&
        !objects.update(tr.doc.textContent, (p, side) => tr.mapping.map(p + 1, side) - 1)
      ) {
        view.updateState(view.state)
        return
      }
      if (!tr.docChanged && tr.selectionSet && !tr.selection.eq(view.state.selection)) o.boundary()
      if (tr.docChanged) decorations = decorations.map(tr.mapping, tr.doc)
      if (editing) {
        editing = {
          from: tr.mapping.map(editing.from, -1),
          to: tr.mapping.map(editing.to, 1),
        }
        if (tr.selection.from < editing.from || tr.selection.to > editing.to) stopEditing()
      }
      view.updateState(view.state.apply(tr))
      if (tr.docChanged) o.input(tr.doc.textContent)
      else if (o.writable && !editing && tr.selectionSet && tr.selection.empty) {
        const { node } = view.domAtPos(tr.selection.head)
        const span = (node instanceof Element ? node : node.parentElement)?.closest('.tex-source')
        const img = span?.previousElementSibling
        if (span && img?.classList.contains('equation')) {
          const from = view.posAtDOM(span, 0)
          editing = { from, to: from + (span.textContent?.length ?? 0) }
          img.classList.add('editing-tex')
        }
      }
    },
  })
  function refresh(projection: Document) {
    if (view.state.doc.textContent !== projection.text) return
    const items: Decoration[] = []
    const used = new Set<string>()
    function inline(a: number, b: number, cls: string, style = '', title = '') {
      if (a < b) items.push(Decoration.inline(a + 1, b + 1, { class: cls, style, title }))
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
      const img = document.createElement('img')
      try {
        const key = display + tex
        let svg = formulas.get(key)
        if (!svg) {
          svg = typeset(tex, display).svg
          formulas.set(key, svg)
        }
        used.add(key)
        img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg)
      } catch {
        inline(a, b, 'invalid-formula', '', '无法排版，点击修改公式')
        return
      }
      img.alt = tex
      img.className = display ? 'equation display' : 'equation'
      img.title = '点击编辑公式'
      img.onmousedown = (e) => {
        e.preventDefault()
        if (!o.writable) return
        stopEditing()
        const pos = view.posAtDOM(
          img.parentNode!,
          Array.prototype.indexOf.call(img.parentNode!.childNodes, img),
        )
        const tr = view.state.tr
        view.dispatch(tr.setSelection(TextSelection.create(tr.doc, pos, pos + tex.length)))
        view.focus()
        editing = { from: pos, to: pos + tex.length }
        img.classList.add('editing-tex')
      }
      if (editing?.from === a + 1) img.classList.add('editing-tex')
      inline(a, b, 'tex-source')
      widget(a, img, `math:${display}:${tex}:${a}`)
    }
    projection.parts.forEach((p, i) => {
      const { block: b, start, end } = p
      if (atomic(b)) {
        inline(start, end, 'syntax')
        // Leave the text anchor before the non-editable widget for Chromium IMEs.
        widget(end, o.object(i), 'object:' + b.id)
        return
      }
      for (const [a, z] of p.syntax) inline(a, z, 'syntax')
      if (b.kind === 'mathBlock') {
        equation(start + 2, end - 2, b.text, true)
        return
      }
      if (b.kind === 'codeBlock') {
        inline(p.syntax[0][1], p.syntax.at(-1)![0], 'fenced')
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
          el.onchange = () => o.check(i)
        } else el.textContent = b.style.listKind === 'ordered' ? `${b.style.start}. ` : '• '
        widget(start, el, `list:${b.id}:${b.checked}:${i}:${b.style.listKind}`)
      }
      for (const span of b.spans) {
        const a = sourceOffset(p, span.start, true),
          z = sourceOffset(p, span.end, false)
        if (span.attrs.math && !span.attrs.code)
          equation(a, z, b.text.slice(span.start, span.end), false)
        else inline(a, z, Object.keys(span.attrs).join(' '), '', String(span.attrs.link ?? ''))
      }
    })
    for (const key of formulas.keys()) if (!used.has(key)) formulas.delete(key)
    decorations = DecorationSet.create(view.state.doc, items)
    view.setProps({ decorations: () => decorations })
  }
  refresh(o.doc)
  return {
    caretTop: () => view.coordsAtPos(view.state.selection.head).top,
    positions: objects.positions,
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
    },
    focus: () => view.focus(),
    destroy: () => view.destroy(),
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
  const tracker = track(o)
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
  const view = new CodeView({
    parent: o.root,
    doc: o.doc.text,
    selection: o.selection,
    extensions: [
      CodeState.changeFilter.of(
        (tr) =>
          !tr.docChanged ||
          tracker.update(tr.newDoc.toString(), (p, side) => tr.changes.mapPos(p, side)),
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
    positions: tracker.positions,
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
