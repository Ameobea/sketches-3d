import {
  acceptCompletion,
  autocompletion,
  closeBrackets,
  closeBracketsKeymap,
  completionKeymap,
} from '@codemirror/autocomplete';
import { defaultKeymap, historyKeymap, indentWithTab } from '@codemirror/commands';
import { buildResettableHistory } from './editorHistory';
import {
  bracketMatching,
  foldGutter,
  foldKeymap,
  foldNodeProp,
  foldInside,
  indentNodeProp,
  indentOnInput,
  LRLanguage,
  LanguageSupport,
  syntaxTree,
  type Language,
  continuedIndent,
  delimitedIndent,
} from '@codemirror/language';
import { lintKeymap, linter, type Diagnostic } from '@codemirror/lint';
import { highlightSelectionMatches, search, searchKeymap } from '@codemirror/search';
import { Compartment, EditorState, Prec, type Extension } from '@codemirror/state';
import {
  crosshairCursor,
  drawSelection,
  dropCursor,
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
  keymap,
  lineNumbers,
  rectangularSelection,
  type KeyBinding,
} from '@codemirror/view';

import { NodeProp } from '@lezer/common';

import { buildEditorTheme } from './editorTheme';
import { enclosingBrackets } from './enclosingBrackets';
import { parser as geoscriptParser } from './parser/geoscript';
import { filterNils } from '../viz/util/util';

const buildGeoscriptLanguage = (): { language: Language } => {
  const parserWithMetadata = geoscriptParser.configure({
    props: [
      foldNodeProp.add({ 'BlockExpr MapExpr ArrayExpr': foldInside }),
      // `@detectDelim` can't see the external tight-postfix tokens, so call parens and index
      // brackets would otherwise never pair up for bracket matching.
      NodeProp.closedBy.add({ TightLParen: [')'], TightLBrack: [']'] }),
      NodeProp.openedBy.add({ ')': ['(', 'TightLParen'], ']': ['[', 'TightLBrack'] }),
    ],
  });

  const geoscriptLang = LRLanguage.define({
    parser: parserWithMetadata,
    languageData: {
      commentTokens: { line: '//' },
    },
  });

  return { language: geoscriptLang };
};

export const buildGLSLLanguage = async (): Promise<LanguageSupport> => {
  const glslParser = await import('lezer-glsl').then(mod => mod.parser);

  const glslLanguage = LRLanguage.define({
    name: 'glsl',
    parser: glslParser.configure({
      props: [
        indentNodeProp.add({
          IfStatement: continuedIndent({ except: /^\s*({|else\b)/ }),
          CaseStatement: context => context.baseIndent + context.unit,
          BlockComment: () => null,
          CompoundStatement: delimitedIndent({ closing: '}' }),
          Statement: continuedIndent({ except: /^{/ }),
        }),
        foldNodeProp.add({
          'StructDeclarationList CompoundStatement': foldInside,
          BlockComment(tree) {
            return { from: tree.from + 2, to: tree.to - 2 };
          },
        }),
      ],
    }),
    languageData: {
      commentTokens: { line: '//', block: { open: '/*', close: '*/' } },
      indentOnInput: /^\s*(?:case |default:|\{|\})$/,
      closeBrackets: {
        stringPrefixes: ['L', 'u', 'U', 'u8', 'LR', 'UR', 'uR', 'u8R', 'R'],
      },
    },
  });

  return new LanguageSupport(glslLanguage);
};

interface BuildEditorArgs {
  container: HTMLElement;
  customKeymap?: readonly KeyBinding[];
  initialCode?: string;
  readonly?: boolean;
  lineNumbers?: boolean;
  onDocChange?: () => void;
  buildLanguage?: () => { language: Language } | LanguageSupport;
}

export const buildEditor = ({
  container,
  customKeymap,
  initialCode = '',
  readonly = false,
  onDocChange,
  buildLanguage = buildGeoscriptLanguage,
}: BuildEditorArgs) => {
  const lang = buildLanguage();
  const languageSupport = !!(lang as any).support
    ? (lang as LanguageSupport)
    : new LanguageSupport(lang.language);

  const syntaxErrorLinter = linter(view => {
    const diagnostics: Diagnostic[] = [];
    syntaxTree(view.state)
      .cursor()
      .iterate(({ type, from, to }) => {
        if (type.isError) {
          diagnostics.push({
            from,
            to,
            severity: 'error',
            message: 'Syntax error',
          });
        }
      });
    return diagnostics;
  });

  // CM history is per-EditorState; without a reset on doc swap, undo rewinds across swaps.
  const resettableHistory = buildResettableHistory();

  // Inlined basicSetup so `history()` can live in its own compartment.
  const baseExtensions: Extension[] = [
    lineNumbers(),
    highlightActiveLineGutter(),
    highlightSpecialChars(),
    resettableHistory.extension,
    foldGutter({
      markerDOM: open => {
        const marker = document.createElement('span');
        marker.className = open ? 'cm-fold-marker' : 'cm-fold-marker cm-fold-marker-closed';
        marker.textContent = open ? '⌄' : '›';
        return marker;
      },
    }),
    drawSelection(),
    dropCursor(),
    EditorState.allowMultipleSelections.of(true),
    indentOnInput(),
    bracketMatching(),
    enclosingBrackets,
    closeBrackets(),
    autocompletion(),
    rectangularSelection(),
    crosshairCursor(),
    highlightActiveLine(),
    highlightSelectionMatches(),
    search({ top: true }),
    keymap.of([
      ...closeBracketsKeymap,
      ...defaultKeymap,
      ...searchKeymap,
      ...historyKeymap,
      ...foldKeymap,
      ...completionKeymap,
      // Tab tries to accept an open completion first; falls through to
      // indentWithTab when no completion is showing.
      { key: 'Tab', run: acceptCompletion },
      indentWithTab,
      ...lintKeymap,
    ]),
  ];

  const extensions: Extension = filterNils([
    onDocChange
      ? EditorView.updateListener.of(update => {
          if (update.docChanged) {
            onDocChange();
          }
        })
      : null,
    customKeymap ? Prec.highest(keymap.of(customKeymap)) : null,
    baseExtensions,
    buildEditorTheme(readonly),
    languageSupport,
    syntaxErrorLinter,
    readonly ? EditorView.editable.of(false) : null,
    EditorState.allowMultipleSelections.of(true),
  ]);

  const analysisCompartment = new Compartment();
  const gizmoCompartment = new Compartment();
  const vectorizeCompartment = new Compartment();

  const editorState = EditorState.create({
    doc: initialCode,
    extensions: [
      extensions,
      analysisCompartment.of([]),
      gizmoCompartment.of([]),
      vectorizeCompartment.of([]),
    ],
  });

  const editorView = new EditorView({
    state: editorState,
    parent: container,
  });

  return {
    editorView,
    getCode: () => editorView.state.doc.toString(),
    setCode: (code: string) => {
      editorView.dispatch({
        changes: { from: 0, to: editorView.state.doc.length, insert: code },
      });
      localStorage.lastGeoscriptPlaygroundCode = code;
    },
    /** Hot-swap analysis extensions without recreating the editor. */
    setAnalysisExtensions: (exts: Extension[]) => {
      editorView.dispatch({ effects: analysisCompartment.reconfigure(exts) });
    },
    /** Hot-swap gizmo (inline chip/readout) extensions without recreating the editor. */
    setGizmoExtensions: (exts: Extension[]) => {
      editorView.dispatch({ effects: gizmoCompartment.reconfigure(exts) });
    },
    setVectorizeExtensions: (exts: Extension[]) => {
      editorView.dispatch({ effects: vectorizeCompartment.reconfigure(exts) });
    },
    /** Clears CM undo history; call after swapping the doc to a new logical source. */
    resetHistory: () => {
      for (const spec of resettableHistory.resetSpecs()) {
        editorView.dispatch(spec);
      }
    },
  };
};
