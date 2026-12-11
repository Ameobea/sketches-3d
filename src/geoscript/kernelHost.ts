/**
 * Owner side of kernel parallelism (the `par` crate). The control block's cell 0 is a futex bumped
 * when helpers should look again; each attached instance then has a slot of three cells: a pointer
 * to its open region (0 = none), the number of helpers looking at or inside it, and whether one
 * trapped. A helper raises the count before reading the pointer and the owner clears the pointer
 * before waiting for the count to drain, so a region can't be freed under a helper.
 */
export type HelperCtl = Int32Array<SharedArrayBuffer>;

export const HELPER_SLOTS = 256;
export const helperCtlLength = 1 + HELPER_SLOTS * 3;
export const slotBase = (slot: number) => 1 + slot * 3;
export const JOB = 0;
export const REFS = 1;
export const TRAPPED = 2;
/** Word offsets into the region a JOB cell points at. */
export const REGION_STOP = 0;
export const REGION_DEMAND = 1;
export const REGION_INSIDE = 2;

let ctl: HelperCtl | null = null;
let base = 0;

export const setKernelHost = (helperCtl: HelperCtl, slot: number) => {
  ctl = helperCtl;
  base = slotBase(slot);
};

export const geoscript_par_begin = (job: number): boolean => {
  if (!ctl) {
    return false;
  }
  Atomics.store(ctl, base + TRAPPED, 0);
  Atomics.store(ctl, base + JOB, job);
  wakeHelpers(ctl);
  return true;
};

export const wakeHelpers = (helperCtl: HelperCtl) => {
  Atomics.add(helperCtl, 0, 1);
  Atomics.notify(helperCtl, 0);
};

export const geoscript_par_wake = () => wakeHelpers(ctl!);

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
