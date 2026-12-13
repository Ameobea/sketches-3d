import * as Comlink from 'comlink';

import { isWasmTrap } from './wasmTrap';

import {
  compute_convex_hull_mesh,
  getManifoldHelperDep,
  initManifoldWasm,
  manifoldCommittedBytes,
  manifoldParFault,
  setManifoldModule,
  setManifoldWasmURL,
} from './manifold';
import type {
  RenderedMeshPayload,
  RenderedTexturePayload,
  TextureDetail,
  WorkerRunJob,
  WorkerRunPayload,
} from './runner/types';
import * as Geoscript from 'src/viz/wasmComp/geoscript_repl';
import type { VertexAttrType } from 'src/viz/shaders/customShader.types';

import { initGeodesics, setGeodesicsWasmURL } from './geodesics';
import { cgalCommittedBytes, initCGAL, setCGALWasmURL } from 'src/viz/wasm/cgal/cgal';
import { clipper2CommittedBytes, initClipper2, setClipper2WasmURL } from 'src/viz/wasm/clipper2/clipper2';
import { initUVUnwrap, setUVUnwrapWasmURL } from './uvUnwrap';
import { initUVSolvers, setUVSolversWasmURL } from './uvSolvers';
import { imageDataBeginRun, initImageData } from './imageData';
import { initModelData, setModelDataURLs } from './modelData';
import { textToSvg } from './text_to_path';
import { initMeshopt } from './meshopt';
import type { GeoscriptWorkerWasmURLs } from 'src/viz/wasmComp/wasmAssetURLs';
import { acquireCore, releaseCores, type CoreTokens } from './coreTokens';
import { coreFreed, setKernelHost, setKernelTokens, type HelperCtl, type HelperDep } from './kernelHost';
import { noteMemory, type MemLedger } from './memLedger';
import { PRELOADABLE_ASYNC_DEPS } from './asyncDepBits';
import { failureMessage, serveParRegion, setParOwner, type ParRegion } from './parRegion';

// Wasm asset URLs are passed in by the main thread via `init()` (not imported
// with `?url` here) so Vite emits each wasm only into the main bundle's asset
// graph.  This keeps the URL the worker fetches identical to the one preloaded
// by `<link rel=preload>` in the scene route's HTML.
let geoscriptReplWasmURL: string | null = null;

let geoscriptModule: WebAssembly.Module | null = null;
let cores: { tokens: CoreTokens; owner: number } | null = null;
let trapped = false;
const wasm = Promise.withResolvers<Geoscript.InitOutput>();

const initGeoscript = async (module?: WebAssembly.Module) => {
  if (!geoscriptReplWasmURL) {
    throw new Error('geoscript_repl wasm URL not set; pass urls to worker init()');
  }
  // With the `<link rel="preload">` from the scene route, the fetch is a cache hit.
  geoscriptModule = module ?? (await WebAssembly.compileStreaming(fetch(geoscriptReplWasmURL)));
  wasm.resolve(await Geoscript.default({ module_or_path: geoscriptModule }));
  return Geoscript;
};

const filterNils = <T>(arr: (T | null | undefined)[]): T[] => arr.filter((x): x is T => x != null);

// `console_error_panic_hook` logs the real `panicked at …` message (with location + JS
// stack) to `console.error` synchronously, just before the wasm trap surfaces in JS as a
// bare `RuntimeError: unreachable`. Capture that string here so the actual panic — not the
// useless trap — reaches the caller. The original `console.error` still runs, so worker
// console logging (and anything scraping it, e.g. the headless harness) is unaffected.
let lastWasmPanic: string | null = null;
{
  const orig = console.error.bind(console);
  console.error = (...args: unknown[]) => {
    const first = args[0];
    if (typeof first === 'string' && first.includes('panicked at')) {
      lastWasmPanic = args.map(a => (typeof a === 'string' ? a : String(a))).join(' ');
    }
    orig(...args);
  };
}

/** Prefer the captured Rust panic message over the opaque `unreachable` trap it throws as. */
const enrichWasmError = (err: unknown): Error => {
  const panic = lastWasmPanic;
  lastWasmPanic = null;
  if (panic) {
    const e = new Error(panic);
    e.name = 'WasmPanic';
    return e;
  }
  return err instanceof Error ? err : new Error(String(err));
};

export interface GeoscriptAsyncDeps {
  meshopt?: boolean;
  geodesics?: boolean;
  cgal?: boolean;
  text_to_path?: boolean;
  clipper2?: boolean;
  uv_unwrap?: boolean;
  uv_solvers?: boolean;
  model_data?: boolean;
  image_data?: boolean;
  manifold?: boolean;
}

let kernelDepsWatcher: ((deps: HelperDep[]) => void) | null = null;
const announceKernelDeps = () => {
  const manifold = getManifoldHelperDep();
  if (manifold) kernelDepsWatcher?.([manifold]);
};
const loadManifold = (compiled?: WebAssembly.Module) => initManifoldWasm(compiled).then(announceKernelDeps);

let ledger: { cells: MemLedger; slot: number } | null = null;
/** The big memories only; the other deps' are small and rarely loaded. */
const noteCommitted = async () => {
  if (!ledger) {
    return;
  }
  const own = (await wasm.promise).memory.buffer.byteLength;
  noteMemory(
    ledger.cells,
    ledger.slot,
    own + manifoldCommittedBytes() + cgalCommittedBytes() + clipper2CommittedBytes()
  );
};

/** What the run in progress was told to preload or found it needed: what its peers preload. */
let runDeps = new Set<string>();

const initAsyncDeps = (
  deps: GeoscriptAsyncDeps,
  argsByKey: Partial<Record<keyof GeoscriptAsyncDeps, string[]>>
) => {
  const promises: Promise<void>[] = [];
  if (deps.manifold) promises.push(loadManifold());
  if (deps.meshopt) promises.push(initMeshopt());
  if (deps.geodesics) {
    promises.push(initGeodesics());
  }
  if (deps.cgal) {
    const cgalInit = initCGAL();
    if (cgalInit instanceof Promise) {
      promises.push(cgalInit);
    }
  }
  if (deps.clipper2) {
    const clipperInit = initClipper2();
    if (clipperInit instanceof Promise) {
      promises.push(clipperInit);
    }
  }
  if (deps.uv_unwrap) {
    promises.push(initUVUnwrap());
  }
  if (deps.uv_solvers) {
    promises.push(initUVSolvers());
  }
  if (deps.model_data) {
    promises.push(initModelData(argsByKey.model_data));
  }
  if (deps.image_data) {
    promises.push(initImageData(argsByKey.image_data));
  }
  if (deps.text_to_path) {
    const args = argsByKey.text_to_path;
    if (!args) {
      throw new Error('text_to_path dependency requires arguments');
    }

    const [text, fontFamily, fontSize, fontWeight, fontStyle, letterSpacing] = args;

    const convertedFontWeight = fontWeight
      ? isNaN(Number(fontWeight))
        ? fontWeight
        : Number(fontWeight)
      : undefined;

    promises.push(
      textToSvg(text, {
        fontFamily,
        fontSize: fontSize ? +fontSize : undefined,
        fontWeight: convertedFontWeight,
        fontStyle: (fontStyle || undefined) as 'normal' | 'italic' | 'oblique' | undefined,
        letterSpacing: letterSpacing ? +letterSpacing : undefined,
      })
    );
  }

  if (!promises.length) {
    return null;
  }

  return Promise.all(promises);
};

const depsOf = (names: (keyof GeoscriptAsyncDeps)[]): GeoscriptAsyncDeps =>
  Object.fromEntries(names.map(n => [n, true]));

/** `__GEOTOY_UNINITIALIZED_MODULE__:<dep>[||__||arg…]` → the dep to init before re-running. */
const parseUninitializedDep = (err: string) => {
  const name = /__GEOTOY_UNINITIALIZED_MODULE__:(\w+)/.exec(err)?.[1] as keyof GeoscriptAsyncDeps | undefined;
  if (!name) {
    return null;
  }
  return { name, args: err.includes('||__||') ? err.split('||__||').slice(1) : undefined };
};

const emptyPayload = (error: string, wasmTrap: boolean): WorkerRunPayload => ({
  error,
  wasmTrap,
  asyncDepRetries: 0,
  durationMs: 0,
  usedDepsBitmask: 0,
  phases: { setup: 0, ambient: 0, evalWall: 0, extract: 0 },
  constEvalCache: { entries: 0, bytes: 0, maxBytes: 0 },
  vectorizeReports: [],
  warnings: [],
  meshes: [],
  materials: [],
  paths: [],
  lights: [],
  textures: [],
  gizmos: [],
  controls: [],
});

const ATTR_ARITY = { float: 1, vec2: 2, vec3: 3, vec4: 4 };

type MeshGeom = Pick<RenderedMeshPayload, 'verts' | 'indices' | 'normals' | 'attrs'>;

/** `wanted` = attrs the mesh's material declares, by material id. Throws when the mesh lacks one. */
const extractMesh = (
  ctxPtr: number,
  i: number,
  buffers: Transferable[],
  wanted: (material: string) => Record<string, VertexAttrType>,
  geoms: Map<string, MeshGeom>
): RenderedMeshPayload => {
  const material = Geoscript.geoscript_repl_get_rendered_mesh_material(ctxPtr, i);
  const want = wanted(material);
  const exported: { ix: number; name: string; itemSize: number }[] = [];
  const attrCount = Geoscript.geoscript_repl_get_rendered_mesh_attr_count(ctxPtr, i);
  const availableAttrs: Record<string, number> = {};
  for (let a = 0; a < attrCount; a += 1) {
    const name = Geoscript.geoscript_repl_get_rendered_mesh_attr_name(ctxPtr, i, a);
    const itemSize = Geoscript.geoscript_repl_get_rendered_mesh_attr_arity(ctxPtr, i, a);
    availableAttrs[name] = itemSize;
    if (name in want || Geoscript.geoscript_repl_get_rendered_mesh_attr_listed(ctxPtr, i, a)) {
      exported.push({ ix: a, name, itemSize });
    }
  }
  for (const [name, type] of Object.entries(want)) {
    const have = availableAttrs[name];
    if (have === ATTR_ARITY[type]) {
      continue;
    }
    const where = Geoscript.geoscript_repl_get_rendered_mesh_source_module(ctxPtr, i);
    const names = Object.keys(availableAttrs).join(', ') || 'none';
    throw new Error(
      have === undefined
        ? `Material \`${material}\` reads vertex attribute \`${name}\` (${type}), but a mesh rendered with it${where ? ` in \`${where}\`` : ''} has no such attribute (set it with \`set_attr\`, or remove it from the material's vertex attrs).  Mesh attributes: ${names}`
        : `Material \`${material}\` declares vertex attribute \`${name}\` as ${type}, but the mesh rendered with it${where ? ` in \`${where}\`` : ''} has ${have} component${have === 1 ? '' : 's'} per vertex`
    );
  }
  const geomId = Geoscript.geoscript_repl_get_rendered_mesh_geom_id(ctxPtr, i);
  const geomKey = `${geomId}:${exported.map(a => a.ix).join(',')}`;
  let geom = geoms.get(geomKey);
  if (!geom) {
    geom = {
      verts: Geoscript.geoscript_repl_get_rendered_mesh_vertices(ctxPtr, i),
      indices: Geoscript.geoscript_repl_get_rendered_mesh_indices(ctxPtr, i),
      normals: Geoscript.geoscript_repl_get_rendered_mesh_normals(ctxPtr, i),
      attrs: exported.map(({ ix, name, itemSize }) => ({
        name,
        itemSize,
        data: Geoscript.geoscript_repl_get_rendered_mesh_attr_data(ctxPtr, i, ix),
      })),
    };
    geoms.set(geomKey, geom);
    buffers.push(
      geom.verts.buffer as ArrayBuffer,
      geom.indices.buffer as ArrayBuffer,
      ...geom.attrs.map(a => a.data.buffer as ArrayBuffer)
    );
    if (geom.normals) {
      buffers.push(geom.normals.buffer as ArrayBuffer);
    }
  }
  return {
    geomKey,
    ...geom,
    availableAttrs,
    transform: Geoscript.geoscript_repl_get_rendered_mesh_transform(ctxPtr, i),
    material,
    sourceModule: Geoscript.geoscript_repl_get_rendered_mesh_source_module(ctxPtr, i),
    meshId: Geoscript.geoscript_repl_get_rendered_mesh_id(ctxPtr, i),
  };
};

/** `detail: 'gpu'` skips the host-side-only products (value stats, and the f32 rgba
 *  expansion the 2D preview needs) — level loading uses none of them, and for a stack
 *  they dominate the export. */
const extractTexture = (
  ctxPtr: number,
  i: number,
  detail: TextureDetail,
  buffers: Transferable[]
): RenderedTexturePayload => {
  const [width, height, channels] = Geoscript.geoscript_get_rendered_texture_dims(ctxPtr, i);
  /** 1 for plain outputs; stacks concatenate their slices in `pixels`. */
  const layers = Geoscript.geoscript_get_rendered_texture_layers(ctxPtr, i);
  const stats =
    detail === 'full' ? Geoscript.geoscript_get_rendered_texture_stats(ctxPtr, i) : new Float32Array(0);
  const [minFilter, magFilter, format] = Geoscript.geoscript_get_rendered_texture_gpu_params(ctxPtr, i);
  /** SIMD-encoded in wasm for u8 materialization formats; empty for float formats. */
  const encodedRaw = Geoscript.geoscript_encode_rendered_texture_pixels(ctxPtr, i);
  const encoded = encodedRaw.length ? encodedRaw : undefined;
  // must mirror the wasm export's unset-format resolution
  const encodedFormat = encoded ? format || 'rgba8' : undefined;
  /** See `GeneratedTexture.rgba`. Kept for `rgba32f` even at `gpu` detail: there it *is*
   *  the materialization source, not a preview copy. */
  const rgba =
    channels === 3 && (detail === 'full' || format === 'rgba32f')
      ? Geoscript.geoscript_get_rendered_texture_pixels_rgba(ctxPtr, i)
      : undefined;
  /** A 3-channel output's raw pixels have no consumer: the 2D preview reads `rgba` and
   *  every materialization format reads `encoded` or `rgba` — except r32f/rg32f, which
   *  take channel 0/1 off the raw interleave. Skipping it is the single biggest chunk of
   *  the export for rgb stacks. */
  const rawFloatFormat = format === 'r32f' || format === 'rg32f';
  const pixels =
    (channels === 3 && !rawFloatFormat) || (detail === 'gpu' && encoded)
      ? undefined
      : Geoscript.geoscript_get_rendered_texture_pixels(ctxPtr, i);
  buffers.push(
    ...filterNils([pixels?.buffer, encoded?.buffer, rgba?.buffer, stats.buffer]).map(b => b as ArrayBuffer)
  );
  return {
    width,
    height,
    channels,
    layers,
    pixels,
    encoded,
    encodedFormat,
    rgba,
    name: Geoscript.geoscript_get_rendered_texture_name(ctxPtr, i),
    usage: Geoscript.geoscript_get_rendered_texture_usage(ctxPtr, i),
    wrap: Geoscript.geoscript_get_rendered_texture_wrap(ctxPtr, i),
    sourceModule: Geoscript.geoscript_get_rendered_texture_source_module(ctxPtr, i),
    textureId: Geoscript.geoscript_get_rendered_texture_id(ctxPtr, i),
    minFilter,
    magFilter,
    format,
    stats,
  };
};

/** One attempt, fully synchronous: nothing queued on the worker can interleave with it. */
const runAttempt = (
  ctxPtr: number,
  job: WorkerRunJob
): { payload: WorkerRunPayload; buffers: Transferable[] } => {
  const buffers: Transferable[] = [];
  const tStart = performance.now();
  if (job.clearConstEvalCache) {
    Geoscript.geoscript_repl_clear_const_eval_cache(ctxPtr);
  }
  if (job.materials) {
    Geoscript.geoscript_set_default_material(ctxPtr, job.materials.defaultName ?? undefined);
    Geoscript.geoscript_set_materials(ctxPtr, job.materials.available);
  }
  Geoscript.geoscript_repl_reset(ctxPtr);
  Geoscript.geoscript_repl_set_no_vectorize(ctxPtr, job.vectorize.disabled);
  Geoscript.geoscript_repl_set_verify(ctxPtr, job.vectorize.verify);
  Geoscript.geoscript_repl_set_vectorize_profile(ctxPtr, job.vectorize.profile);
  // Sent even when empty: `set_module_sources` is the only thing that clears the ctx's
  // registered sources, so skipping it would leave a previous run's modules resolvable.
  if (job.modules) {
    const names = Object.keys(job.modules);
    const sources = names.map(name => {
      const kind = job.modulePreludes?.[name];
      return kind
        ? `${Geoscript.geoscript_repl_get_prelude(kind)}\n${job.modules![name]}`
        : job.modules![name];
    });
    Geoscript.geoscript_repl_set_module_sources(ctxPtr, names, sources);
  }
  const tSetup = performance.now();

  lastWasmPanic = null;
  try {
    if (job.thresholdSource) {
      Geoscript.geoscript_repl_set_threshold_directive_source(
        ctxPtr,
        job.thresholdSource.module,
        job.thresholdSource.source
      );
    }
  } catch (rawErr) {
    return { payload: emptyPayload(`${enrichWasmError(rawErr)}`, false), buffers };
  }
  try {
    if (job.tabAmbients) {
      Geoscript.geoscript_repl_set_tab_ambient_scopes(
        ctxPtr,
        job.tabAmbients.map(t => t.tabId),
        job.tabAmbients.map(t => t.preludeKind),
        job.tabAmbients.map(t => t.globalsSource)
      );
    } else if (job.ambientSources?.length === 0) {
      Geoscript.geoscript_repl_clear_ambient_scope(ctxPtr);
    } else if (job.ambientSources) {
      Geoscript.geoscript_repl_set_ambient_scope_from_sources(ctxPtr, job.ambientSources, job.rootModuleName);
    }
  } catch (rawErr) {
    const err = enrichWasmError(rawErr);
    return { payload: emptyPayload(`Error building ambient scope: ${err}`, isWasmTrap(err)), buffers };
  }

  // Always sent so a previous run's handle values / texture params can't leak in.
  const modules: string[] = [];
  const handles: string[] = [];
  const valuesJson: string[] = [];
  for (const [mod, handleMap] of Object.entries(job.gizmoValues)) {
    for (const [handle, v] of Object.entries(handleMap)) {
      modules.push(mod);
      handles.push(handle);
      valuesJson.push(JSON.stringify(v));
    }
  }
  Geoscript.geoscript_repl_set_gizmo_values(ctxPtr, modules, handles, valuesJson);
  Geoscript.geoscript_repl_set_texture_params(
    ctxPtr,
    job.textureParams.map(e => e.tabId),
    job.textureParams.map(e => e.name),
    job.textureParams.map(e => e.minFilter ?? ''),
    job.textureParams.map(e => e.magFilter ?? ''),
    job.textureParams.map(e => e.format ?? '')
  );
  const tAmbient = performance.now();

  let durationMs = 0;
  let usedDepsBitmask = 0;
  lastWasmPanic = null;
  try {
    Geoscript.geoscript_repl_parse_program(ctxPtr, job.code, job.preludeKind);
    if (!Geoscript.geoscript_repl_has_err(ctxPtr)) {
      const start = performance.now();
      Geoscript.geoscript_repl_eval(ctxPtr, job.rootModuleName);
      durationMs = performance.now() - start;
      usedDepsBitmask = Geoscript.geoscript_repl_get_used_async_deps(ctxPtr);
    }
  } catch (rawErr) {
    const err = enrichWasmError(rawErr);
    const message = `Error evaluating code: ${err}`;
    console.error(message, err);
    return { payload: emptyPayload(message, isWasmTrap(err)), buffers };
  }
  const tEval = performance.now();
  const err = Geoscript.geoscript_repl_get_err(ctxPtr);
  if (err) {
    return { payload: emptyPayload(err, false), buffers };
  }

  const runMaterials: WorkerRunPayload['materials'] = JSON.parse(
    Geoscript.geoscript_repl_get_run_materials(ctxPtr)
  );
  const paletteAttrs = job.materialAttrs ?? {};
  // Derived materials inherit their base's attrs; a `vertexAttrs` override replaces them.
  const wantedAttrs = (material: string) => {
    const run = runMaterials.find(m => m.id === material);
    return (
      (run?.overrides.vertexAttrs as Record<string, VertexAttrType> | undefined) ??
      paletteAttrs[run?.base ?? material] ??
      {}
    );
  };
  const meshes: RenderedMeshPayload[] = [];
  const meshCount = Geoscript.geoscript_repl_get_rendered_mesh_count(ctxPtr);
  const geoms = new Map<string, MeshGeom>();
  try {
    for (let i = 0; i < meshCount; i += 1) {
      meshes.push(extractMesh(ctxPtr, i, buffers, wantedAttrs, geoms));
    }
  } catch (err) {
    return { payload: emptyPayload((err as Error).message, false), buffers: [] };
  }
  const paths: WorkerRunPayload['paths'] = [];
  const pathCount = Geoscript.geoscript_get_rendered_path_count(ctxPtr);
  for (let i = 0; i < pathCount; i += 1) {
    const verts = Geoscript.geoscript_get_rendered_path(ctxPtr, i);
    buffers.push(verts.buffer as ArrayBuffer);
    paths.push({
      verts,
      pathId: Geoscript.geoscript_get_rendered_path_id(ctxPtr, i),
      sourceModule: Geoscript.geoscript_get_rendered_path_source_module(ctxPtr, i),
    });
  }
  const lights: WorkerRunPayload['lights'] = [];
  const lightCount = Geoscript.geoscript_get_rendered_light_count(ctxPtr);
  for (let i = 0; i < lightCount; i += 1) {
    lights.push({
      light: JSON.parse(Geoscript.geoscript_get_rendered_light(ctxPtr, i)),
      lightId: Geoscript.geoscript_get_rendered_light_id(ctxPtr, i),
      sourceModule: Geoscript.geoscript_get_rendered_light_source_module(ctxPtr, i),
    });
  }
  const textures: RenderedTexturePayload[] = [];
  const textureCount = Geoscript.geoscript_get_rendered_texture_count(ctxPtr);
  for (let i = 0; i < textureCount; i += 1) {
    textures.push(extractTexture(ctxPtr, i, job.textureDetail, buffers));
  }
  const gizmos: WorkerRunPayload['gizmos'] = [];
  const gizmoCount = Geoscript.geoscript_repl_get_rendered_gizmo_count(ctxPtr);
  for (let i = 0; i < gizmoCount; i += 1) {
    gizmos.push(JSON.parse(Geoscript.geoscript_repl_get_rendered_gizmo(ctxPtr, i)));
  }
  const controls: WorkerRunPayload['controls'] = [];
  const controlCount = Geoscript.geoscript_repl_get_rendered_control_count(ctxPtr);
  for (let i = 0; i < controlCount; i += 1) {
    controls.push(JSON.parse(Geoscript.geoscript_repl_get_rendered_control(ctxPtr, i)));
  }
  const [entries, bytes, maxBytes] = Geoscript.geoscript_repl_get_const_eval_cache_stats(ctxPtr);

  return {
    payload: {
      error: null,
      wasmTrap: false,
      asyncDepRetries: 0,
      durationMs,
      usedDepsBitmask,
      phases: {
        setup: tSetup - tStart,
        ambient: tAmbient - tSetup,
        evalWall: tEval - tAmbient,
        extract: performance.now() - tEval,
      },
      constEvalCache: { entries, bytes, maxBytes },
      vectorizeReports: JSON.parse(Geoscript.geoscript_repl_get_vectorize_reports(ctxPtr)),
      warnings: JSON.parse(Geoscript.geoscript_repl_get_warnings(ctxPtr)),
      meshes,
      materials: runMaterials,
      paths,
      lights,
      textures,
      gizmos,
      controls,
    },
    buffers,
  };
};

/** Deps a program needs but that weren't preloaded surface as a sentinel error; load them and
 *  re-run from scratch. `text_to_path` always takes this route since its args are runtime values. */
const runJobWithRetries = async (ctxPtr: number, job: WorkerRunJob) => {
  imageDataBeginRun();
  runDeps = new Set(job.asyncDeps);
  if (job.asyncDeps?.length) {
    await initAsyncDeps(depsOf(job.asyncDeps), {});
  }
  const tried = new Set<string>();
  for (let asyncDepRetries = 0; ; asyncDepRetries += 1) {
    if (cores) acquireCore(cores.tokens, cores.owner);
    let attempt: ReturnType<typeof runAttempt>;
    try {
      attempt = runAttempt(ctxPtr, job);
    } finally {
      if (cores) {
        releaseCores(cores.tokens, cores.owner, 1);
        coreFreed();
      }
      void noteCommitted();
    }
    const dep = attempt.payload.error ? parseUninitializedDep(attempt.payload.error) : null;
    // A dep that's still missing after its init is one this worker can't provide; surface the error.
    if (!dep || tried.has(dep.name)) {
      attempt.payload.asyncDepRetries = asyncDepRetries;
      return attempt;
    }
    tried.add(dep.name);
    runDeps.add(dep.name);
    await initAsyncDeps({ [dep.name]: true }, dep.args ? { [dep.name]: dep.args } : {});
  }
};

type EagerDeps = Pick<
  GeoscriptAsyncDeps,
  'meshopt' | 'cgal' | 'clipper2' | 'geodesics' | 'uv_unwrap' | 'uv_solvers'
>;

/** Compiled modules handed from a pool's first worker to the rest. */
export interface WorkerModules {
  geoscript: WebAssembly.Module;
  manifold?: WebAssembly.Module;
}

let wasmURLs: GeoscriptWorkerWasmURLs;

/** `lazyManifold` leaves Manifold to load on first use, as any other dep; see `DEP_BIT_MANIFOLD`. */
const init = async (
  urls: GeoscriptWorkerWasmURLs,
  eagerDeps?: EagerDeps,
  modules?: WorkerModules,
  lazyManifold = false
) => {
  wasmURLs = urls;
  geoscriptReplWasmURL = urls.geoscriptRepl;
  setManifoldWasmURL(urls.manifold);
  setCGALWasmURL(urls.cgal);
  setClipper2WasmURL(urls.clipper2);
  setGeodesicsWasmURL(urls.geodesics);
  setUVUnwrapWasmURL(urls.uvUnwrap);
  setUVSolversWasmURL(urls.uvSolvers);
  setModelDataURLs(urls.modelData);

  const eagerInits: Promise<unknown>[] = [];
  if (eagerDeps?.meshopt) eagerInits.push(initMeshopt());
  if (eagerDeps?.cgal) {
    const p = initCGAL();
    if (p instanceof Promise) {
      eagerInits.push(p);
    }
  }
  if (eagerDeps?.clipper2) {
    const p = initClipper2();
    if (p instanceof Promise) {
      eagerInits.push(p);
    }
  }
  if (eagerDeps?.geodesics) {
    eagerInits.push(initGeodesics());
  }
  if (eagerDeps?.uv_unwrap) {
    eagerInits.push(initUVUnwrap());
  }
  if (eagerDeps?.uv_solvers) {
    eagerInits.push(initUVSolvers());
  }

  setManifoldModule(modules?.manifold);
  const [_manifold, repl] = await Promise.all([
    lazyManifold ? null : loadManifold(),
    initGeoscript(modules?.geoscript),
    ...eagerInits,
  ]);
  return repl.geoscript_repl_init();
};

/** A prespawned worker (see `prespawnWorker.ts`) carries its init args in `name` and starts
 *  loading before the main thread's `init()` call, which then just adopts the in-flight promise. */
let initPromise: Promise<number> | null = null;
if (self.name) {
  const { urls, eagerDeps } = JSON.parse(self.name) as {
    urls: GeoscriptWorkerWasmURLs;
    eagerDeps?: EagerDeps;
  };
  initPromise = init(urls, eagerDeps);
  initPromise.catch(() => {});
}

const methods = {
  /** A prespawned worker's in-flight init only knows the deps the page was served with. */
  init: async (
    urls: GeoscriptWorkerWasmURLs,
    eagerDeps?: EagerDeps,
    modules?: WorkerModules,
    lazyManifold = false
  ) => {
    initPromise ??= init(urls, eagerDeps, modules, lazyManifold);
    const [ctxPtr] = await Promise.all([initPromise, eagerDeps && initAsyncDeps(eagerDeps, {})]);
    return ctxPtr;
  },
  setCoreTokens: (tokens: CoreTokens, owner: number) => {
    cores = { tokens, owner };
    setKernelTokens(tokens);
  },
  /** Lets this instance's `par_map` regions reach the peer pool; see `parPeers.ts`. */
  setParPort: (port: MessagePort) =>
    setParOwner({
      port,
      cores: () => cores,
      describe: () => ({
        init: [
          wasmURLs,
          undefined,
          { geoscript: geoscriptModule!, manifold: getManifoldHelperDep()?.module },
          true,
        ],
        deps: PRELOADABLE_ASYNC_DEPS.filter(dep => runDeps.has(dep)),
      }),
    }),
  /** Runs items of another instance's `par_map` until none are left. */
  serveRegion: async (ctxPtr: number, region: ParRegion) => {
    await initAsyncDeps(depsOf(region.deps as (keyof GeoscriptAsyncDeps)[]), {});
    const tried = new Set<string>();
    const trapped = await serveParRegion(
      region,
      cores!,
      head => Geoscript.geoscript_par_peer_open(ctxPtr, head),
      async (item, ix) => {
        for (;;) {
          const result = Geoscript.geoscript_par_peer_item(ctxPtr, item, ix);
          void noteCommitted();
          const error = failureMessage(result);
          const dep = error ? parseUninitializedDep(error) : null;
          if (!dep || tried.has(dep.name)) {
            return result;
          }
          tried.add(dep.name);
          await initAsyncDeps({ [dep.name]: true }, dep.args ? { [dep.name]: dep.args } : {});
        }
      },
      () => Geoscript.geoscript_repl_get_used_async_deps(ctxPtr)
    );
    coreFreed();
    await noteCommitted();
    return { trapped };
  },
  setMemLedger: (cells: MemLedger, slot: number) => {
    ledger = { cells, slot };
  },
  /** What kernel helpers need to attach to this instance; null for a single-threaded build. */
  kernelMemory: async (ctl: HelperCtl, slot: number) => {
    const { memory } = await wasm.promise;
    if (!(memory.buffer instanceof SharedArrayBuffer)) {
      return null;
    }
    setKernelHost(ctl, slot);
    return { module: geoscriptModule!, memory, deps: [] };
  },
  /** Called with the C++ modules whose parallel loops share this instance's helper slot, once
   *  they are loaded. */
  watchKernelDeps: (watcher: (deps: HelperDep[]) => void) => {
    kernelDepsWatcher = watcher;
    announceKernelDeps();
  },
  /** Arms a kernel-helper fault for the failure-path tests; see `geoscript_par_fault`. */
  parFault: async (mode: number, inManifold = false) => {
    if (inManifold) {
      await initManifoldWasm();
      manifoldParFault!(mode);
    } else {
      (await wasm.promise).geoscript_par_fault(mode);
    }
  },
  /** The compiled modules, for instantiating further workers without recompiling. */
  getModules: async (): Promise<WorkerModules> => {
    await initPromise;
    return { geoscript: geoscriptModule!, manifold: getManifoldHelperDep()?.module };
  },
  initAsyncDeps: async (
    deps: GeoscriptAsyncDeps,
    argsByKey: Partial<Record<keyof GeoscriptAsyncDeps, string[]>>
  ) => {
    await initAsyncDeps(deps, argsByKey);
  },
  initAsyncDep: async (name: keyof GeoscriptAsyncDeps, args?: string[]) => {
    const argsByKey: Partial<Record<keyof GeoscriptAsyncDeps, string[]>> = {};
    if (args?.length) {
      argsByKey[name] = args;
    }
    await initAsyncDeps({ [name]: true }, argsByKey);
  },
  clearConstEvalCache: (ctxPtr: number) => {
    Geoscript.geoscript_repl_clear_const_eval_cache(ctxPtr);
  },
  /** Everything a run needs in one message: no per-item round trips, and no queued eval can
   *  reset the ctx between eval and extraction. */
  runJob: async (ctxPtr: number, job: WorkerRunJob) => {
    const { payload, buffers } = await runJobWithRetries(ctxPtr, job);
    return Comlink.transfer(payload, buffers);
  },
  /**
   * Claims units off the shared `claim` counter until none are left, running each unit's jobs
   * back to back and streaming results to `onResult` (a `Comlink.proxy`) without waiting for the
   * main thread. Several workers may be handed the same `units` + `claim`. A wasm trap leaves
   * this instance unusable: returns the ids left unrun in the claimed unit, else `null`; batches
   * that reach it before the main thread replaces it claim nothing and return `[]`.
   */
  runUnits: async (
    ctxPtr: number,
    units: (WorkerRunJob & { id: string })[][],
    claim: Int32Array,
    onResult: (id: string, payload: WorkerRunPayload) => void
  ): Promise<string[] | null> => {
    try {
      if (trapped) {
        return [];
      }
      for (;;) {
        const unit = units[Atomics.add(claim, 0, 1)];
        if (!unit) {
          return null;
        }
        const warm = new Set(unit.flatMap(j => j.asyncDeps ?? []));
        if (warm.size) {
          void Promise.resolve(initAsyncDeps(depsOf([...warm]), {})).catch(() => {});
        }
        for (const [i, job] of unit.entries()) {
          const { payload, buffers } = await runJobWithRetries(ctxPtr, job).catch(err => ({
            payload: emptyPayload(String(enrichWasmError(err)), isWasmTrap(err)),
            buffers: [] as Transferable[],
          }));
          const { wasmTrap } = payload;
          void Promise.resolve(onResult(job.id, Comlink.transfer(payload, buffers))).catch(err =>
            console.error('[geoscriptWorker] onResult failed:', err)
          );
          if (wasmTrap) {
            trapped = true;
            return unit.slice(i + 1).map(j => j.id);
          }
        }
      }
    } finally {
      (onResult as unknown as Comlink.Remote<typeof onResult>)[Comlink.releaseProxy]();
    }
  },
  /** Eval-mode: root program's own top-level bindings as tagged-JSON (see `value_json.rs`). */
  getExportsJson: (ctxPtr: number, sampleCount: number): string =>
    Geoscript.geoscript_repl_get_exports_json(ctxPtr, sampleCount),
  /** Eval-mode: tagged-JSON value of the run's last top-level statement (`--expr` appends it). */
  getLastValueJson: (ctxPtr: number, sampleCount: number): string => {
    lastWasmPanic = null;
    try {
      return Geoscript.geoscript_repl_get_last_value_json(ctxPtr, sampleCount);
    } catch (err) {
      throw enrichWasmError(err);
    }
  },
  /** Eval-mode: drain `print()` output captured during the last run. */
  takePrints: (ctxPtr: number): string[] => Geoscript.geoscript_repl_take_prints(ctxPtr),
  /** Snapshot of every rendered mesh's UV-view data in ONE worker message: this method is
   *  synchronous, so a queued eval's reset can't interleave between per-mesh fetches. */
  getAllRenderedMeshUvData: (ctxPtr: number) => {
    const count = Geoscript.geoscript_repl_get_rendered_mesh_count(ctxPtr);
    const out: {
      verts: Float32Array;
      indices: Uint32Array;
      uvs: Float32Array | null;
      sourceModule: string | null;
      material: string;
    }[] = [];
    const buffers: ArrayBuffer[] = [];
    for (let i = 0; i < count; i += 1) {
      const verts = Geoscript.geoscript_repl_get_rendered_mesh_vertices(ctxPtr, i);
      const indices = Geoscript.geoscript_repl_get_rendered_mesh_indices(ctxPtr, i);
      const uvs = Geoscript.geoscript_repl_get_rendered_mesh_uvs(ctxPtr, i) ?? null;
      out.push({
        verts,
        indices,
        uvs,
        sourceModule: Geoscript.geoscript_repl_get_rendered_mesh_source_module(ctxPtr, i) ?? null,
        material: Geoscript.geoscript_repl_get_rendered_mesh_material(ctxPtr, i),
      });
      buffers.push(verts.buffer as ArrayBuffer, indices.buffer as ArrayBuffer);
      if (uvs) buffers.push(uvs.buffer as ArrayBuffer);
    }
    return Comlink.transfer(out, buffers);
  },
  setMaterials: (ctxPtr: number, defaultMaterialID: string | null, availableMaterials: string[]) => {
    Geoscript.geoscript_set_default_material(ctxPtr, defaultMaterialID ?? undefined);
    Geoscript.geoscript_set_materials(ctxPtr, availableMaterials);
  },
  getPrelude: (kind: string) => Geoscript.geoscript_repl_get_prelude(kind),
  /**
   * Compute the convex hull of `verts` (flat xyz Float32Array, asset-local space) using
   * Manifold and return the resulting triangle mesh data.  Manifold and the geoscript wasm
   * are loaded together at worker init, so this is safe to call any time after `init()`
   * resolves — independent of any geoscript context.
   */
  computeConvexHull: async (verts: Float32Array): Promise<{ verts: Float32Array; indices: Uint32Array }> => {
    await initManifoldWasm();
    const out = compute_convex_hull_mesh(verts);
    return Comlink.transfer(out, [out.verts.buffer, out.indices.buffer]);
  },
};

export type GeoscriptWorkerMethods = typeof methods;

Comlink.expose(methods);
