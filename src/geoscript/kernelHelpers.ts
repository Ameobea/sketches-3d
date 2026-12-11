import KernelHelper from 'src/geoscript/kernelHelper.worker?worker';
import { coreTokenCount, getCoreTokens, nextCoreOwner } from './coreTokens';
import { HELPER_SLOTS, JOB, helperCtlLength, slotBase, type HelperCtl } from './kernelHost';

let ctl: HelperCtl | null = null;
let helpers: Worker[] | null = null;
let lastSlot = -1;
const taken = new Set<number>();
const memories = new Map<number, WebAssembly.Memory>();

export const getHelperCtl = (): HelperCtl =>
  (ctl ??= new Int32Array(new SharedArrayBuffer(helperCtlLength * 4)));

/** Round-robin, so a helper still leaving a dead instance's slot is long gone before its reuse. */
export const takeHelperSlot = () => {
  do {
    lastSlot = (lastSlot + 1) % HELPER_SLOTS;
  } while (taken.has(lastSlot));
  taken.add(lastSlot);
  return lastSlot;
};

/** One helper per core token beyond the one the region's own thread already holds. */
const spawn = () =>
  Array.from({ length: coreTokenCount(getCoreTokens()) - 1 }, () => {
    const helper = new KernelHelper();
    helper.postMessage({ ctl: getHelperCtl(), tokens: getCoreTokens(), owner: nextCoreOwner() });
    return helper;
  });

export const attachHelpers = (slot: number, module: WebAssembly.Module, memory: WebAssembly.Memory) => {
  memories.set(slot, memory);
  helpers ??= spawn();
  for (const helper of helpers) {
    helper.postMessage({ attach: { slot, module, memory } });
  }
};

/** For an instance that is going away, possibly mid-region: helpers still in it stop claiming. */
export const releaseHelperSlot = (slot: number) => {
  taken.delete(slot);
  const memory = memories.get(slot);
  if (!memory) {
    return;
  }
  memories.delete(slot);
  const job = Atomics.exchange(getHelperCtl(), slotBase(slot) + JOB, 0);
  if (job) {
    Atomics.store(new Int32Array(memory.buffer), job >> 2, 1);
  }
  for (const helper of helpers!) {
    helper.postMessage({ detach: slot });
  }
};
