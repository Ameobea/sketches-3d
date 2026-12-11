/**
 * Owner side of kernel parallelism (the `par` crate). The control block's cell 0 is a futex bumped when
 * a region opens; each attached instance then has a slot of three cells: the open region's job
 * pointer (0 = none), the number of helpers currently looking at or running it, and whether one
 * trapped. A helper raises the count before reading the pointer and the owner clears the pointer
 * before waiting for the count to drain, so a job can't be freed under a helper.
 */
export type HelperCtl = Int32Array<SharedArrayBuffer>;

export const HELPER_SLOTS = 256;
export const helperCtlLength = 1 + HELPER_SLOTS * 3;
export const slotBase = (slot: number) => 1 + slot * 3;
export const JOB = 0;
export const REFS = 1;
export const TRAPPED = 2;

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
  Atomics.add(ctl, 0, 1);
  Atomics.notify(ctl, 0);
  return true;
};

export const geoscript_par_end = (): boolean => {
  Atomics.store(ctl!, base + JOB, 0);
  for (let refs; (refs = Atomics.load(ctl!, base + REFS)) !== 0;) {
    Atomics.wait(ctl!, base + REFS, refs);
  }
  return Atomics.load(ctl!, base + TRAPPED) !== 0;
};
