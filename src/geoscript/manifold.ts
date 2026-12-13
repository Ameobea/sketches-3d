import ManifoldModule, {
  type Manifold,
  type ManifoldToplevel,
  type Mat4,
  type Mesh,
  type Vec3,
} from 'manifold-3d';
import { isWasmTrap } from './wasmTrap';
import { geoscript_par_begin, geoscript_par_end, geoscript_par_wake, type HelperDep } from './kernelHost';

// The wasm URL is configured by the caller via `setManifoldWasmURL` rather than
// imported with `?url` here.  Keeping the import out of this module's graph
// prevents Vite from emitting a duplicate copy of the wasm under
// `workers/assets/` when this module is pulled in from a `?worker` entry point,
// which would defeat the main-thread `<link rel=preload>` for it.
let manifoldWasmURL: string | null = null;
export const setManifoldWasmURL = (url: string) => {
  manifoldWasmURL = url;
};

let ManifoldWasm: ManifoldToplevel | null = null;
let manifoldInit: Promise<ManifoldToplevel> | null = null;

let precompiled: WebAssembly.Module | undefined;
/** For an instance that loads Manifold on first use; see `DEP_BIT_MANIFOLD`. */
export const setManifoldModule = (compiled?: WebAssembly.Module) => {
  precompiled = compiled;
};

export const manifold_is_loaded = (): boolean => ManifoldWasm !== null;

export const manifoldCommittedBytes = () =>
  helperDep?.memory.buffer.byteLength ??
  (ManifoldWasm as unknown as { HEAPU8?: Uint8Array } | null)?.HEAPU8?.buffer.byteLength ??
  0;

export const initManifoldWasm = (compiled = precompiled) =>
  (manifoldInit ??= loadManifoldWasm(compiled).catch(err => {
    manifoldInit = null;
    throw err;
  }));

const loadManifoldWasm = async (compiled?: WebAssembly.Module) => {
  if (!manifoldWasmURL) {
    throw new Error('manifold wasm URL not configured; call setManifoldWasmURL() first');
  }

  // Kernel helpers only exist for workers; elsewhere Manifold's parallel loops run inline.
  if (!('WorkerGlobalScope' in globalThis)) {
    ManifoldWasm = await ManifoldModule({ locateFile: () => manifoldWasmURL! });
  } else {
    let instance!: WebAssembly.Instance;
    let module!: WebAssembly.Module;
    let imports!: WebAssembly.Imports;
    const parHost = {
      begin: (region: number, seats: number) => geoscript_par_begin(region | 1, seats),
      end: geoscript_par_end,
      wake: geoscript_par_wake,
      helpers: navigator.hardwareConcurrency - 1,
    };
    // Emscripten never settles the module promise if `done` isn't called.
    let failed!: (err: unknown) => void;
    const failure = new Promise<never>((_, reject) => (failed = reject));
    const instantiateWasm = (
      wasmImports: WebAssembly.Imports,
      done: (instance: WebAssembly.Instance, module: WebAssembly.Module) => void
    ) => {
      (compiled ? Promise.resolve(compiled) : WebAssembly.compileStreaming(fetch(manifoldWasmURL!)))
        .then(m => {
          [module, imports, instance] = [m, wasmImports, new WebAssembly.Instance(m, wasmImports)];
          done(instance, module);
        })
        .catch(failed);
      return {};
    };
    const wasm = await Promise.race([
      ManifoldModule({ instantiateWasm, parHost } as unknown as Parameters<typeof ManifoldModule>[0]),
      failure,
    ]);
    ManifoldWasm = wasm;
    const entries = (
      wasm as unknown as {
        parHelperExports: () => Record<string, unknown> & { imports: Record<string, unknown> };
      }
    ).parHelperExports();
    const glueNames = new Map(Object.entries(entries.imports).map(([name, fn]) => [fn, name]));
    const exportName = (fn: unknown) => Object.entries(instance.exports).find(([, v]) => v === fn)![0];
    const importNames: Record<string, string> = {};
    let memory!: WebAssembly.Memory;
    for (const [ns, group] of Object.entries(imports)) {
      for (const [name, value] of Object.entries(group)) {
        if (value instanceof WebAssembly.Memory) {
          memory = value;
        } else if (glueNames.has(value)) {
          importNames[`${ns}.${name}`] = glueNames.get(value)!;
        }
      }
    }
    helperDep = {
      module,
      memory,
      pool: entries.pool as number,
      names: {
        init: exportName(entries.init),
        thread: exportName(entries.thread),
        enter: exportName(entries.enter),
        imports: importNames,
      },
    };
    manifoldParFault = entries.fault as (mode: number) => void;
  }
  ManifoldWasm.setup();
  return ManifoldWasm;
};

let helperDep: HelperDep | null = null;
/** What kernel helpers need to run Manifold's parallel loops; null outside a worker. */
export const getManifoldHelperDep = () => helperDep;
/** Manifold's own copy of `geoscript_par_fault`. */
export let manifoldParFault: ((mode: number) => void) | undefined;

enum BooleanOperation {
  Union = 0,
  Intersection = 1,
  Difference = 2,
}

let curHandle = 0;
const getNewHandle = () => {
  curHandle += 1;
  return curHandle;
};

const MeshHandles: Map<number, Manifold> = new Map();

export const drop_mesh_handle = (handle: number) => {
  const mesh = MeshHandles.get(handle);
  if (!mesh) {
    console.warn(`No mesh found for handle ${handle}`);
    return;
  }

  mesh.delete();
  MeshHandles.delete(handle);
};

const HEADER_WORDS = 6;

type MeshArrays = Pick<
  Mesh,
  | 'numProp'
  | 'vertProperties'
  | 'triVerts'
  | 'runIndex'
  | 'runOriginalID'
  | 'runTransform'
  | 'mergeFromVert'
  | 'mergeToVert'
> & { runFlags?: Uint8Array };

/** The output `fill_manifold_output` copies into Rust next; `views` point into the Manifold heap. */
let staged: { header: Uint32Array; mesh: MeshArrays | null; views: boolean } = {
  header: new Uint32Array(HEADER_WORDS),
  mesh: null,
  views: false,
};

/** Registers `manifold` under a new handle unless `existingHandle` is given; on a throw it's left
 *  unregistered and still the caller's to free. Returns the header Rust sizes its copy from.
 *  `views` skips copying the mesh out of the Manifold heap, so nothing may touch the heap's
 *  retained mesh before the fill. */
const stageManifoldMesh = (
  manifold: Manifold,
  handleOnly: boolean,
  existingHandle?: number,
  views = true
) => {
  const handle = existingHandle ?? getNewHandle();
  const mesh: MeshArrays | null = handleOnly
    ? null
    : views
      ? (manifold as Manifold & { _GetMeshViews(): MeshArrays })._GetMeshViews()
      : manifold.getMesh();
  const numRun = mesh?.runOriginalID.length ?? 0;
  const header = new Uint32Array(
    mesh
      ? [
          mesh.vertProperties.length / mesh.numProp,
          mesh.triVerts.length / 3,
          handle,
          mesh.numProp,
          numRun,
          mesh.mergeFromVert.length,
        ]
      : [0, 0, handle, 0, 0, 0]
  );
  if (existingHandle === undefined) {
    MeshHandles.set(handle, manifold);
  }
  return { header, mesh, views: views && !handleOnly };
};

const stage = (manifold: Manifold, handleOnly: boolean, existingHandle?: number) => {
  staged = stageManifoldMesh(manifold, handleOnly, existingHandle);
  return staged.header;
};

// Layout is documented on the Rust side: `mesh_boolean.rs::decode_manifold_output`.
export const fill_manifold_output = (u32View: Uint32Array) => {
  const { header, mesh, views } = staged;
  staged = { header, mesh: null, views: false };
  u32View.set(header);
  if (!mesh) return;
  const f32View = new Float32Array(u32View.buffer, u32View.byteOffset, u32View.length);
  const { vertProperties, triVerts, runIndex, runTransform, runOriginalID, mergeFromVert, mergeToVert } =
    mesh;
  const numRun = header[4];
  let at = HEADER_WORDS;
  f32View.set(vertProperties, at);
  at += vertProperties.length;
  u32View.set(triVerts, at);
  at += triVerts.length;
  if (numRun > 0) {
    u32View.set(runIndex.subarray(0, numRun + 1), at);
    at += numRun + 1;
  }
  for (let run = 0; run < numRun; run += 1) {
    if (runTransform.length >= (run + 1) * 12) {
      f32View.set(runTransform.subarray(run * 12, run * 12 + 12), at);
    } else {
      f32View.set([1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], at);
    }
    at += 12;
  }
  for (let run = 0; run < numRun; run += 1) {
    u32View[at + run] = (mesh.runFlags?.[run] ?? 0) & 1;
  }
  at += numRun;
  u32View.set(runOriginalID.subarray(0, numRun), at);
  at += numRun;
  u32View.set(mergeFromVert, at);
  u32View.set(mergeToVert, at + mergeFromVert.length);
  if (views) {
    (ManifoldWasm as ManifoldToplevel & { _ReleaseMeshViews(): void })._ReleaseMeshViews();
  }
};

let lastErr = '';

export const get_last_err = (): string => lastErr;

export const create_manifold = (
  vertProperties: Float32Array,
  numProp: number,
  triVerts: Uint32Array,
  mergeFromVert: Uint32Array,
  mergeToVert: Uint32Array
): number => {
  if (!ManifoldWasm) {
    throw new Error('Manifold Wasm not initialized');
  }

  const { Manifold, Mesh } = ManifoldWasm;
  try {
    const mesh = new Mesh({
      numProp,
      vertProperties,
      triVerts,
      ...(mergeFromVert.length > 0 ? { mergeFromVert, mergeToVert } : {}),
    });
    const manifold = new Manifold(mesh);
    const handle = getNewHandle();
    MeshHandles.set(handle, manifold);
    return handle;
  } catch (err) {
    // An aborted module (e.g. a kernel helper trapped) has to take the worker down with it.
    if (isWasmTrap(err)) throw err;
    if (err instanceof Error) {
      if (err.name === 'ManifoldError') {
        lastErr = `The mesh passed to an operation requiring manifold input was not manifold.\n\nManifold meshes are closed/watertight, have no edges shared by more than two faces, have consistent triangle winding orders, and have no NaN/infinite vertices.\n\nDetails: ${err.message}`;
      } else {
        lastErr = `Unexpected error converting mesh to manifold representation: ${err.message}`;
      }
    } else {
      lastErr = `Unknown error: ${err}`;
    }
    return -1;
  }
};

// Re-lays an operand's property lanes onto the boolean's union layout (see `lane_map` in Rust).
const widenProps = (m: Manifold, laneMap: Int32Array, fill: Float32Array): Manifold => {
  // Asking `m` for its own lane count would evaluate it, and a fold's accumulator has to stay a
  // lazy node for Manifold to union the whole chain as one batch.
  if (laneMap.every((src, k) => src === k)) return m;
  return (m as Manifold & { remapProperties(map: Int32Array, fill: Float32Array): Manifold }).remapProperties(
    laneMap,
    fill
  );
};

export const apply_boolean = (
  aHandle: number,
  aTransform: Float32Array,
  aLaneMap: Int32Array,
  aFill: Float32Array,
  bHandle: number,
  bTransform: Float32Array,
  bLaneMap: Int32Array,
  bFill: Float32Array,
  op: BooleanOperation,
  handleOnly: boolean
): Uint32Array => {
  if (!ManifoldWasm) {
    throw new Error('Manifold Wasm not initialized');
  }

  const { Manifold } = ManifoldWasm;

  const temps = new Set<Manifold>();
  const operand = (handle: number, transform: Float32Array, laneMap: Int32Array, fill: Float32Array) => {
    const mesh = MeshHandles.get(handle);
    if (!mesh) {
      throw new Error(`No mesh found for handle ${handle}`);
    }
    const moved = mesh.transform([...transform] as Mat4);
    temps.add(moved);
    const widened = widenProps(moved, laneMap, fill);
    temps.add(widened);
    return widened;
  };
  try {
    const a = operand(aHandle, aTransform, aLaneMap, aFill);
    const b = operand(bHandle, bTransform, bLaneMap, bFill);
    const out = (() => {
      switch (op) {
        case BooleanOperation.Union:
          return Manifold.union(a, b);
        case BooleanOperation.Intersection:
          return Manifold.intersection(a, b);
        case BooleanOperation.Difference:
          return Manifold.difference(a, b);
        default:
          op satisfies never;
          throw new Error(`Unknown boolean operation: ${op}`);
      }
    })();
    temps.add(out);
    const header = stage(out, handleOnly);
    temps.delete(out);
    return header;
  } finally {
    temps.forEach(m => m.delete());
  }
};

/** Stages a fresh manifold for Rust, freeing it if that fails. */
const stageOwned = (manifold: Manifold) => {
  try {
    return stage(manifold, false);
  } catch (err) {
    manifold.delete();
    throw err;
  }
};

export const simplify = (handle: number, tolerance: number) => {
  if (!ManifoldWasm) {
    throw new Error('Manifold Wasm not initialized');
  }

  const mesh = MeshHandles.get(handle);
  if (!mesh) {
    throw new Error(`No mesh found for handle ${handle}`);
  }

  return stageOwned(mesh.simplify(tolerance));
};

/** Read the importer's normalized mesh without duplicating ownership of its Manifold handle. */
export const read_manifold_mesh = (handle: number): Uint32Array => {
  const mesh = MeshHandles.get(handle);
  if (!mesh) throw new Error(`No mesh found for handle ${handle}`);
  return stage(mesh, false, handle);
};

export const convex_hull = (verts: Float32Array) => {
  if (!ManifoldWasm) {
    throw new Error('Manifold Wasm not initialized');
  }

  const { Manifold } = ManifoldWasm;

  const vec3s: Vec3[] = [];
  for (let i = 0; i < verts.length; i += 3) {
    vec3s.push([verts[i], verts[i + 1], verts[i + 2]]);
  }
  return stageOwned(Manifold.hull(vec3s));
};

/**
 * Compute the convex hull of a set of input vertices and return the resulting manifold mesh
 * directly as `{ verts, indices }`, without registering it in `MeshHandles` (the Manifold
 * is freed before returning).  Used for one-shot hull computations driven from JS rather
 * than from a chained geoscript operation.
 */
export const compute_convex_hull_mesh = (
  verts: Float32Array
): { verts: Float32Array; indices: Uint32Array } => {
  if (!ManifoldWasm) {
    throw new Error('Manifold Wasm not initialized');
  }

  const { Manifold } = ManifoldWasm;

  const vec3s: Vec3[] = [];
  for (let i = 0; i < verts.length; i += 3) {
    vec3s.push([verts[i], verts[i + 1], verts[i + 2]]);
  }
  const manifold = Manifold.hull(vec3s);
  try {
    const mesh = manifold.getMesh();
    // `vertProperties` and `triVerts` are views into Wasm memory — copy out of WASM-owned
    // buffers before deleting the Manifold so the caller can keep the result.
    return {
      verts: new Float32Array(mesh.vertProperties),
      indices: new Uint32Array(mesh.triVerts),
    };
  } finally {
    manifold.delete();
  }
};

let splitOutput: (typeof staged)[] = [];

export const split_by_plane = (
  handle: number,
  transform: Float32Array,
  planeNormalX: number,
  planeNormalY: number,
  planeNormalZ: number,
  planeOffset: number
) => {
  if (!ManifoldWasm) {
    throw new Error('Manifold Wasm not initialized');
  }

  const source = MeshHandles.get(handle);
  if (!source) {
    throw new Error(`No mesh found for handle ${handle}`);
  }
  const mesh = source.transform([...transform] as Mat4);
  let halves: Manifold[] = [];
  try {
    halves = mesh.splitByPlane([planeNormalX, planeNormalY, planeNormalZ], planeOffset);
    // both are held until read, so neither can be a view of the heap's one retained mesh
    const a = stageManifoldMesh(halves[0], false, undefined, false);
    halves.shift();
    const b = stageManifoldMesh(halves[0], false, undefined, false);
    halves.shift();
    splitOutput = [a, b];
  } finally {
    halves.forEach(m => m.delete());
    mesh.delete();
  }
};

/** Each output is read once, so it's released as it's handed over. */
export const get_split_output = (i: number): Uint32Array => {
  if (i !== 0 && i !== 1) {
    throw new Error('split produces exactly two outputs; split ix must be 0 or 1');
  }
  staged = splitOutput[i];
  splitOutput[i] = { header: staged.header, mesh: null, views: false };
  return staged.header;
};
