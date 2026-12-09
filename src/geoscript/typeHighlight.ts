const TYPE_NAMES = new Set(
  'int float num bool str nil vec2 vec3 vec4 mat4 mesh path sdf2d texture light material sampler map seq fn any'.split(
    ' '
  )
);

/**
 * A Geoscript type as highlighted spans.  The editor's grammar sees a type as one token, so
 * this is a scan of its own: names, `label:` inside a function type, and punctuation.
 */
export const renderType = (text: string): HTMLSpanElement => {
  const root = document.createElement('span');
  root.className = 'cm-ty';
  for (const m of text.matchAll(/([A-Za-z_][A-Za-z0-9_]*)|\s+|[^A-Za-z_\s]+/g)) {
    const word = m[1];
    const after = text.slice(m.index + m[0].length);
    let cls = 'cm-ty-punct';
    if (word === 'where') {
      cls = 'cm-ty-kw';
    } else if (word && TYPE_NAMES.has(word)) {
      cls = 'cm-ty-name';
    } else if (word && /^[A-Z]/.test(word)) {
      cls = 'cm-ty-var';
    } else if (word && /^\??:/.test(after)) {
      cls = 'cm-ty-label';
    } else if (word) {
      cls = 'cm-ty-var';
    }
    const span = document.createElement('span');
    span.className = cls;
    span.textContent = m[0];
    root.append(span);
  }
  return root;
};
