<script lang="ts">
  import * as OrbitControls from 'three/examples/jsm/controls/OrbitControls.js';
  import { browser } from '$app/env';

  import Viz from 'src/viz/Viz.svelte';
  import type { PageData } from './$types';
  import {
    processLoadedScene,
    type GeoscriptPlaygroundUserData,
  } from 'src/viz/scenes/geoscriptPlayground/geoscriptPlayground.svelte';
  import { page } from '$app/state';
  import { LoadOrbitControls } from 'src/viz/preloadCache';
  import { SCENE_REGISTRY } from 'src/viz/scenes/sceneRegistry';
  import { WorkerManager } from 'src/geoscript/workerManager';
  import { primeTextureDescriptors } from 'src/geotoy/modules/materialLoading.svelte';
  import { GEOSCRIPT_EAGER_DEPS_META, prespawnGeoscriptWorker } from 'src/geoscript/prespawnWorker';

  let { data }: { data: PageData } = $props();

  let renderMode = $derived(page.url.searchParams.get('render') === 'true');

  // pre-load orbit controls because they will be needed later
  LoadOrbitControls.getter = async () => OrbitControls;

  let eagerDeps = $derived.by(() => {
    const m = data.version.metadata;
    return (m.tabs?.[m.activeTreeId]?.asyncDeps ?? []).join(',');
  });

  $effect.pre(() => primeTextureDescriptors(data.textures));

  let userData: GeoscriptPlaygroundUserData = $derived({
    initialComposition: data,
    renderMode,
    me: data.me,
    workerManager: browser ? (prespawnGeoscriptWorker(eagerDeps), new WorkerManager()) : null,
  });

  const { modulePath: _modulePath, ...geoscriptData } = SCENE_REGISTRY['geoscript'];
  const sceneDef = { ...geoscriptData, sceneLoader: () => processLoadedScene };
</script>

<svelte:head>
  <meta name={GEOSCRIPT_EAGER_DEPS_META} content={eagerDeps} />
  {#each data.textures as { url }}
    <link rel="preload" as="fetch" crossorigin="anonymous" fetchpriority="low" href={url} />
  {/each}
</svelte:head>

<Viz sceneName="geoscript" {userData} {sceneDef} />
