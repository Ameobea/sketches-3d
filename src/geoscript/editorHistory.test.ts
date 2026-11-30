// Run with: yarn tsx --test src/geoscript/editorHistory.test.ts

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { undo } from '@codemirror/commands';
import { EditorState, type TransactionSpec } from '@codemirror/state';

import { buildResettableHistory } from './editorHistory';

test('undo cannot rewind past a doc swap, but still undoes edits made after it', () => {
  const { extension, resetSpecs } = buildResettableHistory();
  let state = EditorState.create({ doc: 'tab a', extensions: [extension] });
  const dispatch = (spec: TransactionSpec) => (state = state.update(spec).state);
  const undoAll = () => {
    for (let i = 0; i < 5; i += 1) {
      undo({ state, dispatch: tr => (state = tr.state) });
    }
  };

  dispatch({ changes: { from: 0, to: state.doc.length, insert: 'tab b' } });
  resetSpecs().forEach(dispatch);
  undoAll();
  assert.equal(state.doc.toString(), 'tab b');

  dispatch({ changes: { from: 0, insert: 'edit ' } });
  undoAll();
  assert.equal(state.doc.toString(), 'tab b');
});
