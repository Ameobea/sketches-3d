/**
 * Owner side of kernel parallelism (the `par` crate). The control block's cell 0 is a futex bumped
 * when helpers should look again; each attached instance then has a slot of three cells: a pointer
 * to its open region (0 = none), the number of helpers looking at or inside it, and whether one
 * trapped. A helper raises the count before reading the pointer and the owner clears the pointer
 * before waiting for the count to drain, so a region can't be freed under a helper.
 */
import { anyCoreFree, type CoreTokens } from './coreTokens';

export type HelperCtl = Int32Array<SharedArrayBuffer>;

export const HELPER_SLOTS = 256;
export const helperCtlLength = 1 + HELPER_SLOTS * 3;
export const slotBase = (slot: number) => 1 + slot * 3;
export const JOB = 0;
export const REFS = 1;
export const TRAPPED = 2;
/**
 * A JOB cell's low bits say whose memory the region is in: 0 the instance itself, n its nth
 * `deps` entry (a C++ module the interpreter calls into, running regions on the same thread).
 */
export const JOB_DEP_MASK = 3;

/** Another module sharing an instance's helper slot; see `emscripten/` in the `par` crate. */
export interface HelperDep {
  module: WebAssembly.Module;
  memory: WebAssembly.Memory;
  /** Address of the pool of helper thread states (`par_host.c`). */
  pool: number;
  /** Export names of the helper entry points, and each import's Emscripten name by `ns.name`. */
  names: { init: string; thread: string; enter: string; imports: Record<string, string> };
}

export interface HelperInstance {
  module: WebAssembly.Module;
  memory: WebAssembly.Memory;
  deps: HelperDep[];
}

/** Word offsets into the region a JOB cell points at. */
export const REGION_STOP = 0;
export const REGION_DEMAND = 1;
export const REGION_INSIDE = 2;

let ctl: HelperCtl | null = null;
let tokens: CoreTokens | undefined;
let base = 0;

export const setKernelTokens = (coreTokens: CoreTokens) => {
  tokens = coreTokens;
};

export const setKernelHost = (helperCtl: HelperCtl, slot: number) => {
  ctl = helperCtl;
  base = slotBase(slot);
};

export const geoscript_par_begin = (job: number, seats: number): boolean => {
  if (!ctl) {
    return false;
  }
  Atomics.store(ctl, base + TRAPPED, 0);
  Atomics.store(ctl, base + JOB, job);
  wakeHelpers(ctl, tokens, seats);
  return true;
};

/**
 * With `coreTokens`, parked helpers are only notified if one could get a core; awake ones still
 * see the bump. Whoever frees a core other than a helper (which rescans by itself) then has to
 * wake them without it. `seats` is how many helpers the caller's region can still take: each
 * parked helper notified costs the caller a few µs, and one that finds no seat parks again.
 */
export const wakeHelpers = (helperCtl: HelperCtl, coreTokens?: CoreTokens, seats = Infinity) => {
  Atomics.add(helperCtl, 0, 1);
  if (!coreTokens || anyCoreFree(coreTokens)) {
    Atomics.notify(helperCtl, 0, seats);
  }
};

export const geoscript_par_wake = (seats: number) => wakeHelpers(ctl!, tokens, seats);

export const coreFreed = () => {
  if (ctl) {
    wakeHelpers(ctl);
  }
};

export const geoscript_par_end = (): boolean => {
  Atomics.store(ctl!, base + JOB, 0);
  // Helpers leave within microseconds of the job being withdrawn; sleeping costs far more.
  for (let spins = 0, refs; (refs = Atomics.load(ctl!, base + REFS)) !== 0;) {
    if (++spins > 20_000) {
      Atomics.wait(ctl!, base + REFS, refs);
    }
  }
  return Atomics.load(ctl!, base + TRAPPED) !== 0;
};
