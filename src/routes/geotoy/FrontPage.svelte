<script lang="ts">
  import { resolve } from '$app/paths';
  import { navigating } from '$app/state';
  import type { Composition, CompositionVersion, User } from 'src/geoscript/geotoyAPIClient';
  import { logGeotoyEvent } from 'src/analytics';
  import FeatureControls from './FeatureControls.svelte';
  import GeotoyHeader from './GeotoyHeader.svelte';
  import Spinner from './Spinner.svelte';

  let {
    me,
    featuredCompositions,
    currentPage,
    hasMore,
  }: {
    me: User | null;
    featuredCompositions: { comp: Composition; latest: Pick<CompositionVersion, 'thumbnail_url'> }[];
    currentPage: number;
    hasMore: boolean;
  } = $props();

  let prevPageUrl = $derived(
    currentPage > 1
      ? currentPage === 2
        ? ('/geotoy' as const)
        : (`/geotoy?page=${currentPage - 1}` as const)
      : null
  );

  let nextPageUrl = $derived(hasMore ? (`/geotoy?page=${currentPage + 1}` as const) : null);

  let navTargetPath = $derived(navigating.to?.url.pathname ?? null);

  const logOpen = (compID: number) =>
    logGeotoyEvent('browse', 'composition_open', { comp_id: compID, source: 'front_page' });
</script>

<div class="root">
  <GeotoyHeader {me} />

  <div class="compositions-grid">
    {#each featuredCompositions as composition (composition.comp.id)}
      <div class="composition-tile">
        <div class="composition-title">
          <a
            href={resolve(`geotoy/edit/${composition.comp.id}`)}
            onclick={() => logOpen(composition.comp.id)}
          >
            {composition.comp.title}
          </a>
        </div>
        {#if composition.latest.thumbnail_url}
          <a
            class="thumb-link"
            href={resolve(`geotoy/edit/${composition.comp.id}`)}
            onclick={() => logOpen(composition.comp.id)}
          >
            <img
              src={composition.latest.thumbnail_url}
              alt={composition.comp.description}
              class="composition-thumbnail"
              crossorigin="anonymous"
              loading="lazy"
            />
            {#if navTargetPath === resolve(`geotoy/edit/${composition.comp.id}`)}
              <div class="loading-overlay"><Spinner size={62} /></div>
            {/if}
          </a>
        {:else}
          <div
            class="composition-thumbnail"
            style="display: flex; flex-direction: column; justify-content: center; align-items: center; text-align: center; gap: 8px; background: #222 repeating-linear-gradient(-45deg, transparent, transparent 20px, #181818 20px, #181818 40px);"
          >
            <div>Thumbnail generating or not available</div>
            <div style="font-size: 16px; margin-top: 4px;">
              <a
                href={resolve(`geotoy/edit/${composition.comp.id}`)}
                onclick={() => logOpen(composition.comp.id)}
              >
                Open
              </a>
            </div>
            <div style="color: #bbb; font-size: 14px; margin-top: 4px; font-style: italic;">
              {composition.comp.description}
            </div>
          </div>
        {/if}
        {#if composition.comp.tags.length}
          <div class="composition-tags">
            {#each composition.comp.tags as tag (tag)}
              <span class="chip">{tag}</span>
            {/each}
          </div>
        {/if}
        <div class="composition-author">
          author:
          <a href={resolve(`geotoy/user/${composition.comp.author_id}`)}>
            {composition.comp.author_username}
          </a>
        </div>
        {#if me?.is_admin}
          <FeatureControls comp={composition.comp} />
        {/if}
      </div>
    {/each}
  </div>

  {#if currentPage > 1 || hasMore}
    <div class="pagination">
      {#if prevPageUrl}
        <a
          href={resolve(prevPageUrl)}
          class="pagination-button"
          aria-label="Previous page"
          onclick={() => logGeotoyEvent('browse', 'page_nav', { page: currentPage - 1 })}
        >
          ← Previous
        </a>
      {:else}
        <span class="pagination-button disabled" aria-label="Previous page (disabled)">← Previous</span>
      {/if}
      <span class="page-indicator">Page {currentPage}</span>
      {#if nextPageUrl}
        <a
          href={resolve(nextPageUrl)}
          class="pagination-button"
          aria-label="Next page"
          onclick={() => logGeotoyEvent('browse', 'page_nav', { page: currentPage + 1 })}
        >
          Next →
        </a>
      {:else}
        <span class="pagination-button disabled" aria-label="Next page (disabled)">Next →</span>
      {/if}
    </div>
  {/if}

  <footer>
    <span>
      Geoscript and Geotoy by <a target="_blank" href="https://cprimozic.net">Casey Primozic</a>
    </span>
    <span><a target="_blank" href="https://github.com/ameobea/sketches-3d">100% Free + Open Source</a></span>
    <span><a href={resolve('geotoy/credits')}>Credits + Acknowledgements</a></span>
  </footer>
</div>

<style lang="css">
  .root {
    min-height: 100vh;
    display: flex;
    flex-direction: column;
    gap: 16px;
    padding: 0 8px 8px 8px;
    box-sizing: border-box;
  }

  .compositions-grid {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 8px;
  }

  .composition-tile {
    border: 1px solid #ccc;
    padding: 4px;
    display: flex;
    flex-direction: column;
    width: 100%;
    max-width: 400px;
    box-sizing: border-box;
  }

  .composition-title {
    font-weight: 400;
    font-size: 20px;
    text-align: center;
    margin-bottom: 4px;
  }

  .composition-thumbnail {
    width: 100%;
    height: auto;
    border: 1px solid #444;
    margin-bottom: 2px;
    aspect-ratio: 1;
    object-fit: cover;
    display: block;
  }

  .thumb-link {
    position: relative;
    display: block;
    margin-bottom: 2px;
  }

  .thumb-link .composition-thumbnail {
    margin-bottom: 0;
  }

  .loading-overlay {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    background: rgba(0, 0, 0, 0.45);
    animation: overlay-in 150ms ease-out 60ms backwards;
  }

  @keyframes overlay-in {
    from {
      opacity: 0;
    }
  }

  .composition-tags {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin: 4px 0 2px;
  }

  .chip {
    background: #2f2f2f;
    border: 1px solid #4a4a4a;
    color: #ccc;
    padding: 0 5px;
    font-size: 12px;
  }

  .composition-author {
    margin-bottom: -2px;
    font-size: 14px;
  }

  .pagination {
    display: flex;
    justify-content: center;
    align-items: center;
    gap: 16px;
    padding: 16px 8px;
    margin-top: 8px;
  }

  .pagination-button {
    background: #1a1a1a;
    border: 1px solid #444;
    color: #f0f0f0;
    padding: 4px 8px;
    cursor: pointer;
    font-size: 15px;
    text-decoration: none;
    display: inline-block;
  }

  .pagination-button:hover:not(.disabled) {
    background: #2a2a2a;
    border-color: #666;
  }

  .pagination-button.disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }

  .page-indicator {
    font-size: 15px;
    color: #ccc;
    min-width: 80px;
    text-align: center;
  }

  footer {
    margin-top: auto;
    display: flex;
    justify-content: space-around;
    align-items: center;
    padding: 4px 8px 0 8px;
    margin-left: -8px;
    margin-right: -8px;
    color: #ccc;
    font-size: 13px;
    border-top: 1px solid #282828;
    gap: 12px;
  }

  @media (max-width: 600px) {
    .pagination {
      gap: 8px;
      padding: 12px 4px;
    }

    .pagination-button {
      padding: 8px 12px;
      font-size: 14px;
    }

    .page-indicator {
      min-width: 60px;
      font-size: 14px;
    }

    footer {
      flex-direction: column;
      gap: 4px;
      text-align: center;
    }
  }
</style>
