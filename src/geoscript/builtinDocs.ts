import type {
  BuiltinDocs,
  CallbackParamDocs,
  ParamDocs,
  PipelineHelp,
  SignatureDocs,
} from './analysisClient';
import { renderType } from './typeHighlight';

export interface DocsRenderOpts {
  activeSignature: number;
  /** Per-signature index of the param to highlight. */
  activeParams?: (number | null)[];
  /** Per-signature: whether the args typed so far could still fit it. */
  compatible?: boolean[];
  pipeline?: PipelineHelp;
  /** Signature help mode: signature line + the active param's docs only. */
  compact?: boolean;
  onSelectSignature?: (ix: number) => void;
}

const el = <K extends keyof HTMLElementTagNameMap>(tag: K, cls: string, text?: string) => {
  const e = document.createElement(tag);
  e.className = cls;
  if (text !== undefined) {
    e.textContent = text;
  }
  return e;
};

/** Inline `code` spans and **bold** runs; newlines become line breaks. */
const renderInline = (text: string): DocumentFragment => {
  const frag = document.createDocumentFragment();
  let last = 0;
  for (const m of text.matchAll(/`([^`]+)`|\*\*([^*]+)\*\*|\n/g)) {
    if (m.index > last) {
      frag.append(text.slice(last, m.index));
    }
    if (m[1] !== undefined) {
      frag.append(el('code', '', m[1]));
    } else if (m[2] !== undefined) {
      frag.append(el('strong', '', m[2]));
    } else {
      frag.append(document.createElement('br'));
    }
    last = m.index + m[0].length;
  }
  if (last < text.length) {
    frag.append(text.slice(last));
  }
  return frag;
};

const LIST_ITEM = /^(\s*)(?:[-*]|\d+\.)\s+(.*)$/;

/** Lines that all look like list items become nested `ul`/`ol` by indentation. */
const renderList = (lines: string[]): HTMLElement => {
  const root = el(/^\s*\d+\./.test(lines[0]) ? 'ol' : 'ul', 'md-list');
  const stack: { indent: number; list: HTMLElement }[] = [{ indent: -1, list: root }];
  for (const line of lines) {
    const m = LIST_ITEM.exec(line)!;
    const indent = m[1].length;
    while (stack.length > 1 && indent <= stack[stack.length - 1].indent) {
      stack.pop();
    }
    const top = stack[stack.length - 1];
    if (indent > top.indent && top.list.lastElementChild && indent > 0 && top.indent >= 0) {
      const sub = el(/^\s*\d+\./.test(line) ? 'ol' : 'ul', 'md-list');
      top.list.lastElementChild.append(sub);
      stack.push({ indent, list: sub });
    } else if (stack.length === 1) {
      top.indent = indent;
    }
    const li = el('li', '');
    li.append(renderInline(m[2]));
    stack[stack.length - 1].list.append(li);
  }
  return root;
};

/**
 * Markdown subset for builtin docs: paragraphs split by blank lines, `- ` / `1. ` lists (nested by
 * indentation), ``` fenced code, and the inline forms above. Text without any block syntax renders
 * inline so it can sit after a dash on a param line.
 */
export const renderRichText = (text: string): DocumentFragment => {
  const frag = document.createDocumentFragment();
  if (!/\n\s*\n|^\s*(?:[-*]|\d+\.)\s|```/m.test(text)) {
    frag.append(renderInline(text));
    return frag;
  }
  const blocks = text.split(/\n[ \t]*\n/);
  for (const block of blocks) {
    const lines = block.split('\n').filter(l => l.trim().length > 0);
    if (lines.length === 0) {
      continue;
    }
    if (lines[0].trim().startsWith('```')) {
      const body = lines.slice(1, lines[lines.length - 1].trim().startsWith('```') ? -1 : undefined);
      const pre = el('pre', 'md-pre');
      pre.append(el('code', '', body.join('\n')));
      frag.append(pre);
      continue;
    }
    // A block may mix a lead line with the bullets under it: emit runs of each kind in order.
    let run: string[] = [];
    let runIsList = false;
    const flush = () => {
      if (run.length === 0) {
        return;
      }
      if (runIsList) {
        frag.append(renderList(run));
      } else {
        const p = el('p', 'md-p');
        p.append(renderInline(run.join('\n')));
        frag.append(p);
      }
      run = [];
    };
    for (const line of lines) {
      const isItem = LIST_ITEM.test(line);
      if (run.length > 0 && isItem !== runIsList) {
        flush();
      }
      runIsList = isItem;
      run.push(line);
    }
    flush();
  }
  return frag;
};

/** Svelte action: `use:richText={text}`. */
export const richText = (node: HTMLElement, text: string) => {
  const set = (t: string) => node.replaceChildren(renderRichText(t));
  set(text);
  return { update: set };
};

const typed = (cls: string, lead: string, ty: string) => {
  const span = el('span', cls, lead);
  span.append(renderType(ty));
  return span;
};

const renderParamHead = (p: Pick<ParamDocs, 'name' | 'ty' | 'default'>, withDefault: boolean): Node[] => {
  const nodes: Node[] = [el('span', 'cm-docs-param-name', p.name || '…'), typed('cm-docs-type', ': ', p.ty)];
  if (withDefault && p.default != null) {
    nodes.push(el('span', 'cm-docs-default', ` = ${p.default}`));
  }
  return nodes;
};

const SIG_INLINE_MAX = 110;
const PARAM_INLINE_MAX = 60;

/** `inline` wraps only between params; `names` drops types (the full view lists them below); `stacked` is one param per row. */
type SigLayout = 'inline' | 'names' | 'stacked';

/** Compact (signature help) shows defaults inline and has no param list to defer types to. */
const pickLayout = (name: string, sig: SignatureDocs, compact: boolean): SigLayout => {
  const lens = sig.params.map(
    p => p.name.length + 2 + p.ty.length + (compact && p.default != null ? p.default.length + 3 : 0)
  );
  if (
    name.length + lens.reduce((n, l) => n + l + 2, 2) <= SIG_INLINE_MAX &&
    lens.every(l => l <= PARAM_INLINE_MAX)
  ) {
    return 'inline';
  }
  return compact || !sig.params[0]?.name ? 'stacked' : 'names';
};

const renderSignatureLine = (
  name: string,
  sig: SignatureDocs,
  layout: SigLayout,
  activeParam: number | null,
  withDefaults: boolean,
  pipedParam: number | null = null
) => {
  const line = el('div', `cm-docs-sig cm-docs-sig-${layout}`);
  line.append(el('span', 'cm-docs-fn', name), '(');
  sig.params.forEach((p, i) => {
    const span = el(
      layout === 'stacked' ? 'div' : 'span',
      i === activeParam ? 'cm-docs-param cm-docs-param-active' : 'cm-docs-param'
    );
    if (i === pipedParam) {
      span.classList.add('cm-docs-param-piped');
      span.title = 'Supplied by the pipeline';
    }
    span.append(
      ...(layout === 'names' ? [el('span', 'cm-docs-param-name', p.name)] : renderParamHead(p, withDefaults))
    );
    if (i < sig.params.length - 1) {
      span.append(',');
      if (layout !== 'stacked') {
        line.append(span, ' ');
        return;
      }
    }
    line.append(span);
  });
  line.append(')');
  if (sig.return_type) {
    line.append(typed('cm-docs-ret', ' → ', sig.return_type));
  }
  return line;
};

const renderNav = (ix: number, count: number, keyHint: boolean, onSelect: (ix: number) => void) => {
  const nav = el('span', 'cm-docs-nav');
  nav.title = keyHint ? 'Switch overload (alt+↑ / alt+↓)' : 'Switch overload';
  const btn = (label: string, delta: number) => {
    const b = el('button', 'cm-docs-nav-btn', label);
    b.type = 'button';
    b.tabIndex = -1;
    b.addEventListener('mousedown', e => e.preventDefault());
    b.addEventListener('click', () => onSelect((ix + delta + count) % count));
    return b;
  };
  nav.append(btn('‹', -1), el('span', 'cm-docs-nav-count', `${ix + 1}/${count}`), btn('›', 1));
  return nav;
};

const renderDescription = (text: string, cls: string) => {
  const d = el('div', cls);
  d.append(renderRichText(text));
  return d;
};

const renderParamBody = (p: ParamDocs | CallbackParamDocs): Node[] => {
  const nodes: Node[] = [];
  if (p.description) {
    nodes.push(renderDescription(p.description, 'cm-docs-param-desc'));
  }
  if ('callback' in p && p.callback.length) {
    const list = el('div', 'cm-docs-callback');
    for (const param of p.callback) {
      list.append(renderParamEntry(param, false));
    }
    nodes.push(list);
  }
  return nodes;
};

const renderParamEntry = (p: ParamDocs | CallbackParamDocs, withDefault: boolean) => {
  const entry = el('div', 'cm-docs-param-entry');
  const head = el('div', 'cm-docs-param-head');
  head.append(...renderParamHead(p, withDefault));
  entry.append(head, ...renderParamBody(p));
  return entry;
};

export const renderDocsInto = (root: HTMLElement, docs: BuiltinDocs, opts: DocsRenderOpts) => {
  root.replaceChildren();
  const count = docs.signatures.length;
  if (count === 0) {
    root.append(el('div', 'cm-docs-sig', docs.name));
    return;
  }
  const ix = Math.min(opts.activeSignature, count - 1);
  const sig = docs.signatures[ix];
  const activeParam = opts.activeParams?.[ix] ?? null;
  const pipeline = opts.pipeline;
  const pipedParam = pipeline?.params[ix] ?? null;

  const compact = !!opts.compact;
  const header = el('div', 'cm-docs-header');
  if (count > 1) {
    header.append(renderNav(ix, count, compact, i => opts.onSelectSignature?.(i)));
  }
  const layout = pickLayout(docs.name, sig, compact);
  const sigLine = renderSignatureLine(docs.name, sig, layout, activeParam, compact, pipedParam);
  if (opts.compatible?.[ix] === false) {
    sigLine.classList.add('cm-docs-sig-incompatible');
    sigLine.title = "The arguments given so far don't fit this overload";
  }
  header.append(sigLine);
  root.append(header);

  if (compact) {
    if (pipeline) {
      const line = el('div', 'cm-docs-pipeline');
      const target = pipedParam === null ? null : sig.params[pipedParam];
      if (target) {
        line.append(el('code', '', target.name), ' ← ');
      } else {
        line.append(pipeline.uncertain ? 'Possible pipeline input: ' : 'Pipeline input: ');
      }
      line.append(el('code', '', pipeline.label), ` (${pipeline.ty ?? 'type unknown'})`);
      root.append(line);
      const kwargs = pipeline.available_kwargs[ix] ?? [];
      if (activeParam === null && kwargs.length) {
        const available = el('div', 'cm-docs-available-kwargs', 'Available keywords: ');
        kwargs.forEach((name, i) => {
          if (i) available.append(', ');
          available.append(el('code', '', `${name}=`));
        });
        root.append(available);
      }
    }
    const p = activeParam === null ? null : sig.params[activeParam];
    if (p && layout === 'stacked') {
      const body = renderParamBody(p);
      if (body.length) {
        const inline = el('div', 'cm-docs-param-docs');
        inline.append(...body);
        sigLine.children[activeParam! + 1].append(inline);
      }
    } else if (p) {
      const entry = renderParamEntry(p, false);
      entry.classList.add('cm-docs-active-param');
      root.append(entry);
    } else if (sig.description && !pipeline) {
      root.append(renderDescription(sig.description, 'cm-docs-desc cm-docs-desc-dim'));
    }
    return;
  }

  root.append(el('div', 'cm-docs-meta', docs.module ? `builtin · ${docs.module}` : 'builtin'));
  if (sig.description) {
    root.append(renderDescription(sig.description, 'cm-docs-desc'));
  }
  if (sig.params.length > 0 && sig.params[0].name) {
    const list = el('div', 'cm-docs-params');
    list.append(...sig.params.map(p => renderParamEntry(p, true)));
    root.append(list);
  }
};
