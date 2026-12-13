import type * as Comlink from 'comlink';

import type { TreeKind } from 'src/geoscript/geotoyAPIClient';
import type { GeoscriptWorkerMethods } from 'src/geoscript/geoscriptWorker.worker';
import { WorkerManager } from 'src/geoscript/workerManager';
import { maxGeoscriptWorkers } from 'src/geoscript/coreTokens';
import { preloadableAsyncDeps, type PreloadableAsyncDep } from 'src/geoscript/asyncDepBits';
import type { TextureDetail, WorkerRunJob, WorkerRunPayload } from 'src/geoscript/runner/types';
import { getGeoscriptWorkerWasmURLs } from 'src/viz/wasmComp/wasmAssetURLs';
import {
  buildWorkerJob,
  finishRun,
  isWasmTrap,
  mergeRunPayloads,
  type RunGeoscriptOptions,
  type RunResult,
  type RunStats,
} from 'src/geoscript/runner/runner';

export interface RunInput {
  code: string;
  modules: Record<string, string>;
  modulePreludes: RunGeoscriptOptions['modulePreludes'];
  /** Per-tab ambient scopes for the run set, active tab last. */
  tabAmbients: { tabId: string; preludeKind: TreeKind | ''; globalsSource: string }[];
  thresholdSource: RunGeoscriptOptions['thresholdSource'];
  /** Tree kind whose prelude applies, or `undefined` when the active tab ejected it. */
  preludeKind: TreeKind | undefined;
  materials: NonNullable<RunGeoscriptOptions['materials']>;
  ctxMaterials: NonNullable<RunGeoscriptOptions['ctxMaterials']>;
  /** Deps the entry's tab group is known to need, loaded before the first attempt. */
  asyncDeps: PreloadableAsyncDep[];
  /** Tab that decides which worker evaluates the entry's tab group; see `workerFor`. */
  workerKey: string;
  /** Tab groups that share no imports with the entry's, each evaluated on its own worker. */
  sideJobs: {
    workerKey: string;
    idBase: number;
    job: Pick<WorkerRunJob, 'code' | 'modules' | 'tabAmbients' | 'rootModuleName' | 'asyncDeps'>;
  }[];
  materialOverride: RunGeoscriptOptions['materialOverride'];
  renderMode: boolean;
  textureDetail: TextureDetail;
  gizmoValues: RunGeoscriptOptions['gizmoValues'];
  textureParams: RunGeoscriptOptions['textureParams'];
  rootModuleName: RunGeoscriptOptions['rootModuleName'];
  vectorize: RunGeoscriptOptions['vectorize'];
  moduleNameToNodeId: Record<string, string>;
  /**
   * Content hash of everything the eval depends on except per-node transforms, computed
   * by the shell at build time. The module records it on ok-settle as `lastOkInputKey`
   * so the transform-only fast path can prove the scene still reflects current inputs.
   */
  inputKey: string;
}

export type RunOutcome<T extends RunInput = RunInput> =
  | { type: 'ok'; result: RunResult; input: T; isCurrent: () => boolean }
  | { type: 'err'; err: string; failedNodeIds: Set<string> }
  | { type: 'cancelled' };

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (v: T) => void;
}
const deferred = <T>(): Deferred<T> => {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>(r => (resolve = r));
  return { promise, resolve };
};

interface ExecWorker {
  manager: WorkerManager;
  repl: Comlink.Remote<GeoscriptWorkerMethods>;
  ctxPtr: Promise<number>;
}

interface ExecutionOpts<T extends RunInput> {
  workerManager: WorkerManager;
  buildRunInput: () => T;
  /** Called at the top of each run (draft save). */
  onRunStart: () => void;
  setLastRunWasSuccessful: (success: boolean) => void;
  /**
   * Applies a successful run to the scene. Module-invoked (trailing/debounced runs have
   * no awaiting caller) outside the eval error domain, so a failure here surfaces as
   * "Failed to apply run result" instead of masquerading as an eval error; `isCurrent`
   * guards async continuations against a cancel mid-flight. Return `false` to decline a
   * result built for state that has since changed; the module then keeps no record of it.
   */
  consume: (result: RunResult, input: T, isCurrent: () => boolean) => boolean | void;
  /** Reports the deps a tab group's successful run used, keyed by its `workerKey`. */
  recordAsyncDeps: (workerKey: string, deps: PreloadableAsyncDep[]) => void;
  /** Tear down rendered objects when a run is cancelled. */
  onCancelCleanup: () => void;
}

const extractFailedModuleName = (msg: string): string | null => {
  const m = msg.match(/module\s+["']([^"']+)["']/i);
  return m ? m[1] : null;
};

/**
 * Owns the geoscript workers + run lifecycle: init, run, cancel (worker terminate +
 * recreate), and the control-edit run debounce. A run's independent tab groups evaluate in
 * parallel, each on the worker its key tab is pinned to, so a tab keeps hitting the const-eval
 * cache it warmed whether it runs as the entry or as a dependency; `repl`/`ctxPtr` follow the
 * worker that last ran the entry. Run requests during an in-flight run
 * coalesce into one trailing re-run (latest-wins; input is rebuilt when it fires).
 * Ignorant of tree shape; compilation input comes from `buildRunInput`, and settled
 * runs flow back as `RunOutcome` values (`run()`'s resolution) with successful results
 * applied via the module-invoked `consume` hook.
 */
export class GeoscriptExecution<T extends RunInput = RunInput> {
  private readonly opts: ExecutionOpts<T>;
  // Bumped on cancel(). A run captures its gen up front and bails on any post-
  // await continuation whose gen no longer matches — distinguishes "worker
  // terminated mid-call" from a real eval failure.
  private runGen = 0;
  private pendingRun = false;
  private inFlightSettled: Deferred<RunOutcome<T>> | null = null;
  private queuedSettled: Deferred<RunOutcome<T>> | null = null;

  /** `inputKey` of the last ok-settled run — i.e. what the current scene was built from.
   *  Null after cancel (scene torn down) and before the first successful run. */
  lastOkInputKey: string | null = null;

  // Boxed: Svelte's dev-mode tracing tags values written to $state via a symbol-keyed
  // property probe, which a Comlink proxy turns into a doomed RPC (uncaught rejection
  // on every boot). Tagging the box instead is a no-op.
  private replBox = $state.raw() as { repl: Comlink.Remote<GeoscriptWorkerMethods> };
  get repl() {
    return this.replBox.repl;
  }
  ctxPtr: number | null = $state(null);
  // `workers[0]` is the caller's manager; the rest are spawned on demand and owned here.
  private workers: ExecWorker[];
  private tabWorker = new Map<string, number>();
  isRunning = $state(false);
  err: string | null = $state(null);
  runStats: RunStats | null = $state(null);
  failedNodeIds: Set<string> = $state(new Set());

  constructor(opts: ExecutionOpts<T>) {
    this.opts = opts;
    const repl = opts.workerManager.acquire();
    this.replBox = { repl };
    this.workers = [{ manager: opts.workerManager, repl, ctxPtr: new Promise(() => {}) }];
  }

  private initWorker(w: ExecWorker, eagerDeps: PreloadableAsyncDep[] = []) {
    const urls = getGeoscriptWorkerWasmURLs();
    w.ctxPtr =
      w === this.workers[0]
        ? w.repl.init(urls, Object.fromEntries(eagerDeps.map(d => [d, true])))
        : this.workers[0].repl.getModules().then(modules => w.repl.init(urls, undefined, modules));
    w.ctxPtr.catch(() => {});
    return w.ctxPtr;
  }

  /** A tab's first run pins it to the least-loaded worker. */
  private workerFor(key: string): ExecWorker {
    let ix = this.tabWorker.get(key);
    if (ix === undefined) {
      const load = new Array<number>(maxGeoscriptWorkers()).fill(0);
      for (const i of this.tabWorker.values()) load[i] += 1;
      ix = load.indexOf(Math.min(...load));
      this.tabWorker.set(key, ix);
    }
    while (this.workers.length <= ix) {
      const manager = new WorkerManager();
      const w: ExecWorker = { manager, repl: manager.getWorker(), ctxPtr: Promise.resolve(0) };
      this.workers.push(w);
      this.initWorker(w);
    }
    return this.workers[ix];
  }

  /** The prelude is an `include_str!` constant, so one fetch per kind is enough. Caches the
   *  resolved value (never the promise) so a worker terminated mid-fetch can't poison it. */
  private readonly preludeByKind = new Map<TreeKind, string>();
  getPrelude = async (kind: TreeKind): Promise<string> => {
    const hit = this.preludeByKind.get(kind);
    if (hit !== undefined) return hit;
    const src = await this.repl.getPrelude(kind);
    this.preludeByKind.set(kind, src);
    return src;
  };

  init = async (eagerDeps: PreloadableAsyncDep[] = []) => {
    this.ctxPtr = await this.initWorker(this.workers[0], eagerDeps);
  };

  /** A wasm trap never unwinds, so it leaves RefCells borrowed and the instance unusable. */
  private recreateWorker = async (w: ExecWorker) => {
    const wasActive = w.repl === this.repl;
    w.repl = await w.manager.recreate();
    const ctxPtr = await this.initWorker(w);
    if (wasActive) {
      this.replBox = { repl: w.repl };
      this.ctxPtr = ctxPtr;
    }
  };

  /** Resolves with the next run settlement — the in-flight run's if one is executing,
   *  else the next run to start (which adopts the queued deferred). Settles only after
   *  `consume` has applied the result. */
  nextSettled = (): Promise<RunOutcome<T>> => {
    if (this.inFlightSettled) {
      return this.inFlightSettled.promise;
    }
    this.queuedSettled ??= deferred();
    return this.queuedSettled.promise;
  };

  private maybeRunPending() {
    if (!this.pendingRun) {
      return;
    }
    this.pendingRun = false;
    this.run();
  }

  /** Drops the cross-run const-eval cache first, so every module — and every texel body
   *  in it — actually executes (cached modules are replayed and report nothing). */
  runUncached = async (): Promise<RunOutcome<T> | null> => {
    if (this.ctxPtr !== null) {
      await Promise.all(this.workers.map(async w => w.repl.clearConstEvalCache(await w.ctxPtr)));
    }
    return this.run();
  };

  /**
   * Resolves with the run's settled outcome — for a request coalesced into the
   * latest-wins queue, the trailing run's outcome. Returns null when no ctx exists yet.
   * The outcome settles only after `consume` has applied it.
   */
  run = async (): Promise<RunOutcome<T> | null> => {
    if (this.ctxPtr === null) {
      return null;
    }
    if (this.isRunning) {
      this.pendingRun = true;
      this.queuedSettled ??= deferred();
      return this.queuedSettled.promise;
    }

    this.opts.onRunStart();

    const myGen = this.runGen;
    // Last run's err/stats stay up until this one settles: clearing them now collapses the
    // run output pane, and the editor's scroll position clamps against the taller viewport.
    this.isRunning = true;

    // A queued requester's deferred is adopted by the trailing run it coalesced into.
    const settled = this.queuedSettled ?? deferred();
    this.queuedSettled = null;
    this.inFlightSettled = settled;

    const input = this.opts.buildRunInput();
    // Race against `settled`: cancel() terminates the worker, which strands the eval's
    // Comlink promise forever — awaiting evalRun alone would hang this caller.
    const outcome = await Promise.race([this.evalRun(input, myGen), settled.promise]);
    if (outcome === null || outcome.type === 'cancelled') {
      // Cancelled mid-flight (or a gen-stale rejection racing the cancel): cancel()
      // resolves `settled` and owns all state cleanup.
      return settled.promise;
    }

    this.err = null;
    this.failedNodeIds = new Set();
    this.runStats = null;
    if (outcome.type === 'ok') {
      this.runStats = outcome.result.stats;
      try {
        // `false` means the result was declined (built for state that has since changed), so
        // nothing reached the scene: neither the stats nor the input key describe what's on
        // screen. Recorded only once consume reports it applied — a half-populated scene must
        // not hash-match the fast path either, else it never re-evals its way back to health.
        if (this.opts.consume(outcome.result, outcome.input, outcome.isCurrent) === false) {
          this.runStats = null;
          this.lastOkInputKey = null;
        } else {
          this.lastOkInputKey = outcome.input.inputKey;
        }
      } catch (e) {
        console.error('applying run result failed', e);
        this.err = `Failed to apply run result: ${e instanceof Error ? e.message : String(e)}`;
        this.lastOkInputKey = null;
      }
    } else if (outcome.type === 'err') {
      // Keep the previous scene visible on failure.
      this.err = outcome.err;
      this.failedNodeIds = outcome.failedNodeIds;
    }
    this.isRunning = false;
    this.inFlightSettled = null;
    settled.resolve(outcome);
    this.maybeRunPending();
    return outcome;
  };

  /** Eval error domain only — shell-side consumption failures must not land here. */
  private evalRun = async (input: T, myGen: number): Promise<RunOutcome<T> | null> => {
    const trapped = new Set<ExecWorker>();
    const recreateTrapped = () => Promise.all([...trapped].map(this.recreateWorker));
    try {
      this.opts.setLastRunWasSuccessful(false);
      const runOpts = {
        code: input.code,
        modules: input.modules,
        modulePreludes: input.modulePreludes,
        tabAmbients: input.tabAmbients,
        thresholdSource: input.thresholdSource,
        materials: input.materials,
        ctxMaterials: input.ctxMaterials,
        preludeKind: input.preludeKind,
        materialOverride: input.materialOverride,
        renderMode: input.renderMode,
        textureDetail: input.textureDetail,
        allowRunMaterials: true,
        shareGeometry: true,
        gizmoValues: input.gizmoValues,
        textureParams: input.textureParams,
        rootModuleName: input.rootModuleName,
        vectorize: input.vectorize,
        asyncDeps: input.asyncDeps,
      };
      const job = buildWorkerJob(runOpts);
      const runOn = async (w: ExecWorker, job: WorkerRunJob): Promise<WorkerRunPayload> => {
        try {
          const payload = await w.repl.runJob(await w.ctxPtr, job);
          if (payload.wasmTrap) trapped.add(w);
          return payload;
        } catch (e) {
          if (isWasmTrap(e)) trapped.add(w);
          throw e;
        }
      };
      const main = this.workerFor(input.workerKey);
      const sides = input.sideJobs.map(side => ({
        idBase: side.idBase,
        payload: runOn(this.workerFor(side.workerKey), {
          ...job,
          ...side.job,
          preludeKind: undefined,
          modulePreludes: undefined,
        }),
      }));
      const mainCtxPtr = await main.ctxPtr;
      if (myGen !== this.runGen) return null;
      if (main.repl !== this.repl) {
        this.replBox = { repl: main.repl };
        this.ctxPtr = mainCtxPtr;
      }
      const [mainPayload, ...sidePayloads] = await Promise.all([
        runOn(main, job),
        ...sides.map(side => side.payload),
      ]);
      if (myGen !== this.runGen) return null;
      if (!mainPayload.error && sidePayloads.every(p => !p.error)) {
        this.opts.recordAsyncDeps(input.workerKey, preloadableAsyncDeps(mainPayload.usedDepsBitmask));
        input.sideJobs.forEach((side, i) =>
          this.opts.recordAsyncDeps(side.workerKey, preloadableAsyncDeps(sidePayloads[i].usedDepsBitmask))
        );
      }
      const result = finishRun(
        runOpts,
        mergeRunPayloads(
          mainPayload,
          sides.map((side, i) => ({ idBase: side.idBase, payload: sidePayloads[i] }))
        )
      );

      if (result.error) {
        await recreateTrapped();
        if (myGen !== this.runGen) return null;
        const failedModule = extractFailedModuleName(result.error);
        return {
          type: 'err',
          err: result.error,
          failedNodeIds:
            failedModule && input.moduleNameToNodeId[failedModule]
              ? new Set([input.moduleNameToNodeId[failedModule]])
              : new Set(),
        };
      }

      this.opts.setLastRunWasSuccessful(true);
      return { type: 'ok', result, input, isCurrent: () => myGen === this.runGen };
    } catch (e) {
      if (myGen !== this.runGen) return null;
      console.error('geoscript run failed', e);
      await recreateTrapped();
      if (myGen !== this.runGen) return null;
      return {
        type: 'err',
        err: `Run failed: ${e instanceof Error ? e.message : String(e)}`,
        failedNodeIds: new Set(),
      };
    }
  };

  cancel = async () => {
    if (!this.isRunning) {
      return;
    }

    this.runGen++;
    this.dropSideWorkers();
    const main = this.workers[0];
    main.manager.terminate();
    this.replBox = { repl: main.repl };

    this.opts.onCancelCleanup();
    this.runStats = null;

    await this.recreateWorker(main);

    this.lastOkInputKey = null;
    this.err = 'Execution interrupted';
    this.isRunning = false;
    // Discard anything queued before/during the cancel — the user said stop.
    this.discardPending();
    // terminate() strands the in-flight Comlink promise forever; settle awaiters here.
    const settled = this.inFlightSettled;
    this.inFlightSettled = null;
    settled?.resolve({ type: 'cancelled' });
  };

  private discardPending() {
    this.pendingRun = false;
    const queued = this.queuedSettled;
    this.queuedSettled = null;
    queued?.resolve({ type: 'cancelled' });
  }

  private dropSideWorkers() {
    for (const w of this.workers.splice(1)) {
      w.manager.terminate();
    }
    this.tabWorker.clear();
  }

  dispose = () => {
    this.dropSideWorkers();
    this.discardPending();
    const settled = this.inFlightSettled;
    this.inFlightSettled = null;
    settled?.resolve({ type: 'cancelled' });
  };
}
