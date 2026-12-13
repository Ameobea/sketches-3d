/**
 * A `par_map` region (see `builtins/par_map.rs`): the owning instance blocks inside one wasm call
 * while peers on other workers claim items off a shared counter, so everything they exchange
 * lives in shared buffers the owner makes up front. Claims go out in index order, which is what
 * lets the owner name the failure a serial run would have hit.
 */
import { preloadableAsyncDeps } from './asyncDepBits';
import { releaseCores, tryAcquireCores, acquireCore, type CoreTokens } from './coreTokens';

/** How many items are claimed, plus `STOPPED` once no more may be. */
const NEXT = 0;
const DONE = 1;
const DEPS = 2;
const TOP = 3;
/** 1 + an item its owner couldn't run and gave back; peers take it before claiming. */
const RETURNED = 4;
/** Peers inside their claim loop, each of which will see `RETURNED` before leaving. */
const ACTIVE = 5;
const ITEMS = 6;
const STOPPED = 1 << 30;
/** Per item: whether a peer finished it, then where its result is. */
const ITEM_CELLS = 3;

const NONE = 0xffff_ffff;
const RESULTS_MAX = 2 ** 31 - 65536;
/** A results buffer that grew past this is dropped after its region instead of reused. */
const RESULTS_KEEP = 64 << 20;
/** How long a returned item waits for a first peer to arrive before its owner takes it back. */
const RETURN_GRACE_MS = 1000;

export interface ParRegion {
  ctl: Int32Array<SharedArrayBuffer>;
  /** The head, then every item back to back. */
  request: SharedArrayBuffer;
  headLen: number;
  ends: Uint32Array<SharedArrayBuffer>;
  /** Growable, and the owner's to reuse: peers bump-allocate their results out of it. */
  results: SharedArrayBuffer;
  deps: string[];
}

export interface ParOwner {
  port: MessagePort;
  cores: () => { tokens: CoreTokens; owner: number } | null;
  /** What a peer needs to become a copy of this instance. */
  describe: () => { init: unknown[]; deps: string[] };
}

let owner: ParOwner | null = null;
let open: ParRegion | null = null;
/** Reserves `RESULTS_MAX` of address space, so there is one per owner and not one per region. */
let results: SharedArrayBuffer | null = null;

export const setParOwner = (o: ParOwner) => {
  owner = o;
};

const shared = <T extends Uint8Array | Uint32Array>(src: T): SharedArrayBuffer => {
  const sab = new SharedArrayBuffer(src.byteLength);
  new Uint8Array(sab).set(new Uint8Array(src.buffer, src.byteOffset, src.byteLength));
  return sab;
};

export const par_region_open = (
  head: Uint8Array,
  items: Uint8Array,
  ends: Uint32Array,
  depBits: number
): boolean => {
  if (!owner) {
    return false;
  }
  try {
    results ??= new (SharedArrayBuffer as unknown as new (
      len: number,
      opts: { maxByteLength: number }
    ) => SharedArrayBuffer)(1 << 16, { maxByteLength: RESULTS_MAX });
  } catch {
    return false;
  }
  const request = new SharedArrayBuffer(head.length + items.length);
  new Uint8Array(request).set(head);
  new Uint8Array(request).set(items, head.length);
  const { init, deps } = owner.describe();
  open = {
    ctl: new Int32Array(new SharedArrayBuffer((ITEMS + ends.length * ITEM_CELLS) * 4)),
    request,
    headLen: head.length,
    ends: new Uint32Array(shared(ends)),
    results,
    deps: [...new Set([...deps, ...preloadableAsyncDeps(depBits)])],
  };
  owner.port.postMessage({ region: open, init });
  return true;
};

/** Exact: once the claimed items are done nothing can publish again, so `results` is reusable. */
const claim = ({ ctl, ends }: ParRegion): number => {
  for (;;) {
    const ix = Atomics.load(ctl, NEXT);
    if (ix >= ends.length) {
      return NONE;
    }
    if (Atomics.compareExchange(ctl, NEXT, ix, ix + 1) === ix) {
      return ix;
    }
  }
};

export const par_region_claim = (): number => claim(open!);

export const par_region_done = (failed: boolean) => {
  if (failed) {
    Atomics.or(open!.ctl, NEXT, STOPPED);
  }
  Atomics.add(open!.ctl, DONE, 1);
};

/** Blocks until a peer has taken the item; false if none is there to. */
export const par_region_hand_back = (ix: number): boolean => {
  const { ctl } = open!;
  const cores = owner!.cores();
  if (!cores || cores.tokens.length < 3) {
    return false;
  }
  releaseCores(cores.tokens, cores.owner, 1);
  Atomics.store(ctl, RETURNED, ix + 1);
  let taken = true;
  for (let alone = 0; Atomics.load(ctl, RETURNED) !== 0;) {
    alone = Atomics.load(ctl, ACTIVE) ? 0 : alone + 50;
    if (alone > RETURN_GRACE_MS) {
      taken = Atomics.compareExchange(ctl, RETURNED, ix + 1, 0) !== ix + 1;
      break;
    }
    Atomics.wait(ctl, RETURNED, ix + 1, 50);
  }
  acquireCore(cores.tokens, cores.owner);
  return taken;
};

export const par_region_wait = (): number => {
  const { ctl, ends } = open!;
  const cores = owner!.cores();
  if (cores) {
    releaseCores(cores.tokens, cores.owner, 1);
  }
  for (;;) {
    const done = Atomics.load(ctl, DONE);
    const next = Atomics.load(ctl, NEXT);
    // Unclaimed items are still owed unless a failure stopped the claims.
    if (done >= (next & STOPPED ? Math.min(next & ~STOPPED, ends.length) : ends.length)) {
      break;
    }
    Atomics.wait(ctl, DONE, done);
  }
  if (cores) {
    acquireCore(cores.tokens, cores.owner);
  }
  return Atomics.load(ctl, DEPS);
};

export const par_region_result = (ix: number): Uint8Array => {
  const { ctl } = open!;
  const cell = ITEMS + ix * ITEM_CELLS;
  if (!Atomics.load(ctl, cell)) {
    return new Uint8Array(0);
  }
  return new Uint8Array(results!, Atomics.load(ctl, cell + 1), Atomics.load(ctl, cell + 2)).slice();
};

export const par_region_close = () => {
  Atomics.or(open!.ctl, NEXT, STOPPED);
  open = null;
  if (results!.byteLength > RESULTS_KEEP) {
    results = null;
  }
};

const FAILED = 1;

/** A failed result in the shape `peer_item` writes one. */
const failure = (message: string): Uint8Array => {
  const text = new TextEncoder().encode(message);
  const out = new Uint8Array(5 + text.length);
  out[0] = FAILED;
  new DataView(out.buffer).setUint32(1, text.length, true);
  out.set(text, 5);
  return out;
};

export const failureMessage = (result: Uint8Array): string | null =>
  result[0] === FAILED ? new TextDecoder().decode(result.subarray(5)) : null;

const publish = ({ ctl, results }: ParRegion, ix: number, result: Uint8Array) => {
  let off = Atomics.add(ctl, TOP, result.length);
  if (off + result.length > RESULTS_MAX) {
    result = failure(`\`par_map\` item ${ix}: the region's results are too large to hand back`);
    off = Atomics.add(ctl, TOP, result.length);
  }
  const grower = results as SharedArrayBuffer & { grow(len: number): void };
  while (results.byteLength < off + result.length) {
    try {
      grower.grow(Math.min(RESULTS_MAX, Math.max(off + result.length, results.byteLength * 2)));
    } catch {
      // another peer grew it past this size first
    }
  }
  new Uint8Array(results, off, result.length).set(result);
  const cell = ITEMS + ix * ITEM_CELLS;
  Atomics.store(ctl, cell + 1, off);
  Atomics.store(ctl, cell + 2, result.length);
  Atomics.store(ctl, cell, 1);
  if (result[0] === FAILED) {
    Atomics.or(ctl, NEXT, STOPPED);
  }
  Atomics.add(ctl, DONE, 1);
  Atomics.notify(ctl, DONE);
};

const finished = ({ ctl, ends }: ParRegion) =>
  Atomics.load(ctl, NEXT) >= ends.length && !Atomics.load(ctl, RETURNED);

const claimAsPeer = (region: ParRegion): number => {
  const back = Atomics.exchange(region.ctl, RETURNED, 0);
  if (!back) {
    return claim(region);
  }
  Atomics.notify(region.ctl, RETURNED);
  return back - 1;
};

/**
 * Peer side: claims and runs items until none are left. `run` may throw for a trap, which
 * fails the item and leaves the instance unusable. Returns whether that happened.
 */
export const serveParRegion = async (
  region: ParRegion,
  cores: { tokens: CoreTokens; owner: number },
  begin: (head: Uint8Array) => void,
  run: (item: Uint8Array, ix: number) => Promise<Uint8Array>,
  usedDeps: () => number
): Promise<boolean> => {
  while (!tryAcquireCores(cores.tokens, cores.owner, 1)) {
    if (finished(region)) {
      return false;
    }
    Atomics.wait(cores.tokens, 0, Atomics.load(cores.tokens, 0), 20);
  }
  let ix = NONE;
  let active = false;
  try {
    if (finished(region)) {
      return false;
    }
    begin(new Uint8Array(region.request, 0, region.headLen));
    do {
      Atomics.add(region.ctl, ACTIVE, 1);
      active = true;
      while ((ix = claimAsPeer(region)) !== NONE) {
        const start = region.headLen + (ix ? region.ends[ix - 1] : 0);
        const item = new Uint8Array(region.request, start, region.headLen + region.ends[ix] - start);
        const result = await run(item, ix);
        Atomics.or(region.ctl, DEPS, usedDeps());
        publish(region, ix, result);
      }
      Atomics.sub(region.ctl, ACTIVE, 1);
      active = false;
      // an item returned between the last claim and leaving would otherwise wait out the grace
    } while (Atomics.load(region.ctl, RETURNED));
    return false;
  } catch (err) {
    if (ix !== NONE) {
      publish(region, ix, failure(`\`par_map\` item ${ix} crashed: ${err}`));
    }
    return true;
  } finally {
    if (active) {
      Atomics.sub(region.ctl, ACTIVE, 1);
    }
    releaseCores(cores.tokens, cores.owner, 1);
  }
};
