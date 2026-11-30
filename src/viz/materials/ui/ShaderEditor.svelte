<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import type { VertexAttrType } from 'src/viz/shaders/customShader.types';
  import type { EditorView } from 'codemirror';
  import type { KeyBinding } from '@codemirror/view';
  import { untrack } from 'svelte';
  import { buildEditor, buildGLSLLanguage } from 'src/geoscript/editor';
  import {
    buildDefaultShaders,
    editorSlotNames,
    shaderReference,
    type ShaderRefSection,
    type ShaderSlots,
  } from './shaderSlots';

  type State = { type: 'physical' | 'basic'; shaders: ShaderSlots };

  let {
    state: shaderState,
    onchange,
    onclose,
    pomEnabled = false,
    error = null,
    attrs = {},
    availableAttrs = {},
    onaddattr,
    uniforms = {},
  }: {
    state: State;
    onchange: (newState: State) => void;
    onclose: () => void;
    pomEnabled?: boolean;
    error?: string | null;
    /** Vertex attrs the material declares, name → GLSL type. */
    attrs?: Record<string, string>;
    /** Attrs on the meshes last rendered with the material, name → GLSL type. */
    availableAttrs?: Record<string, VertexAttrType>;
    onaddattr?: (name: string, type: VertexAttrType) => void;
    /** The material's custom uniforms, name → GLSL type. */
    uniforms?: Record<string, string>;
  } = $props();

  let referenceOpen = $state(true);
  const reference = $derived<ShaderRefSection[]>([
    ...shaderReference(shaderState.type),
    ...(shaderState.type === 'physical'
      ? [
          {
            title: 'vertex attrs',
            entries: Object.keys(attrs).length
              ? Object.entries(attrs).map(([name, t]) => ({ decl: `${t} v_${name}` }))
              : [{ decl: 'none declared', doc: "add them in the material's vertex attrs" }],
          },
        ]
      : []),
    ...(Object.keys(uniforms).length
      ? [
          {
            title: 'custom uniforms',
            entries: Object.entries(uniforms).map(([name, t]) => ({ decl: `${t} ${name}` })),
          },
        ]
      : []),
  ]);
  const undeclaredAttrs = $derived(Object.entries(availableAttrs).filter(([name]) => !(name in attrs)));

  let codemirrorContainer = $state<HTMLDivElement | null>(null);
  let editorView = $state<EditorView | null>(null);

  type ShaderName = keyof ShaderSlots;

  const shaderList = $derived<readonly ShaderName[]>(editorSlotNames(shaderState.type, pomEnabled));

  let activeShader = $state<ShaderName>('color');

  let localShaders = $state(untrack(() => ({ ...shaderState.shaders })));
  const initialShaders = untrack(() => ({ ...shaderState.shaders }));

  const getCode = () => (localShaders as any)?.[activeShader] ?? buildDefaultShaders()[activeShader];

  const customKeymap: readonly KeyBinding[] = [
    {
      key: 'Ctrl-Enter',
      run: () => {
        if (!editorView) {
          return true;
        }
        run();
        return true;
      },
    },
  ];

  onMount(() => {
    if (!codemirrorContainer || !!editorView) {
      return;
    }

    buildGLSLLanguage()
      .then(language => language)
      .then(language => {
        if (!codemirrorContainer || !!editorView) {
          return;
        }

        const editor = buildEditor({
          container: codemirrorContainer,
          initialCode: getCode(),
          buildLanguage: () => language,
          onDocChange: () => {
            if (editorView) {
              (localShaders as any)[activeShader] = editorView.state.doc.toString();
            }
          },
          customKeymap,
        });
        editorView = editor.editorView;
      });
  });

  onDestroy(() => {
    editorView?.destroy();
    editorView = null;
  });

  const save = () => {
    onchange({ ...shaderState, shaders: { ...localShaders } });
    onclose();
  };

  const run = () => onchange({ ...shaderState, shaders: { ...localShaders } });

  const cancel = () => {
    localShaders = { ...initialShaders };
    onchange({ ...shaderState, shaders: { ...initialShaders } });
    onclose();
  };
</script>

<div style="width: 100%" class="shader-editor">
  <div class="root">
    <div class="content">
      <div class="sidebar">
        <div class="shader-list">
          {#each shaderList as shaderName (shaderName)}
            <div class="shader-item" class:selected={activeShader === shaderName}>
              <button
                class="select-button"
                onclick={() => {
                  activeShader = shaderName;
                  if (editorView) {
                    editorView.dispatch({
                      changes: { from: 0, to: editorView.state.doc.length, insert: getCode() },
                    });
                  }
                }}
              >
                {shaderName}
              </button>
            </div>
          {/each}
        </div>
      </div>
      <div bind:this={codemirrorContainer} class="codemirror-wrapper"></div>
      <div class="reference" class:collapsed={!referenceOpen}>
        <button class="reference-toggle" onclick={() => (referenceOpen = !referenceOpen)}>
          {referenceOpen ? '[-] in scope' : '[+]'}
        </button>
        {#if referenceOpen}
          {#each reference as section (section.title)}
            <div class="reference-title">{section.title}</div>
            {#each section.entries as entry (entry.decl)}
              <div class="reference-entry">
                <code>{entry.decl}</code>
                {#if entry.doc}<span>{entry.doc}</span>{/if}
              </div>
            {/each}
          {/each}
          {#if onaddattr && undeclaredAttrs.length}
            <div class="reference-title">on meshes, undeclared</div>
            {#each undeclaredAttrs as [name, type] (name)}
              <div class="reference-entry">
                <code>
                  {type}
                  {name}
                  <button class="add-attr" onclick={() => onaddattr(name, type)}>[declare]</button>
                </code>
              </div>
            {/each}
          {/if}
        {/if}
      </div>
    </div>
    {#if error}
      <pre class="error">{error}</pre>
    {/if}
  </div>
  <div class="actions">
    <button onclick={cancel}>cancel</button>
    <button onclick={save}>save</button>
    <button onclick={run}>run</button>
  </div>
</div>

<style lang="css">
  .root {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
    height: 100%;
  }

  .content {
    display: flex;
    flex: 1;
    min-height: 0;
  }

  .sidebar {
    width: 180px;
    min-width: 180px;
    max-width: 180px;
    padding: 4px;
    display: flex;
    flex-direction: column;
    border-right: 1px solid #555;
  }

  .shader-list {
    flex-grow: 1;
    overflow-y: auto;
    min-height: 0;
  }

  .shader-item {
    display: flex;
    flex: 1;
    justify-content: space-between;
    align-items: center;
    border-bottom: 1px solid #333;
  }

  .shader-list .shader-item:hover {
    background: #333;
  }

  .shader-item.selected,
  .shader-item.selected:hover {
    background: #444;
  }

  .shader-list button {
    display: block;
    width: 100%;
    text-align: left;
    background: none;
    border: none;
    color: #f0f0f0;
    font-size: 12px;
    cursor: pointer;
    padding: 8px;
  }

  .reference {
    width: 250px;
    min-width: 250px;
    overflow-y: auto;
    border-left: 1px solid #555;
    background: #222;
    font-family: 'IBM Plex Mono', 'Hack', 'Roboto Mono', 'Courier New', Courier, monospace;
    font-size: 12px;
  }

  .reference.collapsed {
    width: auto;
    min-width: 0;
  }

  .reference-toggle {
    display: block;
    width: 100%;
    text-align: left;
    background: none;
    border: none;
    border-bottom: 1px solid #333;
    color: #aaa;
    font: inherit;
    cursor: pointer;
    padding: 6px 8px;
  }

  .reference-toggle:hover {
    background: #333;
  }

  .reference-title {
    padding: 8px 8px 2px 8px;
    color: #888;
  }

  .add-attr {
    background: none;
    border: none;
    color: #6cf;
    font: inherit;
    cursor: pointer;
    padding: 0 0 0 6px;
  }

  .reference-entry {
    padding: 2px 8px;

    code {
      display: block;
      color: #f0f0f0;
    }

    span {
      display: block;
      padding-left: 12px;
      color: #888;
    }
  }

  .error {
    flex-shrink: 0;
    margin: 0;
    padding: 6px 8px;
    max-height: 140px;
    overflow: auto;
    border-top: 1px solid #555;
    color: #ff6b6b;
    font-size: 12px;
    white-space: pre-wrap;
  }

  .actions {
    display: flex;
    flex-direction: row-reverse;
    gap: 6px;
    padding-top: 6px;
    padding-left: 8px;
    padding-right: 8px;
    border-top: 1px solid #555;

    button {
      background: #333;
      border: 1px solid #555;
      color: #f0f0f0;
      padding: 4px 6px 3px 6px;
      cursor: pointer;
    }
  }

  .actions button:hover {
    background: #3d3d3d;
  }

  .codemirror-wrapper {
    flex: 1;
    background: #222;
    min-width: 0;
    font-size: 15px;
  }

  :global(.shader-editor .codemirror-wrapper > div) {
    display: flex;
    flex: 1;
    width: 100%;
    min-width: 0;
    box-sizing: border-box;
  }

  :global(.shader-editor .cm-content) {
    padding-top: 0 !important;
  }

  :global(.shader-editor .cm-editor) {
    height: 100%;
  }
</style>
