import { launch, open, inject, cfg } from './lib.mjs';
import fs from 'node:fs';
import { execSync } from 'node:child_process';
const W = +(process.env.W ?? 1920),
  H = +(process.env.H ?? 1080),
  N = +(process.env.N ?? 90),
  R = +(process.env.R ?? 4);
const b = await launch(W, H);
const root = b.process().pid;
const gpuPid = () => {
  const all = execSync('ps -eo pid,ppid,args --no-headers', { maxBuffer: 1e8 })
    .toString()
    .split('\n')
    .map(l => l.trim().match(/^(\d+)\s+(\d+)\s+(.*)$/))
    .filter(Boolean);
  const kids = new Set([String(root)]);
  for (let i = 0; i < 4; i++) for (const [, p, pp] of all) if (kids.has(pp)) kids.add(p);
  return all.find(([, p, , a]) => kids.has(p) && a.includes('--type=gpu-process'))[1];
};
const ticks = pid => {
  const s = fs.readFileSync(`/proc/${pid}/stat`, 'utf8').split(') ')[1].split(' ');
  return (+s[11] + +s[12]) * 10;
};
const med = a => [...a].sort((x, y) => x - y)[a.length >> 1];
for (const spec of process.argv.slice(2)) {
  const [s, posesArg, extra = ''] = spec.split(':');
  try {
    const page = await open(b, s, { W, H, extra: '&occlusionCulling=1' + extra });
    await inject(page);
    const pid = gpuPid();
    if (process.env.THROTTLE) {
      const c = await page.createCDPSession();
      await c.send('Emulation.setCPUThrottlingRate', { rate: +process.env.THROTTLE });
    }
    if (!globalThis.shown)
      console.log(
        (globalThis.shown = await page.evaluate(() => {
          const g = viz.renderer.getContext();
          return g.getParameter(g.getExtension('WEBGL_debug_renderer_info').UNMASKED_RENDERER_WEBGL);
        })),
        `${W}x${H}`,
        'throttle',
        process.env.THROTTLE ?? 1
      );
    await page.evaluate(() => {
      __occ.timeA = async (n, move) => {
        const { st, gl } = __occ;
        const cam = viz.camera,
          r0 = cam.rotation.clone(),
          p0 = cam.position.clone();
        st.timing = true;
        st.cpu = {};
        st.pend = [];
        let cpu = 0;
        for (let i = 0; i < n; i++) {
          if (move) {
            cam.rotation.y = r0.y + Math.sin((i / 60) * 2) * 0.5;
            cam.position.x = p0.x + Math.sin((i / 60) * 3) * 2;
            cam.updateMatrixWorld();
          }
          await __occ.tick();
          await new Promise(requestAnimationFrame);
          st.log = i === n - 1 ? {} : null;
          const t = performance.now();
          __occ.frame();
          cpu += performance.now() - t;
        }
        const log = st.log;
        st.log = null;
        st.timing = false;
        cam.rotation.copy(r0);
        cam.position.copy(p0);
        cam.updateMatrixWorld();
        const gpu = {};
        for (const [k, q] of st.pend) {
          const v = await __occ.wait(q);
          gl.deleteQuery(q);
          gpu[k] = (gpu[k] ?? 0) + v / 1e6 / n;
        }
        return { gpu, cpu: cpu / n, log, cull: viz.postprocessingController.occlusionCuller.stats.cpuMs };
      };
    });
    const list = cfg.find(x => x.name === s)?.poses ?? [];
    for (const pn of posesArg.split(','))
      for (const move of [false, true]) {
        const p = list.find(x => x.name === pn) ?? pn;
        await page.evaluate(p => {
          vizCapture.pose(p);
          vizCapture.freeze({ time: 10, frames: 4 });
        }, p);
        const acc = { on: [], off: [] };
        for (let i = 0; i <= R; i++)
          for (const k of i % 2 ? ['on', 'off'] : ['off', 'on']) {
            await page.evaluate(async on => {
              viz.postprocessingController.occlusionCuller.enabled = on;
              await __occ.timeA(8, false);
            }, k === 'on');
            const c0 = ticks(pid);
            const r = await page.evaluate((n, m) => __occ.timeA(n, m), N, move);
            r.proc = (ticks(pid) - c0) / N;
            if (i) acc[k].push(r);
          }
        const f = k => {
          const a = acc[k],
            g = n => med(a.map(r => r.gpu[n] ?? 0));
          const tot = med(a.map(r => Object.values(r.gpu).reduce((x, y) => x + y, 0)));
          const l = a[0].log;
          return `draws ${(l.depth?.calls ?? 0) + (l.main?.calls ?? 0)} tris ${(((l.depth?.tris ?? 0) + (l.main?.tris ?? 0)) / 1e6).toFixed(2)}M gpu[d ${g('depth').toFixed(2)} m ${g('main').toFixed(2)} tot ${tot.toFixed(2)}] js ${med(a.map(r => r.cpu)).toFixed(2)} gpuproc ${med(a.map(r => r.proc)).toFixed(2)}`;
        };
        console.log(
          `${s} ${pn} ${move ? 'move ' : 'still'} | OFF ${f('off')}\n${' '.repeat(s.length + pn.length + 8)}| ON  ${f('on')} (cull ${med(acc.on.map(r => r.cull)).toFixed(2)})`
        );
      }
    await page.close();
  } catch (e) {
    console.log(s, 'FAILED', String(e).slice(0, 400));
  }
}
b.process().kill();
process.exit(0);
