<script lang="ts">
  import {
    listTextures,
    type TextureDescriptor,
    type TextureID,
    type User,
  } from 'src/geoscript/geotoyAPIClient';
  import type { ProceduralTextureOption } from 'src/geotoy/modules/proceduralTextures';
  import { untrack } from 'svelte';
  import ItemPicker from './ItemPicker.svelte';
  import TextureUploader from './TextureUploader.svelte';
  import { Textures } from './state.svelte';

  let {
    selectedTextureId,
    onselect,
    onclose = () => {},
    onupload = () => {},
    me,
    proceduralOptions = [],
  }: {
    /** Numeric library texture id, or a `procedural:` handle string. */
    selectedTextureId: TextureID | string | null | undefined;
    onselect: (id: TextureID | string | null) => void;
    onclose: () => void;
    onupload: () => void;
    me: User | null | undefined;
    /** Composition texture-tab outputs, selectable alongside library textures. */
    proceduralOptions?: ProceduralTextureOption[];
  } = $props();

  const origSelectedTextureId = untrack(() => selectedTextureId);
  let textures = $state<TextureDescriptor[]>([]);
  let isLoading = $state(true);
  let loadFailed = $state(false);
  let editing = $state<TextureDescriptor | null>(null);

  const refresh = async () => {
    const textureList = await listTextures();
    const texturesMap: Record<number, TextureDescriptor> = {};
    for (const texture of textureList) {
      texturesMap[texture.id] = texture;
    }
    Textures.textures = { ...Textures.textures, ...texturesMap };

    textures = textureList;
    isLoading = false;
  };

  $effect(() => {
    isLoading = true;
    refresh().catch(() => (loadFailed = true));
  });

  const SECTIONS = [
    {
      label: 'local composition',
      emptyText: 'no texture outputs yet; `render_texture` from a texture tab and run it',
    },
    { label: 'texture library' },
  ];

  const pickerItems = $derived([
    ...proceduralOptions.map(o => ({
      id: o.handle,
      name: o.label,
      description: o.layers
        ? `procedural texture stack (${o.layers} slices interpolated by the material's stack index)`
        : 'procedural output from texture tabs in the local composition',
      tags: ['procedural', ...(o.layers ? [`stack ×${o.layers}`] : []), ...(o.usage ? [o.usage] : [])],
      section: 'local composition',
    })),
    ...textures.map(t => ({ ...t, section: 'texture library' })),
  ]);
</script>

{#if loadFailed}
  <div class="loading">
    failed to load textures
    <button class="footer-button" onclick={onclose}>back</button>
  </div>
{:else if isLoading}
  <div class="loading">loading...</div>
{:else if editing}
  <TextureUploader
    texture={editing}
    onclose={() => (editing = null)}
    onupload={() => {
      editing = null;
      refresh();
    }}
    ondelete={() => {
      if (editing && selectedTextureId === editing.id) {
        onselect(null);
      }
      editing = null;
      refresh();
    }}
  />
{:else}
  <ItemPicker
    title="Select Texture"
    selectedId={selectedTextureId}
    {onselect}
    items={pickerItems}
    sections={SECTIONS}
    {onclose}
  >
    {#snippet previewActions(item)}
      {#if me && textures.find(t => t.id === item.id)?.ownerId === me.id}
        <button
          class="footer-button edit-button"
          onclick={() => (editing = textures.find(t => t.id === item.id) ?? null)}
        >
          edit metadata
        </button>
      {/if}
    {/snippet}
    {#snippet footerStart()}
      {#if me}
        <button class="footer-button" onclick={onupload}>upload new</button>
      {/if}
    {/snippet}
    {#snippet footerEnd()}
      <button
        class="footer-button"
        onclick={() => {
          selectedTextureId = origSelectedTextureId;
          onclose();
        }}
      >
        cancel
      </button>
      <button class="footer-button" onclick={onclose}>select</button>
    {/snippet}
  </ItemPicker>
{/if}

<style>
  .loading {
    font-size: 14px;
    text-align: center;
    padding: 16px;
    display: flex;
    flex: 1;
    align-items: center;
    justify-content: center;
    gap: 12px;
  }
  :global(.footer-button) {
    background: #333;
    border: 1px solid #555;
    color: #f0f0f0;
    padding: 10px 9px 9px 9px;
    cursor: pointer;
  }
  :global(.footer-button:hover) {
    background: #3d3d3d;
  }
  .edit-button {
    font-size: 11px;
    padding: 4px 8px;
  }
</style>
