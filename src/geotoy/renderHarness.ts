import * as THREE from 'three';

import type { Viz } from 'src/viz';
import type { PostprocessingPipelineController } from 'src/viz/postprocessing/defaultPostprocessing';
import type { GeoscriptPlaygroundUserData } from 'src/viz/scenes/geoscriptPlayground/geoscriptPlayground.svelte';
import { buildEvalResultJson } from 'src/geotoy/modes/mesh/evalResult';
import type { TreeDef } from 'src/geoscript/geotoyAPIClient';
import type { GeoscriptExecution, RunOutcome } from 'src/geotoy/modules/execution.svelte';
import type { MeshScene } from 'src/geotoy/modes/mesh/meshScene.svelte';
import type { TextureMode } from 'src/geotoy/modes/texture/textureMode.svelte';
import type { ConstEvalCacheStats, RunPhases } from 'src/geoscript/runner/types';

const MAX_WARMUP = 20;

export interface BenchRequest {
  /** Minimum timed iterations, after the boot run and warmup. */
  iterations: number;
  /** Keep sampling past `iterations` until the timed runs' eval time sums to this (hyperfine-style),
   *  so sub-millisecond compositions get a usable sample size. */
  minTimeMs?: number;
  /** Cap on timed iterations when `minTimeMs` is set. */
  maxIterations?: number;
  /** Untimed iterations after the boot run (JIT warmup; the boot run already loaded async deps). */
  warmup: number;
  /** Keep warming past `warmup` until the boot run's eval plus the warmups' reaches this (capped at
   *  `MAX_WARMUP`), so short compositions tier up and long ones, warmed by the boot run, skip it. */
  warmupMinMs?: number;
  /** `cold` clears every cross-run cache (const-eval, module exports, Clipper2 memos) before each run. */
  mode: 'cold' | 'warm';
  /** Also wait for materials and render one frame after each timed run. */
  render: boolean;
}

interface BenchSample {
  wall: number;
  phases: RunPhases;
  asyncDepRetries: number;
  constEvalCache: ConstEvalCacheStats;
  materials?: number;
  frame?: number;
  /** `renderer.render` invocations during the run; nonzero means the GPU was busy while the
   *  composition evaluated, which inflates timings under software GL. */
  frames: number;
}

interface RenderHarnessDeps {
  viz: Viz;
  pipelineController: PostprocessingPipelineController;
  userData: GeoscriptPlaygroundUserData;
  execution: GeoscriptExecution<any>;
  meshScene: MeshScene;
  textureMode: TextureMode;
  getTree: () => TreeDef;
  getTabs: () => { id: string; kind: string; name: string; asyncDeps: readonly string[] }[];
  getActiveTabKind: () => string;
}

/**
 * Headless render/eval driver (`?render=true`: thumbnail generator + geotoy_cli).
 * Awaits the boot run and material loads, stages the frame (auto-frame / debug material
 * override), renders exactly one frame, and reports through the window contract:
 * `onRenderReady` / `onRenderError` / `onEvalReady` + `__geotoyEvalResult`. A bench request
 * instead re-runs the composition in place and reports timings via `onBenchReady`.
 */
export const startRenderHarness = ({
  viz,
  pipelineController,
  userData,
  execution,
  meshScene,
  textureMode,
  getTree,
  getTabs,
  getActiveTabKind,
}: RenderHarnessDeps) => {
  const stats = document.getElementById('viz-stats');
  if (stats) {
    stats.style.display = 'none';
  }

  // GLSL compile/link failures don't throw — three only console.error()s them (with the
  // material name + a numbered source excerpt) — so tap console.error and fail the render
  // after the first frame, which is what compiles every visible program. Gated like run
  // errors so the prod thumbnail path still tolerates broken saved materials.
  const shaderErrors: string[] = [];
  if (userData.failRenderOnError) {
    const origConsoleError = console.error.bind(console);
    console.error = (...args: unknown[]) => {
      origConsoleError(...args);
      const msg = args.map(a => String(a)).join(' ');
      if (msg.includes('THREE.WebGLProgram')) {
        shaderErrors.push(msg);
      }
    };
  }

  // Persistent per-frame override; the `false` keeps `viz.postprocessingController`
  // alive. It suppresses all rendering except the single frame requested below.
  let frameRequested: (() => void) | null = null;
  viz.setRenderOverride(timeDiffSeconds => {
    if (!frameRequested) {
      return false;
    }
    const done = frameRequested;
    frameRequested = null;

    // Orbit scenes never resolve the physics startup barriers, so the pipeline's own
    // shadow update path never runs; force shadow renders for the captured frame.
    viz.renderer.shadowMap.needsUpdate = true;
    viz.scene.traverse(o => {
      if (o instanceof THREE.DirectionalLight && o.castShadow) {
        o.shadow.needsUpdate = true;
      }
    });
    pipelineController.renderFrame(timeDiffSeconds);
    done();
  }, false);
  const renderOneFrame = () => new Promise<void>(resolve => (frameRequested = resolve));

  const fail = (msg: string) => (window as any).onRenderError?.(msg);

  /** Re-runs the booted composition inside this page so the wasm instance, JIT tiers, and
   *  loaded async deps carry over; `performance` marks delimit each run for the trace. */
  const runBench = async (req: BenchRequest, boot: RunOutcome<any> & { type: 'ok' }) => {
    const bootMs = performance.now();
    // Who renders while a bench runs (the first few distinct call stacks), for the envelope.
    const renderCallers: string[] = [];
    const origRender = viz.renderer.render.bind(viz.renderer);
    viz.renderer.render = ((...args: Parameters<typeof origRender>) => {
      if (renderCallers.length < 3) {
        const stack = (new Error().stack ?? '').split('\n').slice(2, 7).join(' <- ');
        if (!renderCallers.includes(stack)) {
          renderCallers.push(stack);
        }
      }
      return origRender(...args);
    }) as typeof viz.renderer.render;
    const sample = async (label: string): Promise<BenchSample> => {
      performance.mark(`${label}:start`);
      const t0 = performance.now();
      const frame0 = viz.renderer.info.render.frame;
      const o = req.mode === 'cold' ? await execution.runUncached() : await execution.run();
      const wall = performance.now() - t0;
      const frames = viz.renderer.info.render.frame - frame0;
      performance.mark(`${label}:end`);
      performance.measure(label, `${label}:start`, `${label}:end`);
      if (!o || o.type !== 'ok') {
        throw new Error(o?.type === 'err' ? o.err : 'run did not settle');
      }
      const s = o.result.stats;
      const out: BenchSample = {
        wall,
        phases: s.phases,
        asyncDepRetries: s.asyncDepRetries,
        constEvalCache: s.constEvalCache,
        frames,
      };
      if (req.render) {
        let t = performance.now();
        await meshScene.materialRuntime.untilAllLoaded();
        out.materials = performance.now() - t;
        t = performance.now();
        await renderOneFrame();
        out.frame = performance.now() - t;
      }
      return out;
    };

    const warmupRuns: BenchSample[] = [];
    let warmEvalMs = boot.result.stats.phases.eval;
    for (let i = 0; i < req.warmup || (warmEvalMs < (req.warmupMinMs ?? 0) && i < MAX_WARMUP); i++) {
      const s = await sample(`bench:warmup:${i}`);
      warmupRuns.push(s);
      warmEvalMs += s.phases.eval;
    }
    // The render service starts CDP tracing here so the trace covers only timed runs.
    await (window as any).onBenchPhase?.('timed');
    const runs: BenchSample[] = [];
    const minTimeMs = req.minTimeMs ?? 0;
    const maxIterations = Math.max(req.iterations, req.maxIterations ?? req.iterations);
    let timedEvalMs = 0;
    for (let i = 0; i < req.iterations || (timedEvalMs < minTimeMs && i < maxIterations); i++) {
      const s = await sample(`bench:timed:${i}`);
      runs.push(s);
      timedEvalMs += s.phases.eval;
    }

    const tabs = getTabs();
    const tabName = (id: string) => tabs.find(t => t.id === id)?.name ?? id;
    const bs = boot.result.stats;
    return {
      ok: true,
      mode: req.mode,
      iterations: req.iterations,
      warmup: req.warmup,
      render: req.render,
      activeTab: tabName(boot.input.tabId),
      activeTabKind: tabs.find(t => t.id === boot.input.tabId)?.kind ?? null,
      tabsRun: (boot.input.runTabIds as string[]).map(tabName),
      // Navigation start → boot run settled (page load, wasm compile, deps, first cold run).
      bootMs,
      boot: { phases: bs.phases, asyncDepRetries: bs.asyncDepRetries, constEvalCache: bs.constEvalCache },
      warmupRuns,
      runs,
      stats: {
        meshes: bs.renderedMeshCount,
        paths: bs.renderedPathCount,
        lights: bs.renderedLightCount,
        textures: bs.renderedTextureCount,
        vertices: bs.totalVtxCount,
        faces: bs.totalFaceCount,
      },
      asyncDeps: bs.asyncDeps,
      // What a save would record per tab, for backfilling comps saved before deps were recorded.
      tabAsyncDeps: Object.fromEntries(getTabs().map(t => [t.id, t.asyncDeps])),
      vectorizeReports: boot.result.vectorizeReports,
      userAgent: navigator.userAgent,
      build: __GIT_HEAD__,
      renderCallers,
    };
  };

  void (async () => {
    const outcome = await execution.nextSettled();

    // A run error (geoscript error or wasm panic) yields no geometry; surface it to the
    // CLI instead of capturing a blank frame / empty eval. Gated to transient renders so
    // the prod thumbnail path still tolerates broken saved compositions.
    if (
      outcome.type !== 'ok' &&
      (userData.failRenderOnError || userData.evalRequest || userData.benchRequest)
    ) {
      fail(outcome.type === 'err' ? outcome.err : 'Execution interrupted');
      return;
    }

    if (userData.benchRequest && outcome.type === 'ok') {
      try {
        const json = JSON.stringify(await runBench(userData.benchRequest, outcome));
        (window as any).__geotoyBenchResult = json;
        (window as any).onBenchReady?.(json);
      } catch (err) {
        fail(err instanceof Error ? err.message : String(err));
      }
      return;
    }

    if (userData.evalRequest) {
      try {
        const json = await buildEvalResultJson({
          repl: execution.repl,
          ctxPtr: execution.ctxPtr!,
          renderedObjects: meshScene.renderedObjects,
          tree: getTree(),
          stats: execution.runStats,
          req: userData.evalRequest,
        });
        (window as any).__geotoyEvalResult = json;
        (window as any).onEvalReady?.(json);
      } catch (err) {
        fail(err instanceof Error ? err.message : String(err));
      }
      return;
    }

    // Texture tab: the frame is the 2D preview canvas (a fixed overlay on its own rAF); the
    // mesh scene never gets a view and the viz loop is suspended, so the staging below can't run.
    if (getActiveTabKind() === 'texture') {
      if (textureMode.textures.length > 0) {
        await textureMode.untilDrawn();
      }
      (window as any).onRenderReady?.();
      return;
    }

    await meshScene.materialRuntime.untilAllLoaded();
    await meshScene.settleView();

    if (userData.transientAutoFrame) {
      meshScene.focus(null);
    }
    if (userData.renderMaterialOverride) {
      ({
        normal: meshScene.toggleNormalMat,
        wireframe: meshScene.toggleWireframe,
        'wireframe-xray': meshScene.toggleWireframeXray,
      })[userData.renderMaterialOverride]();
    }

    await renderOneFrame();

    if (shaderErrors.length) {
      const joined = shaderErrors.join('\n\n');
      fail(joined.length > 8192 ? `${joined.slice(0, 8192)}\n… (truncated)` : joined);
      return;
    }
    (window as any).onRenderReady?.();
  })();
};
