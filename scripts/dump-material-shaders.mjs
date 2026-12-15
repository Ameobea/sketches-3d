#!/usr/bin/env node
// Dumps what `buildMaterial` generates (vertex/fragment source, defines, uniform names + values) for a fixed set of
// representative customShader materials, from a running dev server. Run against two servers (e.g. a branch and a
// clean base worktree) and `cmp` the outputs to prove a shader change is a no-op for materials that don't use it.
//
//   node scripts/dump-material-shaders.mjs --base http://localhost:4827 --quality high --out a.json [--glints]
import fs from 'node:fs';
import { parseArgs } from 'node:util';
import puppeteer from 'puppeteer-core';

const { values: opt } = parseArgs({
  options: {
    base: { type: 'string', default: 'http://localhost:4800' },
    quality: { type: 'string', default: 'high' },
    out: { type: 'string' },
    glints: { type: 'boolean', default: false },
    chrome: { type: 'string', default: '/usr/bin/google-chrome-unstable' },
  },
});
const quality = { low: 1, med: 2, high: 3 }[opt.quality];
if (!quality || !opt.out) throw new Error('--out and --quality low|med|high are required');

const browser = await puppeteer.launch({
  executablePath: opt.chrome,
  headless: true,
  pipe: true,
  args: ['--no-sandbox', '--use-gl=angle', '--use-angle=gl'],
});
const page = await browser.newPage();
await page.goto(`${opt.base}/geotoy`, { waitUntil: 'load', timeout: 120_000 });
await page.evaluate(
  q => localStorage.setItem('vizConfig', JSON.stringify({ graphics: { quality: q } })),
  quality
);
const res = await page.evaluate(async glints => {
  const THREE = await import('/node_modules/three/build/three.module.js');
  const { buildMaterial } = await import('/src/viz/materials/buildMaterial.ts');
  const tex = (fmt = THREE.RGBAFormat) => {
    const t = new THREE.DataTexture(new Uint8Array(64).fill(128), 4, 4, fmt);
    // LINEAR mag exercises the quality-dependent sharp-sampling path
    t.magFilter = THREE.LinearFilter;
    t.needsUpdate = true;
    return t;
  };
  const textures = new Map([
    ['a', tex()],
    ['n', tex()],
    ['r', tex()],
    ['m', tex(THREE.RedFormat)],
  ]);
  const G = glints ? { glintDensity: 100, glintMap: 'm', glintBloom: 1, glintColor: 0xffcc88 } : {};
  const GO = glints ? { glints: true } : {};
  const cs = (props, options, rest = {}) => ({
    type: 'customShader',
    props: { ...props, ...G },
    options: { ...options, ...GO },
    ...rest,
  });
  const defs = {
    plain: cs({ color: 0x888888, roughness: 0.5 }, {}),
    triplanarMaps: cs(
      { map: 'a', normalMap: 'n', roughnessMap: 'r', uvScale: [2, 2] },
      { useTriplanarMapping: true }
    ),
    objTriplanar: cs({ map: 'a' }, { useTriplanarMapping: true, useWorldSpaceUVs: false }),
    meshUvTileBreak: cs({ map: 'a', normalMap: 'n' }, { tileBreaking: { type: 'neyret', patchScale: 2 } }),
    emissiveBypass: cs(
      { emissive: 0xff0000, emissiveMap: 'a' },
      { useTriplanarMapping: true },
      { inlineEmissiveBypass: true }
    ),
    clearcoatSheen: cs(
      { clearcoat: 1, clearcoatMap: 'r', sheen: 0.5, sheenColorMap: 'a', iridescence: 0.5 },
      { useTriplanarMapping: true }
    ),
    lightAttenPom: cs(
      { map: 'a' },
      { useTriplanarMapping: true, pom: { depth: 0.05, selfShadow: { lightDir: [0, 1, 0] } } },
      {
        shaders: {
          lightAttenuationShader:
            'vec2 getLightAttenuation(vec3 p, vec3 n, float t, SceneCtx ctx) { return vec2(1.); }',
          pomHeightShader: 'float getPomHeight(vec3 p, vec3 n, float t) { return 0.; }',
        },
      }
    ),
    // POM per texturing mode: procedural-height variants must stay byte-identical across heightmap-only changes
    ...Object.fromEntries(
      [
        ['Tri', { useTriplanarMapping: true }],
        ['Gen', { useGeneratedUVs: true, useWorldSpaceUVs: true }],
        ['Tan', {}],
        ['Base', {}],
      ].flatMap(([k, opts]) => {
        const nm = k === 'Tri' || k === 'Gen' ? { normalMap: 'n' } : {};
        const pom = {
          depth: 0.1,
          tangentSpace: k === 'Tan',
          selfShadow: { lightDir: [0, 1, 0] },
        };
        return [
          [
            `pomProc${k}`,
            cs(
              { map: 'a', ...nm },
              { ...opts, pom },
              { shaders: { pomHeightShader: 'float getPomHeight(vec3 p, vec3 n, float t) { return 0.5; }' } }
            ),
          ],
          [
            `pomProcBounded${k}`,
            cs(
              { map: 'a' },
              { ...opts, pom: { ...pom, boundedSilhouette: true } },
              { shaders: { pomHeightShader: 'float getPomHeight(vec3 p, vec3 n, float t) { return 0.5; }' } }
            ),
          ],
          ...(k === 'Base'
            ? []
            : [[`pomMap${k}`, cs({ map: 'a', ...nm, pomHeightMap: 'm' }, { ...opts, pom })]]),
        ];
      })
    ),
    pomProjected: cs(
      { map: 'a' },
      { pom: { depth: 0.1, tier: 'projectedField' } },
      { shaders: { pomHeightShader: 'float gridHeight(vec2 uv, float t) { return 0.5; }' } }
    ),
    colorShaderFog: cs(
      {},
      { enableFog: true },
      {
        shaders: {
          colorShader:
            'vec4 getFragColor(vec3 c, vec3 p, vec3 n, float t, SceneCtx ctx) { return vec4(c, 1.); }',
        },
      }
    ),
  };
  const ser = v =>
    v == null
      ? null
      : v.isTexture
        ? `tex:${v.image?.width}x${v.image?.height}:${v.format}`
        : v.toArray
          ? Array.from(v.toArray())
          : ArrayBuffer.isView(v)
            ? Array.from(v)
            : Array.isArray(v)
              ? v.map(ser)
              : typeof v === 'object'
                ? JSON.stringify(v)
                : v;
  return Object.fromEntries(
    Object.entries(defs).map(([k, d]) => {
      const m = buildMaterial(d, textures);
      const uniforms = Object.keys(m.uniforms)
        .sort()
        .map(u => [u, ser(m.uniforms[u].value)]);
      return [
        k,
        { vertexShader: m.vertexShader, fragmentShader: m.fragmentShader, defines: m.defines, uniforms },
      ];
    })
  );
}, opt.glints);
fs.writeFileSync(opt.out, JSON.stringify(res, null, 1));
await browser.close();
