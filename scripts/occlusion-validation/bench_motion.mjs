import { launch, open } from './lib.mjs';
import fs from 'node:fs';
const b = await launch(960, 540);
const page = await open(b, 'occlusionBench', {
  W: 960,
  H: 540,
  extra: '&occlusionCulling=1&rooms=10&props=8&detail=24',
});
await page.evaluate(fs.readFileSync(new URL('idcheck.js', import.meta.url), 'utf8'));
for (const ab of ['full']) {
  await page.evaluate(off => {
    const cu = viz.postprocessingController.occlusionCuller;
    if (off) cu.discount = () => {};
  }, ab !== 'full');
  console.log('\n# ' + ab);
  for (const p of (process.argv[2] ?? 'spawn,corner,overview').split(','))
    for (const [n, o] of Object.entries({
      still: { speed: 0, yaw: 0 },
      yaw: { speed: 0, yaw: 3 },
      strafe: { speed: 14, yaw: 0 },
      both: { speed: 14, yaw: 2, mode: 'both' },
      'both/lat3': { speed: 14, yaw: 2, mode: 'both', latency: 3 },
    })) {
      const r = await page.evaluate((p, o) => __id.path(p, { ...o, step: 1 / 60 }), p, o);
      console.log(
        `${p.padEnd(9)} ${n.padEnd(10)} inView ${(r.inView / r.frames).toFixed(0).padStart(4)} hidden ${(r.trulyHidden / r.frames).toFixed(0).padStart(4)} culled ${((100 * r.culled) / Math.max(r.trulyHidden, 1)).toFixed(0).padStart(3)}% | popFrames ${r.badFrames}/${r.frames} worstPx ${r.worst} thick ${r.thick ?? 0} run ${r.worstRun} | lat ${JSON.stringify(r.lat)} cpu ${r.cpu.map(x => x.toFixed(2))}`
      );
      if (r.dump) console.log(JSON.stringify(r.dump));
    }
}
console.log([...new Set(page.log)].slice(0, 3));
b.process().kill();
process.exit(0);
