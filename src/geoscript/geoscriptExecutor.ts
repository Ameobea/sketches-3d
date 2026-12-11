import * as Comlink from 'comlink';

import { buildRunResult, runMaterialsError } from './runner/geoscriptRunner';
import type {
  GeneratedObject,
  GizmoValuesByModule,
  RenderedControl,
  RenderedGizmo,
  TextureDetail,
  TextureParamsEntry,
  WorkerRunJob,
  WorkerRunPayload,
} from './runner/types';
import type { TreeKind } from './geotoyAPIClient';
import type { GeoscriptAsyncDeps, GeoscriptWorkerMethods, WorkerModules } from './geoscriptWorker.worker';
import { WorkerManager } from './workerManager';
import { maxGeoscriptWorkers } from './coreTokens';
import { getGeoscriptWorkerWasmURLs } from 'src/viz/wasmComp/wasmAssetURLs';

export interface GeoscriptJob {
  id: string;
  modules: Record<string, string>;
  code: string;
  includePrelude: boolean;
  /** Async dep names from _meta; empty if unknown / first run. */
  asyncDeps: string[];
  /** Expected eval time from `_meta`, for scheduling; omitted if unknown. */
  runtimeMs?: number;
  /** If true, clear the const-eval cache before running so timing is standalone. */
  collectMetadata: boolean;
  /** Ambient scope sources (e.g. `[prelude, globalsSource]`); for composition-tree jobs. */
  ambientSources?: string[];
  /** Baked gizmo handle values, keyed `moduleName → handleId`; for composition-tree jobs. */
  gizmoValues?: GizmoValuesByModule;
  /**
   * geotoy material names to register on the shared ctx before running, so the tree's
   * `set_material('<name>')` calls resolve; for composition-tree jobs. Survives the per-run
   * reset, so it's set fresh per job rather than relying on prior ctx state.
   */
  availableMaterials?: string[];
  /** Default material name applied to meshes that don't call `set_material`. */
  defaultMaterialName?: string | null;
  /** Vertex attrs each available material reads; see `WorkerRunJob.materialAttrs`. */
  materialAttrs?: WorkerRunJob['materialAttrs'];
  /**
   * Per-tab ambient scopes for multi-tab composition runs (dep tabs first, entry tab last);
   * takes precedence over `ambientSources`/`includePrelude`-derived ambients.
   */
  tabAmbients?: { tabId: string; preludeKind: TreeKind | ''; globalsSource: string }[];
  /** Entry-program prelude kind; defaults to `includePrelude ? 'mesh' : undefined`. */
  preludeKind?: TreeKind;
  /** Qualified entry module name (`<tabId>:_root`) for multi-tab runs. */
  rootModuleName?: string;
  /** UI-owned per-output GPU materialization params, from composition tab metadata. */
  textureParams?: TextureParamsEntry[];
  /** Defaults to `'full'`; level loading passes `'gpu'` to skip host-only texture products. */
  textureDetail?: TextureDetail;
}

export interface GeoscriptJobResult {
  objects: GeneratedObject[];
  error: string | null;
  /** Input controls declared by the program; used by level-def to validate injected inputs. */
  controls: RenderedControl[];
  /** `gizmo(...)` sites reported by the run; used by the level editor's handle overlay. */
  gizmos: RenderedGizmo[];
  meta?: { runtimeMs: number; asyncDeps: string[] };
}

type WorkerJob = WorkerRunJob & { id: string };

interface Batch {
  units: WorkerJob[][];
  claim: Int32Array;
  onResult: (id: string, payload: WorkerRunPayload) => void;
  pending: Map<string, (r: GeoscriptJobResult) => void>;
  /** Workers handed this batch that haven't failed outright. */
  runners: number;
}

interface PoolWorker {
  manager: WorkerManager;
  ctxPtr: Promise<number>;
}

const UNKNOWN_RUNTIME_MS = 200;
/** Estimated eval time a batch needs per worker before another one is worth spinning up. */
const MS_PER_EXTRA_WORKER = 150;
const IDLE_TRIM_MS = 10_000;
/** Modules shorter than this don't tie jobs together; shared boilerplate isn't worth serializing for. */
const MIN_SHARED_MODULE_LEN = 64;

const failed = (error: string): GeoscriptJobResult => ({ objects: [], error, controls: [], gizmos: [] });

/**
 * Jobs that share a module's source go to one worker, in submission order, so the later ones
 * hit the const-eval cache the earlier ones filled. Units come back longest first.
 */
const buildUnits = (
  jobs: GeoscriptJob[],
  workerJobs: WorkerJob[]
): { units: WorkerJob[][]; estMs: number } => {
  const parent = jobs.map((_, i) => i);
  const find = (i: number): number => (parent[i] === i ? i : (parent[i] = find(parent[i])));
  const bySource = new Map<string, number>();
  jobs.forEach((job, i) => {
    for (const src of Object.values(job.modules)) {
      if (src.length < MIN_SHARED_MODULE_LEN) {
        continue;
      }
      const other = bySource.get(src);
      if (other === undefined) {
        bySource.set(src, i);
      } else {
        parent[find(i)] = find(other);
      }
    }
  });
  const byRoot = new Map<number, { jobs: WorkerJob[]; ms: number }>();
  let estMs = 0;
  jobs.forEach((job, i) => {
    const root = find(i);
    const unit = byRoot.get(root) ?? { jobs: [], ms: 0 };
    byRoot.set(root, unit);
    const ms = job.runtimeMs ?? UNKNOWN_RUNTIME_MS;
    unit.jobs.push(workerJobs[i]);
    unit.ms += ms;
    estMs += ms;
  });
  const units = [...byRoot.values()].sort((a, b) => b.ms - a.ms).map(u => u.jobs);
  return { units, estMs };
};

/**
 * A pool of geoscript workers, each with its own wasm instance, spun up when a batch has enough
 * work for them and dropped again after the pool has sat idle — the first one too outside dev
 * (where hot reloads want its warm cache), since a wasm heap never shrinks. A dropped pool
 * respawns from the compiled modules it keeps.
 */
export class GeoscriptExecutor {
  private workers: PoolWorker[] = [];
  private modules: Promise<WorkerModules>;
  private batches = new Set<Batch>();
  private idleTrim: ReturnType<typeof setTimeout> | null = null;
  private calls = 0;
  private maxWorkers: number;

  constructor(eagerDeps?: {
    cgal?: boolean;
    clipper2?: boolean;
    geodesics?: boolean;
    uv_unwrap?: boolean;
    uv_solvers?: boolean;
  }) {
    const manager = new WorkerManager();
    const repl = manager.getWorker();
    this.workers.push({ manager, ctxPtr: repl.init(getGeoscriptWorkerWasmURLs(), eagerDeps) });
    this.modules = repl.getModules();
    this.modules.catch(() => {});
    this.maxWorkers = maxGeoscriptWorkers();
  }

  private spawnWorker(): PoolWorker {
    const manager = new WorkerManager();
    const repl = manager.getWorker();
    const ctxPtr = this.modules.then(modules => repl.init(getGeoscriptWorkerWasmURLs(), undefined, modules));
    ctxPtr.catch(() => {});
    return { manager, ctxPtr };
  }

  private runBatchOn(batch: Batch, worker: PoolWorker) {
    batch.runners += 1;
    worker.ctxPtr
      .then(ctxPtr =>
        worker.manager.getWorker().runUnits(ctxPtr, batch.units, batch.claim, Comlink.proxy(batch.onResult))
      )
      .then(unrun => {
        if (!unrun) {
          return;
        }
        const ix = this.workers.indexOf(worker);
        if (ix === -1) {
          return;
        }
        worker.manager.terminate();
        const replacement = this.spawnWorker();
        this.workers[ix] = replacement;
        if (ix === 0) {
          this.modules = replacement.manager.getWorker().getModules();
        }
        for (const other of this.batches) {
          if (other !== batch) {
            this.runBatchOn(other, replacement);
          }
        }
        const rest = new Set(unrun);
        const restUnit = batch.units.flat().filter(j => rest.has(j.id));
        if (restUnit.length) {
          batch.units = [...batch.units, restUnit];
          // Workers still running the batch hold the old `units` + `claim`, which stay exhausted
          // once they drain; only the replacement sees the re-queued unit.
          batch.claim = new Int32Array(new SharedArrayBuffer(4));
          Atomics.store(batch.claim, 0, batch.units.length - 1);
        }
        this.runBatchOn(batch, replacement);
      })
      .catch(err => {
        console.error('[GeoscriptExecutor] worker failed:', err);
        batch.runners -= 1;
        if (batch.runners === 0 && batch.pending.size) {
          for (const res of batch.pending.values()) {
            res(failed(String(err)));
          }
          batch.pending.clear();
          this.finishBatch(batch);
        }
      });
  }

  private finishBatch(batch: Batch) {
    this.batches.delete(batch);
    this.trimWhenIdle();
  }

  private trimWhenIdle() {
    const keep = import.meta.env.DEV ? 1 : 0;
    if (this.batches.size || this.calls || this.workers.length <= keep) {
      return;
    }
    this.idleTrim ??= setTimeout(() => {
      this.idleTrim = null;
      for (const worker of this.workers.splice(keep)) {
        worker.manager.terminate();
      }
    }, IDLE_TRIM_MS);
  }

  private busy() {
    if (this.idleTrim !== null) {
      clearTimeout(this.idleTrim);
      this.idleTrim = null;
    }
  }

  /** For one-off calls outside batches. */
  private async withFirst<R>(
    f: (repl: Comlink.Remote<GeoscriptWorkerMethods>, ctxPtr: number) => Promise<R>
  ) {
    this.busy();
    this.calls += 1;
    try {
      const { manager, ctxPtr } = (this.workers[0] ??= this.spawnWorker());
      return await f(manager.getWorker(), await ctxPtr);
    } finally {
      this.calls -= 1;
      this.trimWhenIdle();
    }
  }

  /** Results stream in per job as workers finish them, so the main thread being busy
   *  (placement, physics, uploads) never stalls generation. */
  submit(jobs: GeoscriptJob[]): Map<string, Promise<GeoscriptJobResult>> {
    const results = new Map<string, Promise<GeoscriptJobResult>>();
    const pending = new Map<string, (r: GeoscriptJobResult) => void>();
    for (const job of jobs) {
      results.set(job.id, new Promise(res => pending.set(job.id, res)));
    }
    if (jobs.length === 0) {
      return results;
    }

    const byId = new Map(jobs.map(j => [j.id, j]));
    const workerJobs: WorkerJob[] = jobs.map(job => ({
      id: job.id,
      code: job.code,
      modules: job.modules,
      preludeKind: job.preludeKind ?? (job.includePrelude ? 'mesh' : undefined),
      ambientSources: job.tabAmbients ? undefined : job.ambientSources,
      tabAmbients: job.tabAmbients,
      gizmoValues: job.gizmoValues ?? {},
      textureParams: job.textureParams ?? [],
      textureDetail: job.textureDetail ?? 'full',
      rootModuleName: job.rootModuleName,
      vectorize: { disabled: false, verify: false, profile: false },
      materials: job.availableMaterials
        ? { defaultName: job.defaultMaterialName ?? null, available: job.availableMaterials }
        : undefined,
      materialAttrs: job.materialAttrs,
      clearConstEvalCache: job.collectMetadata,
      asyncDeps: job.asyncDeps.filter(d => d !== 'text_to_path') as (keyof GeoscriptAsyncDeps)[],
    }));
    const onResult = (id: string, payload: WorkerRunPayload) => {
      const res = pending.get(id);
      if (!res) {
        return;
      }
      pending.delete(id);
      if (pending.size === 0) {
        this.finishBatch(batch);
      }
      const error = payload.error ?? runMaterialsError(payload);
      if (error) {
        res(failed(error));
        return;
      }
      try {
        const { objects, gizmos, controls, stats } = buildRunResult(payload, {});
        res({
          objects,
          error: null,
          controls,
          gizmos,
          meta: byId.get(id)!.collectMetadata
            ? { runtimeMs: stats.runtimeMs, asyncDeps: stats.asyncDeps }
            : undefined,
        });
      } catch (err) {
        res(failed(String(err)));
      }
    };

    const { units, estMs } = buildUnits(jobs, workerJobs);
    const batch: Batch = {
      units,
      claim: new Int32Array(new SharedArrayBuffer(4)),
      onResult,
      pending,
      runners: 0,
    };
    this.batches.add(batch);
    this.busy();
    const want = Math.min(
      this.maxWorkers,
      units.length,
      Math.max(1, Math.round(estMs / MS_PER_EXTRA_WORKER))
    );
    while (this.workers.length < want) {
      this.workers.push(this.spawnWorker());
    }
    for (const worker of this.workers.slice(0, want)) {
      this.runBatchOn(batch, worker);
    }
    return results;
  }

  /**
   * Compute the convex hull of `verts` (flat xyz Float32Array, asset-local space) using
   * Manifold inside the worker.  Independent of the geoscript ctx — does not share any
   * state with submitted jobs and does not need to wait for jobs in the queue.
   */
  computeConvexHull(verts: Float32Array): Promise<{ verts: Float32Array; indices: Uint32Array }> {
    return this.withFirst(repl => repl.computeConvexHull(Comlink.transfer(verts, [verts.buffer])));
  }

  /** The standard geoscript prelude source — for building a composition run's ambient scope. */
  getPrelude(kind: string): Promise<string> {
    return this.withFirst(repl => repl.getPrelude(kind));
  }

  terminate(): void {
    if (this.idleTrim !== null) {
      clearTimeout(this.idleTrim);
    }
    for (const worker of this.workers) {
      worker.manager.terminate();
    }
  }
}
