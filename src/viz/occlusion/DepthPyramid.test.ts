import * as THREE from 'three';
import { describe, expect, it } from 'vitest';

import { mulberry32 } from 'src/viz/util/util';
import { DepthPyramid } from './DepthPyramid';

const W = 160;
const H = 96;
const TILE = 4;
const IDENTITY = new THREE.Matrix4();

const buildCamera = (pos: THREE.Vector3, yaw: number) => {
  const camera = new THREE.PerspectiveCamera(75, W / H, 0.1, 500);
  camera.position.copy(pos);
  camera.rotation.y = yaw;
  camera.updateMatrixWorld();
  return camera;
};

/** Ray-cast stand-in for the rasterizer: window depth and box index per pixel. */
const raster = (boxes: THREE.Box3[], camera: THREE.PerspectiveCamera) => {
  const depth = new Float32Array(W * H).fill(1);
  const ids = new Int32Array(W * H).fill(-1);
  const ray = new THREE.Ray();
  const hit = new THREE.Vector3();
  for (let i = 0; i < W * H; i++) {
    ray.origin.setFromMatrixPosition(camera.matrixWorld);
    ray.direction
      .set((((i % W) + 0.5) / W) * 2 - 1, ((Math.floor(i / W) + 0.5) / H) * 2 - 1, 0.5)
      .unproject(camera)
      .sub(ray.origin)
      .normalize();
    boxes.forEach((box, id) => {
      if (box.containsPoint(ray.origin) || !ray.intersectBox(box, hit)) return;
      const d = hit.project(camera).z * 0.5 + 0.5;
      if (d >= 0 && d < depth[i]) {
        depth[i] = d;
        ids[i] = id;
      }
    });
  }
  return { depth, ids };
};

const buildPyramid = (depth: Float32Array, camera: THREE.PerspectiveCamera) => {
  const w = W / TILE;
  const h = H / TILE;
  const data = new Float32Array(2 * w * h).fill(1);
  data.fill(0, 0, w * h);
  for (let i = 0; i < W * H; i++) {
    const cell = Math.floor(Math.floor(i / W) / TILE) * w + Math.floor((i % W) / TILE);
    data[cell] = Math.max(data[cell], depth[i]);
    data[w * h + cell] = Math.min(data[w * h + cell], depth[i]);
  }
  const pyramid = new DepthPyramid();
  pyramid.load(data, w, h, w, h, TILE);
  pyramid.setCaptureCamera(camera.matrixWorld, camera.projectionMatrix);
  return pyramid;
};

describe('DepthPyramid', () => {
  it('never hides a box the moved camera can see, even after an occluder vanishes', () => {
    const rnd = mulberry32(11);
    let hidden = 0;
    let occluded = 0;
    let wronglyHiddenPx = 0;
    for (let scene = 0; scene < 40; scene++) {
      const boxes = Array.from({ length: 40 }, (_, i) => {
        const size = i < 10 ? 10 : 2;
        const center = new THREE.Vector3((rnd() - 0.5) * 50, (rnd() - 0.5) * 8, -6 - rnd() * 60);
        const extents = new THREE.Vector3(1 + rnd() * size, 1 + rnd() * size, 0.5 + rnd());
        return new THREE.Box3().setFromCenterAndSize(center, extents);
      });
      const capture = buildCamera(new THREE.Vector3(), 0);
      const { depth, ids } = raster(boxes, capture);
      const pyramid = buildPyramid(depth, capture);

      // Alternate still, rotating, and translating cameras; every third scene loses its main occluder.
      const step = [0, 0, 0.4][scene % 3];
      const offset = new THREE.Vector3(rnd() - 0.5, rnd() - 0.5, rnd() - 0.5).multiplyScalar(step);
      const query = buildCamera(offset, scene % 3 === 0 ? 0 : (rnd() - 0.5) * 0.1);
      pyramid.setQueryCamera(query);
      const now = [...boxes];
      if (scene % 4 === 3 && ids[(W * H + W) / 2] >= 0) {
        const gone = ids[(W * H + W) / 2];
        pyramid.discount(boxes[gone], IDENTITY);
        now[gone] = new THREE.Box3();
      }

      const visiblePx = new Map<number, number>();
      for (const id of raster(now, query).ids) visiblePx.set(id, (visiblePx.get(id) ?? 0) + 1);
      now.forEach((box, id) => {
        if (box.isEmpty()) return;
        const px = visiblePx.get(id) ?? 0;
        if (px === 0) occluded += 1;
        if (!pyramid.isHidden(box, IDENTITY)) return;
        hidden += 1;
        wronglyHiddenPx += px;
      });
    }
    expect(wronglyHiddenPx).toBeLessThanOrEqual(2);
    expect(hidden).toBeGreaterThan(occluded * 0.2);
  });
});
