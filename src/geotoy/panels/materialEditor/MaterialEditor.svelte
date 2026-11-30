<script lang="ts">
  import MaterialPropertiesEditor from './MaterialPropertiesEditor.svelte';
  import {
    buildDefaultMaterial,
    type CustomShaderMatDef,
    type MaterialDef,
    type MaterialDefinitions,
    type MaterialID,
    type PhysicalMaterialTextureField,
  } from 'src/geoscript/materials';
  import TexturePicker from './TexturePicker.svelte';
  import TextureUploader from './TextureUploader.svelte';
  import ShaderEditor from 'src/viz/materials/ui/ShaderEditor.svelte';
  import { materialAttrInputs } from 'src/viz/materials/schema';
  import type { VertexAttrType } from 'src/viz/shaders/customShader.types';
  import { type ShaderSlots, sharedToSlots, slotsToShared } from 'src/viz/materials/ui/shaderSlots';
  import { makeDraggable } from './util';

  import MaterialLibrary from './MaterialLibrary.svelte';
  import SaveMaterialForm from './SaveMaterialForm.svelte';
  import type { User } from 'src/geoscript/geotoyAPIClient';
  import type { MaterialTabSnapshot } from 'src/geotoy/modules/materialBundle';
  import {
    isProceduralHandle,
    proceduralHandlesForDef,
    STACK_CAPABLE_SLOTS,
    type ProceduralTextureOption,
  } from 'src/geotoy/modules/proceduralTextures';
  import { logGeotoyEvent } from 'src/analytics';

  let {
    isOpen = $bindable(),
    materials = $bindable(),
    rerun,
    me,
    proceduralTextureOptions = [],
    snapshotTabs,
    importTabs,
    shaderError = null,
    meshAttrs = {},
  }: {
    isOpen: boolean;
    materials: MaterialDefinitions;
    rerun: () => Promise<void>;
    me: User | undefined | null;
    proceduralTextureOptions?: ProceduralTextureOption[];
    /** Tabs a material's procedural textures depend on, for saving to the library. */
    snapshotTabs: (def: MaterialDef) => MaterialTabSnapshot[];
    /** Adds a library material's tabs to the composition; returns the def with its handles
     *  pointed at them. */
    importTabs: (def: MaterialDef, tabs: MaterialTabSnapshot[]) => MaterialDef;
    shaderError?: string | null;
    /** Attrs on each material's meshes (name → GLSL type), by material name. */
    meshAttrs?: Record<string, Record<string, VertexAttrType>>;
  } = $props();

  let dialogElement = $state<HTMLDivElement | null>(null);
  let dragHandleElement = $state<HTMLDivElement | null>(null);

  let view = $state<
    | { type: 'properties' }
    | { type: 'texture_picker'; field: PhysicalMaterialTextureField }
    | { type: 'texture_uploader'; field: PhysicalMaterialTextureField }
    | { type: 'shader_editor' }
    | { type: 'material_library' }
    | { type: 'save_material' }
  >({ type: 'properties' });

  // Explicit pick, validated against the live defs; falls back to the first material,
  // so deletes/reverts self-heal without a null window.
  let pickedID = $state<MaterialID | null>(null);
  const selectedMaterialID = $derived(
    pickedID !== null && materials.materials[pickedID]
      ? pickedID
      : (Object.keys(materials.materials)[0] ?? null)
  );
  let showAdvanced = $state(false);

  const uniqueMaterialName = (base: string) => {
    let name = base;
    for (let i = 1; Object.values(materials.materials).some(m => m.name === name); i++) name = `${base}_${i}`;
    return name;
  };

  const addMaterial = () => {
    const id = crypto.randomUUID();
    materials.materials[id] = buildDefaultMaterial(uniqueMaterialName('new_material'));
    pickedID = id;
    logGeotoyEvent('materials', 'material_add');
  };

  let dragCbs: {
    destroy: () => void;
    checkBounds: () => void;
  } | null = null;

  // Draggable lives exactly as long as its elements: close/reopen and element churn are
  // handled by effect teardown (previously the window-level listeners leaked while closed).
  $effect(() => {
    if (!dialogElement || !dragHandleElement || window.innerWidth <= 600) return;
    const cbs = makeDraggable(dialogElement, dragHandleElement);
    dragCbs = cbs;
    return () => {
      cbs.destroy();
      dragCbs = null;
    };
  });

  $effect(() => {
    if (view.type === 'shader_editor') {
      dragCbs?.checkBounds();
    }
  });
</script>

{#if isOpen}
  <div
    class="material-editor-dialog"
    class:shader-editor-open={view.type === 'shader_editor'}
    bind:this={dialogElement}
  >
    <div class="drag-handle" bind:this={dragHandleElement}>
      <span>materials</span>
      <button class="close-button" onclick={() => (isOpen = false)}>×</button>
    </div>
    <div class="content">
      {#if view.type === 'properties'}
        <div class="sidebar">
          <div class="material-list">
            {#each Object.entries(materials.materials) as [id, material] (id)}
              <div class="material-item" class:selected={selectedMaterialID === id}>
                <button
                  class="select-button"
                  onclick={() => {
                    pickedID = id;
                  }}
                >
                  {material.name}
                </button>
                <button
                  class="delete"
                  onclick={() => {
                    const newMaterials = { ...materials.materials };
                    delete newMaterials[id];
                    materials.materials = newMaterials;
                  }}
                >
                  ×
                </button>
              </div>
            {/each}
          </div>
          <div class="action-buttons">
            <button class="add-material" onclick={addMaterial}>new material</button>
            <button class="add-material" onclick={() => (view = { type: 'material_library' })}>
              material library
            </button>
          </div>
        </div>
        {#if selectedMaterialID !== null && !!materials.materials[selectedMaterialID]}
          <MaterialPropertiesEditor
            bind:material={materials.materials[selectedMaterialID]}
            onpicktexture={fieldName => {
              view = { type: 'texture_picker', field: fieldName };
            }}
            oneditshaders={() => {
              view = { type: 'shader_editor' };
            }}
            {rerun}
            bind:showAdvanced
            onsavetolibrary={() => {
              view = { type: 'save_material' };
            }}
            {me}
          />
        {/if}
      {:else if view.type === 'material_library'}
        <MaterialLibrary
          onclose={() => {
            view = { type: 'properties' };
          }}
          onselect={material => {
            if (!material) {
              return;
            }

            const id = crypto.randomUUID();
            const name = uniqueMaterialName(material.name);
            const def = importTabs(material.materialDefinition, material.textureTabs ?? []);
            materials.materials[id] = { ...def, name };
            // As with a procedural pick: its texture tabs' outputs only land once a run
            // includes them.
            if (proceduralHandlesForDef(def).length) void rerun();
            pickedID = id;
            view = { type: 'properties' };
            logGeotoyEvent('materials', 'library_pick', { name: material.name });
          }}
        />
      {:else if view.type === 'save_material'}
        {#if selectedMaterialID !== null && !!materials.materials[selectedMaterialID]}
          <SaveMaterialForm
            material={materials.materials[selectedMaterialID]}
            textureTabs={snapshotTabs(materials.materials[selectedMaterialID])}
            onclose={() => {
              view = { type: 'properties' };
            }}
            onsave={() => {
              view = { type: 'properties' };
            }}
          />
        {/if}
      {:else if selectedMaterialID !== null && !!materials.materials[selectedMaterialID]}
        {#if view.type === 'texture_picker'}
          {#if materials.materials[selectedMaterialID].type === 'customShader'}
            {@const mat = materials.materials[selectedMaterialID] as CustomShaderMatDef}
            {@const field = view.field}
            <TexturePicker
              selectedTextureId={mat.props?.[field] != null
                ? isProceduralHandle(mat.props[field])
                  ? mat.props[field]
                  : Number(mat.props[field])
                : undefined}
              onselect={newTextureID => {
                const prev = mat.props?.[field];
                (mat.props ??= {})[field] = newTextureID != null ? String(newTextureID) : undefined;
                // A procedural pick changes the run set — the texture tab's outputs only
                // reach the placeholder once a run imports it.
                const cur = mat.props[field];
                if ((cur && isProceduralHandle(cur)) || (prev && isProceduralHandle(prev))) {
                  void rerun();
                }
              }}
              proceduralOptions={STACK_CAPABLE_SLOTS.includes(field)
                ? proceduralTextureOptions
                : proceduralTextureOptions.filter(o => !o.layers)}
              onclose={() => {
                view = { type: 'properties' };
              }}
              onupload={() => {
                view = { type: 'texture_uploader', field };
              }}
              {me}
            />
          {/if}
        {:else if view.type === 'texture_uploader'}
          {#if materials.materials[selectedMaterialID].type === 'customShader'}
            {@const mat = materials.materials[selectedMaterialID] as CustomShaderMatDef}
            {@const field = view.field}
            <TextureUploader
              onclose={() => {
                view = { type: 'texture_picker', field };
              }}
              onupload={texture => {
                if (selectedMaterialID === null) {
                  return;
                }
                (mat.props ??= {})[field] = String(texture.id);
                view = { type: 'properties' };
              }}
            />
          {/if}
        {:else if view.type === 'shader_editor'}
          {@const mat = materials.materials[selectedMaterialID] as CustomShaderMatDef}
          {@const state = { type: 'physical' as const, shaders: sharedToSlots(mat.shaders) }}
          {@const onchange = (newState: { type: 'physical' | 'basic'; shaders: ShaderSlots }) => {
            if (selectedMaterialID === null) {
              return;
            }
            const m = materials.materials[selectedMaterialID];
            if (m.type !== 'customShader') {
              return;
            }
            m.shaders = slotsToShared(m.shaders, newState.shaders);
          }}
          <ShaderEditor
            {state}
            {onchange}
            pomEnabled={!!mat.options?.pom}
            error={shaderError}
            attrs={materialAttrInputs(mat)}
            availableAttrs={meshAttrs[mat.name ?? '']}
            onaddattr={(name, type) => (((mat.options ??= {}).vertexAttrs ??= {})[name] = type)}
            uniforms={Object.fromEntries(
              Object.entries(mat.shaders?.customUniforms ?? {}).map(([name, u]) => [name, u.type])
            )}
            onclose={() => {
              view = { type: 'properties' };
            }}
          />
        {/if}
      {/if}
    </div>
  </div>
{/if}

<style>
  .material-editor-dialog {
    position: absolute;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    background: #222;
    color: #f0f0f0;
    border: 1px solid #888;
    width: 600px;
    max-width: calc(min(600px, 100vw));
    min-height: calc(max(20vh, 400px) + 30px);
    max-height: calc(min(50vh, 600px));
    z-index: 100;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }

  .shader-editor-open {
    width: 80vw;
    height: 80vh;
    max-width: 1200px;
    max-height: 900px;

    .content {
      max-height: calc(100% - 70px) !important;
    }
  }

  .drag-handle {
    display: flex;
    padding: 6px 8px;
    background: #333;
    cursor: grab;
    user-select: none;
    font-size: 13px;

    .close-button {
      margin-left: auto;
      background: none;
      border: none;
      color: #f0f0f0;
      font-size: 22px;
      cursor: pointer;
      padding: 0;
      height: 20px;
      line-height: 0;
      margin-top: -2px;
    }

    .close-button:hover {
      color: #f22;
    }
  }

  .content {
    display: flex;
    flex-grow: 1;
    max-height: calc(max(20vh, 400px));
  }

  .sidebar {
    width: 180px;
    min-width: 180px;
    max-width: 180px;
    padding: 4px;
    display: flex;
    flex-direction: column;
  }

  .material-list {
    flex-grow: 1;
    overflow-y: auto;
    min-height: 0;
  }

  .material-item {
    display: flex;
    flex: 1;
    justify-content: space-between;
    align-items: center;
    border-bottom: 1px solid #333;
  }

  .material-list .material-item:hover {
    background: #333;
  }

  .material-item.selected,
  .material-item.selected:hover {
    background: #444;
  }

  .material-list button {
    display: block;
    width: 100%;
    text-align: left;
    background: none;
    border: none;
    color: #f0f0f0;
    font-size: 12px;
    cursor: pointer;
  }

  .material-list .delete {
    background: none;
    border: none;
    color: #f00;
    font-size: 24px;
    cursor: pointer;
    padding: 0 4px;
    flex: 0;
    line-height: 24px;
  }

  .material-list .delete:hover {
    color: #f88;
  }

  .action-buttons {
    display: flex;
    gap: 0;
    margin-top: 6px;
    margin-bottom: -4px;
    margin-left: -4px;
    margin-right: -4px;
  }

  .add-material {
    flex: 1;
    background: #333;
    border: 1px solid #555;
    color: #f0f0f0;
    padding: 6px 4px;
    cursor: pointer;
    font-size: 11px;
  }

  .add-material:not(:last-child) {
    border-right: none;
  }

  .add-material:hover {
    background: #3d3d3d;
  }
</style>
