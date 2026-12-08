import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
import type { Extension } from '@codemirror/state';
import {
  Decoration,
  EditorView,
  MatchDecorator,
  ViewPlugin,
  type DecorationSet,
  type ViewUpdate,
} from '@codemirror/view';
import { tags as t } from '@lezer/highlight';

import './editorFont.css';

export const codeFont = "'JetBrains Mono', 'IBM Plex Mono', 'Hack', 'Roboto Mono', monospace";
export const uiFont = "'IBM Plex Mono', 'Hack', 'Roboto Mono', monospace";

// Syntax palette adapted from the Plastic VS Code theme (deprioritised punctuation variant).
const bg = '#1c1c1c';
const panelBg = '#161616';
const fg = '#a9b2c3';
const fgBright = '#c6ccd7';
const muted = '#5f6672';
const faint = '#474c56';
const accent = '#1085ff';
const red = '#e06c75';
const green = '#98c379';
const yellow = '#e5c07b';
const blue = '#61afef';
const cyan = '#56b6c2';
const purple = '#b57edc';
const orange = '#d19a66';

export const typeColors = { name: yellow, variable: blue, label: fgBright, keyword: red, punctuation: muted };

const chrome = (readonly: boolean) =>
  EditorView.theme(
    {
      '&': { color: fg, backgroundColor: bg },
      '&.cm-focused': { outline: 'none' },
      '.cm-scroller': { fontFamily: codeFont, lineHeight: '1.5', fontVariantLigatures: 'contextual' },
      '.cm-content': { caretColor: fgBright, padding: '6px 0', cursor: 'text' },
      '.cm-line': { padding: '0 10px 0 6px' },
      '.cm-cursor, .cm-dropCursor': {
        borderLeft: `2px solid ${fgBright}`,
        marginLeft: '-1px',
        ...(readonly ? { display: 'none !important' } : {}),
      },
      '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': {
        backgroundColor: 'rgba(120, 150, 200, 0.26) !important',
      },
      '.cm-activeLine': { backgroundColor: readonly ? 'transparent' : 'rgba(169, 178, 195, 0.06)' },
      '.cm-selectionMatch': { backgroundColor: 'rgba(169, 178, 195, 0.13)' },
      '&.cm-focused .cm-matchingBracket, &.cm-focused .cm-matchingBracket *': { color: '#fff' },
      '&.cm-focused .cm-matchingBracket': {
        backgroundColor: 'rgba(16, 133, 255, 0.28)',
        outline: `1px solid ${accent}`,
      },
      '&.cm-focused .cm-nonmatchingBracket': {
        backgroundColor: 'rgba(215, 78, 66, 0.25)',
        outline: '1px solid #d74e42',
      },
      '&.cm-focused .cm-enclosingBracket, &.cm-focused .cm-enclosingBracket *': { color: fgBright },
      '&.cm-focused .cm-enclosingBracket': { boxShadow: `inset 0 -1px ${accent}` },
      '.cm-searchMatch': {
        backgroundColor: 'rgba(229, 192, 123, 0.16)',
        outline: '1px solid rgba(229, 192, 123, 0.45)',
      },
      '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: 'rgba(229, 192, 123, 0.42)' },

      '.cm-gutters': { backgroundColor: bg, color: faint, border: 'none', borderRight: '1px solid #2a2a2a' },
      '.cm-lineNumbers .cm-gutterElement': { padding: '0 3px 0 5px' },
      '.cm-activeLineGutter': { backgroundColor: 'transparent', color: readonly ? faint : fgBright },
      '.cm-foldGutter .cm-gutterElement': { padding: '0 2px 0 0', cursor: 'pointer' },
      '.cm-fold-marker': { opacity: '0', transition: 'opacity 0.12s' },
      '.cm-gutters:hover .cm-fold-marker, .cm-fold-marker-closed': { opacity: '1' },
      '.cm-fold-marker:hover, .cm-fold-marker-closed': { color: fgBright },
      '.cm-foldPlaceholder': {
        backgroundColor: 'rgba(255, 255, 255, 0.08)',
        border: '1px solid #444',
        borderRadius: '0',
        color: fg,
        margin: '0 3px',
        padding: '0 5px',
      },

      '.cm-panels': { backgroundColor: panelBg, color: '#ccc', fontFamily: uiFont, fontSize: '12px' },
      '.cm-panels.cm-panels-top': { borderBottom: '1px solid #444' },
      '.cm-panels.cm-panels-bottom': { borderTop: '1px solid #444' },
      '.cm-panel.cm-search': { padding: '6px 28px 4px 8px' },
      '.cm-panel.cm-search label': {
        fontSize: '12px',
        display: 'inline-flex',
        alignItems: 'center',
        gap: '4px',
      },
      '.cm-panel.cm-search [name=close]': {
        color: '#aaa',
        fontSize: '18px',
        padding: '2px 6px',
        cursor: 'pointer',
      },
      '.cm-panel.cm-search [name=close]:hover': { color: '#fff' },
      '.cm-textfield': {
        backgroundColor: '#222',
        border: '1px solid #555',
        borderRadius: '0',
        color: '#f0f0f0',
        fontFamily: 'inherit',
        fontSize: '12px',
        padding: '2px 5px',
      },
      '.cm-textfield:focus': { outline: 'none', borderColor: '#aaa' },
      '.cm-button': {
        backgroundImage: 'none',
        backgroundColor: '#2a2a2a',
        border: '1px solid #666',
        borderRadius: '0',
        color: '#f0f0f0',
        fontFamily: 'inherit',
        fontSize: '12px',
        padding: '2px 8px',
      },
      '.cm-button:hover': { backgroundColor: '#3d3d3d' },
      '.cm-button:active': { backgroundImage: 'none', backgroundColor: '#444' },

      '.cm-tooltip': {
        backgroundColor: panelBg,
        border: '1px solid #555',
        borderRadius: '0',
        color: '#ccc',
        boxShadow: '0 4px 14px rgba(0, 0, 0, 0.55)',
      },
      '.cm-tooltip.cm-tooltip-autocomplete > ul': {
        fontFamily: codeFont,
        fontSize: '13px',
        maxHeight: '17em',
        minWidth: '240px',
        maxWidth: 'min(620px, 90vw)',
      },
      '.cm-tooltip.cm-tooltip-autocomplete > ul > li': { padding: '2px 10px 2px 4px', lineHeight: '1.5' },
      '.cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]': {
        backgroundColor: '#2b3038',
        color: '#fff',
      },
      '.cm-completionIcon': { width: '1.1em', paddingRight: '0.5em', opacity: '0.45' },
      '.cm-completionMatchedText': { textDecoration: 'none', color: blue },
      '.cm-completionDetail': { fontStyle: 'normal', color: '#737b88', marginLeft: '0.6em' },
      '.cm-tooltip.cm-completionInfo': {
        padding: '6px 9px',
        fontFamily: uiFont,
        fontSize: '12px',
        lineHeight: '1.45',
        color: '#bbb',
        maxWidth: '380px',
      },
      '.cm-diagnostic': {
        padding: '4px 10px 4px 8px',
        borderLeftWidth: '2px',
        fontFamily: uiFont,
        fontSize: '13px',
        lineHeight: '1.45',
      },
      '.cm-diagnostic-error': { borderLeftColor: '#d74e42' },
      '.cm-diagnostic-warning': { borderLeftColor: yellow },
      '.cm-diagnostic-info': { borderLeftColor: blue },
      '.cm-tooltip-hover .cm-tooltip-section:not(:first-child)': { borderTop: '1px solid #333' },
    },
    { dark: true }
  );

const highlight = HighlightStyle.define([
  { tag: [t.keyword, t.operatorKeyword, t.controlOperator, t.self], color: red },
  { tag: t.operator, color: fg },
  { tag: [t.name, t.propertyName, t.labelName], color: fgBright },
  { tag: [t.function(t.variableName), t.function(t.propertyName), t.macroName], color: purple },
  // types hold `<|` and `>|`, which the font would otherwise join into arrows
  { tag: [t.typeName, t.className, t.tagName], color: yellow, fontVariantLigatures: 'none' },
  { tag: [t.standard(t.name), t.namespace, t.modifier], color: blue },
  { tag: [t.literal, t.atom, t.color, t.constant(t.name), t.escape, t.special(t.string)], color: cyan },
  { tag: [t.string, t.character, t.regexp], color: green },
  { tag: [t.attributeName, t.meta, t.url], color: orange },
  { tag: t.punctuation, color: muted },
  { tag: t.comment, color: muted, fontStyle: 'italic' },
  { tag: t.invalid, color: '#d74e42' },
]);

// The font joins `<|` and `>|` into arrows and has no switch for single ligatures.  Types use
// both, and while one is being typed the grammar does not yet know it is a type.
const unjoined = new MatchDecorator({
  regexp: /<\||>\|/g,
  decoration: Decoration.mark({ attributes: { style: 'font-variant-ligatures: none' } }),
});

const noPipeArrows = ViewPlugin.fromClass(
  class {
    deco: DecorationSet;

    constructor(view: EditorView) {
      this.deco = unjoined.createDeco(view);
    }

    update(update: ViewUpdate) {
      this.deco = unjoined.updateDeco(update, this.deco);
    }
  },
  { decorations: plugin => plugin.deco }
);

export const buildEditorTheme = (readonly: boolean): Extension => [
  chrome(readonly),
  syntaxHighlighting(highlight),
  noPipeArrows,
];
