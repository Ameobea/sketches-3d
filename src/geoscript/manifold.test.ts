import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import {
  apply_boolean,
  create_manifold,
  drop_mesh_handle,
  initManifoldWasm,
  setManifoldWasmURL,
} from './manifold';

const cube = (o: number) => {
  const verts = new Float32Array(
    [0, 0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0, 0, 0, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1].map(v => v + o)
  );
  const tris = new Uint32Array([
    0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 1, 2, 6, 1, 6, 5, 2, 3, 7, 2, 7, 6, 3, 0, 4, 3, 4,
    7,
  ]);
  return create_manifold(verts, 3, tris, new Uint32Array(), new Uint32Array());
};

test('booleans free every temporary manifold, including when they throw', async () => {
  setManifoldWasmURL(fileURLToPath(new URL('../../node_modules/manifold-3d/manifold.wasm', import.meta.url)));
  const { Manifold } = await initManifoldWasm();
  let live = 0;
  // `Manifold` is a JS wrapper; the methods live on the embind class behind its instances.
  const probe = Manifold.cube([1, 1, 1]);
  const proto = Object.getPrototypeOf(probe);
  const handleProto = Object.getPrototypeOf(proto);
  probe.delete();
  for (const name of ['transform', 'setProperties']) {
    const orig = proto[name];
    proto[name] = function (...args: unknown[]) {
      live += 1;
      return orig.apply(this, args);
    };
  }
  for (const name of ['union', 'difference', 'intersection']) {
    const orig = (Manifold as any)[name];
    (Manifold as any)[name] = (...args: unknown[]) => {
      live += 1;
      return orig.apply(Manifold, args);
    };
  }
  const origDelete = handleProto.delete;
  handleProto.delete = function () {
    // shared by every embind class, so only manifolds count
    if (Object.getPrototypeOf(this) === proto) {
      live -= 1;
    }
    return origDelete.apply(this);
  };

  const [a, b] = [cube(0), cube(0.5)];
  const ident = new Float32Array([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
  const lanes = new Int32Array(),
    fill = new Float32Array();

  assert.throws(() => apply_boolean(a, ident, lanes, fill, 12345, ident, lanes, fill, 3, 0, true));
  assert.equal(live, 0);

  const encoded = apply_boolean(a, ident, lanes, fill, b, ident, lanes, fill, 3, 0, true);
  assert.equal(live, 1, 'only the registered result survives');
  drop_mesh_handle(new Uint32Array(encoded.buffer)[2]);
  assert.equal(live, 0);
});
