import type { EditorView } from '@codemirror/view';

import { getAnalysisClient } from './analysisClient';

const isWs = (c: string | undefined) => c === ' ' || c === '\n' || c === '\t' || c === '\r';

/** The formatter mostly moves whitespace, so a position keeps its count of non-whitespace
 *  chars before it. */
const mapPos = (from: string, to: string, pos: number): number => {
  let n = 0;
  for (let i = 0; i < pos; i++) if (!isWs(from[i])) n++;
  let i = 0;
  for (; i < to.length && n > 0; i++) if (!isWs(to[i])) n--;
  if (!isWs(from[pos])) while (i < to.length && isWs(to[i])) i++;
  return i;
};

/** Formats the editor's source in place as one undoable change. Resolves to the error of a
 *  formatter bug; sources that don't parse are left alone silently. */
export const formatEditor = async (view: EditorView): Promise<string | null> => {
  const src = view.state.doc.toString();
  const res = await getAnalysisClient().format(src);
  if ('error' in res) return res.internal ? res.error : null;
  const out = res.formatted;
  // The doc may have changed during the worker round trip.
  if (out === src || view.state.doc.toString() !== src) return null;

  let p = 0;
  while (p < src.length && src[p] === out[p]) p++;
  let s = 0;
  while (s < src.length - p && s < out.length - p && src[src.length - 1 - s] === out[out.length - 1 - s]) s++;
  const { anchor, head } = view.state.selection.main;
  view.dispatch({
    changes: { from: p, to: src.length - s, insert: out.slice(p, out.length - s) },
    selection: { anchor: mapPos(src, out, anchor), head: mapPos(src, out, head) },
    userEvent: 'input.format',
  });
  return null;
};
