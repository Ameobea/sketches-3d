import { releaseCores, tryAcquireCores, type CoreTokens } from './coreTokens';
import { JOB, REFS, TRAPPED, slotBase, type HelperCtl } from './kernelHost';

interface Attached {
  module: WebAssembly.Module;
  memory: WebAssembly.Memory;
  run?: (job: number) => void;
}

type Msg =
  | { ctl: HelperCtl; tokens: CoreTokens; owner: number }
  | { attach: { slot: number; module: WebAssembly.Module; memory: WebAssembly.Memory } }
  | { detach: number };

let ctl: HelperCtl;
let tokens: CoreTokens;
let owner = 0;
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

/** Returns whether a region was open that this helper couldn't get a core for. */
const scan = () => {
  let starved = false;
  for (const [slot, a] of attached) {
    const base = slotBase(slot);
    Atomics.add(ctl, base + REFS, 1);
    const job = Atomics.load(ctl, base + JOB);
    if (job && !tryAcquireCores(tokens, owner, 1)) {
      starved = true;
    } else if (job) {
      try {
        (a.run ??= instantiate(a))(job);
      } catch (err) {
        console.error('kernel helper trapped', err);
        a.run = undefined;
        Atomics.store(ctl, base + TRAPPED, 1);
        Atomics.store(new Int32Array(a.memory.buffer), job >> 2, 2);
      } finally {
        releaseCores(tokens, owner, 1);
      }
    }
    Atomics.sub(ctl, base + REFS, 1);
    Atomics.notify(ctl, base + REFS);
  }
  return starved;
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
    const waits = [Atomics.waitAsync(ctl, 0, seq)];
    if (scan()) {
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
    ({ ctl, tokens, owner } = data);
    park();
  } else if ('attach' in data) {
    attached.set(data.attach.slot, data.attach);
  } else {
    attached.delete(data.detach);
  }
};
