import ManifoldModule, { type Manifold, type ManifoldToplevel, type Mat4, type Vec3 } from 'manifold-3d';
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

export const initManifoldWasm = async () => {
  if (ManifoldWasm) {
    return ManifoldWasm;
  }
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
      begin: (region: number) => geoscript_par_begin(region | 1),
      end: geoscript_par_end,
      wake: geoscript_par_wake,
      helpers: navigator.hardwareConcurrency - 1,
    };
    const instantiateWasm = (
      wasmImports: WebAssembly.Imports,
      done: (instance: WebAssembly.Instance, module: WebAssembly.Module) => void
    ) => {
      void WebAssembly.compileStreaming(fetch(manifoldWasmURL!)).then(compiled => {
        [module, imports, instance] = [
          compiled,
          wasmImports,
          new WebAssembly.Instance(compiled, wasmImports),
        ];
        done(instance, module);
      });
      return {};
    };
    const wasm = await ManifoldModule({ instantiateWasm, parHost } as unknown as Parameters<
      typeof ManifoldModule
    >[0]);
    ManifoldWasm = wasm;
    const entries = (
      wasm as unknown as { parHelperExports: () => Record<string, unknown> }
    ).parHelperExports();
    const exportName = (fn: unknown) => Object.entries(instance.exports).find(([, v]) => v === fn)![0];
    const importNames: Record<string, string> = {};
    let memory!: WebAssembly.Memory;
    for (const [ns, group] of Object.entries(imports)) {
      for (const [name, value] of Object.entries(group)) {
        if (value instanceof WebAssembly.Memory) {
          memory = value;
        } else if (typeof value === 'function') {
          importNames[`${ns}.${name}`] = value.name.replace(/^_+/, '');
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
  }
  ManifoldWasm.setup();
  return ManifoldWasm;
};

let helperDep: HelperDep | null = null;
/** What kernel helpers need to run Manifold's parallel loops; null outside a worker. */
export const getManifoldHelperDep = () => helperDep;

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

/** Registers `manifold` under a new handle unless `existingHandle` is given; on a throw it's left
 *  unregistered and still the caller's to free. */
const encodeManifoldMesh = (manifold: Manifold, handleOnly: boolean, existingHandle?: number) => {
  const handle = existingHandle ?? getNewHandle();
  const encoded = handleOnly ? encodeHandle(handle) : encodeMesh(manifold, handle);
  if (existingHandle === undefined) {
    MeshHandles.set(handle, manifold);
  }
  return encoded;
};

const encodeHandle = (handle: number) => {
  const u32View = new Uint32Array(HEADER_WORDS);
  u32View[2] = handle;
  return new Uint8Array(u32View.buffer);
};

// Layout is documented on the Rust side: `mesh_boolean.rs::decode_manifold_output`.
const encodeMesh = (manifold: Manifold, handle: number) => {
  const outMesh = manifold.getMesh();
  const { numProp, vertProperties, triVerts, runIndex, runTransform, runOriginalID } = outMesh;
  const { mergeFromVert, mergeToVert } = outMesh;
  const vtxCount = vertProperties.length / numProp;
  const triangleCount = triVerts.length / 3;
  const numRun = outMesh.numRun;
  const runIndexLen = numRun > 0 ? numRun + 1 : 0;

  const words =
    HEADER_WORDS +
    vertProperties.length +
    triVerts.length +
    runIndexLen +
    numRun * 12 +
    numRun * 2 +
    mergeFromVert.length * 2;
  const buffer = new ArrayBuffer(words * 4);
  const u32View = new Uint32Array(buffer);
  const f32View = new Float32Array(buffer);
  u32View.set([vtxCount, triangleCount, handle, numProp, numRun, mergeFromVert.length]);
  let at = HEADER_WORDS;
  f32View.set(vertProperties, at);
  at += vertProperties.length;
  u32View.set(triVerts, at);
  at += triVerts.length;
  u32View.set(runIndex.subarray(0, runIndexLen), at);
  at += runIndexLen;
  for (let run = 0; run < numRun; run += 1) {
    if (runTransform.length >= (run + 1) * 12) {
      f32View.set(runTransform.subarray(run * 12, run * 12 + 12), at);
    } else {
      f32View.set([1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], at);
    }
    at += 12;
  }
  for (let run = 0; run < numRun; run += 1) {
    u32View[at + run] = outMesh.backside(run) ? 1 : 0;
  }
  at += numRun;
  u32View.set(runOriginalID.subarray(0, numRun), at);
  at += numRun;
  u32View.set(mergeFromVert, at);
  at += mergeFromVert.length;
  u32View.set(mergeToVert, at);

  return new Uint8Array(buffer);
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
): Uint8Array => {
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
    const encoded = encodeManifoldMesh(out, handleOnly);
    temps.delete(out);
    return encoded;
  } finally {
    temps.forEach(m => m.delete());
  }
};

/** Encodes a fresh manifold for Rust, freeing it if encoding fails. */
const encodeOwned = (manifold: Manifold) => {
  try {
    return encodeManifoldMesh(manifold, false);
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

  return encodeOwned(mesh.simplify(tolerance));
};

/** Read the importer's normalized mesh without duplicating ownership of its Manifold handle. */
export const read_manifold_mesh = (handle: number): Uint8Array => {
  const mesh = MeshHandles.get(handle);
  if (!mesh) throw new Error(`No mesh found for handle ${handle}`);
  return encodeManifoldMesh(mesh, false, handle);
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
  return encodeOwned(Manifold.hull(vec3s));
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

let splitOutput: [Uint8Array, Uint8Array] = [new Uint8Array(), new Uint8Array()];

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
    const aEncoded = encodeManifoldMesh(halves[0], false);
    halves.shift();
    const bEncoded = encodeManifoldMesh(halves[0], false);
    halves.shift();
    splitOutput = [aEncoded, bEncoded];
  } finally {
    halves.forEach(m => m.delete());
    mesh.delete();
  }
};

/** Each output is read once, so it's released as it's handed over. */
export const get_split_output = (i: number): Uint8Array => {
  if (i !== 0 && i !== 1) {
    throw new Error('split produces exactly two outputs; split ix must be 0 or 1');
  }
  const out = splitOutput[i];
  splitOutput[i] = new Uint8Array();
  return out;
};
