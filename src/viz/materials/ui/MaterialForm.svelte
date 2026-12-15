<script lang="ts">
  import type { Snippet } from 'svelte';

  import {
    ATTR_TYPES,
    isValidAttrName,
    stackIndexSourceFor,
    type CustomShaderMatDef,
    type MaterialDef,
  } from 'src/viz/materials/schema';
  import FormField from './FormField.svelte';
  import ColorPicker from './ColorPicker.svelte';
  import DerivedMapConfigurator from './DerivedMapConfigurator.svelte';
  import type { MaterialEditorHost, MaterialFormTab, PhysicalMaterialTextureField } from './host';
  import { GLINT_DEFAULTS } from 'src/viz/shaders/glints';

  let {
    material = $bindable(),
    host,
    tab = $bindable(),
    textureSlot,
  }: {
    material: MaterialDef;
    host: MaterialEditorHost;
    tab: MaterialFormTab;
    textureSlot: Snippet<
      [
        {
          field: PhysicalMaterialTextureField;
          handle: string | undefined;
          set: (h: string | undefined) => void;
        },
      ]
    >;
  } = $props();

  type ReqCustomShader = CustomShaderMatDef & {
    props: NonNullable<CustomShaderMatDef['props']>;
    options: NonNullable<CustomShaderMatDef['options']>;
  };
  // Valid only inside `{#if material.type === 'customShader'}`; props/options are ensured below.
  let cs = $derived(material as ReqCustomShader);

  $effect(() => {
    if (material.type === 'customShader') {
      material.props ??= {};
      material.options ??= {};
      material.props.uvScale ??= [1, 1];
    } else if (material.type === 'customBasicShader') {
      material.props ??= {};
    }
  });

  const TABS: { id: MaterialFormTab; label: string; on?: (m: CustomShaderMatDef) => boolean }[] = [
    { id: 'surface', label: 'surface' },
    {
      id: 'emissive',
      label: 'emissive',
      on: m => !!(m.props?.emissive || m.props?.emissiveMap || m.shaders?.emissiveShader),
    },
    { id: 'mesh', label: 'vertex data' },
    {
      id: 'layers',
      label: 'coat + sheen',
      on: m => !!(m.props?.clearcoat || m.props?.sheen),
    },
    { id: 'pom', label: 'pom', on: m => !!m.options?.pom },
    { id: 'level', label: 'level' },
    { id: 'effects', label: 'effects', on: m => !!(m.props?.iridescence || m.options?.glints) },
  ];
  const tabs = $derived(TABS.filter(t => t.id !== 'level' || host.showLevelProps));
  const activeTab = $derived(tabs.some(t => t.id === tab) ? tab : 'surface');

  const mappingMode = (m: ReqCustomShader): 'triplanar' | 'mesh_uv' =>
    m.options.useTriplanarMapping === false ? 'mesh_uv' : 'triplanar';

  const stackSource = $derived(material.type === 'customShader' ? stackIndexSourceFor(material) : undefined);

  const removeVertexAttr = (name: string) => {
    const { [name]: _, ...rest } = cs.options.vertexAttrs ?? {};
    cs.options.vertexAttrs = Object.keys(rest).length ? rest : undefined;
  };

  const toggleTileBreaking = () => {
    cs.options.tileBreaking = cs.options.tileBreaking ? undefined : { type: 'neyret', patchScale: 1.0 };
    host.rerun();
  };

  const G = GLINT_DEFAULTS;

  type RampKey = 'roughnessReverseColorRamp' | 'metalnessReverseColorRamp';
  let configuringRamp = $state<RampKey | null>(null);
</script>

{#snippet texField(
  label: string,
  field: PhysicalMaterialTextureField,
  handle: string | undefined,
  set: (h: string | undefined) => void,
  help?: string
)}
  <FormField {label} {help}>
    {@render textureSlot({ field, handle, set })}
  </FormField>
{/snippet}

{#snippet slider(
  label: string,
  value: number,
  set: (v: number) => void,
  max: number = 1,
  step: number = 0.01,
  help?: string
)}
  <FormField {label} {help}>
    <input type="range" min="0" {max} {step} {value} oninput={e => set(e.currentTarget.valueAsNumber)} />
    <span class="value">{value.toFixed(step < 0.1 ? 2 : 1)}</span>
  </FormField>
{/snippet}

{#snippet range(
  label: string,
  value: number,
  set: (v: number) => void,
  min: number,
  max: number,
  step: number,
  digits: number,
  help?: string
)}
  <FormField {label} {help}>
    <input type="range" {min} {max} {step} {value} oninput={e => set(e.currentTarget.valueAsNumber)} />
    <span class="value">{value.toFixed(digits)}</span>
  </FormField>
{/snippet}

{#snippet check(label: string, checked: boolean, set: (v: boolean) => void, help?: string)}
  <FormField {label} {help}>
    <input type="checkbox" {checked} onchange={e => set(e.currentTarget.checked)} />
  </FormField>
{/snippet}

{#snippet derivedMap(label: string, key: RampKey)}
  {#if cs.props.map}
    <FormField {label}>
      <div class="derived-map-controls">
        {#if cs.shaders?.[key]}
          <span>enabled</span>
          <button onclick={() => (cs.shaders![key] = undefined)}>disable</button>
        {:else}
          <span>disabled</span>
          <button onclick={() => (configuringRamp = key)}>configure</button>
        {/if}
      </div>
    </FormField>
  {/if}
{/snippet}

{#if configuringRamp}
  {@const key = configuringRamp}
  <DerivedMapConfigurator
    onclose={() => (configuringRamp = null)}
    onsave={params => {
      (cs.shaders ??= {})[key] = params;
      configuringRamp = null;
    }}
  />
{/if}

<div class="properties-editor">
  {#if material.type === 'generated'}
    <div class="placeholder">generated material — edit via the asset pipeline</div>
  {:else}
    <div class="head">
      {#if host.showName}
        <label>
          name
          <input type="text" bind:value={material.name} />
        </label>
      {/if}
      <label>
        type
        <select
          value={material.type}
          onchange={e => host.onconverttype(e.currentTarget.value as 'customShader' | 'customBasicShader')}
        >
          <option value="customBasicShader">basic</option>
          <option value="customShader">physical</option>
        </select>
      </label>
      <span class="spacer"></span>
      {#if material.type === 'customShader'}
        <button onclick={host.oneditshaders}>edit shaders</button>
      {/if}
      {#if host.showSaveToLibrary}
        <button onclick={host.onsavetolibrary}>save/share</button>
      {/if}
    </div>
  {/if}

  {#if material.type === 'customBasicShader'}
    <div class="tab-body">
      <section>
        <FormField label="color">
          <ColorPicker
            value={material.props?.color ?? 0xffffff}
            onchange={n => ((material.props ??= {}).color = n)}
          />
        </FormField>
      </section>
    </div>
  {:else if material.type === 'customShader'}
    <div class="tabs">
      {#each tabs as t (t.id)}
        <button class:selected={activeTab === t.id} class:on={t.on?.(cs)} onclick={() => (tab = t.id)}>
          {t.label}
        </button>
      {/each}
    </div>

    <div class="tab-body">
      {#if activeTab === 'surface'}
        <div class="col">
          <section>
            <h4>base</h4>
            <FormField label="color">
              <ColorPicker value={cs.props.color ?? 0xffffff} onchange={n => (cs.props.color = n)} />
            </FormField>
            {@render slider('roughness', cs.props.roughness ?? 0.9, v => (cs.props.roughness = v))}
            {@render slider('metalness', cs.props.metalness ?? 0, v => (cs.props.metalness = v))}
            {@render slider(
              'env intensity',
              cs.props.envMapIntensity ?? 1,
              v => (cs.props.envMapIntensity = v),
              3
            )}
            {@render check(
              'oren-nayar diffuse',
              cs.options.useOrenNayarDiffuse ?? true,
              v => (cs.options.useOrenNayarDiffuse = v),
              'Rough-matte diffuse for direct lights (plaster, concrete, sand, clay): flatter terminator, slight grazing retroreflection. Driven by roughness; no-op at roughness 0. Indirect/ambient fill stays Lambert.'
            )}
          </section>

          <section>
            <h4>uv</h4>
            <FormField label="texture scale" help="The scale of the texture coordinates.">
              <input
                type="number"
                step="0.1"
                value={cs.props.uvScale?.[0] ?? 1}
                oninput={e => ((cs.props.uvScale ??= [1, 1])[0] = e.currentTarget.valueAsNumber)}
              />
              <input
                type="number"
                step="0.1"
                value={cs.props.uvScale?.[1] ?? 1}
                oninput={e => ((cs.props.uvScale ??= [1, 1])[1] = e.currentTarget.valueAsNumber)}
              />
            </FormField>

            {#if host.showMeshUvMapping}
              <FormField
                label="texture mapping"
                help="Controls how textures are mapped to the mesh's surface.  Triplanar projection works great for many uses and needs no UVs.  'read mesh UVs' samples the mesh's own `uv` attribute (from `rail_sweep`, `compute_uvs`, etc.) with no reprojection — required for tangent-space POM."
              >
                <div class="toggle-group">
                  <button
                    class:selected={mappingMode(cs) === 'triplanar'}
                    onclick={() => {
                      cs.options.useTriplanarMapping = true;
                      cs.options.useGeneratedUVs = false;
                      cs.options.tileBreaking = undefined;
                    }}
                  >
                    triplanar
                  </button>
                  <button
                    class:selected={mappingMode(cs) === 'mesh_uv'}
                    onclick={() => (cs.options.useTriplanarMapping = false)}
                  >
                    mesh UVs
                  </button>
                </div>
              </FormField>
            {:else}
              {@render check(
                'triplanar mapping',
                !!cs.options.useTriplanarMapping,
                v => (cs.options.useTriplanarMapping = v),
                'Project textures along the three world axes (no UVs needed).'
              )}
              {#if host.showLevelProps}
                {@render check(
                  'generated UVs',
                  !!cs.options.useGeneratedUVs,
                  v => (cs.options.useGeneratedUVs = v)
                )}
                {@render check(
                  'randomize UV offset',
                  !!cs.options.randomizeUVOffset,
                  v => (cs.options.randomizeUVOffset = v)
                )}
              {/if}
            {/if}
            {#if !host.showMeshUvMapping || mappingMode(cs) === 'mesh_uv'}
              {@render check(
                'hex tile breaking',
                !!cs.options.tileBreaking,
                toggleTileBreaking,
                'Neyret hex-grid tile-breaking to hide texture repetition.'
              )}
              {#if cs.options.tileBreaking}
                <FormField
                  label="hex patch scale"
                  help="Scale factor for the hexagonal tiles used to break up the texture. This parameter is crucial in controlling the hex tiling's appearance and requires adjustment for each texture."
                >
                  <input
                    type="number"
                    step="0.1"
                    bind:value={cs.options.tileBreaking.patchScale}
                    onchange={() => host.rerun()}
                  />
                </FormField>
              {/if}
            {/if}
          </section>
        </div>
        <div class="col">
          <section>
            <h4>maps</h4>
            {@render texField('map', 'map', cs.props.map, h => (cs.props.map = h))}
            {@render texField('normal map', 'normalMap', cs.props.normalMap, h => (cs.props.normalMap = h))}
            {@render slider('normal scale', cs.props.normalScale ?? 1, v => (cs.props.normalScale = v), 5)}
            {@render texField(
              'roughness map',
              'roughnessMap',
              cs.props.roughnessMap,
              h => (cs.props.roughnessMap = h)
            )}
            {@render derivedMap('derived roughness map', 'roughnessReverseColorRamp')}
            {@render texField(
              'metalness map',
              'metalnessMap',
              cs.props.metalnessMap,
              h => (cs.props.metalnessMap = h)
            )}
            {@render derivedMap('derived metalness map', 'metalnessReverseColorRamp')}
          </section>

          {#if stackSource}
            <section>
              <h4>texture stack</h4>
              <FormField
                label="index source"
                help="Where the interpolation index across the assigned stack's slices comes from (0 = first slice, 1 = last). slider: one value for the whole material. vertex attr: a float per-vertex attribute set on the mesh with `set_attr`. shader: the `stackIndex` slot in the shader editor, computed per fragment."
              >
                <select
                  value={stackSource}
                  onchange={e => (cs.options.stackIndexSource = e.currentTarget.value as typeof stackSource)}
                >
                  <option value="uniform">slider</option>
                  <option value="attr">vertex attr</option>
                  <option value="shader">shader</option>
                </select>
              </FormField>
              {#if stackSource === 'uniform'}
                {@render slider('index', cs.props.stackIndex ?? 0, v => (cs.props.stackIndex = v))}
              {:else if stackSource === 'attr'}
                <FormField
                  label="index attr"
                  help="Float per-vertex attribute holding the index, clamped to [0,1]. Meshes rendered with this material must carry it."
                >
                  <input
                    type="text"
                    placeholder="stack_index"
                    value={cs.options.stackIndexAttr ?? ''}
                    onchange={e => (cs.options.stackIndexAttr = e.currentTarget.value.trim() || undefined)}
                  />
                </FormField>
              {:else}
                <FormField label="index">
                  <span class="hint">
                    {cs.shaders?.stackIndexShader ? 'per-fragment via' : 'define'} the `stackIndex` shader slot
                  </span>
                </FormField>
              {/if}
            </section>
          {/if}
        </div>
      {:else if activeTab === 'emissive'}
        <div class="col">
          <section>
            <h4>emissive</h4>
            <FormField
              label="color"
              help="Emissive color. Multiplied by the emissive map and intensity; the `emissive` shader slot receives the product and can replace it entirely."
            >
              <ColorPicker value={cs.props.emissive ?? 0} onchange={n => (cs.props.emissive = n)} />
            </FormField>
            {@render slider(
              'intensity',
              cs.props.emissiveIntensity ?? 1,
              v => (cs.props.emissiveIntensity = v),
              10,
              0.1
            )}
            {@render texField('map', 'emissiveMap', cs.props.emissiveMap, h => (cs.props.emissiveMap = h))}
            {@render check(
              'bypass tone mapping',
              !!cs.inlineEmissiveBypass,
              v => (cs.inlineEmissiveBypass = v || undefined),
              'Routes all emissive (color, map, and the `emissive` shader slot) around tone mapping and into the bloom pass. The lit base renders normally; bright emissive composites over it and glows.'
            )}
          </section>
        </div>
      {:else if activeTab === 'mesh'}
        <div class="col">
          <section>
            <h4>vertex data</h4>
            {@render check(
              'vertex colors',
              cs.props.vertexColors ?? true,
              v => (cs.props.vertexColors = v),
              "Multiply the base color by the mesh's `color` attribute (see `set_attr`); meshes without one are unaffected."
            )}
            <FormField
              label="vertex attrs"
              help="Per-vertex attributes this material's shaders read, as `v_<name>`. Every mesh rendered with the material must carry each one (set with `set_attr`); they export automatically."
            >
              <div class="vertex-attrs">
                {#each Object.entries(cs.options.vertexAttrs ?? {}) as [name, type] (name)}
                  <div>
                    <code>{name}</code>
                    <select
                      value={type}
                      onchange={e => (cs.options.vertexAttrs![name] = e.currentTarget.value as typeof type)}
                    >
                      {#each ATTR_TYPES as t (t)}
                        <option value={t}>{t}</option>
                      {/each}
                    </select>
                    <button onclick={() => removeVertexAttr(name)}>×</button>
                  </div>
                {/each}
                <input
                  type="text"
                  placeholder="add attr name"
                  onchange={e => {
                    const input = e.currentTarget;
                    const name = input.value.trim();
                    if (isValidAttrName(name)) {
                      (cs.options.vertexAttrs ??= {})[name] ??= 'float';
                      input.value = '';
                    }
                  }}
                />
              </div>
            </FormField>
          </section>
        </div>
      {:else if activeTab === 'layers'}
        <div class="col">
          <section>
            <h4>clearcoat</h4>
            {@render slider('clearcoat', cs.props.clearcoat ?? 0, v => (cs.props.clearcoat = v))}
            {@render slider(
              'roughness',
              cs.props.clearcoatRoughness ?? 0,
              v => (cs.props.clearcoatRoughness = v)
            )}
            {@render texField('map', 'clearcoatMap', cs.props.clearcoatMap, h => (cs.props.clearcoatMap = h))}
            {@render texField(
              'roughness map',
              'clearcoatRoughnessMap',
              cs.props.clearcoatRoughnessMap,
              h => (cs.props.clearcoatRoughnessMap = h)
            )}
            {@render texField(
              'normal map',
              'clearcoatNormalMap',
              cs.props.clearcoatNormalMap,
              h => (cs.props.clearcoatNormalMap = h)
            )}
            {@render slider(
              'normal scale',
              cs.props.clearcoatNormalScale ?? 1,
              v => (cs.props.clearcoatNormalScale = v),
              5
            )}
          </section>
        </div>
        <div class="col">
          <section>
            <h4>sheen</h4>
            {@render slider('sheen', cs.props.sheen ?? 0, v => (cs.props.sheen = v))}
            <FormField label="color">
              <ColorPicker
                value={cs.props.sheenColor ?? 0xffffff}
                onchange={n => (cs.props.sheenColor = n)}
              />
            </FormField>
            {@render texField(
              'color map',
              'sheenColorMap',
              cs.props.sheenColorMap,
              h => (cs.props.sheenColorMap = h)
            )}
            {@render slider('roughness', cs.props.sheenRoughness ?? 0, v => (cs.props.sheenRoughness = v))}
            {@render texField(
              'roughness map',
              'sheenRoughnessMap',
              cs.props.sheenRoughnessMap,
              h => (cs.props.sheenRoughnessMap = h)
            )}
          </section>
        </div>
      {:else if activeTab === 'pom'}
        <div class="col">
          <section>
            <h4>parallax occlusion mapping</h4>
            {@render check(
              'enable',
              !!cs.options.pom,
              v => (cs.options.pom = v ? { depth: 0.1 } : undefined),
              'Raymarches a height field to fake carved/inset geometry. Requires a procedural height shader and/or a height map. Needs triplanar mapping for height-map / normal-map combos; a procedural height field works with any mapping.'
            )}
            {#if cs.options.pom}
              <FormField label="depth" help="Max carve depth in world units.">
                <input type="number" step="0.01" bind:value={cs.options.pom.depth} />
              </FormField>
              {@render texField(
                'height map',
                'pomHeightMap',
                cs.props.pomHeightMap,
                h => (cs.props.pomHeightMap = h),
                'White = high. Sampled bilinear with mips at a screen-footprint LOD on every quality tier; a non-mipmapped min filter pins it to full resolution.'
              )}
              <FormField label="steps" help="Linear search step count. Default 24.">
                <input type="number" step="1" min="1" placeholder="24" bind:value={cs.options.pom.steps} />
              </FormField>
              <FormField
                label="refinement"
                help="Surface refinement after the linear search brackets the hit. 'binary' fixes banding on cliff/step height fields."
              >
                <select bind:value={cs.options.pom.refinement}>
                  <option value={undefined}>secant (default)</option>
                  <option value="secant">secant</option>
                  <option value="binary">binary</option>
                </select>
              </FormField>
              {#if cs.options.pom.refinement === 'binary'}
                <FormField label="refinement steps" help="Bisection count. Default 5; 4–6 is the sweet spot.">
                  <input
                    type="number"
                    step="1"
                    min="1"
                    placeholder="5"
                    bind:value={cs.options.pom.refinementSteps}
                  />
                </FormField>
              {/if}
              <FormField
                label="tangent-space march"
                help="Marches in the mesh's tangent frame so relief follows the analytic UVs (rail_sweep arc-length U / profile V) along swept or curved meshes. Requires 'mesh uv' texture mapping and a tangent attribute; no normal map yet."
              >
                <input type="checkbox" bind:checked={cs.options.pom.tangentSpace} />
              </FormField>
              <FormField
                label="bounded silhouette"
                help="Subtractive silhouette carving. Only works well on convex meshes."
              >
                <input type="checkbox" bind:checked={cs.options.pom.boundedSilhouette} />
              </FormField>
            {/if}
          </section>
        </div>
        {#if cs.options.pom}
          <div class="col">
            <section>
              <h4>shading + lod</h4>
              <FormField
                label="apply relief normal"
                help="Applies the carved relief's per-pixel normal to the shading normal so inset walls catch direct light even without a normal map."
              >
                <input type="checkbox" bind:checked={cs.options.pom.applyReliefNormal} />
              </FormField>
              <FormField
                label="normal eps"
                help="World-space floor for the analytic-normal finite-difference radius. Widen this when using a height map to avoid per-pixel normal noise (~3-4x texel size)."
              >
                <input type="number" step="0.001" bind:value={cs.options.pom.normalEps} />
              </FormField>
              <FormField
                label="LOD fade start"
                help="World-units distance at which POM starts fading to the flat base surface. Default 50."
              >
                <input type="number" step="1" bind:value={cs.options.pom.lodFadeStart} />
              </FormField>
              <FormField
                label="LOD fade range"
                help="World-units range over which the LOD fade completes. Default 50."
              >
                <input type="number" step="1" bind:value={cs.options.pom.lodFadeRange} />
              </FormField>
              <FormField
                label="debug viz"
                help="Replaces the final color with a diagnostic visualization of an intermediate POM quantity. 'samples' heat-maps per-fragment march cost (blue=cheap, red=worst case). 'skip' shows the refine decision (binary only): green=bisection skipped, red=full bisection, dark blue=no refinement."
              >
                <select bind:value={cs.options.pom.debug}>
                  <option value={undefined}>off</option>
                  <option value="heightmap">heightmap</option>
                  <option value="depth">depth</option>
                  <option value="normal">normal</option>
                  <option value="normalDelta">normalDelta</option>
                  <option value="axis">axis</option>
                  <option value="hit">hit</option>
                  <option value="samples">samples (cost heatmap)</option>
                  <option value="skip">skip (refine decision)</option>
                </select>
              </FormField>
            </section>
          </div>
        {/if}
      {:else if activeTab === 'effects'}
        <div class="col">
          <section>
            <h4>iridescence</h4>
            {@render slider('iridescence', cs.props.iridescence ?? 0, v => (cs.props.iridescence = v))}
          </section>
        </div>
        <div class="col">
          <section>
            <h4>glints</h4>
            {@render check(
              'enabled',
              !!cs.options.glints,
              v => (cs.options.glints = v || undefined),
              'View- and light-dependent sparkle from tiny mirror flecks (mica, pyrite, gold). Follows the graphics quality: off at low, a cheaper shimmery variant at medium, the filtered stable variant at high. Analytic lights only (no sparkle from environment lighting alone).'
            )}
            {#if cs.options.glints}
              <FormField
                label="density"
                help="Flecks per square world unit, on a log scale. Scaled per pixel by the glint map."
              >
                <input
                  type="range"
                  min="0"
                  max="5"
                  step="0.01"
                  value={Math.log10(cs.props.glintDensity ?? G.glintDensity)}
                  oninput={e => (cs.props.glintDensity = Math.round(10 ** e.currentTarget.valueAsNumber))}
                />
                <span class="value">{(cs.props.glintDensity ?? G.glintDensity).toFixed(0)}</span>
              </FormField>
              {@render range(
                'fleck size',
                cs.props.glintScale ?? G.glintScale,
                v => (cs.props.glintScale = v),
                0.0005,
                0.05,
                0.0005,
                4,
                'Fleck edge length in world units (object units under object-space triplanar).'
              )}
              {@render range(
                'intensity',
                cs.props.glintIntensity ?? G.glintIntensity,
                v => (cs.props.glintIntensity = v),
                0,
                4,
                0.01,
                2
              )}
              {@render range(
                'fleck roughness',
                cs.props.glintRoughness ?? G.glintRoughness,
                v => (cs.props.glintRoughness = v),
                0.005,
                0.3,
                0.001,
                3,
                'How tight each sparkle is: lower = sharper, brighter, rarer.'
              )}
              {@render range(
                'spread',
                cs.props.glintSpread ?? G.glintSpread,
                v => (cs.props.glintSpread = v),
                0.02,
                1,
                0.01,
                2,
                'How far fleck orientations tilt from the surface. Low = sparkle only near the highlight; high = everywhere.'
              )}
              <FormField label="color">
                <ColorPicker
                  value={cs.props.glintColor ?? G.glintColor}
                  onchange={n => (cs.props.glintColor = n)}
                />
              </FormField>
              {@render range(
                'bloom',
                cs.props.glintBloom ?? G.glintBloom,
                v => (cs.props.glintBloom = v),
                0,
                3,
                0.01,
                2,
                'Glint light also sent to the bloom pass. Needs "bypass tone mapping" (emissive tab) and a pipeline with emissive bloom.'
              )}
              {@render texField('glint map', 'glintMap', cs.props.glintMap, h => (cs.props.glintMap = h))}
            {/if}
          </section>
        </div>
      {:else if activeTab === 'level'}
        <div class="col">
          <section>
            <h4>transparency</h4>
            <FormField label="opacity">
              <input type="number" min="0" max="1" step="0.01" bind:value={cs.props.opacity} />
            </FormField>
            <FormField label="transmission">
              <input type="number" min="0" max="1" step="0.01" bind:value={cs.props.transmission} />
            </FormField>
            <FormField label="ior">
              <input type="number" min="1" max="2.5" step="0.01" bind:value={cs.props.ior} />
            </FormField>
          </section>
        </div>
        <div class="col">
          <section>
            <h4>scene</h4>
            <FormField label="material class">
              <select bind:value={cs.options.materialClass}>
                <option value={undefined}>default</option>
                <option value="rock">rock</option>
                <option value="crystal">crystal</option>
                <option value="metalplate">metalplate</option>
              </select>
            </FormField>
            <FormField label="fog multiplier">
              <input type="number" step="0.1" bind:value={cs.props.fogMultiplier} />
            </FormField>
            <FormField label="ambient light scale">
              <input type="number" step="0.1" bind:value={cs.props.ambientLightScale} />
            </FormField>
            <FormField label="map disable distance">
              <input
                type="checkbox"
                checked={cs.props.mapDisableDistance != null}
                onchange={e => (cs.props.mapDisableDistance = e.currentTarget.checked ? 100 : undefined)}
              />
              {#if cs.props.mapDisableDistance != null}
                <input type="number" step="1" bind:value={cs.props.mapDisableDistance} />
              {/if}
            </FormField>
          </section>
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .properties-editor {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
    min-height: 0;
    font-size: 12px;
  }

  .placeholder {
    color: #888;
    font-style: italic;
    padding: 16px;
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 16px;
    padding: 8px 16px;

    label {
      display: flex;
      align-items: center;
      gap: 8px;
      color: #aaa;
    }

    input[type='text'] {
      width: 200px;
    }

    .spacer {
      flex: 1;
    }
  }

  .head input[type='text'],
  .head select,
  input[type='number'] {
    background: #1a1a1a;
    color: #eee;
    border: 1px solid #444;
    padding: 4px 6px;
    font-size: 12px;
    font-family: inherit;
    box-sizing: border-box;
  }

  input[type='number'] {
    width: 80px;
  }

  button {
    background: #333;
    border: 1px solid #555;
    color: #f0f0f0;
    padding: 4px 8px;
    cursor: pointer;
    font-size: 12px;
    font-family: inherit;
  }

  button:hover {
    background: #3d3d3d;
  }

  .tabs {
    display: flex;
    padding: 0 16px;
    border-bottom: 1px solid #444;

    button {
      background: none;
      border: none;
      border-bottom: 2px solid transparent;
      margin-bottom: -1px;
      padding: 6px 12px;
      color: #aaa;
    }

    button:hover {
      color: #f0f0f0;
    }

    button.selected {
      color: #f0f0f0;
      border-bottom-color: #8bb8ff;
    }

    button.on::after {
      content: ' •';
      color: #8bb8ff;
    }
  }

  .tab-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 12px 16px;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(320px, 1fr));
    gap: 12px 24px;
    align-content: start;
  }

  .col {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
  }

  section {
    padding: 8px 10px 2px;
    background: #252525;
    border: 1px solid #333;
  }

  section:last-child {
    flex: 1;
  }

  h4 {
    margin: 0 0 10px;
    padding-bottom: 3px;
    border-bottom: 1px solid #333;
    font-size: 11px;
    font-weight: normal;
    color: #888;
  }

  .value {
    width: 4ch;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }

  .hint {
    font-size: 11px;
    color: #9a9;
  }

  .derived-map-controls {
    display: flex;
    align-items: center;
    gap: 8px;

    span {
      color: #aaa;
    }
  }

  .vertex-attrs {
    display: flex;
    flex-direction: column;
    gap: 3px;
    width: 100%;

    div {
      display: flex;
      align-items: center;
      gap: 6px;
    }

    code {
      flex: 1;
    }
  }

  .toggle-group {
    display: flex;
    white-space: nowrap;

    button.selected {
      background: #555;
      border-color: #777;
    }

    button:not(:last-child) {
      border-right: none;
    }
  }
</style>
