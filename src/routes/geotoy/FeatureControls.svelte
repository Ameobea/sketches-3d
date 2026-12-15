<script lang="ts">
  import { untrack } from 'svelte';
  import { setCompositionFeatured, type Composition } from 'src/geoscript/geotoyAPIClient';
  import { showToast } from 'src/viz/util/GlobalToastState.svelte';

  let { comp }: { comp: Composition } = $props();

  let saved = untrack(() => ({ is_featured: comp.is_featured, featured_weight: comp.featured_weight }));
  let featured = $state(saved.is_featured);
  let weight: number | null = $state(saved.featured_weight);

  const save = async (patch: { is_featured?: boolean; featured_weight?: number }) => {
    try {
      const { is_featured, featured_weight } = await setCompositionFeatured(comp.id, patch);
      saved = { is_featured, featured_weight };
    } catch (err) {
      console.error('Failed to update featured state:', err);
      showToast({ status: 'error', message: 'Failed to update featured state' });
    }
    featured = saved.is_featured;
    weight = saved.featured_weight;
  };
</script>

<div
  class="feature-controls"
  title={comp.is_shared ? undefined : 'Private compositions never show on the front page'}
>
  <label>
    <input type="checkbox" bind:checked={featured} onchange={() => save({ is_featured: featured })} />
    featured
  </label>
  <label>
    weight
    <input
      type="number"
      step="1"
      bind:value={weight}
      onchange={() => save(Number.isInteger(weight) ? { featured_weight: weight! } : {})}
    />
  </label>
</div>

<style>
  .feature-controls {
    display: flex;
    align-items: center;
    gap: 10px;
    font-size: 12px;
    color: #e8c46a;
  }

  label {
    display: flex;
    align-items: center;
    gap: 4px;
  }

  input[type='number'] {
    width: 52px;
    background: #1a1a1a;
    border: 1px solid #555;
    color: #f0f0f0;
    font-family: inherit;
    font-size: 12px;
    padding: 1px 3px;
  }
</style>
