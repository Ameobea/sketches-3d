import { AsyncOnce } from 'src/viz/util/AsyncOnce';
import { buildGeodesicPathBuffers } from './geodesicPathBuffers';
import { compileForEmscripten } from 'src/viz/util/emscriptenWasm';

let LastError = '';

// The wasm URL is configured by the caller via `setGeodesicsWasmURL` rather
// than imported with `?url` here, so this module can be safely included in a
// `?worker` graph without Vite emitting a duplicate wasm copy that would miss
// the main-thread `<link rel=preload>`.
let geodesicsWasmURL: string | null = null;
export const setGeodesicsWasmURL = (url: string) => {
  geodesicsWasmURL = url;
};

const GeodesicsModule = new AsyncOnce(async () => {
  if (!geodesicsWasmURL) {
    throw new Error('geodesics wasm URL not configured; call setGeodesicsWasmURL() first');
  }
  const wasmP = compileForEmscripten(geodesicsWasmURL);
  const mod = await import('src/geodesics/geodesics.js');
  return mod.Geodesics({ ...(await wasmP), locateFile: (_path: string) => geodesicsWasmURL! } as any);
});

export const initGeodesics = (): Promise<void> => GeodesicsModule.get().then(() => {});

export const getGeodesicsModule = (): Promise<any> => GeodesicsModule.get();

export const get_geodesics_loaded = (): boolean => GeodesicsModule.isSome();

export const trace_geodesic_path = (
  meshVerts: Float32Array,
  meshIndices: Uint32Array,
  path: Float32Array,
  fullPath: boolean,
  startPosWorld: Float32Array,
  upDirectionWorld: Float32Array
): Float32Array => {
  const Geodesics = GeodesicsModule.getOptSync();
  if (!Geodesics) {
    LastError = 'Geodesics module not initialized';
    return new Float32Array(1);
  }

  const HEAPF32 = () => Geodesics.HEAPF32 as Float32Array;
  const HEAPU32 = () => Geodesics.HEAPU32 as Uint32Array;

  const vec_generic = (
    vecCtor: new () => any,
    mem: () => Float32Array | Uint32Array,
    vals: number[] | Float32Array | Uint32Array | Uint16Array
  ) => {
    const vec = new vecCtor();
    vec.resize(vals.length, 0);
    const ptr = vec.data();
    const buf = mem().subarray(ptr / 4, ptr / 4 + vals.length);
    buf.set(vals);
    return vec;
  };

  const vec_f32 = (vals: number[] | Float32Array) => vec_generic(Geodesics.vector$float$, HEAPF32, vals);

  const vec_uint32 = (vals: number[] | Uint32Array | Uint16Array) =>
    vec_generic(Geodesics.vector$uint32_t$, HEAPU32, vals);

  const from_vec_f32 = (vec: any): Float32Array => {
    const length = vec.size();
    const ptr = vec.data();
    return HEAPF32().subarray(ptr / 4, ptr / 4 + length);
  };

  // The geodesics path walking impl is designed to walk over indices of a triangle mesh,
  // but we just want to walk a path of points that is connected in order.
  //
  // This creates fakes around that by creating a set of indices representing degenerate
  // triangles to build the path.
  //
  // Also, the geodesic walker expects the path to be provided as absolute coordinates, but we
  // receive it as a list of movements.
  const { positions: absPath, indices } = buildGeodesicPathBuffers(path);

  const vec_meshIndices = vec_uint32(meshIndices);
  const vec_meshVerts = vec_f32(meshVerts);
  const vec_path = vec_f32(absPath);
  const vec_indices = vec_uint32(indices);
  const vec_startPosWorld = vec_f32(startPosWorld);
  const vec_upDirectionWorld = vec_f32(upDirectionWorld);

  let computed: any = null;
  try {
    computed = Geodesics.computeGeodesics(
      vec_meshIndices,
      vec_meshVerts,
      vec_path,
      vec_indices,
      fullPath,
      vec_startPosWorld,
      vec_upDirectionWorld
    );
    // embind vector properties return fresh heap copies owned by the caller
    const positions = computed.projectedPositions;
    try {
      return from_vec_f32(positions).slice();
    } finally {
      positions.delete();
    }
  } catch (err) {
    LastError = err instanceof Error ? err.message : String(err);
    return new Float32Array(1);
  } finally {
    vec_meshIndices.delete();
    vec_meshVerts.delete();
    vec_path.delete();
    vec_indices.delete();
    vec_startPosWorld.delete();
    vec_upDirectionWorld.delete();
    computed?.delete();
  }
};

export const get_geodesic_error = (): string => LastError;
