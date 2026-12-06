import { matchBrackets } from '@codemirror/language';
import { StateField, type EditorState } from '@codemirror/state';
import { Decoration, EditorView, type DecorationSet } from '@codemirror/view';

import { isNonCodePosition } from './editorContext';

const mark = Decoration.mark({ class: 'cm-enclosingBracket' });
const SCAN_LIMIT = 8000;

const findEnclosing = (state: EditorState): DecorationSet => {
  const sel = state.selection.main;
  const pos = sel.head;
  // a bracket adjacent to the cursor is `bracketMatching`'s to highlight; same probes as it uses
  const adjacent = [
    [pos, -1],
    [pos - 1, 1],
    [pos, 1],
    [pos + 1, -1],
  ] as const;
  if (
    !sel.empty ||
    adjacent.some(([p, dir]) => p >= 0 && p <= state.doc.length && matchBrackets(state, p, dir))
  ) {
    return Decoration.none;
  }
  const start = Math.max(0, pos - SCAN_LIMIT);
  const text = state.sliceDoc(start, pos);
  let depth = 0;
  for (let i = text.length - 1; i >= 0; i--) {
    const isOpen = '([{'.includes(text[i]);
    if ((!isOpen && !')]}'.includes(text[i])) || isNonCodePosition(state, start + i + 1)) {
      continue;
    }
    if (!isOpen) {
      depth++;
    } else if (depth-- === 0) {
      const m = matchBrackets(state, start + i, 1);
      return m?.matched && m.end
        ? Decoration.set([mark.range(m.start.from, m.start.to), mark.range(m.end.from, m.end.to)])
        : Decoration.none;
    }
  }
  return Decoration.none;
};

/** Marks the innermost bracket pair around the cursor when it isn't touching a bracket. */
export const enclosingBrackets = StateField.define<DecorationSet>({
  create: findEnclosing,
  update: (deco, tr) => (tr.docChanged || tr.selection ? findEnclosing(tr.state) : deco),
  provide: f => EditorView.decorations.from(f),
});
