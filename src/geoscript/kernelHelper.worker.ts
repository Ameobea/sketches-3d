import { releaseCores, tryAcquireCores, type CoreTokens } from './coreTokens';
import {
  JOB,
  REFS,
  REGION_DEMAND,
  REGION_INSIDE,
  REGION_STOP,
  TRAPPED,
  slotBase,
  wakeHelpers,
  type HelperCtl,
} from './kernelHost';

interface Attached {
  module: WebAssembly.Module;
  memory: WebAssembly.Memory;
  run?: (job: number) => void;
}

type Msg =
  | {
      ctl: HelperCtl;
      tokens: CoreTokens;
      owner: number;
      whereabouts: Int32Array<SharedArrayBuffer>;
      index: number;
    }
  | { attach: { slot: number; module: WebAssembly.Module; memory: WebAssembly.Memory } }
  | { detach: number };

let ctl: HelperCtl;
let tokens: CoreTokens;
let owner = 0;
let whereabouts: Int32Array<SharedArrayBuffer>;
let index = 0;
const attached = new Map<number, Attached>();

/** A bare instance over the owner's memory: `__wbindgen_start` gives it its own stack and TLS
 *  there. Kernels are pure compute, so every import but the memory is a tripwire. */
const instantiate = ({ module, memory }: Attached) => {
  const imports: Record<string, Record<string, WebAssembly.ImportValue>> = {};
  for (const { module: ns, name, kind } of WebAssembly.Module.imports(module)) {
    (imports[ns] ??= {})[name] =
      kind === 'memory'
        ? memory
        : name === '__wbindgen_init_externref_table'
          ? () => {}
          : name.includes('geoscript_par_wake')
            ? () => wakeHelpers(ctl)
            : () => {
                throw new Error(`kernel helper called import ${name}`);
              };
  }
  const exports = new WebAssembly.Instance(module, imports).exports as {
    __wbindgen_start: () => void;
    geoscript_par_helper: (job: number) => void;
  };
  exports.__wbindgen_start();
  return exports.geoscript_par_helper;
};

/** Waking through the event loop costs more than a small region lasts, so after running one a
 *  helper keeps its core and spins this long for the next. */
const LINGER_MS = 0.2;
let held = false;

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
  let starved = false;
  for (const [slot, a] of attached) {
    const base = slotBase(slot);
    Atomics.add(ctl, base + REFS, 1);
    const job = Atomics.load(ctl, base + JOB);
    const region = new Int32Array(a.memory.buffer, job, 3);
    if (job && takeSeat(region)) {
      if ((held ||= tryAcquireCores(tokens, owner, 1) > 0)) {
        ran = true;
        Atomics.store(whereabouts, index, slot + 1);
        try {
          (a.run ??= instantiate(a))(job);
        } catch (err) {
          console.error('kernel helper trapped', err);
          a.run = undefined;
          Atomics.store(ctl, base + TRAPPED, 1);
          Atomics.store(region, REGION_STOP, 2);
        }
        Atomics.store(whereabouts, index, 0);
      } else {
        Atomics.sub(region, REGION_INSIDE, 1);
        starved = true;
      }
    }
    Atomics.sub(ctl, base + REFS, 1);
    Atomics.notify(ctl, base + REFS);
  }
  return { ran, starved };
};

/**
 * `waitAsync` rather than a blocking wait so attach/detach messages still get through. A starved
 * helper also wakes on the next core release, so a region picks up cores that free while it
 * runs. The wait that loses the race stays queued until its futex is next notified, which is
 * why both futexes are always notified without a count.
 */
const park = () => {
  for (;;) {
    const seq = Atomics.load(ctl, 0);
    const released = Atomics.load(tokens, 0);
    const { ran, starved } = scan();
    if (ran) {
      for (const until = performance.now() + LINGER_MS; Atomics.load(ctl, 0) === seq;) {
        if (performance.now() > until) {
          break;
        }
      }
      continue;
    }
    if (held) {
      releaseCores(tokens, owner, 1);
      held = false;
    }
    const waits = [Atomics.waitAsync(ctl, 0, seq)];
    if (starved) {
      waits.push(Atomics.waitAsync(tokens, 0, released));
    }
    if (waits.every(w => w.async)) {
      void Promise.race(waits.map(w => w.value)).then(park);
      return;
    }
  }
};

self.onmessage = ({ data }: MessageEvent<Msg>) => {
  if ('ctl' in data) {
    ({ ctl, tokens, owner, whereabouts, index } = data);
    park();
  } else if ('attach' in data) {
    attached.set(data.attach.slot, data.attach);
  } else {
    attached.delete(data.detach);
  }
};
