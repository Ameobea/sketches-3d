import * as THREE from 'three';

import { dev } from '$app/env';
import { isCapture } from 'src/viz/capture';
import { GeoscriptExecutor } from 'src/geoscript/geoscriptExecutor';
import type { GeoscriptJob } from 'src/geoscript/geoscriptExecutor';
import type { Viz } from 'src/viz';
import { withWorldSpaceTransform } from 'src/viz/util/three';
import {
  LEVEL_PLACEHOLDER_MAT,
  applyTransform,
  assignMaterial,
  buildMarkerMesh,
  forEachMesh,
  instantiateLevelObject,
  meshesFromRunObjects,
  resolveNocollide,
  resolveNonPermeable,
} from './levelObjectUtils';
import type {
  GeneratedObject,
  GeneratedTexture,
  RenderedControl,
  RenderedGizmo,
} from 'src/geoscript/runner/types';
import type {
  AssetDef,
  BehaviorSpec,
  CsgAssetDef,
  CsgTreeNode,
  GeoscriptAssetMeta,
  GeotoyCompositionAssetDef,
  GeotoyProcTextureDef,
  LevelDef,
  ObjectDef,
  ObjectGroupDef,
  ParkourRegion,
  TextureDef,
} from './types';
import { TEXTURE_SLOTS, isGeotoyProcTexture } from './types';
import type { ContactRegion } from '../collision';
import { buildCompositionRunInputs, normalizeCompositionRunOutputs } from './compositionRun';
import { createGeneratedTexture } from 'src/geotoy/modules/proceduralTextures';
import type { CharacterAssetResult } from 'src/viz/character/types';
import { injectInputs, warnUnmatchedInputs } from './inputInjection';
import { canonicalizeInputs, djb2Hash, expandParamVariants, type InputsJson } from './paramVariants';
import {
  bakeCompositionMeshes,
  compositionMaterialAttrs,
  resolveCompositionMaterial,
  type BakedCompositionMesh,
} from 'src/geoscript/runner/bakeComposition';
import type { GraphicsQuality } from 'src/viz/conf';
import type { SceneRuntime } from '../sceneRuntime';
import type { BehaviorFn } from '../sceneRuntime/types';
import { isObjectGroup, flattenLeaves, isGeneratedDef, hasAsset } from './levelDefTreeUtils';
import {
  type LevelObject,
  type LevelGroup,
  type LevelSceneNode,
  type LevelLight,
  isCompositionNode,
} from './levelSceneTypes';
import { replaceLeafInstance } from './editorStructuralOps';
import { buildCompositionChild } from './editorNodeFactory';
import { addLevelLightToScene, createLevelLight } from './levelLightUtils';
import { fitAutoShadowFrustaFromScene } from 'src/viz/helpers/lights';
import { loadLevelParticles } from 'src/viz/particles/loadParticles';
export type { LevelObject, LevelGroup, LevelSceneNode, LevelLight } from './levelSceneTypes';
import { buildMaterial, stampMaterialMetaUserData } from 'src/viz/materials';
import { CustomShaderMaterial, setSceneEnvironment } from 'src/viz/shaders/customShader';
import { generateGradientEnvironment, loadEnvironment, releaseTextureSource } from 'src/viz/textureLoading';
import { extractHullInputVertices, type CollisionMeshOverride } from '../collisionShapes';
import { Entity } from '../sceneRuntime/Entity';
import { TextureFetchPool } from './texturePool';
import { generateCsgCode } from './csgCodeGen';

type PhysicsContext = NonNullable<Viz['fpCtx']>;

/** Splice `item` into `arr` before the first element whose order key exceeds its own (else append). */
const insertByOrder = <T extends { id: string }>(arr: T[], item: T, orderOf: (x: T) => number): void => {
  const key = orderOf(item);
  const at = arr.findIndex(x => orderOf(x) > key);
  if (at === -1) arr.push(item);
  else arr.splice(at, 0, item);
};

export interface LevelLoadHandle {
  /** Resolves once every asset is resolved and placed in the scene. Materials may still be streaming. */
  objects: Promise<LevelObject[]>;
  /**
   * Resolves when all textures are loaded and materials assigned. Gate player input on this to
   * avoid unplayable FPS during texture uploads.
   */
  complete: Promise<void>;
  /** assetId → uncloned prototype. Populated incrementally; full once `objects` resolves. */
  prototypes: Map<string, THREE.Mesh>;
  /** material name → built material. Populated incrementally; full once `complete` resolves. */
  builtMaterials: Map<string, THREE.Material>;
  /** texKey → loaded texture. Populated incrementally; full once `complete` resolves. */
  loadedTextures: Map<string, THREE.Texture>;
  /** Top-level scene nodes in level-def order. Available once `objects` resolves. */
  rootNodes: LevelSceneNode[];
  /** Any node id → its LevelSceneNode. Populated incrementally; full once `objects` resolves. */
  nodeById: Map<string, LevelSceneNode>;
  /** Resolves with all LevelObjects carrying `parkour` metadata. */
  parkourObjects: Promise<LevelObject[]>;
  /** The level def's `character` asset once it has run; `null` when the level has none. */
  character: Promise<CharacterAssetResult> | null;
  /**
   * Resolves (after `complete`) with every mesh whose material has `emissiveBypass: true`; these
   * are auto-added to `viz.postprocessingController.emissiveBypassPass` when one is present.
   */
  emissiveBypassMeshes: Promise<THREE.Mesh[]>;
  /**
   * Register factories for `type: "generated"` materials (keyed by material name). Must be called
   * synchronously inside `processLoadedScene`, before async asset resolution places objects.
   */
  setMaterialFactories(factories: Record<string, (viz: Viz) => MaterialFactoryResult>): void;
  /** All lights instantiated from the level def. Available synchronously. */
  lights: LevelLight[];
  /**
   * Wire a SceneRuntime: objects with `behaviors`/`spawner` get entities + behaviors once placed
   * and physics is ready. `sceneName` resolves level-local behaviors (e.g. `holes__myBehavior`).
   */
  setSceneRuntime(runtime: SceneRuntime, sceneName: string): void;
  /**
   * Editor-only (dev): register a dynamically-spawned visual (e.g. an animated dash token) as the
   * click/selection proxy for the level-def node named in its `userData.levelDefId`. Buffered until
   * the editor exists; a no-op in production builds.
   */
  registerEditorSelectable(visual: THREE.Object3D): void;
}

/**
 * Return a plain `THREE.Material`, or `{ material, onAssigned }` to get a per-mesh callback after
 * each mesh is placed with its final transform (e.g. for bbox-dependent uniform init).
 */
export type MaterialFactoryResult =
  | THREE.Material
  | { material: THREE.Material; onAssigned: (mesh: THREE.Mesh) => void };

/**
 * Builds a reverse-dependency map: for each asset id, the set of CSG asset ids
 * that directly or transitively depend on it.  Used for hot-reload to find all
 * assets that need re-running when a geo file changes.
 */
const buildReverseDeps = (assets: Record<string, AssetDef>): Map<string, Set<string>> => {
  const rev = new Map<string, Set<string>>();
  for (const id of Object.keys(assets)) rev.set(id, new Set());

  for (const [id, asset] of Object.entries(assets)) {
    if (asset.type !== 'csg') continue;
    const visitNode = (node: CsgTreeNode) => {
      if ('asset' in node) {
        rev.get(node.asset)?.add(id);
      } else {
        for (const child of node.children) visitNode(child);
      }
    };
    visitNode(asset.tree);
  }
  return rev;
};

/** Returns the set of asset ids that transitively depend on `changedId` (inclusive). */
const getDownstreamAssets = (changedId: string, reverseDeps: Map<string, Set<string>>): Set<string> => {
  const affected = new Set<string>();
  const visit = (id: string) => {
    if (affected.has(id)) return;
    affected.add(id);
    for (const dep of reverseDeps.get(id) ?? []) visit(dep);
  };
  visit(changedId);
  return affected;
};

/**
 * Collects the set of assets transitively reachable from a seed set of directly-referenced
 * asset IDs (i.e. the assets used by level objects). CSG sub-assets are followed recursively.
 * Any asset not in the returned set is orphaned and can be skipped.
 */
const computeReachableAssets = (
  assets: Record<string, AssetDef>,
  directRefs: Iterable<string>
): Set<string> => {
  const reachable = new Set<string>();

  const visit = (id: string) => {
    if (reachable.has(id)) return;
    reachable.add(id);
    const asset = assets[id];
    if (asset?.type === 'csg') {
      const visitNode = (node: CsgTreeNode) => {
        if ('asset' in node) {
          visit(node.asset);
        } else {
          for (const child of node.children) visitNode(child);
        }
      };
      visitNode(asset.tree);
    }
  };

  for (const id of directRefs) visit(id);
  return reachable;
};

/**
 * Topological sort of assets: CSG assets are ordered after their dependencies.
 */
const topoSortAssets = (assets: Record<string, AssetDef>): string[] => {
  const visited = new Set<string>();
  const visiting = new Set<string>(); // cycle detection
  const order: string[] = [];

  const visit = (id: string) => {
    if (visited.has(id)) {
      return;
    }
    if (visiting.has(id)) throw new Error(`Circular asset dependency involving "${id}"`);
    visiting.add(id);

    const asset = assets[id];
    if (asset?.type === 'csg') {
      const visitNode = (node: CsgTreeNode) => {
        if ('asset' in node) {
          visit(node.asset);
        } else {
          for (const child of node.children) {
            visitNode(child);
          }
        }
      };
      visitNode(asset.tree);
    }

    visiting.delete(id);
    visited.add(id);
    order.push(id);
  };

  for (const id of Object.keys(assets)) {
    visit(id);
  }
  return order;
};

/**
 * Extract a prototype Object3D from a geoscript run result.
 * Returns null if no meshes were produced.
 */
const extractPrototype = (objects: GeneratedObject[]): THREE.Mesh | null => {
  const meshes = meshesFromRunObjects(objects, LEVEL_PLACEHOLDER_MAT);
  if (meshes.length === 0) {
    return null;
  }
  if (meshes.length > 1) {
    throw new Error(
      `Geoscript asset produced ${meshes.length} meshes; leaf objects must resolve to a single mesh`
    );
  }
  return meshes[0];
};

/** Placement always starts on the placeholder material; `assignWhenCompiled` swaps the real one in. */
const NO_PREBUILT_MATERIALS = new Map<string, THREE.Material>();

/**
 * Bakes the asset's root transform into vertices before rendering, so `obj.transform`
 * comes back as identity. Use for any path that hands the mesh to `instantiateLevelObject`,
 * which overwrites the prototype's Object3D transform with the level def's.
 */
export const BAKED_RENDER_WRAPPER = 'import { mesh } from "code"\nmesh | apply_transforms | render';

/** Leaves the root transform on `obj.transform`. Use when the consumer wants it separable (e.g. editor gizmo). */
export const UNBAKED_RENDER_WRAPPER = 'import { mesh } from "code"\nmesh | render';

/** Character assets also export `bones`, a seq of 3D point seqs rendered as one path per chain. */
const CHARACTER_RENDER_WRAPPER =
  'import { mesh, bones } from "code"\nmesh | apply_transforms | render\nrender(bones)';

interface CharacterSink {
  id: string;
  resolve: (result: CharacterAssetResult) => void;
}

const chainsFromRunObjects = (objects: GeneratedObject[]): Float32Array[] =>
  objects.filter(o => o.type === 'path').map(o => o.geometry.attributes.position.array as Float32Array);

/** The run inputs for a composition asset's mesh-tab bake (shared with the editor's variant rebaker). */
export const buildCompositionAssetRunInputs = (
  def: GeotoyCompositionAssetDef,
  inputs: InputsJson | undefined
) =>
  buildCompositionRunInputs(
    { id: def.treeId ?? 'main', kind: 'mesh', tree: def.tree, preludeEjected: def.preludeEjected },
    def.depTabs ?? [],
    inputs
  );

/**
 * Runs a single geoscript code string through the geoscript worker and returns the
 * resulting prototype Object3D, or null if no meshes were produced or an error occurred.
 *
 * Used by the level editor to resolve newly-registered asset library entries without
 * requiring a full page reload.
 */
export const resolveGeoscriptAsset = async (code: string): Promise<THREE.Mesh | null> => {
  const executor = new GeoscriptExecutor();
  const promises = executor.submit([
    {
      id: '__resolveGeoscriptAsset__',
      modules: { code },
      code: BAKED_RENDER_WRAPPER,
      includePrelude: false,
      asyncDeps: [],
      collectMetadata: false,
    },
  ]);
  const result = await promises.get('__resolveGeoscriptAsset__')!;
  executor.terminate();

  if (result.error) {
    console.error('[levelDef] resolveGeoscriptAsset error:', result.error);
    return null;
  }

  return extractPrototype(result.objects);
};

/**
 * Build the modules map for running a single asset through the render wrapper.
 * Geoscript assets become a single "code" module. CSG assets generate their own
 * module tree via `generateCsgCode` and the CSG program itself becomes the "code" module.
 */
const buildAssetModules = (
  id: string,
  def: AssetDef,
  allAssets: Record<string, AssetDef>
): Record<string, string> => {
  if (def.type === 'geoscript') {
    return { code: def.code };
  }

  // CSG asset — generate the CSG program and collect its transitive modules
  const { modules, code } = generateCsgCode(def as CsgAssetDef, allAssets);
  return { ...modules, code };
};

const computeCodeHash = (
  includePrelude: boolean,
  modules: Record<string, string>,
  inputs?: InputsJson
): string => {
  const content =
    (includePrelude ? '1' : '0') +
    Object.entries(modules)
      .sort(([a], [b]) => (a < b ? -1 : 1))
      .map(([k, v]) => `${k}:${v}`)
      .join('\0') +
    (inputs && Object.keys(inputs).length > 0 ? '\0inputs:' + canonicalizeInputs(inputs) : '');
  return djb2Hash(content);
};

const assetInputs = (def: AssetDef): InputsJson | undefined =>
  def.type === 'geoscript' || def.type === 'geotoyComposition' ? def.inputs : undefined;

const shouldCollectMeta = (
  def: AssetDef,
  modules: Record<string, string>,
  includePrelude: boolean
): boolean => {
  const meta = (def as Record<string, unknown>)._meta as GeoscriptAssetMeta | undefined;
  if (!meta) {
    return true;
  }
  if (meta.codeHash !== computeCodeHash(includePrelude, modules, assetInputs(def))) {
    return true;
  }
  return meta.count < 5;
};

const computeUpdatedMeta = (
  existing: GeoscriptAssetMeta | undefined,
  sampled: { runtimeMs: number; asyncDeps: string[] },
  modules: Record<string, string>,
  includePrelude: boolean,
  inputs?: InputsJson
): GeoscriptAssetMeta => {
  const codeHash = computeCodeHash(includePrelude, modules, inputs);
  const hashChanged = !existing || existing.codeHash !== codeHash;
  const baseCount = hashChanged ? 0 : existing!.count;
  const baseRuntimeMs = hashChanged ? 0 : existing!.runtimeMs;

  const newCount = Math.min(baseCount + 1, 5);
  const rawRuntimeMs = (baseRuntimeMs * baseCount + sampled.runtimeMs) / (baseCount + 1);
  const newRuntimeMs = Math.round(rawRuntimeMs * 10) / 10;

  const result: GeoscriptAssetMeta = { runtimeMs: newRuntimeMs, count: newCount, codeHash };
  if (sampled.asyncDeps.length > 0) {
    result.asyncDeps = sampled.asyncDeps;
  }
  return result;
};

const postAssetMeta = (sceneName: string, updates: Record<string, GeoscriptAssetMeta>) => {
  if (!dev || isCapture || Object.keys(updates).length === 0) {
    return;
  }
  fetch(`/level_editor/${sceneName}/asset-metadata`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(updates),
  }).catch(err => console.error('[levelDef] Failed to save asset metadata:', err));
};

/**
 * Run all geoscript and CSG assets via the executor, firing onResolved incrementally.
 * In dev mode, collects per-asset runtime metadata and POSTs updates to disk.
 */
const resolveScriptAssets = async (
  sortedIds: string[],
  assets: Record<string, AssetDef>,
  onResolved: (id: string, obj: THREE.Mesh) => void,
  sceneName: string,
  providedExecutor?: GeoscriptExecutor,
  variantIds?: ReadonlySet<string>,
  controlsOut?: Map<string, RenderedControl[]>,
  gizmosOut?: Map<string, RenderedGizmo[]>,
  character?: CharacterSink & { materialName?: string }
): Promise<void> => {
  const scriptIds = sortedIds.filter(id => assets[id].type === 'geoscript' || assets[id].type === 'csg');
  if (scriptIds.length === 0) {
    return;
  }

  // Reuse a caller-owned executor when provided so the worker boot + wasm fetches
  // can overlap with the rest of page load.  Caller is responsible for terminating it.
  const executor = providedExecutor ?? new GeoscriptExecutor();
  const ownsExecutor = !providedExecutor;

  const jobs: GeoscriptJob[] = scriptIds.map(id => {
    const def = assets[id];
    const modules = buildAssetModules(id, def, assets);
    const includePrelude = def.type === 'geoscript' ? (def.includePrelude ?? true) : false;
    const asyncDeps: string[] =
      ((def as Record<string, unknown>)._meta as GeoscriptAssetMeta | undefined)?.asyncDeps?.filter(
        d => d !== 'text_to_path'
      ) ?? [];
    // Variants never sample `_meta` — it belongs to the authored base asset.
    const collectMetadata = dev && !variantIds?.has(id) && shouldCollectMeta(def, modules, includePrelude);
    // Plain geoscript user code runs in the module named "code" (see BAKED_RENDER_WRAPPER).
    const gizmoValues =
      def.type === 'geoscript' && def.inputs ? injectInputs({}, def.inputs, ['code']) : undefined;
    return {
      id,
      modules,
      code: id === character?.id ? CHARACTER_RENDER_WRAPPER : BAKED_RENDER_WRAPPER,
      includePrelude,
      asyncDeps,
      runtimeMs: ((def as Record<string, unknown>)._meta as GeoscriptAssetMeta | undefined)?.runtimeMs,
      collectMetadata,
      textureDetail: 'gpu',
      gizmoValues,
    };
  });

  const promises = executor.submit(jobs);
  const metaUpdates: Record<string, GeoscriptAssetMeta> = {};

  for (const id of scriptIds) {
    promises.get(id)!.then(res => {
      if (res.error) {
        console.error(`[levelDef] ${assets[id].type} error for asset "${id}":`, res.error);
        return;
      }
      const gdef = assets[id];
      if (gdef.type === 'geoscript') warnUnmatchedInputs(id, gdef.inputs, res.controls, res.gizmos);
      if (controlsOut && res.controls.length > 0) controlsOut.set(id, res.controls);
      if (gizmosOut && res.gizmos.length > 0) gizmosOut.set(id, res.gizmos);
      const isCharacter = id === character?.id;
      if (isCharacter) {
        character.resolve({
          meshes: meshesFromRunObjects(res.objects, LEVEL_PLACEHOLDER_MAT).map(mesh => ({
            mesh,
            materialName: character.materialName,
          })),
          chains: chainsFromRunObjects(res.objects),
        });
      }
      // a character may render several meshes; only a lone one doubles as a placeable prototype
      const prototype = isCharacter
        ? (meshesFromRunObjects(res.objects, LEVEL_PLACEHOLDER_MAT)[0] ?? null)
        : extractPrototype(res.objects);
      if (!prototype) {
        console.warn(`[levelDef] Asset "${id}" produced no meshes`);
        return;
      }
      prototype.name = id;
      onResolved(id, prototype);

      if (dev && res.meta) {
        const def = assets[id];
        const modules = buildAssetModules(id, def, assets);
        const includePrelude = def.type === 'geoscript' ? (def.includePrelude ?? true) : false;
        const existing = (def as Record<string, unknown>)._meta as GeoscriptAssetMeta | undefined;
        const updated = computeUpdatedMeta(existing, res.meta, modules, includePrelude, assetInputs(def));
        if (JSON.stringify(updated) !== JSON.stringify(existing)) {
          metaUpdates[id] = updated;
        }
      }
    });
  }

  await Promise.all(promises.values());
  if (ownsExecutor) {
    executor.terminate();
  }
  postAssetMeta(sceneName, metaUpdates);
};

/**
 * Start loading a level definition. Returns a handle with:
 * - `objects`: resolves when all geometry is placed in the scene
 * - `complete`: resolves when all textures are done and materials assigned
 *
 * Objects are added to the scene incrementally as assets resolve, spreading GPU upload cost
 * across multiple render frames. Call this from `processLoadedScene` WITHOUT awaiting it so
 * the render loop can start immediately and textures upload concurrently.
 */
export const loadLevelDef = (
  viz: Viz,
  loadedWorld: THREE.Group,
  levelDef: LevelDef,
  quality: GraphicsQuality
): LevelLoadHandle => {
  const matTexPending = new Map<string, Set<string>>();
  const matTexLoaded = new Map<string, Map<string, THREE.Texture>>();
  const pendingGeneratedMats = new Set<string>();
  const matAssignedCbs = new Map<string, (mesh: THREE.Mesh) => void>();
  const getTextureRefsForMaterial = (matName: string): string[] => {
    const def = levelDef.materials?.[matName];
    if (!def || def.type !== 'customShader') return [];
    const refs = TEXTURE_SLOTS.map(slot => def.props?.[slot]).filter(
      (x): x is string => typeof x === 'string'
    );
    for (const u of Object.values(def.shaders?.customUniforms ?? {})) {
      if (u.type === 'sampler2D') refs.push(u.value);
    }
    return refs;
  };

  const heightTexRefs = new Set<string>();
  const otherTexRefs = new Set<string>();
  for (const [matName, def] of Object.entries(levelDef.materials ?? {})) {
    const h = def.type === 'customShader' ? def.props?.pomHeightMap : undefined;
    for (const ref of getTextureRefsForMaterial(matName)) (ref === h ? heightTexRefs : otherTexRefs).add(ref);
  }
  const heightOnlyTextures = new Set([...heightTexRefs].filter(t => !otherTexRefs.has(t)));

  for (const matName of Object.keys(levelDef.materials ?? {})) {
    const def = levelDef.materials![matName];
    if (def.type === 'generated') {
      pendingGeneratedMats.add(matName);
    } else {
      matTexPending.set(matName, new Set(getTextureRefsForMaterial(matName)));
      matTexLoaded.set(matName, new Map());
    }
  }

  // Flatten all leaf ObjectDefs for asset/material bookkeeping.
  const allLeafDefs = flattenLeaves(levelDef.objects);

  // Objects with per-object `inputs` resolve against synthesized variant assets. `assetDefs` is
  // the authored assets plus those variants; all resolution below is keyed by effective asset id
  // while the authored def (and `objDef.asset`) stays untouched.
  const paramVariants = expandParamVariants(levelDef.assets, allLeafDefs);
  const assetDefs = paramVariants.assets;
  const { effectiveAssetId } = paramVariants;

  // Map from effective assetId → list of ObjectDefs that use it. Asset-less leaves are dash-token
  // markers (no mesh/asset); they're placed separately in `placeMarker`.
  const assetToObjDefs = new Map<string, ObjectDef[]>();
  for (const objDef of allLeafDefs) {
    if (!hasAsset(objDef)) continue;
    const id = effectiveAssetId(objDef);
    const list = assetToObjDefs.get(id) ?? [];
    list.push(objDef);
    assetToObjDefs.set(id, list);
  }

  // Warn about orphaned assets — assets that are defined but never referenced by any object
  // (directly or transitively through CSG). In dev, still resolve them so the level editor
  // can spawn new objects that reference assets not yet used in the scene.
  const characterDef = levelDef.character;
  let resolveCharacter: ((result: CharacterAssetResult) => void) | null = null;
  const characterPromise = characterDef
    ? new Promise<CharacterAssetResult>(resolve => {
        resolveCharacter = resolve;
      })
    : null;
  const characterSink: (CharacterSink & { materialName?: string }) | undefined = characterDef
    ? { id: characterDef.asset, materialName: characterDef.material, resolve: r => resolveCharacter!(r) }
    : undefined;
  const reachableAssets = computeReachableAssets(assetDefs, [
    ...assetToObjDefs.keys(),
    ...(characterDef ? [characterDef.asset] : []),
  ]);
  if (dev) {
    for (const id of Object.keys(levelDef.assets)) {
      if (!reachableAssets.has(id) && !paramVariants.variantsByBase.has(id)) {
        console.warn(`[levelDef] Asset "${id}" is defined but not referenced by any object`);
      }
    }
  }

  // Map from material name → object ids using it
  const matToObjIds = new Map<string, string[]>();
  for (const objDef of allLeafDefs) {
    if (objDef.material) {
      const list = matToObjIds.get(objDef.material) ?? [];
      list.push(objDef.id);
      matToObjIds.set(objDef.material, list);
    }
  }

  // Baked mesh prototypes per composition asset, retained so the editor can re-expand a
  // placement (add-from-library / clone) without re-running the geoscript worker.
  const compositionBaked = new Map<string, BakedCompositionMesh[]>();
  // `input_*` control declarations per effective asset id, retained for the editor's param UI.
  const assetControls = new Map<string, RenderedControl[]>();
  const assetGizmos = new Map<string, RenderedGizmo[]>();
  const builtMaterials = new Map<string, THREE.Material>();
  const loadedTextures = new Map<string, THREE.Texture>();
  const assetPrototypes = new Map<string, THREE.Mesh>();
  // Every placed leaf (incl. composition opaque parts), keyed by id — the single id-lookup +
  // iteration source for load, hot-reload, and the editor (which mutates it via structural ops).
  const allLevelObjects = new Map<string, LevelObject>();
  const registeredPhysicsObjects = new Set<string>();

  // Per-asset collision-hull mesh.  Populated by `resolveAssetPrototype` for assets with
  // `colliderShape: 'convexHull'` once Manifold has computed the hull; absent for trimesh
  // assets, which derive their collision data from the visual mesh at registration time.
  const assetCollisionMeshes = new Map<string, CollisionMeshOverride>();

  // Per-asset latest resolution promise.  Doubles as a supersession token: when a
  // hot-reload kicks off a new resolution, an older in-flight resolution that finishes
  // afterward sees a different promise here and drops its result.
  const assetResolutions = new Map<string, Promise<void>>();

  // The geoscript worker hosts Manifold (used for convex-hull derivation) alongside the
  // geoscript runtime.  Acquire it lazily — only if some asset actually needs the worker
  // (geoscript/csg assets or assets with `colliderShape: 'convexHull'`).
  const needsExecutor =
    Object.values(levelDef.assets).some(
      def =>
        def.type === 'geoscript' ||
        def.type === 'csg' ||
        def.type === 'geotoyComposition' ||
        def.colliderShape === 'convexHull'
    ) || Object.values(levelDef.textures ?? {}).some(isGeotoyProcTexture);
  const sharedExecutor: GeoscriptExecutor | undefined = needsExecutor
    ? viz.getGeoscriptExecutor()
    : undefined;

  /**
   * Adopt `mesh` as the asset's prototype and (if its `colliderShape` requires it) kick
   * off async computation of its collision hull.  Returns a single promise that resolves
   * when the asset is fully ready — i.e., the collision hull (if any) has landed and
   * physics registration may proceed.
   *
   * Idempotent and supersession-aware: a newer call wins; results from an older in-flight
   * call are dropped if they land after a newer call.  Used by initial load, by hot-reload
   * of geo source files, and by the editor's CSG asset re-resolve path.
   */
  const resolveAssetPrototype = (
    assetId: string,
    mesh: THREE.Mesh,
    assetsRef: Record<string, AssetDef> = assetDefs
  ): Promise<void> => {
    assetPrototypes.set(assetId, mesh);
    // Drop any stale hull entry now; will be repopulated below if applicable.
    assetCollisionMeshes.delete(assetId);

    const assetDef = assetsRef[assetId];
    const needsHull = assetDef?.colliderShape === 'convexHull';
    if (!needsHull) {
      const ready = Promise.resolve();
      assetResolutions.set(assetId, ready);
      return ready;
    }
    if (!sharedExecutor) {
      // `needsExecutor` should have flagged this asset, so this is a programming error.
      console.error(`[levelDef] convexHull asset "${assetId}" but no executor available`);
      const ready = Promise.resolve();
      assetResolutions.set(assetId, ready);
      return ready;
    }

    let inputVerts: Float32Array;
    try {
      inputVerts = extractHullInputVertices(mesh.geometry);
    } catch (err) {
      console.warn(`[levelDef] convexHull asset "${assetId}": skipping hull —`, err);
      const ready = Promise.resolve();
      assetResolutions.set(assetId, ready);
      return ready;
    }
    const promise: Promise<void> = sharedExecutor
      .computeConvexHull(inputVerts)
      .then(hull => {
        // Only adopt this result if no newer resolution has superseded it.
        if (assetResolutions.get(assetId) === promise) {
          assetCollisionMeshes.set(assetId, { verts: hull.verts, indices: hull.indices });
        }
      })
      .catch(err => {
        console.error(`[levelDef] Failed to compute convex hull for asset "${assetId}":`, err);
      });
    assetResolutions.set(assetId, promise);
    return promise;
  };

  // Pre-create the group hierarchy synchronously before async asset resolution.
  // Group-parented leaves → their parent `LevelGroup` (unset for root leaves, which parent to the
  // scene); the THREE parent is `group.object`. Async placement reads this to add + splice the leaf.
  const leafParentGroup = new Map<string, LevelGroup>();
  const leafParentObject = (id: string): THREE.Object3D => leafParentGroup.get(id)?.object ?? viz.scene;
  // Sibling index within the parent group, for every group-child node. Lets async leaf placement
  // find the right insertion slot without consulting the runtime def (whose `children` is omitted).
  const inputChildIndex = new Map<string, number>();
  const nodeById = new Map<string, LevelSceneNode>();
  const rootNodes: LevelSceneNode[] = [];
  // Composition placements pre-create an (initially empty) `LevelGroup`; its opaque parts are
  // filled once the tree is baked. The pre-created group is recovered from `nodeById`.
  const isCompositionAsset = (assetKey: string): boolean =>
    levelDef.assets[assetKey]?.type === 'geotoyComposition';

  const preCreateGroups = (
    nodes: (ObjectDef | ObjectGroupDef)[],
    parent: THREE.Object3D,
    parentGroup: LevelGroup | null = null
  ): void => {
    for (let childIx = 0; childIx < nodes.length; childIx += 1) {
      const node = nodes[childIx];
      if (parentGroup) inputChildIndex.set(node.id, childIx);
      if (!isObjectGroup(node) && hasAsset(node) && isCompositionAsset(node.asset)) {
        const group = new THREE.Group();
        applyTransform(group, node);
        parent.add(group);
        const levelGroup: LevelGroup = {
          id: node.id,
          object: group,
          def: {
            id: node.id,
            position: node.position,
            rotation: node.rotation,
            scale: node.scale,
            userData: node.userData,
          },
          children: [],
          generated: isGeneratedDef(node),
          compositionDef: node,
          opaqueParts: [],
        };
        nodeById.set(node.id, levelGroup);
        if (parent === viz.scene) rootNodes.push(levelGroup);
      } else if (isObjectGroup(node)) {
        const group = new THREE.Group();
        applyTransform(group, node);
        parent.add(group);
        const { children: _omitChildren, ...body } = node;
        const levelGroup: LevelGroup = {
          id: node.id,
          object: group,
          def: body,
          children: [],
          generated: isGeneratedDef(node),
        };
        nodeById.set(node.id, levelGroup);
        if (parent === viz.scene) rootNodes.push(levelGroup);
        preCreateGroups(node.children, group, levelGroup);
        // Populate children after recursion so they're in the nodeById map
        for (const child of node.children) {
          const childNode = nodeById.get(child.id);
          if (childNode) levelGroup.children.push(childNode);
        }
      } else {
        if (parentGroup) leafParentGroup.set(node.id, parentGroup);
        // Leaf nodes are added to rootNodes/nodeById when placed (onAssetResolved)
      }
    }
  };

  preCreateGroups(levelDef.objects, viz.scene);

  const levelLights: LevelLight[] = [];
  for (const lightDef of levelDef.lights ?? []) {
    const levelLight = createLevelLight(lightDef, quality);
    addLevelLightToScene(viz.scene, levelLight);
    levelLights.push(levelLight);
  }

  const envDef = levelDef.environment;
  if (envDef) {
    if (envDef.kind === 'gradient') {
      const { envMap, background } = generateGradientEnvironment(viz.renderer, {
        skyColor: envDef.skyColor ?? 0xffffff,
        horizonColor: envDef.horizonColor ?? 0x888888,
        groundColor: envDef.groundColor ?? 0x444444,
      });
      setSceneEnvironment(viz.scene, { envMap, intensity: envDef.intensity ?? 1 });
      if (envDef.setBackground !== false) viz.scene.background = background;
    } else {
      // Async so the level load isn't blocked on the image fetch.
      const envLoader = new THREE.ImageBitmapLoader();
      void loadEnvironment(viz.renderer, envLoader, envDef.url).then(
        ({ envMap, background }) => {
          setSceneEnvironment(viz.scene, { envMap, intensity: envDef.intensity ?? 1 });
          if (envDef.setBackground !== false) viz.scene.background = background;
        },
        err => console.error(`[levelDef] Failed to load environment "${envDef.url}":`, err)
      );
    }
  }

  if (levelDef.audio) {
    if (levelDef.audio.sfxDefs) {
      viz.sfxManager.registerSfxDefs(levelDef.audio.sfxDefs);
    }
    for (const loop of levelDef.audio.spatialLoops ?? []) {
      viz.sfxManager.playSpatialLoop(loop.sfx, {
        pos: loop.pos,
        gain: loop.gain,
        playbackRate: loop.playbackRate,
        xfade: loop.xfade,
        filter: loop.filter,
        refDistance: loop.refDistance,
        rolloff: loop.rolloff,
        cullThreshold: loop.cullThreshold,
      });
    }
  }

  let physicsReady = false;
  let resolvePhysicsWorldReady!: (fpCtx: PhysicsContext) => void;
  const physicsWorldReady = new Promise<PhysicsContext>(resolve => {
    resolvePhysicsWorldReady = resolve;
  });

  const maybeRegisterPhysics = (fpCtx: PhysicsContext, levelObj: LevelObject) => {
    if (registeredPhysicsObjects.has(levelObj.id) || !hasAsset(levelObj.def)) {
      return;
    }
    const assetDef = levelDef.assets[levelObj.def.asset!];
    if (resolveNocollide(levelObj.def, assetDef)) {
      return;
    }
    levelObj.entity.nonPermeable ??= assetDef?.nonPermeable;

    // Placement is gated on `resolveAssetPrototype` resolution, so by the time a
    // `levelObj` exists its asset's collision data (if any) is already in the cache.
    const collisionMeshOverride = assetCollisionMeshes.get(levelObj.assetId);
    withWorldSpaceTransform(levelObj.object, mesh =>
      fpCtx.addTriMesh(mesh, 'static', levelObj.entity, collisionMeshOverride)
    );
    registeredPhysicsObjects.add(levelObj.id);
  };

  viz.collisionWorldLoadedCbs.push(fpCtx => {
    physicsReady = true;
    resolvePhysicsWorldReady(fpCtx);
    for (const levelObj of allLevelObjects.values()) {
      maybeRegisterPhysics(fpCtx, levelObj);
    }
  });

  // Material `userData` channels that propagate to the owning Entity if the entity didn't
  // already get an explicit value from the object def.  Centralized so the three sites that
  // bind a material to an entity (placement w/ already-built mat, post-texture build,
  // generated-mat factory) all stay in sync.  Add new propagated channels here.
  const propagateMatUserDataToEntity = (mat: THREE.Material, entity: Entity) => {
    const ud = mat.userData;
    if (ud.boostSurfaceConfig && !entity.boostSurfaceConfig) {
      entity.setBoostSurfaceConfig(ud.boostSurfaceConfig);
    }
    if (ud.climbSurfaceConfig && !entity.climbSurfaceConfig) {
      entity.setClimbSurfaceConfig(ud.climbSurfaceConfig);
    }
    if (ud.externalVelocityGroundDampingFactor && !entity.externalVelocityGroundDampingFactor) {
      entity.setExternalVelocityGroundDampingFactor(ud.externalVelocityGroundDampingFactor);
    }
  };

  /** Entity-side effects of a material (physics class, surface configs, camera permeability) —
   *  applied as soon as the material is known, independent of the visual swap below. */
  const bindMaterialToEntity = (levelObj: LevelObject, mat: THREE.Material) => {
    if (mat instanceof CustomShaderMaterial && mat.materialClass !== undefined) {
      levelObj.entity.setMaterialClass(mat.materialClass);
    }
    propagateMatUserDataToEntity(mat, levelObj.entity);
    if (mat.userData.nonPermeable && levelObj.entity.nonPermeable === undefined) {
      if (levelObj.entity.body) {
        viz.fpCtx!.markBodyNonPermeable(levelObj.entity.body);
      } else {
        levelObj.entity.nonPermeable = true;
      }
    }
  };

  const parallelShaderCompile = viz.renderer.extensions.has('KHR_parallel_shader_compile');

  /** Objects are placed on the placeholder material; the real one is swapped in once its program
   *  has linked on the driver's threads, so the first frame drawing it never blocks on the link. */
  const compiles = new WeakMap<THREE.Material, Map<string, Promise<unknown>>>();

  /** One compile per material × placed geometry set; instances of an asset share geometry. */
  const compileFor = (object: THREE.Object3D, mat: THREE.Material) => {
    const meshes: THREE.Mesh[] = [];
    forEachMesh(object, mesh => meshes.push(mesh));
    const key = meshes.map(m => `${m.geometry.uuid}:${+m.castShadow}${+m.receiveShadow}`).join();
    let byKey = compiles.get(mat);
    if (!byKey) {
      byKey = new Map();
      compiles.set(mat, byKey);
    }
    let compiled = byKey.get(key);
    if (!compiled) {
      const probes = new THREE.Group();
      for (const mesh of meshes) {
        const probe = new THREE.Mesh(mesh.geometry, mat);
        probe.castShadow = mesh.castShadow;
        probe.receiveShadow = mesh.receiveShadow;
        probes.add(probe);
      }
      compiled = viz.renderer.compileAsync(probes, viz.camera, viz.scene);
      byKey.set(key, compiled);
    }
    return compiled;
  };

  const assignWhenCompiled = (levelObj: LevelObject, matName: string, mat: THREE.Material) => {
    const finish = () => {
      if (builtMaterials.get(matName) !== mat) {
        return;
      }
      assignMaterial(levelObj.object, mat);
      const cb = matAssignedCbs.get(matName);
      if (cb) {
        forEachMesh(levelObj.object, cb);
      }
    };
    if (!parallelShaderCompile) {
      finish();
      return;
    }
    // A failed async compile still swaps: the first draw then links synchronously, as before.
    void compileFor(levelObj.object, mat).then(finish, finish);
  };

  // Register a placed leaf into the scene-node bookkeeping (allLevelObjects / nodeById) and splice
  // it into its parent group's children (or rootNodes) at the input-def index.
  const registerLeafNode = (levelObj: LevelObject) => {
    allLevelObjects.set(levelObj.id, levelObj);
    nodeById.set(levelObj.id, levelObj);
    const parentGroup = leafParentGroup.get(levelObj.id);
    if (parentGroup) {
      insertByOrder(parentGroup.children, levelObj, x => inputChildIndex.get(x.id) ?? -1);
    } else {
      insertByOrder(rootNodes, levelObj, x => levelDef.objects.findIndex(o => o.id === x.id));
    }
  };

  // Place an asset-less dash-token marker: a positional anchor that surfaces via `parkourObjects`
  // (and the editor) but creates no static mesh/collision. The dash-token subsystem attaches the
  // animated token visual + physics ghost under this anchor, so it follows the marker's transform.
  const placeMarker = (objDef: ObjectDef) => {
    const marker = buildMarkerMesh(objDef);
    leafParentObject(objDef.id).add(marker);
    const entity = new Entity(viz, objDef.id, marker);
    registerLeafNode({ id: objDef.id, assetId: '', object: marker, def: objDef, generated: false, entity });
  };

  const placeObject = (assetId: string, prototype: THREE.Mesh, objDef: ObjectDef) => {
    const clone = instantiateLevelObject(prototype, objDef, {
      builtMaterials: NO_PREBUILT_MATERIALS,
      fallbackMaterial: LEVEL_PLACEHOLDER_MAT,
    });

    const parent = leafParentObject(objDef.id);
    parent.add(clone);

    const entity = new Entity(viz, objDef.id, clone);
    entity.nonPermeable = resolveNonPermeable(objDef, levelDef.assets[objDef.asset!]);
    if (objDef.parkour?.boostSurface) {
      entity.setBoostSurfaceConfig(objDef.parkour.boostSurface);
    }
    if (objDef.parkour?.climb) {
      entity.setClimbSurfaceConfig(objDef.parkour.climb);
    }
    if (objDef.externalVelocityGroundDampingFactor) {
      entity.setExternalVelocityGroundDampingFactor(objDef.externalVelocityGroundDampingFactor);
    }
    const levelObj: LevelObject = {
      id: objDef.id,
      assetId,
      object: clone,
      def: objDef,
      generated: isGeneratedDef(objDef),
      entity,
    };
    registerLeafNode(levelObj);

    const earlyMat = objDef.material ? builtMaterials.get(objDef.material) : undefined;
    if (earlyMat) {
      bindMaterialToEntity(levelObj, earlyMat);
      assignWhenCompiled(levelObj, objDef.material!, earlyMat);
    }

    // Physics: register immediately if physics is already up, otherwise the batch callback covers it
    if (physicsReady) {
      maybeRegisterPhysics(viz.fpCtx!, levelObj);
    }
  };

  // Place asset-less markers synchronously so they're present in `parkourObjects`/the editor
  // before async asset resolution begins.
  for (const objDef of allLeafDefs) {
    if (!hasAsset(objDef)) {
      placeMarker(objDef);
    }
  }

  // Tracks every initial-load placement chain so the completion barrier can await both
  // the geoscript run *and* the post-resolution hull/placement steps.
  const initialPlacementPromises: Promise<void>[] = [];

  const onAssetResolved = (assetId: string, prototype: THREE.Mesh) => {
    const promise = resolveAssetPrototype(assetId, prototype).then(() => {
      for (const objDef of assetToObjDefs.get(assetId) ?? []) {
        placeObject(assetId, prototype, objDef);
      }
    });
    initialPlacementPromises.push(promise);
  };

  // --- Composition assets: run the tree headlessly, bake meshes, expand each placement ---

  const warnedUnmappedComposition = new Set<string>();
  const levelMaterialNames = new Set(Object.keys(levelDef.materials ?? {}));
  const resolveChildMaterial = (
    def: GeotoyCompositionAssetDef,
    objDef: ObjectDef,
    geotoyName: string,
    assetId: string
  ): string | undefined => {
    const { name, unmapped } = resolveCompositionMaterial(
      levelMaterialNames,
      def.materialMap,
      assetId,
      objDef.material,
      geotoyName
    );
    if (unmapped) {
      const key = `${assetId}:${geotoyName}`;
      if (!warnedUnmappedComposition.has(key)) {
        warnedUnmappedComposition.add(key);
        console.warn(
          `[levelDef] composition "${assetId}": material "${geotoyName}" is unmapped; falling back`
        );
      }
    }
    return name;
  };

  const placeCompositionChild = (
    group: LevelGroup,
    objDef: ObjectDef,
    assetId: string,
    def: GeotoyCompositionAssetDef,
    baked: BakedCompositionMesh,
    childIndex: number
  ) => {
    const levelObj = buildCompositionChild(
      { viz, builtMaterials: NO_PREBUILT_MATERIALS },
      objDef,
      baked,
      childIndex,
      g => resolveChildMaterial(def, objDef, g, assetId)
    );
    levelObj.owner = group;
    group.object.add(levelObj.object);
    levelObj.entity.nonPermeable ??= def.nonPermeable;

    // Object-level surface config applies to every child of a composition placement, taking
    // precedence over material userData (the propagate guards below skip already-set fields).
    if (objDef.parkour?.boostSurface) {
      levelObj.entity.setBoostSurfaceConfig(objDef.parkour.boostSurface);
    }
    if (objDef.parkour?.climb) {
      levelObj.entity.setClimbSurfaceConfig(objDef.parkour.climb);
    }
    if (objDef.externalVelocityGroundDampingFactor) {
      levelObj.entity.setExternalVelocityGroundDampingFactor(objDef.externalVelocityGroundDampingFactor);
    }

    allLevelObjects.set(levelObj.id, levelObj);
    (group.opaqueParts ??= []).push(levelObj);

    const matName = levelObj.def.material;
    if (matName) {
      const list = matToObjIds.get(matName) ?? [];
      list.push(levelObj.id);
      matToObjIds.set(matName, list);
      const builtMat = builtMaterials.get(matName);
      if (builtMat) {
        bindMaterialToEntity(levelObj, builtMat);
        assignWhenCompiled(levelObj, matName, builtMat);
      }
    }

    if (physicsReady) maybeRegisterPhysics(viz.fpCtx!, levelObj);
  };

  // Effective (variant) asset id → base asset id; procedural texture entries reference the base.
  const variantBase = new Map<string, string>();
  for (const [base, vids] of paramVariants.variantsByBase) {
    for (const vid of vids) variantBase.set(vid, base);
  }

  const resolveCompositionAssets = async (): Promise<void> => {
    const compIds = sortedAssetIds.filter(id => assetDefs[id].type === 'geotoyComposition');

    // Standalone geotoy texture entries grouped by run key — one geoscript run per group.
    const textureRunGroups = new Map<string, NonNullable<GeotoyProcTextureDef['run']>>();
    for (const def of procTexPending.values()) {
      if (def.run && !textureRunGroups.has(def.run.key)) textureRunGroups.set(def.run.key, def.run);
    }

    // Terminal failsafe: anything still pending once every run has settled (or when no run
    // could ever produce it) is failed so dependent materials build without the map.
    const finishRemaining = () => {
      for (const texName of procTexPending.keys()) {
        console.error(`[levelDef] procedural texture "${texName}" was never produced by any run`);
      }
      failProceduralTextures(() => true);
    };

    if (compIds.length === 0 && textureRunGroups.size === 0) {
      finishRemaining();
      return;
    }
    if (!sharedExecutor) {
      console.error('[levelDef] geotoy composition runs required but no geoscript executor available');
      failProceduralTextures(() => true);
      return;
    }

    const compRuns = new Map<string, ReturnType<typeof buildCompositionAssetRunInputs>>();
    const compJobs: GeoscriptJob[] = compIds.map(id => {
      const def = assetDefs[id] as GeotoyCompositionAssetDef;
      if (def.rootNodeName) {
        console.warn(
          `[levelDef] composition "${id}": rootNodeName scoping is not supported in v1; importing the whole tree`
        );
      }
      const run = buildCompositionAssetRunInputs(def, def.inputs);
      compRuns.set(id, run);
      const includePrelude = !def.preludeEjected;
      return {
        id,
        modules: run.modules,
        code: run.code,
        includePrelude,
        preludeKind: run.preludeKind,
        tabAmbients: run.tabAmbients,
        rootModuleName: run.rootModuleName,
        textureParams: run.textureParams,
        gizmoValues: run.gizmoValues,
        asyncDeps: def._meta?.asyncDeps?.filter(d => d !== 'text_to_path') ?? [],
        runtimeMs: def._meta?.runtimeMs,
        collectMetadata: dev && !variantBase.has(id) && shouldCollectMeta(def, run.modules, includePrelude),
        textureDetail: 'gpu',
        availableMaterials: def.materialNames ?? [],
        defaultMaterialName: def.defaultMaterialName ?? null,
        materialAttrs: compositionMaterialAttrs(def, variantBase.get(id) ?? id, levelDef.materials),
      };
    });

    const texRunJobId = (key: string) => `__geotoyTexRun__:${key}`;
    const texRunJobs: GeoscriptJob[] = [...textureRunGroups.entries()].map(([key, group]) => {
      const [root, ...deps] = group.tabs;
      const run = buildCompositionRunInputs(root, deps, group.inputs);
      return {
        id: texRunJobId(key),
        modules: run.modules,
        code: run.code,
        includePrelude: false,
        preludeKind: run.preludeKind,
        tabAmbients: run.tabAmbients,
        rootModuleName: run.rootModuleName,
        textureParams: run.textureParams,
        gizmoValues: run.gizmoValues,
        asyncDeps: [],
        collectMetadata: false,
        textureDetail: 'gpu',
        availableMaterials: [],
        defaultMaterialName: null,
      };
    });

    const promises = sharedExecutor.submit([...compJobs, ...texRunJobs]);
    const metaUpdates: Record<string, GeoscriptAssetMeta> = {};
    try {
      await Promise.all([
        ...compIds.map(id =>
          promises.get(id)!.then(res => {
            if (res.error) {
              // Don't fail the asset's pending textures here — a sibling variant run of the
              // same base asset may still supply them; the terminal sweep covers total failure.
              console.error(`[levelDef] composition asset "${id}" error:`, res.error);
              return;
            }
            const def = assetDefs[id] as GeotoyCompositionAssetDef;
            if (res.meta) {
              const run = compRuns.get(id)!;
              const updated = computeUpdatedMeta(
                def._meta,
                res.meta,
                run.modules,
                !def.preludeEjected,
                def.inputs
              );
              if (JSON.stringify(updated) !== JSON.stringify(def._meta)) {
                metaUpdates[id] = updated;
              }
            }
            const treeId = def.treeId ?? 'main';
            const controls = normalizeCompositionRunOutputs(res.controls, treeId);
            const gizmos = normalizeCompositionRunOutputs(res.gizmos, treeId);
            warnUnmatchedInputs(id, def.inputs, controls, gizmos);
            if (controls.length > 0) assetControls.set(id, controls);
            if (gizmos.length > 0) assetGizmos.set(id, gizmos);
            const baked = bakeCompositionMeshes(def.tree, res.objects, treeId);
            compositionBaked.set(id, baked);
            if (baked.length === 0) console.warn(`[levelDef] composition asset "${id}" produced no meshes`);
            if (characterSink && id === characterSink.id) {
              const materialOverride = { material: characterDef?.material } as ObjectDef;
              characterSink.resolve({
                meshes: baked.map(bm => {
                  const mesh = new THREE.Mesh(bm.geometry, LEVEL_PLACEHOLDER_MAT);
                  mesh.applyMatrix4(bm.matrix);
                  return {
                    mesh,
                    materialName: resolveChildMaterial(def, materialOverride, bm.materialName, id),
                  };
                }),
                // bone chains are taken as rendered; author them in the composition's root space
                chains: chainsFromRunObjects(res.objects),
              });
            }
            // First successful run (base or variant) supplies the asset's procedural textures.
            const baseId = variantBase.get(id) ?? id;
            consumeRunTextures(res.objects, d => d.asset === baseId, `composition asset "${id}"`);
            for (const objDef of assetToObjDefs.get(id) ?? []) {
              const group = nodeById.get(objDef.id);
              if (!group || !isCompositionNode(group)) continue;
              baked.forEach((bm, i) => placeCompositionChild(group, objDef, baseId, def, bm, i));
            }
          })
        ),
        ...[...textureRunGroups.keys()].map(key =>
          promises.get(texRunJobId(key))!.then(res => {
            if (res.error) {
              console.error(`[levelDef] geotoy texture run "${key}" error:`, res.error);
              failProceduralTextures(d => d.run?.key === key);
              return;
            }
            consumeRunTextures(res.objects, d => d.run?.key === key, `geotoy texture run "${key}"`);
          })
        ),
      ]);
    } finally {
      finishRemaining();
    }
    postAssetMeta(viz.sceneName, metaUpdates);
  };

  const tryBuildMaterial = (matName: string) => {
    const pending = matTexPending.get(matName);
    if (!pending || pending.size > 0) return;

    const def = levelDef.materials![matName];
    const texMap = matTexLoaded.get(matName)!;
    const mat = buildMaterial(def, texMap);
    builtMaterials.set(matName, mat);

    for (const objId of matToObjIds.get(matName) ?? []) {
      const levelObj = allLevelObjects.get(objId);
      if (levelObj) {
        bindMaterialToEntity(levelObj, mat);
        assignWhenCompiled(levelObj, matName, mat);
      }
    }
  };

  // For materials with no texture dependencies, they can be built immediately.
  for (const matName of Object.keys(levelDef.materials ?? {})) {
    tryBuildMaterial(matName);
  }

  // --- Start texture fetches ---

  const texturePool = new TextureFetchPool(8, 3);
  const textureEntries = Object.entries(levelDef.textures ?? {});

  // Geotoy-procedural entries resolve from geoscript runs (the owning composition asset's bake,
  // or a standalone texture run) rather than URL fetches. Settled inside the composition-run
  // phase, which `objects`/`complete` already await.
  const procTexPending = new Map<string, GeotoyProcTextureDef>();
  for (const [texName, texDef] of textureEntries) {
    if (isGeotoyProcTexture(texDef)) procTexPending.set(texName, texDef);
  }

  /** Adopt (or on `null`, give up on) a pending procedural texture, unblocking its materials. */
  const finishProceduralTexture = (texName: string, tex: THREE.Texture | null) => {
    if (!procTexPending.delete(texName)) return;
    if (tex) {
      viz.renderer.initTexture(tex);
      loadedTextures.set(texName, tex);
    }
    for (const [matName, pending] of matTexPending) {
      if (pending.has(texName)) {
        pending.delete(texName);
        if (tex) matTexLoaded.get(matName)!.set(texName, tex);
        // Contained: a build throw (e.g. a custom uniform whose texture failed) must not
        // reject the composition-run chain and take mesh placement down with it.
        try {
          tryBuildMaterial(matName);
        } catch (err) {
          console.error(`[levelDef] building material "${matName}" failed:`, err);
        }
      }
    }
  };

  const failProceduralTextures = (pred: (def: GeotoyProcTextureDef) => boolean) => {
    for (const [texName, def] of [...procTexPending]) {
      if (pred(def)) finishProceduralTexture(texName, null);
    }
  };

  /** Settle every pending procedural texture matching `pred` from a run's texture outputs. */
  const consumeRunTextures = (
    objects: GeneratedObject[],
    pred: (def: GeotoyProcTextureDef) => boolean,
    runLabel: string
  ) => {
    const texOuts = objects.filter((o): o is GeneratedTexture => o.type === 'texture');
    for (const [texName, def] of [...procTexPending]) {
      if (!pred(def)) continue;
      // Last match wins, mirroring Geotoy's registry upload loop (later renders overwrite).
      // Slot-kind fidelity: a `stack` flag from the authoring handle must match the output's.
      let match: GeneratedTexture | undefined;
      for (const t of texOuts) {
        const sep = t.sourceModule.indexOf(':');
        if (
          sep > 0 &&
          t.sourceModule.slice(0, sep) === def.tab &&
          t.name === def.output &&
          (def.stack === undefined || t.layers > 1 === def.stack)
        ) {
          match = t;
        }
      }
      if (!match) {
        console.error(
          `[levelDef] ${runLabel} produced no texture output "${def.output}" from tab "${def.tab}" for texture "${texName}"`
        );
      }
      let tex: THREE.Texture | null = null;
      if (match) {
        try {
          tex = createGeneratedTexture(match);
        } catch (err) {
          console.error(`[levelDef] materializing procedural texture "${texName}" failed:`, err);
        }
      }
      finishProceduralTexture(texName, tex);
    }
  };

  const textureFetchPromises = textureEntries
    .filter((e): e is [string, TextureDef] => !isGeotoyProcTexture(e[1]))
    .map(([texName, texDef]) =>
      texturePool.load(texDef, texName, heightOnlyTextures.has(texName)).then(
        tex => {
          // Upload to GPU immediately so cost is spread across the loading window
          // rather than spiking on the first render frame after loadingComplete resolves.
          viz.renderer.initTexture(tex);
          loadedTextures.set(texName, tex);

          // Mark this texture as loaded in every material that references it
          for (const [matName, pending] of matTexPending) {
            if (pending.has(texName)) {
              pending.delete(texName);
              matTexLoaded.get(matName)!.set(texName, tex);
              tryBuildMaterial(matName);
            }
          }
        },
        err => {
          console.error(`[levelDef] Texture "${texName}" failed after all retries:`, err);
          // Still advance: remove from pending sets so materials aren't blocked forever
          for (const [matName, pending] of matTexPending) {
            if (pending.has(texName)) {
              pending.delete(texName);
              tryBuildMaterial(matName);
            }
          }
        }
      )
    );

  // --- Topo-sort assets for dependency ordering ---

  const sortedAssetIds = dev
    ? topoSortAssets(assetDefs)
    : topoSortAssets(assetDefs).filter(id => reachableAssets.has(id));

  // --- Resolve gltf assets immediately (sync) ---

  for (const assetId of sortedAssetIds) {
    const assetDef = assetDefs[assetId];
    if (assetDef.type !== 'gltf') continue;
    const src = loadedWorld.getObjectByName(assetDef.meshName);
    if (!src) {
      console.warn(
        `[levelDef] gltf asset "${assetId}": mesh "${assetDef.meshName}" not found in loadedWorld`
      );
      continue;
    }
    if (!(src instanceof THREE.Mesh)) {
      throw new Error(
        `[levelDef] gltf asset "${assetId}": "${assetDef.meshName}" resolved to ${src.type}, expected Mesh`
      );
    }
    onAssetResolved(assetId, src);
  }

  const geoscriptDone = resolveScriptAssets(
    sortedAssetIds,
    assetDefs,
    onAssetResolved,
    viz.sceneName,
    sharedExecutor,
    paramVariants.variantIds,
    assetControls,
    assetGizmos,
    characterSink
  );

  // Each worker job is atomic from reset through extraction, so both batches can be in flight.
  const compositionsDone = resolveCompositionAssets();

  // `geoscriptDone` resolves after every `onAssetResolved` has been called (so every
  // `initialPlacementPromises` entry exists); awaiting those + composition expansion then
  // gives us "all assets resolved + all hulls computed + all objects placed".
  const objectsPromise: Promise<LevelObject[]> = Promise.all([geoscriptDone, compositionsDone])
    .then(() => Promise.all(initialPlacementPromises))
    .then(() => Array.from(allLevelObjects.values()));
  const physicsRegistrationComplete = Promise.all([objectsPromise, physicsWorldReady]).then(
    ([levelObjects, fpCtx]) => {
      for (const levelObj of levelObjects) {
        maybeRegisterPhysics(fpCtx, levelObj);
      }
    }
  );
  viz.registerPhysicsStartupBarrier(physicsRegistrationComplete);

  // Fit any `shadow.auto` directional lights to the placed geometry. Registered as a startup
  // barrier so it lands before the one-shot shadow-map bake in the default postprocessing pipeline.
  viz.registerPhysicsStartupBarrier(
    objectsPromise.then(() =>
      fitAutoShadowFrustaFromScene(
        viz.scene,
        levelLights.map(l => l.light)
      )
    )
  );

  // Register level-def parkour trigger entities (jump pads / boost zones) once physics is up and
  // every object is placed. These ride the owning object's world transform; asset-less objects act
  // as invisible markers. Dash-token entities are realized separately by the parkour subsystem.
  // `mesh` regions reuse the placed asset mesh (its world transform + geometry); primitives are
  // positioned by the object's decomposed world pos/quat. Returns null (with a warn) when a `mesh`
  // region has no asset mesh to build from.
  const parkourRegionToContact = (
    region: ParkourRegion,
    objDef: ObjectDef,
    obj: THREE.Object3D,
    pos: THREE.Vector3,
    quat: THREE.Quaternion
  ): ContactRegion | null => {
    switch (region.shape) {
      case 'box':
        return {
          type: 'box',
          pos: pos.clone(),
          halfExtents: new THREE.Vector3(...region.halfExtents),
          quat: quat.clone(),
        };
      case 'sphere':
        return { type: 'sphere', pos: pos.clone(), radius: region.radius };
      case 'mesh':
        if (!hasAsset(objDef) || !(obj instanceof THREE.Mesh)) {
          console.warn(
            `[loadLevelDef] parkour "${objDef.id}" mesh-shaped region has no asset mesh — skipping`
          );
          return null;
        }
        switch (region.collider ?? 'trimesh') {
          case 'convexHull':
            return { type: 'convexHull', mesh: obj };
          case 'aabb':
            return { type: 'aabb', mesh: obj };
          default:
            return { type: 'mesh', mesh: obj, margin: region.margin };
        }
    }
  };

  const parkourEntitiesComplete = Promise.all([objectsPromise, physicsWorldReady]).then(([, fpCtx]) => {
    const pos = new THREE.Vector3();
    const quat = new THREE.Quaternion();
    const scl = new THREE.Vector3();
    for (const objDef of allLeafDefs) {
      const entities = objDef.parkour?.entities;
      if (!entities?.length) continue;
      const levelObj = allLevelObjects.get(objDef.id);
      if (!levelObj) continue;
      levelObj.object.updateWorldMatrix(true, false);
      levelObj.object.matrixWorld.decompose(pos, quat, scl);
      for (const ent of entities) {
        if (ent.kind !== 'jumpPad' && ent.kind !== 'boostZone') continue;
        const region = parkourRegionToContact(ent.region, objDef, levelObj.object, pos, quat);
        if (!region) continue;
        if (ent.kind === 'jumpPad') {
          const direction =
            ent.direction === 'matchMeshRotation'
              ? new THREE.Vector3(0, 1, 0).applyQuaternion(quat).normalize()
              : new THREE.Vector3(...(ent.direction ?? [0, 1, 0])).normalize();
          fpCtx.addJumpPad(region, {
            baseImpulse: ent.baseImpulse,
            speedScaling: ent.speedScaling,
            cooldownSeconds: ent.cooldownSeconds ?? 0.15,
            direction,
            useExternalVelocity: ent.useExternalVelocity,
          });
        } else {
          const [dx, dy, dz] = ent.direction;
          fpCtx.addBoostZone(region, {
            strength: ent.strength,
            directionalBias: ent.directionalBias,
            direction: new THREE.Vector3(dx, dy, dz).normalize(),
          });
        }
      }
    }
  });
  viz.registerPhysicsStartupBarrier(parkourEntitiesComplete);

  const completePromise: Promise<void> = Promise.all([objectsPromise, ...textureFetchPromises]).then(
    () => void 0
  );

  // Editor-selectable bridge: visuals registered before the (dev-only) editor exists are buffered,
  // then drained once it's created. No-op in production.
  let forwardEditorSelectable: ((visual: THREE.Object3D) => void) | null = null;
  const pendingEditorSelectables: THREE.Object3D[] = [];
  const registerEditorSelectable = (visual: THREE.Object3D) => {
    if (!dev) return;
    if (forwardEditorSelectable) forwardEditorSelectable(visual);
    else pendingEditorSelectables.push(visual);
  };

  if (dev) {
    // Mutable shadow of the expanded asset record, kept current as geo files are hot-reloaded.
    const mutableAssets: Record<string, AssetDef> = { ...assetDefs };

    objectsPromise.then(() =>
      import('./LevelEditor.svelte').then(({ initLevelEditor }) => {
        const editor = initLevelEditor({
          viz,
          objects: allLevelObjects,
          levelName: viz.sceneName,
          prototypes: assetPrototypes,
          builtMaterials,
          loadedTextures,
          levelDef,
          rootNodes,
          nodeById,
          levelLights,
          assetCollisionMeshes,
          resolveAssetPrototype,
          compositionBaked,
          effectiveAssetId,
          assetControls,
          assetGizmos,
        });

        forwardEditorSelectable = visual => editor.registerExternalSelectable(visual);
        for (const visual of pendingEditorSelectables) editor.registerExternalSelectable(visual);
        pendingEditorSelectables.length = 0;

        // Subscribe to geo file changes for in-place hot reload.
        const sse = new EventSource(`/level_editor/${viz.sceneName}/geo-watch`);
        sse.addEventListener('geo-change', async (event: Event) => {
          const { assetId, code } = JSON.parse((event as MessageEvent).data) as {
            assetId: string;
            code: string;
          };
          console.log(`[levelDef] Hot reloading geo asset "${assetId}"`);

          // Update the code in our mutable shadow.  Preserve every field that affects
          // physics/collision derivation (notably `colliderShape`) so a hot-reload of a
          // `convexHull` asset doesn't get demoted back to trimesh after the swap.
          const existing = mutableAssets[assetId];
          if (!existing || existing.type !== 'geoscript') return;
          mutableAssets[assetId] = levelDef.assets[assetId] = { ...existing, code };
          for (const vid of paramVariants.variantsByBase.get(assetId) ?? []) {
            mutableAssets[vid] = paramVariants.synthesize(mutableAssets[assetId], vid);
          }

          // Re-run the changed asset and everything that transitively depends on it,
          // plus the param variants of every affected asset.
          const affected = getDownstreamAssets(assetId, buildReverseDeps(mutableAssets));
          for (const id of [...affected]) {
            for (const vid of paramVariants.variantsByBase.get(id) ?? []) affected.add(vid);
          }
          const isStaleEditorVariant = (eid: string) => {
            const at = eid.lastIndexOf('@');
            return at > 0 && !paramVariants.variantIds.has(eid) && affected.has(eid.slice(0, at));
          };
          for (const eid of [...assetPrototypes.keys()]) {
            if (isStaleEditorVariant(eid)) assetPrototypes.delete(eid);
          }
          for (const levelObj of allLevelObjects.values()) {
            if (isStaleEditorVariant(levelObj.assetId)) editor.paramResolver.queueRebuild(levelObj);
          }

          const sortedAffected = topoSortAssets(mutableAssets).filter(
            id =>
              affected.has(id) && (mutableAssets[id].type === 'geoscript' || mutableAssets[id].type === 'csg')
          );
          if (sortedAffected.length === 0) return;

          await resolveScriptAssets(
            sortedAffected,
            mutableAssets,
            (id, newPrototype) => {
              // Adopt the new prototype + recompute its hull (if any) before swapping
              // instances so syncPhysics picks up the new hull rather than a stale one.
              resolveAssetPrototype(id, newPrototype, mutableAssets).then(() => {
                for (const levelObj of allLevelObjects.values()) {
                  if (levelObj.assetId !== id) continue;

                  const clone = instantiateLevelObject(newPrototype, levelObj.def, {
                    builtMaterials,
                    fallbackMaterial: LEVEL_PLACEHOLDER_MAT,
                  });
                  replaceLeafInstance(editor, levelObj, clone);
                }
              });
            },
            viz.sceneName,
            sharedExecutor,
            paramVariants.variantIds,
            assetControls,
            assetGizmos
          );
        });

        viz.registerDestroyedCb(() => sse.close());
      })
    );
  }

  const parkourObjectsPromise = objectsPromise.then(levelObjects =>
    levelObjects.filter(obj => obj.def.parkour != null)
  );

  const emissiveBypassMeshesPromise = completePromise.then(() => {
    const collectMeshes = (pred: (matDef: NonNullable<LevelDef['materials']>[string]) => boolean) => {
      const out: THREE.Mesh[] = [];
      for (const levelObj of allLevelObjects.values()) {
        const matName = levelObj.def.material;
        if (!matName) continue;
        const matDef = levelDef.materials?.[matName];
        if (!matDef || !pred(matDef)) continue;
        forEachMesh(levelObj.object, mesh => out.push(mesh));
      }
      return out;
    };

    const meshes = collectMeshes(matDef => !!matDef.emissiveBypass);
    if (meshes.length > 0) {
      const bypassPass = viz.postprocessingController?.emissiveBypassPass;
      if (bypassPass) {
        for (const mesh of meshes) {
          bypassPass.addBypassMesh(mesh);
        }
      } else {
        console.warn(
          `[loadLevelDef] ${meshes.length} mesh(es) have emissiveBypass=true but no emissive bypass pass is configured. ` +
            `They will render normally without bypass treatment.`
        );
      }
    }

    const inlineMeshes = collectMeshes(
      matDef => matDef.type === 'customShader' && !!matDef.inlineEmissiveBypass
    );
    if (inlineMeshes.length > 0) {
      const inlinePass = viz.postprocessingController?.inlineEmissivePass;
      if (inlinePass) {
        for (const mesh of inlineMeshes) {
          inlinePass.addMesh(mesh);
        }
      } else {
        console.warn(
          `[loadLevelDef] ${inlineMeshes.length} mesh(es) have inlineEmissiveBypass=true but no inline emissive pass is configured. ` +
            `They will render normally without bypass treatment.`
        );
      }
    }

    viz.postprocessingController?.rescanPomMeshes();
    viz.postprocessingController?.rescanTransparentMeshes();
    return meshes;
  });

  const setMaterialFactories = (factories: Record<string, (viz: Viz) => MaterialFactoryResult>) => {
    for (const matName of [...pendingGeneratedMats]) {
      const factory = factories[matName];
      if (!factory) continue;
      pendingGeneratedMats.delete(matName);
      const result = factory(viz);
      const mat = result instanceof THREE.Material ? result : result.material;
      if (!(result instanceof THREE.Material)) {
        matAssignedCbs.set(matName, result.onAssigned);
      }
      const matDef = levelDef.materials![matName];
      if (matDef.type === 'generated') {
        stampMaterialMetaUserData(matDef, mat);
      }
      builtMaterials.set(matName, mat);
      for (const objId of matToObjIds.get(matName) ?? []) {
        const levelObj = allLevelObjects.get(objId);
        if (levelObj) {
          bindMaterialToEntity(levelObj, mat);
          assignWhenCompiled(levelObj, matName, mat);
        }
      }
    }
  };

  // --- Behavior / entity wiring ---

  const setSceneRuntime = (runtime: SceneRuntime, sceneName: string) => {
    // Collect all leaf ObjectDefs that have behaviors or spawner defined
    const behaviorDefs = allLeafDefs.filter(d => d.behaviors?.length || d.spawner);

    // Lazy-load the virtual behaviors module only when actually needed. If there are no
    // behaviors to wire this turns into a no-op, but we still register the barrier so
    // the "scene runtime is fully wired before physics ticks" invariant holds uniformly.
    const behaviorsModuleP =
      behaviorDefs.length === 0
        ? Promise.resolve({} as Record<string, BehaviorFn>)
        : import('virtual:behaviors').then(m => m.default as Record<string, BehaviorFn>);

    const behaviorWiringComplete = Promise.all([objectsPromise, physicsWorldReady, behaviorsModuleP]).then(
      ([, , behaviorsModule]) => {
        const resolveBehaviorFn = (fnName: string): BehaviorFn | null => {
          // Try level-local first, then shared
          return behaviorsModule[`${sceneName}__${fnName}`] ?? behaviorsModule[fnName] ?? null;
        };

        const resolveBehaviorSpecs = (
          specs: BehaviorSpec[]
        ): { fn: BehaviorFn; params: Record<string, unknown> }[] => {
          const resolved: { fn: BehaviorFn; params: Record<string, unknown> }[] = [];
          for (const spec of specs) {
            const fn = resolveBehaviorFn(spec.fn);
            if (!fn) {
              console.warn(`[loadLevelDef] Unknown behavior "${spec.fn}" — skipping`);
              continue;
            }
            resolved.push({ fn, params: spec.params ?? {} });
          }
          return resolved;
        };

        for (const objDef of behaviorDefs) {
          const levelObj = allLevelObjects.get(objDef.id);
          if (!levelObj) {
            console.warn(`[loadLevelDef] Object "${objDef.id}" has behaviors but was not placed — skipping`);
            continue;
          }

          if (objDef.spawner) {
            const childBehaviors = resolveBehaviorSpecs(objDef.spawner.behaviors ?? []);
            runtime.registerSpawner(objDef.id, levelObj.object, {
              interval: objDef.spawner.interval,
              initialDelay: objDef.spawner.initialDelay,
              behaviors: childBehaviors,
            });
          } else if (objDef.behaviors) {
            const resolved = resolveBehaviorSpecs(objDef.behaviors);
            if (resolved.length === 0) continue;

            // Promote the entity's body to kinematic so behaviors can drive it
            // via setTransform without the physics engine fighting back.
            if (levelObj.entity.body) {
              levelObj.entity.body.setCollisionFlags(2); // CF_KINEMATIC_OBJECT
              levelObj.entity.body.setActivationState(4); // DISABLE_DEACTIVATION
            }

            const entity = runtime.adoptEntity(levelObj.entity);

            for (const { fn, params } of resolved) {
              const behavior = fn(params, entity, runtime);
              entity.addBehavior(behavior);
            }
          }
        }
      }
    );

    // Register as a startup barrier so physics doesn't tick until behaviors are wired
    viz.registerPhysicsStartupBarrier(behaviorWiringComplete);
  };

  loadLevelParticles(viz, levelDef.particles ?? [], quality, loadedTextures, completePromise);
  // All uploaded on arrival, and every level material is built by now; the editor rebuilds from them.
  if (!dev) void completePromise.then(() => loadedTextures.forEach(releaseTextureSource));

  return {
    objects: objectsPromise,
    complete: completePromise,
    prototypes: assetPrototypes,
    builtMaterials,
    loadedTextures,
    rootNodes,
    nodeById,
    lights: levelLights,
    parkourObjects: parkourObjectsPromise,
    character: characterPromise,
    emissiveBypassMeshes: emissiveBypassMeshesPromise,
    setMaterialFactories,
    setSceneRuntime,
    registerEditorSelectable,
  };
};
