/**
 * Committed wasm memory of every geoscript instance on the page, in 64 KiB pages, by the
 * instance's helper slot. Instances write their own cell; the main thread reads the lot when
 * deciding whether another instance fits.
 */
import { HELPER_SLOTS } from './kernelHost';

export type MemLedger = Int32Array<SharedArrayBuffer>;

const PAGE = 65536;
let shared: MemLedger | null = null;

export const getMemLedger = (): MemLedger =>
  (shared ??= new Int32Array(new SharedArrayBuffer(HELPER_SLOTS * 4)));

export const noteMemory = (ledger: MemLedger, slot: number, bytes: number) =>
  Atomics.store(ledger, slot, Math.ceil(bytes / PAGE));

export const ledgerBytes = (slot: number) => Atomics.load(getMemLedger(), slot) * PAGE;

export const ledgerTotalBytes = () => {
  const ledger = getMemLedger();
  let pages = 0;
  for (let i = 0; i < ledger.length; i += 1) {
    pages += Atomics.load(ledger, i);
  }
  return pages * PAGE;
};
