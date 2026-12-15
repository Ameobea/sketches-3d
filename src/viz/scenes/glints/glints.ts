import * as THREE from 'three';
import { Pane } from 'tweakpane';
import { mergeVertices } from 'three/examples/jsm/utils/BufferGeometryUtils.js';

import type { Viz } from 'src/viz';
import { GraphicsQuality, type VizConfig } from 'src/viz/conf';
import type { SceneConfig } from 'src/viz/scenes';
import { buildCustomShader } from 'src/viz/shaders/customShader';
import { GLINT_DEFAULTS, glintMode } from 'src/viz/shaders/glints';
import { fitAutoShadowFrustaFromScene } from 'src/viz/helpers/lights';
import { configureDefaultPostprocessingPipeline } from 'src/viz/postprocessing/defaultPostprocessing';
import { mulberry32 } from 'src/viz/util/util';

const TEX = 512;

// Tileable Voronoi "granite": feldspar / plagioclase / quartz / biotite crystals; the mask marks biotite.
const buildGranite = () => {
  const rnd = mulberry32(7);
  const minerals = [
    { p: 0.38, c: [0.74, 0.5, 0.43], mask: 0 },
    { p: 0.2, c: [0.86, 0.84, 0.8], mask: 0 },
    { p: 0.2, c: [0.6, 0.6, 0.63], mask: 0.15 },
    { p: 0.22, c: [0.07, 0.07, 0.08], mask: 1 },
  ];
  const pts = Array.from({ length: 260 }, () => {
    let u = rnd(),
      m = 0;
    while (u > minerals[m].p && m < minerals.length - 1) u -= minerals[m++].p;
    return { x: rnd() * TEX, y: rnd() * TEX, m, v: 0.85 + rnd() * 0.3 };
  });
  const color = new Uint8Array(TEX * TEX * 4);
  const mask = new Uint8Array(TEX * TEX);
  for (let y = 0; y < TEX; y++) {
    for (let x = 0; x < TEX; x++) {
      let best = Infinity,
        second = Infinity,
        bi = 0;
      for (let i = 0; i < pts.length; i++) {
        const dx = Math.abs(x - pts[i].x),
          dy = Math.abs(y - pts[i].y);
        const d = Math.min(dx, TEX - dx) ** 2 + Math.min(dy, TEX - dy) ** 2;
        if (d < best) [second, best, bi] = [best, d, i];
        else if (d < second) second = d;
      }
      const { m, v } = pts[bi];
      const n = v * (0.92 + rnd() * 0.16);
      const o = (y * TEX + x) * 4;
      for (let k = 0; k < 3; k++) color[o + k] = Math.min(255, minerals[m].c[k] * n * 255);
      color[o + 3] = 255;
      const edge = Math.min((Math.sqrt(second) - Math.sqrt(best)) / 8, 1);
      mask[y * TEX + x] = minerals[m].mask * edge * (2 - edge) * 255;
    }
  }
  const tex = (data: Uint8Array, format: THREE.PixelFormat, srgb: boolean) => {
    const t = new THREE.DataTexture(data, TEX, TEX, format);
    t.wrapS = t.wrapT = THREE.RepeatWrapping;
    t.magFilter = THREE.LinearFilter;
    t.minFilter = THREE.LinearMipmapLinearFilter;
    t.generateMipmaps = true;
    t.anisotropy = 8;
    if (srgb) t.colorSpace = THREE.SRGBColorSpace;
    t.needsUpdate = true;
    return t;
  };
  return { map: tex(color, THREE.RGBAFormat, true), mask: tex(mask, THREE.RedFormat, false) };
};

const buildRock = () => {
  const geo = mergeVertices(
    new THREE.IcosahedronGeometry(1.1, 48).deleteAttribute('normal').deleteAttribute('uv')
  );
  const pos = geo.attributes.position as THREE.BufferAttribute;
  const v = new THREE.Vector3();
  const octaves = [
    [1.3, 0.22],
    [2.9, 0.08],
    [6.1, 0.03],
  ];
  for (let i = 0; i < pos.count; i++) {
    v.fromBufferAttribute(pos, i);
    let d = 0;
    for (const [f, a] of octaves) {
      d += a * Math.sin(f * v.x + 1.7) * Math.sin(f * v.y * 1.3 + 0.4) * Math.sin(f * v.z * 0.8 + 2.1);
    }
    v.multiplyScalar(1 + d).multiply(new THREE.Vector3(1.15, 0.85, 1));
    pos.setXYZ(i, v.x, v.y, v.z);
  }
  geo.computeVertexNormals();
  return geo;
};

export const processLoadedScene = (viz: Viz, _loadedWorld: THREE.Group, vizConf: VizConfig): SceneConfig => {
  viz.scene.background = new THREE.Color(0x0d0f14);
  if (viz.camera instanceof THREE.PerspectiveCamera) {
    viz.camera.fov = 45;
    viz.camera.updateProjectionMatrix();
  }
  viz.scene.add(new THREE.HemisphereLight(0x8090a8, 0x302820, 0.7));

  const { map, mask } = buildGranite();
  const white = new THREE.DataTexture(new Uint8Array([255]), 1, 1, THREE.RedFormat);
  white.needsUpdate = true;

  const D = GLINT_DEFAULTS;
  const state = {
    quality: vizConf.graphics.quality,
    logDensity: Math.log10(D.glintDensity),
    density: D.glintDensity,
    size: D.glintScale,
    intensity: D.glintIntensity,
    roughness: D.glintRoughness,
    spread: D.glintSpread,
    tint: '#ffffff',
    mask: true,
    bloom: true,
    bloomAmount: D.glintBloom,
    lightOrbit: true,
    freeze: false,
    frameMs: 0,
  };

  const mat = buildCustomShader(
    {
      color: 0xffffff,
      map,
      roughness: 0.72,
      metalness: 0,
      glintMap: mask,
      uvTransform: new THREE.Matrix3().makeScale(2.5, 2.5),
    },
    {},
    // forced variant so the uniforms exist at any page quality; `apply` then sets the define from the panel
    { useTriplanarMapping: true, glints: 'filtered', inlineEmissiveBypass: true }
  );
  const u = mat.uniforms;

  const apply = () => {
    const mode = glintMode(true, state.quality);
    if (mat.defines.GLINT_MODE !== mode) {
      mat.defines.GLINT_MODE = mode;
      mat.needsUpdate = true;
    }
    state.density = Math.round(10 ** state.logDensity);
    u.glintDensity.value = state.density;
    u.glintScale.value = state.size;
    u.glintIntensity.value = state.intensity;
    u.glintRoughness.value = state.roughness;
    u.glintSpread.value = state.spread;
    u.glintColor.value.setStyle(state.tint, THREE.SRGBColorSpace);
    u.glintMap.value = state.mask ? mask : white;
    u.glintBloom.value = state.bloom ? state.bloomAmount : 0;
  };

  const add = (
    geo: THREE.BufferGeometry,
    p: [number, number, number],
    r: [number, number, number] = [0, 0, 0]
  ) => {
    const m = new THREE.Mesh(geo, mat);
    m.position.set(...p);
    m.rotation.set(...r);
    m.castShadow = m.receiveShadow = true;
    viz.scene.add(m);
    return m;
  };
  add(new THREE.SphereGeometry(1, 128, 64), [-2.6, 1, 0]);
  add(buildRock(), [0, 1, 0]);
  add(new THREE.BoxGeometry(2.4, 0.12, 1.8), [2.8, 0.9, 0.2], [0, -0.4, 1.25]);
  add(new THREE.BoxGeometry(14, 0.2, 9), [0, -0.1, 0]);

  const sun = new THREE.DirectionalLight(0xfff1dc, 3);
  sun.castShadow = true;
  sun.shadow.mapSize.set(2048, 2048);
  sun.userData.autoShadowFrustum = true;
  viz.scene.add(sun, sun.target);
  const warm = new THREE.PointLight(0xffb070, 6, 12, 2);
  const cool = new THREE.PointLight(0x80a8ff, 5, 12, 2);
  viz.scene.add(warm, cool);

  let t = 0;
  const placeLights = () => {
    const a = 4.2 + (state.lightOrbit ? t * 0.25 : 0);
    sun.position.set(Math.cos(a) * 8, 6, Math.sin(a) * 8);
    warm.position.set(-1.2 + Math.sin(t * 0.7) * 0.5, 2.6, 2.2);
    cool.position.set(1.6, 2.2 + Math.sin(t * 0.5) * 0.4, -2.2);
  };
  placeLights();
  fitAutoShadowFrustaFromScene(viz.scene, [sun]);

  const controller = configureDefaultPostprocessingPipeline({
    viz,
    quality: vizConf.graphics.quality,
    toneMapping: { mode: 'agx', exposure: 1 },
    emissiveBypass: true,
    emissiveBloom:
      vizConf.graphics.quality > GraphicsQuality.Low
        ? { intensity: 1, radius: 0.3, luminanceThreshold: 0.5, luminanceSoftKnee: 0.2 }
        : null,
  });
  viz.renderer.shadowMap.autoUpdate = true;

  viz.registerBeforeRenderCb((_, dt) => {
    if (!state.freeze) t += dt;
    placeLights();
    state.frameMs += (dt * 1000 - state.frameMs) * 0.05;
  });

  const pane = new Pane({ title: 'glints' });
  pane.addBinding(state, 'quality', {
    options: {
      'low (off)': GraphicsQuality.Low,
      'medium (cheap)': GraphicsQuality.Medium,
      'high (filtered)': GraphicsQuality.High,
    },
  });
  pane.addBinding(state, 'logDensity', { min: 1, max: 4.7, step: 0.01, label: 'log₁₀ density' });
  pane.addBinding(state, 'density', { readonly: true, format: v => v.toFixed(0), label: 'density /u²' });
  pane.addBinding(state, 'size', { min: 0.001, max: 0.05, step: 0.0005, label: 'fleck size' });
  pane.addBinding(state, 'intensity', { min: 0, max: 4 });
  pane.addBinding(state, 'roughness', { min: 0.005, max: 0.2, step: 0.001, label: 'fleck rough' });
  pane.addBinding(state, 'spread', { min: 0.05, max: 1, step: 0.01 });
  pane.addBinding(state, 'tint', { view: 'color' });
  pane.addBinding(state, 'mask', { label: 'density map' });
  pane.addBinding(state, 'bloom');
  pane.addBinding(state, 'bloomAmount', { min: 0, max: 3, step: 0.01, label: 'bloom amt' });
  pane.addBinding(state, 'lightOrbit', { label: 'orbit sun' });
  pane.addBinding(state, 'freeze', { label: 'freeze time' });
  pane.addBinding(state, 'frameMs', { readonly: true, label: 'frame ms' });
  pane.on('change', apply);
  apply();
  viz.registerDestroyedCb(() => pane.dispose());

  const setView = (az: number, el: number, dist: number, target: [number, number, number] = [0, 0.8, 0]) => {
    const c = viz.orbitControls;
    c?.target.set(...target);
    viz.camera.position
      .set(Math.cos(el) * Math.sin(az), Math.sin(el), Math.cos(el) * Math.cos(az))
      .multiplyScalar(dist)
      .add(new THREE.Vector3(...target));
    viz.camera.lookAt(...target);
    c?.update();
  };
  (window as any).__glints = {
    viz,
    mat,
    controller,
    state,
    apply,
    setView,
    setTime: (v: number) => ((t = v), placeLights()),
  };

  return {
    locations: { spawn: { pos: new THREE.Vector3(0, 2, 6), rot: new THREE.Vector3() } },
    spawnLocation: 'spawn',
    viewMode: { type: 'orbit', pos: new THREE.Vector3(4.5, 2.6, 6), target: new THREE.Vector3(0, 0.8, 0) },
  };
};
