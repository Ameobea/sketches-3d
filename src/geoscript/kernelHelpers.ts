import KernelHelper from 'src/geoscript/kernelHelper.worker?worker';
import { coreTokenCount, getCoreTokens, nextCoreOwner, releaseCores } from './coreTokens';
import { HELPER_SLOTS, JOB, REFS, helperCtlLength, slotBase, type HelperCtl } from './kernelHost';

interface Helper {
  worker: Worker;
  owner: number;
}

/** A helper killed mid-chunk only loses work for an instance that's already gone. */
const REAP_AFTER_MS = 200;

let ctl: HelperCtl | null = null;
let helpers: Helper[] | null = null;
/** Per helper: 1 + the slot whose region it is inside, else 0. */
let whereabouts: Int32Array<SharedArrayBuffer>;
let lastSlot = -1;
const taken = new Set<number>();
const attached = new Map<number, { module: WebAssembly.Module; memory: WebAssembly.Memory }>();

export const getHelperCtl = (): HelperCtl =>
  (ctl ??= new Int32Array(new SharedArrayBuffer(helperCtlLength * 4)));

export const takeHelperSlot = () => {
  do {
    lastSlot = (lastSlot + 1) % HELPER_SLOTS;
  } while (taken.has(lastSlot));
  taken.add(lastSlot);
  return lastSlot;
};

const spawnHelper = (index: number): Helper => {
  const helper = { worker: new KernelHelper(), owner: nextCoreOwner() };
  helper.worker.postMessage({
    ctl: getHelperCtl(),
    tokens: getCoreTokens(),
    owner: helper.owner,
    whereabouts,
    index,
  });
  for (const [slot, a] of attached) {
    helper.worker.postMessage({ attach: { slot, ...a } });
  }
  return helper;
};

/** One helper per core token beyond the one the region's own thread already holds. */
const spawn = () => {
  const count = coreTokenCount(getCoreTokens()) - 1;
  whereabouts = new Int32Array(new SharedArrayBuffer(count * 4));
  return Array.from({ length: count }, (_, i) => spawnHelper(i));
};

export const attachHelpers = (slot: number, module: WebAssembly.Module, memory: WebAssembly.Memory) => {
  attached.set(slot, { module, memory });
  if (!helpers) {
    helpers = spawn();
    return;
  }
  for (const helper of helpers) {
    helper.worker.postMessage({ attach: { slot, module, memory } });
  }
};

/**
 * The owner may have died holding a lock the helpers share with it (the allocator's is a bare
 * spin lock), which wedges any helper still in its region for good: replace those. Termination
 * is asynchronous, so the owner may also have taken a core or posted a region after its release.
 */
const reap = (slot: number, owner: number) => {
  helpers?.forEach((helper, i) => {
    if (Atomics.load(whereabouts, i) !== slot + 1) {
      return;
    }
    helper.worker.terminate();
    releaseCores(getCoreTokens(), helper.owner);
    Atomics.store(whereabouts, i, 0);
    helpers![i] = spawnHelper(i);
  });
  releaseCores(getCoreTokens(), owner);
  Atomics.store(getHelperCtl(), slotBase(slot) + JOB, 0);
  Atomics.store(getHelperCtl(), slotBase(slot) + REFS, 0);
  taken.delete(slot);
};

/** For a terminated instance, possibly mid-region: helpers still in it stop claiming. */
export const releaseHelperSlot = (slot: number, owner: number) => {
  releaseCores(getCoreTokens(), owner);
  const job = Atomics.exchange(getHelperCtl(), slotBase(slot) + JOB, 0);
  const memory = attached.get(slot)?.memory;
  if (memory) {
    attached.delete(slot);
    if (job) {
      Atomics.store(new Int32Array(memory.buffer), job >> 2, 1);
    }
    for (const helper of helpers!) {
      helper.worker.postMessage({ detach: slot });
    }
  }
  setTimeout(reap, REAP_AFTER_MS, slot, owner);
};
