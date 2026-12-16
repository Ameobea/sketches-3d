import { launch, open, cfg } from './lib.mjs';
import fs from 'node:fs';
const b = await launch(960, 540);
for (const s of process.argv[2].split(',')) {
  try {
    const page = await open(b, s, { W: 960, H: 540, extra: '&occlusionCulling=1' });
    await page.evaluate(fs.readFileSync(new URL('idcheck.js', import.meta.url), 'utf8'));
    const locs = await page.evaluate(() => Object.keys(viz.sceneConf.locations ?? {}));
    const poses = [...new Set([...(cfg.find(x => x.name === s)?.poses ?? []), ...locs])].slice(
      0,
      +(process.argv[3] ?? 3)
    );
    console.log(`\n## ${s}`);
    for (const p of poses)
      for (const [n, o] of Object.entries({
        still: { speed: 0, yaw: 0, frames: 30 },
        yaw: { speed: 0, yaw: 3 },
        strafe: { speed: 20, yaw: 0 },
        both: { speed: 20, yaw: 2, mode: 'both' },
        'both/lat3': { speed: 20, yaw: 2, mode: 'both', latency: 3 },
      })) {
        const r = await page.evaluate((p, o) => __id.path(p, o), p, o);
        console.log(
          `${(p.name ?? p).padEnd(9)} ${n.padEnd(10)} inView ${(r.inView / r.frames).toFixed(0).padStart(4)} hidden ${(r.trulyHidden / r.frames).toFixed(0).padStart(4)} culled ${((100 * r.culled) / Math.max(r.trulyHidden, 1)).toFixed(0).padStart(3)}% | popFrames ${r.badFrames}/${r.frames} worstPx ${r.worst} thick ${r.thick ?? 0} run ${r.worstRun} ${r.badPx ? JSON.stringify(r.names) : ''} | lat ${JSON.stringify(r.lat)} cpu ${r.cpu.map(x => x.toFixed(2))}`
        );
      }
    const e = [...new Set(page.log)].slice(0, 3);
    if (e.length) console.log('log:', e.join(' || '));
    await page.close();
  } catch (e) {
    console.log(s, 'FAILED', String(e).slice(0, 500));
  }
}
b.process().kill();
process.exit(0);
