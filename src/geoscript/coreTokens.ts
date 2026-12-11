/**
 * Jobserver-style CPU core budget shared by every geoscript worker on the page. Cell 0 is a
 * futex bumped on each release; every other cell is one token holding its owner's id (0 = free),
 * so the tokens of a terminated worker can be reclaimed by id.
 */
export type CoreTokens = Int32Array<SharedArrayBuffer>;

let shared: CoreTokens | null = null;
let lastOwner = 0;

export const getCoreTokens = (): CoreTokens =>
  (shared ??= new Int32Array(
    new SharedArrayBuffer((1 + Math.max(1, navigator.hardwareConcurrency - 1)) * 4)
  ));

export const coreTokenCount = (tokens: CoreTokens) => tokens.length - 1;

/** Every instance carries its own heap plus Manifold/CGAL memories; budget ~1 GB apiece. */
export const maxGeoscriptWorkers = () =>
  Math.max(
    1,
    Math.min(
      coreTokenCount(getCoreTokens()),
      Math.floor((navigator as { deviceMemory?: number }).deviceMemory ?? 8)
    )
  );

export const nextCoreOwner = () => (lastOwner += 1);

export const anyCoreFree = (tokens: CoreTokens) => {
  for (let i = 1; i < tokens.length; i += 1) {
    if (Atomics.load(tokens, i) === 0) {
      return true;
    }
  }
  return false;
};

export const tryAcquireCores = (tokens: CoreTokens, owner: number, max: number): number => {
  let got = 0;
  for (let i = 1; i < tokens.length && got < max; i += 1) {
    if (Atomics.compareExchange(tokens, i, 0, owner) === 0) {
      got += 1;
    }
  }
  return got;
};

/** Blocks until a token is free; workers only. */
export const acquireCore = (tokens: CoreTokens, owner: number) => {
  for (;;) {
    const seq = Atomics.load(tokens, 0);
    if (tryAcquireCores(tokens, owner, 1)) {
      return;
    }
    Atomics.wait(tokens, 0, seq);
  }
};

export const releaseCores = (tokens: CoreTokens, owner: number, max = Infinity) => {
  let released = 0;
  for (let i = 1; i < tokens.length && released < max; i += 1) {
    if (Atomics.compareExchange(tokens, i, owner, 0) === owner) {
      released += 1;
    }
  }
  if (released) {
    Atomics.add(tokens, 0, 1);
    Atomics.notify(tokens, 0);
  }
};
