import { anyCoreFree, releaseCores, tryAcquireCores, type CoreTokens } from './coreTokens';
import {
  JOB,
  JOB_DEP_MASK,
  REFS,
  REGION_DEMAND,
  REGION_INSIDE,
  REGION_STOP,
  TRAPPED,
  slotBase,
  wakeHelpers,
  type HelperCtl,
  type HelperDep,
  type HelperInstance,
} from './kernelHost';

type Run = (region: number) => void;
interface Dep extends HelperDep {
  run?: Run;
  /** Index of the thread state this helper claimed from the dep's pool. */
  state?: number;
}
interface Attached extends HelperInstance {
  run?: Run;
  deps: Dep[];
}

type Msg =
  | {
      ctl: HelperCtl;
      tokens: CoreTokens;
      owner: number;
      whereabouts: Int32Array<SharedArrayBuffer>;
      index: number;
    }
  | { attach: { slot: number; instance: HelperInstance } }
  | { deps: { slot: number; deps: HelperDep[] } }
  | { detach: number };

let ctl: HelperCtl;
let tokens: CoreTokens;
let owner = 0;
let whereabouts: Int32Array<SharedArrayBuffer>;
let index = 0;
const attached = new Map<number, Attached>();

/** A bare instance over the owner's memory: `__wbindgen_start` gives it its own stack and TLS
 *  there. Kernels are pure compute, so every import but the memory is a tripwire. */
const instantiate = ({ module, memory }: HelperInstance): Run => {
  const imports: Record<string, Record<string, WebAssembly.ImportValue>> = {};
  for (const { module: ns, name, kind } of WebAssembly.Module.imports(module)) {
    (imports[ns] ??= {})[name] =
      kind === 'memory'
        ? memory
        : name === '__wbindgen_init_externref_table'
          ? () => {}
          : name.includes('geoscript_par_wake')
            ? (seats: number) => wakeHelpers(ctl, tokens, seats)
            : () => {
                throw new Error(`kernel helper called import ${name}`);
              };
  }
  const exports = new WebAssembly.Instance(module, imports).exports as {
    __wbindgen_start: (stackSize: number) => void;
    geoscript_par_helper: (job: number) => void;
  };
  // `HELPER_STACK` in the `par` crate, which keeps a canary at its bottom.
  exports.__wbindgen_start(2 << 20);
  return exports.geoscript_par_helper;
};

const MAX_POOL = 64;

/**
 * An Emscripten module's instance gets its stack, TLS and libc thread from a state the owner
 * allocated; there may be none left yet, in which case this helper sits the region out.
 */
const instantiateDep = (dep: Dep): Run | undefined => {
  const pool = new Uint32Array(dep.memory.buffer, dep.pool, 2 + MAX_POOL * 4);
  if (dep.state === undefined) {
    const state = Atomics.add(pool, 1, 1);
    if (state >= Atomics.load(pool, 0)) {
      Atomics.sub(pool, 1, 1);
      return undefined;
    }
    dep.state = state;
  }
  const grow = (bytes: number) => {
    const missing = (bytes >>> 0) - dep.memory.buffer.byteLength;
    try {
      if (missing > 0) {
        dep.memory.grow(Math.ceil(missing / 65536));
      }
      return 1;
    } catch {
      return 0;
    }
  };
  const byName: Record<string, WebAssembly.ImportValue> = {
    emscripten_resize_heap: grow,
    emscripten_get_now: () => performance.now(),
    emscripten_date_now: () => Date.now(),
    geoscript_par_wake: (seats: number) => wakeHelpers(ctl, tokens, seats),
  };
  const imports: Record<string, Record<string, WebAssembly.ImportValue>> = {};
  for (const { module: ns, name, kind } of WebAssembly.Module.imports(dep.module)) {
    const emName = dep.names.imports[`${ns}.${name}`];
    (imports[ns] ??= {})[name] =
      kind === 'memory'
        ? dep.memory
        : (byName[emName] ??
          (() => {
            throw new Error(`kernel helper called import ${emName ?? name}`);
          }));
  }
  const exports = new WebAssembly.Instance(dep.module, imports).exports as Record<
    string,
    (...args: number[]) => void
  >;
  const [id, lo, size, thread] = pool.subarray(2 + dep.state * 4);
  exports[dep.names.init](id, lo, size);
  // not the main thread, not the runtime thread, may block
  exports[dep.names.thread](thread, 0, 0, 1);
  return exports[dep.names.enter];
};

/** Waking through the event loop costs more than a small region lasts, so after running one a
 *  helper keeps its core and spins this long for the next. */
const LINGER_MS = 0.2;
let held = false;
let lingerUntil = 0;
let starved = false;

const takeSeat = (region: Int32Array) => {
  for (;;) {
    const inside = Atomics.load(region, REGION_INSIDE);
    if (inside >= Atomics.load(region, REGION_DEMAND)) {
      return false;
    }
    if (Atomics.compareExchange(region, REGION_INSIDE, inside, inside + 1) === inside) {
      return true;
    }
  }
};

const scan = () => {
  let ran = false;
  starved = false;
  for (const [slot, a] of attached) {
    const base = slotBase(slot);
    Atomics.add(ctl, base + REFS, 1);
    const job = Atomics.load(ctl, base + JOB);
    const dep = job & JOB_DEP_MASK ? a.deps[(job & JOB_DEP_MASK) - 1] : undefined;
    const target: Attached | Dep | undefined = job & JOB_DEP_MASK ? dep : a;
    const at = (job & ~JOB_DEP_MASK) >>> 0;
    // A dep's regions can open before this helper has been told about the dep.
    const region = job && target ? new Int32Array(target.memory.buffer, at, 3) : undefined;
    // An owner that died in its region never withdraws it.
    if (region && target && !Atomics.load(region, REGION_STOP) && takeSeat(region)) {
      if ((held ||= tryAcquireCores(tokens, owner, 1) > 0)) {
        Atomics.store(whereabouts, index, slot + 1);
        try {
          const run = (target.run ??= dep ? instantiateDep(dep) : instantiate(a));
          if (run) {
            ran = true;
            run(at);
          } else {
            Atomics.sub(region, REGION_INSIDE, 1);
          }
        } catch (err) {
          // A wasm trap's stack names the functions it unwound through.
          const heapMb = Math.round(target.memory.buffer.byteLength / 2 ** 20);
          console.error('kernel helper trapped', (err as Error)?.stack ?? err, `heap ${heapMb} MB`);
          target.run = undefined;
          Atomics.store(ctl, base + TRAPPED, 1);
          Atomics.store(region, REGION_STOP, 2);
        }
        if (Atomics.compareExchange(whereabouts, index, slot + 1, 0) !== slot + 1) {
          // Condemned by `reap`: touching another slot now would strand its owner.
          Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0);
        }
      } else {
        Atomics.sub(region, REGION_INSIDE, 1);
        starved = true;
      }
    }
    if (Atomics.sub(ctl, base + REFS, 1) === 1) {
      Atomics.notify(ctl, base + REFS);
    }
  }
  return ran;
};

/** `waitAsync` rather than a blocking wait so attach/detach messages still get through. */
const park = () => {
  for (;;) {
    const seq = Atomics.load(ctl, 0);
    if (scan()) {
      lingerUntil = performance.now() + LINGER_MS;
    }
    if (performance.now() < lingerUntil) {
      while (Atomics.load(ctl, 0) === seq && performance.now() < lingerUntil);
      continue;
    }
    // A seat another helper held only while failing to get a core can have hidden a region
    // from the scan, so look once more with the core already given up.
    if (held) {
      releaseCores(tokens, owner, 1);
      held = false;
      continue;
    }
    if (starved && anyCoreFree(tokens)) {
      continue;
    }
    const wait = Atomics.waitAsync(ctl, 0, seq);
    if (wait.async) {
      void wait.value.then(park);
      return;
    }
  }
};

self.onmessage = ({ data }: MessageEvent<Msg>) => {
  if ('ctl' in data) {
    ({ ctl, tokens, owner, whereabouts, index } = data);
    park();
  } else if ('attach' in data) {
    attached.set(data.attach.slot, data.attach.instance);
    wakeHelpers(ctl);
  } else if ('deps' in data) {
    const instance = attached.get(data.deps.slot);
    if (instance) {
      instance.deps = data.deps.deps;
    }
    wakeHelpers(ctl);
  } else {
    attached.delete(data.detach);
  }
};
