import * as THREE from 'three';
import type {
  RunGeoscriptOptions,
  GeoscriptRunResult,
  RunStats,
  GeneratedObject,
  GeneratedTexture,
  MatEntry,
  RenderedGizmo,
  RenderedControl,
  WorkerRunJob,
  WorkerRunPayload,
} from './types';
import { buildLight, fitAutoShadowFrusta } from 'src/geotoy/modes/mesh/lights';
import { parseChannelStats } from '../textureStats';
import { FallbackMat, HiddenMat, LineMat, NormalMat, WireframeMat } from '../materials';
import type { RenderedObject } from './types';
import { bitmaskToAsyncDepNames } from '../asyncDepBits';
import { materialAttrInputs } from 'src/viz/materials/schema';
import type { TreeDef } from '../geotoyAPIClient';
import { ROOT_NODE_NAME } from '../geotoyAPIClient';
import { buildParentMap } from 'src/geotoy/modules/treeOps';
import { buildWorldMatrixCache, instancePathKey, type NodeWorldInstance } from './worldMatrixCache';
export { buildWorldMatrixCache, instancePathKey };
export type { NodeWorldInstance, WorldMatrixCache } from './worldMatrixCache';

export { isWasmTrap } from '../wasmTrap';

const buildEmptyRunStats = (): RunStats => ({
  runtimeMs: 0,
  phases: { setup: 0, ambient: 0, eval: 0, evalWall: 0, extract: 0 },
  asyncDepRetries: 0,
  renderedMeshCount: 0,
  renderedPathCount: 0,
  renderedLightCount: 0,
  renderedTextureCount: 0,
  totalVtxCount: 0,
  totalFaceCount: 0,
  asyncDeps: [],
  constEvalCache: { entries: 0, bytes: 0, maxBytes: 0 },
});

const getOverrideMat = (materialOverride: 'wireframe' | 'wireframe-xray' | 'normal' | null | undefined) => {
  if (materialOverride === 'wireframe' || materialOverride === 'wireframe-xray') {
    return WireframeMat;
  }
  if (materialOverride === 'normal') {
    return NormalMat;
  }
  return null;
};

type BuildRunResultOpts = Pick<
  RunGeoscriptOptions,
  'materials' | 'materialOverride' | 'renderMode' | 'shareGeometry'
>;

/** Shared geometries are refcounted by the meshes that adopt them; an unadopted one counts 0. */
export const retainGeometry = (geometry: THREE.BufferGeometry) => {
  geometry.userData.refs = (geometry.userData.refs ?? 0) + 1;
  return geometry;
};

export const releaseGeometry = (geometry: THREE.BufferGeometry) => {
  geometry.userData.refs = (geometry.userData.refs ?? 1) - 1;
  if (geometry.userData.refs <= 0) geometry.dispose();
};

const disposeIfUnadopted = (geometry: THREE.BufferGeometry) => {
  if (!geometry.userData.refs) geometry.dispose();
};

/** Main-thread half of a run: turn the worker's payload into scene objects + stats. */
export const buildRunResult = (
  payload: WorkerRunPayload,
  { materials = {}, materialOverride, renderMode = false, shareGeometry = false }: BuildRunResultOpts
): Pick<GeoscriptRunResult, 'objects' | 'stats' | 'gizmos' | 'controls'> => {
  const sharedGeoms = new Map<string, THREE.BufferGeometry>();
  const tStart = performance.now();
  const stats: RunStats = {
    ...buildEmptyRunStats(),
    runtimeMs: payload.durationMs,
    asyncDepRetries: payload.asyncDepRetries,
    renderedMeshCount: payload.meshes.length,
    renderedPathCount: payload.paths.length,
    renderedLightCount: payload.lights.length,
    renderedTextureCount: payload.textures.length,
    asyncDeps: bitmaskToAsyncDepNames(payload.usedDepsBitmask),
    constEvalCache: payload.constEvalCache,
  };
  const overrideMat = getOverrideMat(materialOverride);
  const objects: GeneratedObject[] = [];

  for (const {
    geomKey,
    transform,
    verts,
    indices,
    normals,
    attrs,
    availableAttrs,
    material: materialName,
    sourceModule,
    meshId,
  } of payload.meshes) {
    const mat = materials[materialName]?.mat;
    stats.totalVtxCount += verts.length / 3;
    stats.totalFaceCount += indices.length / 3;

    let geometry = shareGeometry ? sharedGeoms.get(geomKey) : undefined;
    if (!geometry) {
      geometry = new THREE.BufferGeometry();
      geometry.setAttribute('position', new THREE.BufferAttribute(verts, 3));
      geometry.setIndex(new THREE.BufferAttribute(indices, 1));
      if (normals) {
        geometry.setAttribute('normal', new THREE.BufferAttribute(normals, 3));
      }
      // Attribute names are three's own (`uv`, `tangent`, `color`) or custom names for shaders.
      // `tangent` auto-enables USE_TANGENT for normal-mapped materials; safe because the color +
      // depth-prepass shaders pin `invariant gl_Position` and the shader guards degenerate caps.
      for (const { name, itemSize, data } of attrs) {
        geometry.setAttribute(name, new THREE.BufferAttribute(data, itemSize));
      }
      sharedGeoms.set(geomKey, geometry);
    }

    const matEntry: MatEntry = !mat
      ? { resolved: FallbackMat, promise: Promise.resolve(FallbackMat) }
      : 'promise' in mat
        ? mat
        : { resolved: mat, promise: Promise.resolve(mat) };

    objects.push({
      type: 'mesh',
      geometry,
      material: overrideMat ?? matEntry.resolved ?? HiddenMat,
      materialName,
      availableAttrs,
      // Plain-material entries (geotoy's MaterialRuntime) are assigned reactively by
      // the shell, as are names the run's caller didn't supply (run-defined materials);
      // only MatEntry callers rely on populateScene's async swap.
      materialPromise: mat && 'promise' in mat ? matEntry.promise : null,
      transform: new THREE.Matrix4().fromArray(transform),
      castShadow: true,
      receiveShadow: true,
      sourceModule: sourceModule ?? '',
      meshId,
    });
  }

  for (const { verts, pathId, sourceModule } of payload.paths) {
    stats.totalVtxCount += verts.length / 3;
    stats.totalFaceCount += verts.length / 3 - 1;
    const geometry = new THREE.BufferGeometry();
    geometry.setAttribute('position', new THREE.BufferAttribute(verts, 3));
    objects.push({
      type: 'path',
      geometry,
      material: LineMat,
      castShadow: false,
      receiveShadow: false,
      pathId,
      sourceModule,
    });
  }

  for (const { light, lightId, sourceModule } of payload.lights) {
    objects.push({ type: 'light', light: buildLight(light, renderMode), lightId, sourceModule });
  }

  for (const t of payload.textures) {
    objects.push({
      type: 'texture',
      name: t.name,
      usage: (t.usage || null) as GeneratedTexture['usage'],
      wrap: t.wrap as GeneratedTexture['wrap'],
      width: t.width,
      height: t.height,
      channels: t.channels,
      layers: t.layers,
      data: t.pixels,
      encoded: t.encoded,
      encodedFormat: t.encodedFormat,
      rgba: t.rgba,
      sourceModule: t.sourceModule,
      textureId: t.textureId,
      minFilter: t.minFilter || null,
      magFilter: t.magFilter || null,
      format: t.format || null,
      stats: parseChannelStats(t.stats),
    });
  }

  // Gizmos are interactive overlay state, not scene meshes — kept off `objects`.
  const gizmos: RenderedGizmo[] = payload.gizmos.map(g => ({
    sourceModule: g.source_module,
    handleId: g.handle_id,
    kind: g.kind,
    origin: g.origin,
    value: g.value,
    absolute: g.absolute,
    axes: g.axes,
    ghost: g.ghost,
  }));
  const controls: RenderedControl[] = payload.controls.map(c => ({
    sourceModule: c.source_module,
    handleId: c.handle_id,
    kind: c.kind,
    label: c.label,
    value: c.value,
    str_value: c.str_value,
    min: c.min,
    max: c.max,
    step: c.step,
    style: c.style,
    options: c.options,
    stats: c.stats ? parseChannelStats(c.stats) : null,
    hasOverride: c.has_override,
  }));

  stats.phases = {
    ...payload.phases,
    eval: payload.durationMs,
    extract: payload.phases.extract + (performance.now() - tStart),
  };
  return { objects, stats, gizmos, controls };
};

/** Only Geotoy composes derived / code-defined materials; every other consumer resolves
 *  materials before the run and can only map palette names. */
export const runMaterialsError = (payload: WorkerRunPayload): string | null => {
  if (payload.materials.length === 0) return null;
  const uses = payload.materials.map(({ id, base }) => {
    const modules = new Set(payload.meshes.filter(m => m.material === id).map(m => m.sourceModule ?? '?'));
    const what = base ? `material derived from "${base}"` : 'code-defined material';
    return `  - ${what}, rendered by ${[...modules].join(', ')}`;
  });
  return `Materials created in Geoscript (\`material\`, \`with\`, map shorthand) are only supported in Geotoy; assign palette materials by name here.\n${uses.join('\n')}`;
};

type RunOpts = Omit<RunGeoscriptOptions, 'repl' | 'ctxPtr'>;

export const buildWorkerJob = (opts: RunOpts): WorkerRunJob => ({
  code: opts.code,
  preludeKind: opts.preludeKind,
  rootModuleName: opts.rootModuleName,
  modules: opts.modules,
  modulePreludes: opts.modulePreludes,
  ambientSources: opts.ambientSources,
  tabAmbients: opts.tabAmbients,
  thresholdSource: opts.thresholdSource,
  gizmoValues: opts.gizmoValues ?? {},
  textureParams: opts.textureParams ?? [],
  vectorize: opts.vectorize ?? { disabled: false, verify: false, profile: false },
  textureDetail: opts.textureDetail ?? 'full',
  materials: opts.ctxMaterials,
  asyncDeps: opts.asyncDeps,
  materialAttrs:
    opts.materialAttrs ??
    (opts.materials &&
      Object.fromEntries(
        Object.entries(opts.materials).map(([name, m]) => [name, materialAttrInputs(m.def)])
      )),
});

/**
 * Folds runs of independent tab groups, each evaluated on its own instance, into the payload
 * one combined run would have produced: `sides` outputs first, as dependency tabs render
 * before the entry. Render ids restart per instance, so each side's are moved to its `idBase`.
 */
export const mergeRunPayloads = (
  main: WorkerRunPayload,
  sides: { payload: WorkerRunPayload; idBase: number }[]
): WorkerRunPayload => {
  if (sides.length === 0) {
    return main;
  }
  const failed = [main, ...sides.map(s => s.payload)].find(p => p.error);
  if (failed) {
    return failed;
  }
  for (const { payload, idBase } of sides) {
    for (const m of payload.meshes) m.meshId += idBase;
    for (const p of payload.paths) p.pathId += idBase;
    for (const l of payload.lights) l.lightId += idBase;
    for (const t of payload.textures) t.textureId += idBase;
  }
  const all = [...sides.map(s => s.payload), main];
  const max = (f: (p: WorkerRunPayload) => number) => Math.max(...all.map(f));
  const sum = (f: (p: WorkerRunPayload) => number) => all.reduce((acc, p) => acc + f(p), 0);
  return {
    error: null,
    wasmTrap: false,
    // The groups ran concurrently, so the slowest one is what the run took.
    asyncDepRetries: max(p => p.asyncDepRetries),
    durationMs: max(p => p.durationMs),
    usedDepsBitmask: all.reduce((acc, p) => acc | p.usedDepsBitmask, 0),
    phases: {
      setup: max(p => p.phases.setup),
      ambient: max(p => p.phases.ambient),
      evalWall: max(p => p.phases.evalWall),
      extract: max(p => p.phases.extract),
    },
    constEvalCache: {
      entries: sum(p => p.constEvalCache.entries),
      bytes: sum(p => p.constEvalCache.bytes),
      maxBytes: sum(p => p.constEvalCache.maxBytes),
    },
    vectorizeReports: all.flatMap(p => p.vectorizeReports),
    warnings: all.flatMap(p => p.warnings),
    meshes: all.flatMap(p => p.meshes),
    materials: all.flatMap(p => p.materials),
    paths: all.flatMap(p => p.paths),
    lights: all.flatMap(p => p.lights),
    textures: all.flatMap(p => p.textures),
    gizmos: all.flatMap(p => p.gizmos),
    controls: all.flatMap(p => p.controls),
  };
};

export const finishRun = (opts: RunOpts, payload: WorkerRunPayload): GeoscriptRunResult => {
  const error = payload.error ?? (opts.allowRunMaterials ? null : runMaterialsError(payload));
  if (error) {
    return {
      objects: [],
      materials: [],
      stats: buildEmptyRunStats(),
      error,
      wasmTrap: payload.wasmTrap,
      gizmos: [],
      controls: [],
      vectorizeReports: [],
      warnings: [],
    };
  }
  return {
    ...buildRunResult(payload, {
      materials: opts.materials,
      materialOverride: opts.materialOverride,
      renderMode: opts.renderMode,
      shareGeometry: opts.shareGeometry,
    }),
    error: null,
    materials: payload.materials,
    vectorizeReports: payload.vectorizeReports,
    warnings: payload.warnings,
  };
};

export const runGeoscript = async (opts: RunGeoscriptOptions): Promise<GeoscriptRunResult> =>
  finishRun(opts, await opts.repl.runJob(opts.ctxPtr, buildWorkerJob(opts)));

export interface PopulateSceneOpts {
  /** The tree used to look up ancestor transforms for each rendered mesh. */
  tree?: TreeDef;
  /** Pre-computed `moduleName → nodeId` map. Built by the caller from the tree. */
  moduleNameToNodeId?: Record<string, string>;
  /**
   * Previous-run objects keyed by `reuseKey`. Matches are mutated in place and
   * returned in `reusedKeys`; the caller disposes the rest.
   */
  prev?: Map<string, RenderedObject>;
}

export interface PopulateSceneResult {
  objects: RenderedObject[];
  reusedKeys: Set<string>;
}

const applyLightProps = (target: THREE.Light, source: THREE.Light): void => {
  target.color.copy(source.color);
  target.intensity = source.intensity;
  target.castShadow = source.castShadow;
  target.position.copy(source.position);
  target.quaternion.copy(source.quaternion);
  target.scale.copy(source.scale);
  if (target instanceof THREE.DirectionalLight && source instanceof THREE.DirectionalLight) {
    target.target.position.copy(source.target.position);
    target.userData.autoShadowFrustum = source.userData.autoShadowFrustum;
    target.shadow.mapSize.copy(source.shadow.mapSize);
    target.shadow.radius = source.shadow.radius;
    target.shadow.blurSamples = source.shadow.blurSamples;
    target.shadow.bias = source.shadow.bias;
    target.shadow.normalBias = source.shadow.normalBias;
    target.shadow.camera.near = source.shadow.camera.near;
    target.shadow.camera.far = source.shadow.camera.far;
    target.shadow.camera.left = source.shadow.camera.left;
    target.shadow.camera.right = source.shadow.camera.right;
    target.shadow.camera.top = source.shadow.camera.top;
    target.shadow.camera.bottom = source.shadow.camera.bottom;
    target.shadow.camera.updateProjectionMatrix();
  }
};

const _identityMatrix = new THREE.Matrix4();
const _scratchFinal = new THREE.Matrix4();

/** Release a run's geometry when nothing will adopt it — `populateScene` never ran, or ran
 *  for a target that has since gone away. */
export const disposeRunObjects = (result: GeoscriptRunResult) => {
  for (const obj of result.objects) {
    if ('geometry' in obj && obj.geometry) disposeIfUnadopted(obj.geometry);
  }
};

export const populateScene = (
  scene: THREE.Object3D,
  geoscriptOutput: GeoscriptRunResult,
  opts: PopulateSceneOpts = {}
): PopulateSceneResult => {
  const newRenderedObjects: RenderedObject[] = [];
  const reusedKeys = new Set<string>();
  const { tree, moduleNameToNodeId, prev } = opts;
  const worldMatrices = tree ? buildWorldMatrixCache(tree, buildParentMap(tree)) : null;

  for (const obj of geoscriptOutput.objects) {
    if (obj.type === 'mesh') {
      const sourceNodeId = tree && moduleNameToNodeId ? moduleNameToNodeId[obj.sourceModule] : undefined;
      if (tree && obj.sourceModule && obj.sourceModule !== ROOT_NODE_NAME && !sourceNodeId) {
        continue;
      }

      const insts =
        (worldMatrices && sourceNodeId ? worldMatrices.get(sourceNodeId) : null) ??
        ([{ world: _identityMatrix, path: [] }] as NodeWorldInstance[]);

      const localInScript = obj.transform.clone();
      const objMeshes: THREE.Mesh[] = [];
      for (const inst of insts) {
        const reuseKey = `${obj.meshId}:${instancePathKey(inst.path)}`;
        _scratchFinal.copy(inst.world).multiply(obj.transform);

        const existing = prev?.get(reuseKey);
        if (existing instanceof THREE.Mesh && !reusedKeys.has(reuseKey)) {
          // Mutate in place to skip the GPU re-upload and scene-graph churn.
          _scratchFinal.decompose(existing.position, existing.quaternion, existing.scale);
          existing.userData.localInScript = localInScript;
          existing.userData.instancePath = inst.path;
          existing.material = obj.material;
          existing.userData.materialName = obj.materialName;
          existing.castShadow = obj.castShadow;
          existing.receiveShadow = obj.receiveShadow;
          if (sourceNodeId) {
            existing.userData.sourceNodeId = sourceNodeId;
          }
          existing.userData.reuseKey = reuseKey;
          reusedKeys.add(reuseKey);
          objMeshes.push(existing);
          newRenderedObjects.push(existing);
          continue;
        }

        const mesh = new THREE.Mesh(retainGeometry(obj.geometry), obj.material);
        mesh.userData.materialName = obj.materialName;
        mesh.userData.reuseKey = reuseKey;
        mesh.userData.localInScript = localInScript;
        mesh.userData.instancePath = inst.path;
        if (sourceNodeId) {
          mesh.userData.sourceNodeId = sourceNodeId;
        }

        _scratchFinal.decompose(mesh.position, mesh.quaternion, mesh.scale);
        mesh.castShadow = obj.castShadow;
        mesh.receiveShadow = obj.receiveShadow;
        scene.add(mesh);
        objMeshes.push(mesh);
        newRenderedObjects.push(mesh);
      }
      if (obj.materialPromise) {
        obj.materialPromise.then(mat => {
          for (const m of objMeshes) m.material = mat;
        });
      }
    } else if (obj.type === 'path') {
      const reuseKey = String(obj.pathId);
      const sourceNodeId =
        tree && moduleNameToNodeId && obj.sourceModule ? moduleNameToNodeId[obj.sourceModule] : undefined;
      const existing = prev?.get(reuseKey);
      if (existing instanceof THREE.Line && !reusedKeys.has(reuseKey)) {
        obj.geometry.dispose();
        existing.userData.reuseKey = reuseKey;
        existing.userData.sourceNodeId = sourceNodeId;
        reusedKeys.add(reuseKey);
        newRenderedObjects.push(existing);
        continue;
      }
      const line = new THREE.Line(obj.geometry, obj.material);
      line.castShadow = obj.castShadow;
      line.receiveShadow = obj.receiveShadow;
      line.userData.reuseKey = reuseKey;
      line.userData.sourceNodeId = sourceNodeId;
      scene.add(line);
      newRenderedObjects.push(line);
    } else if (obj.type === 'light') {
      const reuseKey = String(obj.lightId);
      const existing = prev?.get(reuseKey);
      if (
        existing instanceof THREE.Light &&
        !reusedKeys.has(reuseKey) &&
        existing.constructor === obj.light.constructor
      ) {
        applyLightProps(existing, obj.light);
        existing.userData.reuseKey = reuseKey;
        reusedKeys.add(reuseKey);
        newRenderedObjects.push(existing);
        continue;
      }
      if (obj.light instanceof THREE.DirectionalLight || obj.light instanceof THREE.SpotLight) {
        obj.light.userData.geotoyTarget = obj.light.target;
        scene.add(obj.light.target);
      }
      obj.light.userData.reuseKey = reuseKey;
      scene.add(obj.light);
      newRenderedObjects.push(obj.light);
    } else if (obj.type === 'texture') {
      // Not a scene object; consumed by texture mode and material texture uploads.
    } else {
      obj satisfies never;
      console.error('Unhandled rendered object type', obj);
    }
  }

  // Left over when every copy reused a prior mesh.
  for (const obj of geoscriptOutput.objects) {
    if (obj.type === 'mesh') disposeIfUnadopted(obj.geometry);
  }

  fitAutoShadowFrusta(scene, newRenderedObjects);

  // debugging handle for inspecting live scene meshes (attributes, UVs) from devtools/automation
  (globalThis as any).__geotoyRenderedObjects = newRenderedObjects;

  return { objects: newRenderedObjects, reusedKeys };
};
