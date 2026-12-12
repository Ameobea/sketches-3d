/**
 * Drives the kernel-helper failure paths in headless Chrome against a dev server serving an atomics
 * `geoscript_repl` build, through the `geoscript_par_fault` hook in `src/viz/wasm/par`, in both the
 * interpreter's regions and threaded Manifold's (its own copy of the crate):
 *   trap   a helper panics in a root job, then in a nested one;
 *   stack  a helper overruns its stack canary;
 *   kill   the owner is terminated while helpers stall in nested jobs and others wait on them;
 *   reap   a helper never returns and its owner is killed, so the reaper must replace it.
 * Each checks the run's error, that every core token and the slot's control cells come back, and
 * that helpers work for the next run.
 *
 *   bun scripts/par-faults.ts [--url http://localhost:4800] [--chrome /usr/bin/google-chrome-unstable]
 */
import puppeteer from 'puppeteer-core';

const arg = (flag: string, def: string) => {
  const i = process.argv.indexOf(flag);
  return i >= 0 ? process.argv[i + 1] : def;
};

const BLUR = `g = grid(40, 1) | set_attr("uv", |p| vec2(p.x + 20, p.z + 20) / 40)
n1 = texture(1024, 1024, |uv| uv.x)
t = blur_atlas(60, g, n1)
g | render`;
const BVH = `a = box(40, 0.5, 40) | tessellate(0.12) | set_attr("w", |p| p.x)
b = box(1) | transfer_attrs(a)
b | render`;
const MF = `a = box(4) | tessellate(0.03)
b = icosphere(2.2, 7)
(a - b) | render`;

const browser = await puppeteer.launch({
  executablePath: arg('--chrome', '/usr/bin/google-chrome-unstable'),
  headless: true,
  protocolTimeout: 300_000,
});
let failures = 0;
const check = (name: string, ok: boolean, detail: unknown) => {
  failures += ok ? 0 : 1;
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}`, JSON.stringify(detail));
};
let trapLogs = 0;
try {
  const page = await browser.newPage();
  page.on('console', m => {
    trapLogs += +m.text().includes('kernel helper trapped');
  });
  page.on('pageerror', e => console.log('PAGEERROR', e.message));
  await page.evaluateOnNewDocument(() => {
    const w = window as any;
    w.helpers = [];
    w.spawns = 0;
    const post = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (this: Worker, msg: any, ...rest: any[]) {
      if (msg?.whereabouts) {
        Object.assign(w, { ctl: msg.ctl, tokens: msg.tokens, whereabouts: msg.whereabouts });
        w.helpers[msg.index] = this;
        w.spawns += 1;
      }
      return post.call(this, msg, ...(rest as []));
    };
  });
  await page.goto(`${arg('--url', 'http://localhost:4800')}/geotoy`, { waitUntil: 'domcontentloaded' });
  await page.evaluate(
    async (BLUR, BVH, MF) => {
      const w = window as any;
      const { GeoscriptExecutor } = await import('/src/geoscript/geoscriptExecutor.ts' as string);
      const sleep = (ms: number) => new Promise(r => setTimeout(r, ms));
      const held = () => w.tokens.slice(1).filter((t: number) => t).length;
      const inside = (slot: number) => [...w.whereabouts].filter(s => s === slot + 1).length;
      const refs = (slot: number) => Atomics.load(w.ctl, 1 + slot * 3 + 1);
      const settled = async (slot: number) => {
        const t0 = performance.now();
        // A scanning helper raises `refs` for a moment, so report the sample that ended the wait.
        for (;;) {
          const now = { held: held(), inside: inside(slot), refs: refs(slot) };
          if (!(now.held || now.inside || now.refs) || performance.now() - t0 >= 5000) {
            return { ms: Math.round(performance.now() - t0), ...now };
          }
          await sleep(1);
        }
      };
      /** Past the reaper's 200 ms: nothing may stay held, posted or counted anywhere. */
      const idle = async () => {
        await sleep(300);
        const dirtyCells = w.ctl.filter((c: number, i: number) => c && i && (i - 1) % 3 < 2).length;
        return { held: held(), dirtyCells, where: w.whereabouts.some((x: number) => x) };
      };
      const slotOf = (e: any) => e.workers[0].manager.helperSlot;
      const arm = async (e: any, mode: number, code: string) => {
        await e.workers[0].ctxPtr;
        await e.workers[0].manager.getWorker().parFault(mode, code === 'MF');
      };
      let n = 0;
      const run = (e: any, code: string, timeoutMs = 60_000) =>
        Promise.race([
          e
            .submit([
              {
                id: `j${++n}`,
                modules: {},
                code,
                includePrelude: true,
                asyncDeps: [],
                collectMetadata: true,
              },
            ])
            .get(`j${n}`),
          sleep(timeoutMs).then(() => ({ error: 'HUNG' })),
        ]);
      /** Peak tokens held, and which helpers entered the executor's region, during one run. */
      const watched = async (e: any, code: string) => {
        let peak = 0;
        const ran = new Set<number>();
        const timer = setInterval(() => {
          peak = Math.max(peak, held());
          w.whereabouts.forEach((s: number, i: number) => s === slotOf(e) + 1 && ran.add(i));
        }, 1);
        const r: any = await run(e, code);
        clearInterval(timer);
        return { error: r.error, ms: Math.round(r.meta?.runtimeMs ?? -1), peak, ran: [...ran] };
      };
      const kill = (...es: any[]) => es.forEach(e => e.workers.forEach((x: any) => x.manager.terminate()));
      w.par = {
        GeoscriptExecutor,
        sleep,
        held,
        inside,
        refs,
        settled,
        idle,
        slotOf,
        arm,
        run,
        watched,
        kill,
        BLUR,
        BVH,
        MF,
      };
    },
    BLUR,
    BVH,
    MF
  );

  // trap. The rerun goes in as soon as the error lands, before the main thread has replaced the
  // trapped worker. A nested trap only reports as such if the owner is still waiting on a nested
  // job when it lands, else it comes through `geoscript_par_end`: retried until it does.
  for (const [mode, code, want, cause] of [
    [1, 'BLUR', 'kernel helper: ', 'injected'],
    [2, 'BVH', 'parallel region aborted: ', 'injected'],
    [5, 'BLUR', 'kernel helper: ', 'overflowed its stack'],
    [1, 'MF', 'kernel helper: ', 'injected'],
    [2, 'MF', 'parallel region aborted: ', 'injected'],
    [5, 'MF', 'kernel helper: ', 'overflowed its stack'],
  ] as const) {
    const r = await page.evaluate(
      async (mode, code, want) => {
        const p = (window as any).par;
        const e = new p.GeoscriptExecutor();
        const warm = await p.run(e, p[code]);
        const tries = [];
        for (let i = 0; i < 6; i++) {
          const slot = p.slotOf(e);
          await p.arm(e, mode, code);
          const trapped = e.workers[0].manager;
          const { error } = await p.run(e, p[code]);
          tries.push({ error: error?.split('\n').slice(0, 3).join(' | '), after: await p.settled(slot) });
          if (error?.includes(want)) break;
          for (let t = 0; e.workers[0].manager === trapped && t < 10_000; t++) await p.sleep(1);
        }
        const next = await p.watched(e, p[code]);
        p.kill(e);
        return { warm: warm.error, tries, next, idle: await p.idle() };
      },
      mode,
      code,
      want
    );
    const name = `${mode === 5 ? 'stack' : 'trap'} ${code}`;
    const last = r.tries.at(-1)!;
    check(
      `${name}: error`,
      !r.warm && !!last.error?.includes(want) && last.error.includes(cause),
      r.tries.map(t => t.error)
    );
    check(
      `${name}: released`,
      r.tries.every(t => !t.after.held && !t.after.refs && !t.after.inside),
      r.tries.map(t => t.after)
    );
    check(`${name}: rerun`, !r.next.error && r.next.peak > 1, r.next);
    check(`${name}: idle`, !r.idle.held && !r.idle.dirtyCells && !r.idle.where, r.idle);
  }
  check('trap: helper logged it', trapLogs > 0, trapLogs);

  for (const code of ['BVH', 'MF'] as const) {
    // kill: helpers stall in nested jobs until the region stops, so the run never finishes.
    trapLogs = 0;
    const k = await page.evaluate(async code => {
      const p = (window as any).par;
      const w = window as any;
      const e = new p.GeoscriptExecutor();
      await p.run(e, p[code]);
      const slot = p.slotOf(e);
      const spawns = w.spawns;
      await p.arm(e, 3, code);
      const pending = p.run(e, p[code], 1500);
      await p.sleep(400);
      const before = { held: p.held(), inside: p.inside(slot), refs: p.refs(slot) };
      p.kill(e);
      const after = await p.settled(slot);
      const result = (await pending).error;
      const fresh = new p.GeoscriptExecutor();
      const next = await p.watched(fresh, p[code]);
      p.kill(fresh);
      return { before, after, result, reaped: w.spawns - spawns, next, idle: await p.idle() };
    }, code);
    // Manifold's waits are isolated, so its stalled helper is the only one left inside.
    const minInside = code === 'MF' ? 1 : 2;
    check(`kill ${code}: helpers were inside`, k.before.inside >= minInside && k.before.refs > 0, k.before);
    check(
      `kill ${code}: drained, none reaped`,
      !k.after.held && !k.after.refs && !k.after.inside && !k.reaped,
      { ...k.after, reaped: k.reaped, result: k.result }
    );
    if (code === 'BVH') check(`kill ${code}: nested waiters trapped`, trapLogs > 0, trapLogs);
    check(`kill ${code}: next executor`, !k.next.error && k.next.peak > 1, k.next);
    check(`kill ${code}: idle`, !k.idle.held && !k.idle.dirtyCells && !k.idle.where, k.idle);

    // reap: one helper never returns, so the run hangs once the rest finish; a second executor
    // stays alive throughout.
    const after = code === 'MF' ? 'MF' : 'BLUR';
    const r = await page.evaluate(
      async (code, after) => {
        const p = (window as any).par;
        const w = window as any;
        const live = new p.GeoscriptExecutor();
        const base = await p.watched(live, p[after]);
        const e = new p.GeoscriptExecutor();
        await p.run(e, p[code]);
        const slot = p.slotOf(e);
        const spawns = w.spawns;
        await p.arm(e, 4, code);
        void p.run(e, p[code], 3000);
        await p.sleep(500);
        const wedged = [...w.whereabouts].flatMap((s: number, i: number) => (s === slot + 1 ? [i] : []));
        const workers = wedged.map((i: number) => w.helpers[i]);
        const before = { held: p.held(), refs: p.refs(slot), wedged };
        p.kill(e);
        const settled = await p.settled(slot);
        const replaced = workers.every((x: Worker, j: number) => w.helpers[wedged[j]] !== x);
        const onLive = await p.watched(live, p[after]);
        const fresh = new p.GeoscriptExecutor();
        const onFresh = await p.watched(fresh, p[after]);
        p.kill(live, fresh);
        return {
          base,
          before,
          after: settled,
          spawned: w.spawns - spawns,
          replaced,
          onLive,
          onFresh,
          idle: await p.idle(),
        };
      },
      code,
      after
    );
    const { wedged } = r.before;
    check(`reap ${code}: one helper wedged`, wedged.length === 1 && r.before.refs === 1, r.before);
    check(
      `reap ${code}: replaced + released`,
      r.replaced && r.spawned === 1 && !r.after.held && !r.after.refs && !r.after.inside,
      { ...r.after, spawned: r.spawned }
    );
    for (const [name, x] of [
      ['live', r.onLive],
      ['fresh', r.onFresh],
    ] as const) {
      check(
        `reap ${code}: replacement runs for the ${name} executor`,
        !x.error && x.peak > 1 && x.ran.includes(wedged[0]),
        { ...x, ran: x.ran.length, msBefore: r.base.ms }
      );
    }
    check(`reap ${code}: idle`, !r.idle.held && !r.idle.dirtyCells && !r.idle.where, r.idle);
  }
} finally {
  await browser.close();
}
console.log(failures ? `${failures} FAILED` : 'ALL OK');
process.exit(failures ? 1 : 0);
