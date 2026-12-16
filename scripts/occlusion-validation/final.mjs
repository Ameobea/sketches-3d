import { launch, open, inject, cfg } from './lib.mjs';
const b = await launch(1280, 720);
for (const s of [
  'occlusionBench',
  'stronghold',
  'factory',
  'plats',
  'sunrise',
  'boost_nova',
  'stone',
  'basalt',
  'nexus',
  'cornered',
  'movement_v2',
  't',
  'pk_pylons',
  'tutorial',
  'cave',
  'construction',
  'holes',
  'mat_sandbox',
]) {
  try {
    const page = await open(b, s, { W: 1280, H: 720, extra: '&occlusionCulling=1' });
    const locs = await page.evaluate(() => Object.keys(viz.sceneConf.locations ?? {}));
    const poses = [...new Set([...(cfg.find(x => x.name === s)?.poses ?? []), ...locs])].slice(0, 5);
    const line = [];
    for (const p of poses)
      line.push(
        await page.evaluate(async p => {
          const cu = viz.postprocessingController.occlusionCuller;
          if (!cu) return 'no culler';
          vizCapture.pose(p);
          const tick = () => new Promise(requestAnimationFrame);
          const c = document.createElement('canvas');
          c.width = 1280;
          c.height = 720;
          const x = c.getContext('2d', { willReadFrequently: true });
          const shot = async on => {
            cu.enabled = on;
            for (let i = 0; i < 6; i++) {
              await tick();
              viz.captureFrame(0);
            }
            const h = cu.stats.hidden;
            x.drawImage(viz.renderer.domElement, 0, 0);
            return [x.getImageData(0, 0, 1280, 720).data, h];
          };
          await shot(false);
          const [A] = await shot(false),
            [A2] = await shot(false),
            [B, h] = await shot(true);
          const diff = (a, b) => {
            let n = 0,
              m = 0;
            for (let i = 0; i < a.length; i += 4) {
              const d = Math.max(
                Math.abs(a[i] - b[i]),
                Math.abs(a[i + 1] - b[i + 1]),
                Math.abs(a[i + 2] - b[i + 2])
              );
              if (d > 2) n++;
              m = Math.max(m, d);
            }
            return `${n}px/max${m}`;
          };
          return `${p.name ?? p}: hid ${h} on-off ${diff(A, B)} floor ${diff(A, A2)}`;
        }, p)
      );
    console.log(s.padEnd(15), line.join(' | '), page.log.length ? 'LOG ' + page.log[0].slice(0, 120) : '');
    if (s === 'occlusionBench') {
      await inject(page);
      console.log(
        'js ms [off, matrices-only, full]:',
        await page.evaluate(async () => {
          const cu = viz.postprocessingController.occlusionCuller;
          vizCapture.pose('corner');
          const orig = cu.pyramid.isHidden;
          const out = [];
          const run = async () => {
            let t = 0;
            for (let i = 0; i < 100; i++) {
              await new Promise(requestAnimationFrame);
              const s = performance.now();
              viz.captureFrame(0);
              if (i >= 20) t += performance.now() - s;
            }
            return +(t / 80).toFixed(2);
          };
          for (let k = 0; k < 2; k++) {
            cu.enabled = false;
            const a = await run();
            cu.enabled = true;
            cu.pyramid.isHidden = () => false;
            const m = await run();
            cu.pyramid.isHidden = orig;
            const f = await run();
            out.push([a, m, f]);
          }
          return JSON.stringify(out);
        })
      );
    }
    await page.close();
  } catch (e) {
    console.log(s, 'FAILED', String(e).slice(0, 200));
  }
}
b.process().kill();
process.exit(0);
