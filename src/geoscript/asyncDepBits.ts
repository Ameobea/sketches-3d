export const DEP_BIT_GEODESICS = 1 << 0;
export const DEP_BIT_CGAL = 1 << 1;
export const DEP_BIT_CLIPPER2 = 1 << 2;
export const DEP_BIT_TEXT2PATH = 1 << 3;
export const DEP_BIT_UV_UNWRAP = 1 << 4;
export const DEP_BIT_UV_SOLVERS = 1 << 5;
export const DEP_BIT_MODEL_DATA = 1 << 6;
export const DEP_BIT_IMAGE_DATA = 1 << 7;
export const DEP_BIT_MESHOPT = 1 << 8;
export const DEP_BIT_MANIFOLD = 1 << 9;

/** Deps that load from a name alone; the rest need arguments only a run can supply. */
const PRELOADABLE_BITS =
  DEP_BIT_GEODESICS |
  DEP_BIT_CGAL |
  DEP_BIT_CLIPPER2 |
  DEP_BIT_UV_UNWRAP |
  DEP_BIT_UV_SOLVERS |
  DEP_BIT_MESHOPT |
  DEP_BIT_MANIFOLD;

export const PRELOADABLE_ASYNC_DEPS = [
  'geodesics',
  'cgal',
  'clipper2',
  'uv_unwrap',
  'uv_solvers',
  'meshopt',
  'manifold',
] as const;
export type PreloadableAsyncDep = (typeof PRELOADABLE_ASYNC_DEPS)[number];

export const preloadableAsyncDeps = (bitmask: number) =>
  bitmaskToAsyncDepNames(bitmask & PRELOADABLE_BITS) as PreloadableAsyncDep[];

export const bitmaskToAsyncDepNames = (bitmask: number): string[] => {
  const deps: string[] = [];
  if (bitmask & DEP_BIT_GEODESICS) {
    deps.push('geodesics');
  }
  if (bitmask & DEP_BIT_CGAL) {
    deps.push('cgal');
  }
  if (bitmask & DEP_BIT_CLIPPER2) {
    deps.push('clipper2');
  }
  if (bitmask & DEP_BIT_TEXT2PATH) {
    deps.push('text_to_path');
  }
  if (bitmask & DEP_BIT_UV_UNWRAP) {
    deps.push('uv_unwrap');
  }
  if (bitmask & DEP_BIT_UV_SOLVERS) {
    deps.push('uv_solvers');
  }
  if (bitmask & DEP_BIT_MODEL_DATA) {
    deps.push('model_data');
  }
  if (bitmask & DEP_BIT_IMAGE_DATA) {
    deps.push('image_data');
  }
  if (bitmask & DEP_BIT_MESHOPT) {
    deps.push('meshopt');
  }
  if (bitmask & DEP_BIT_MANIFOLD) {
    deps.push('manifold');
  }
  return deps;
};
