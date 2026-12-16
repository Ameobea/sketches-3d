import * as THREE from 'three';

import type { Viz } from 'src/viz';
import type { VizConfig } from 'src/viz/conf';
import { configureDefaultPostprocessingPipeline } from 'src/viz/postprocessing/defaultPostprocessing';
import { buildCustomShader } from 'src/viz/shaders/customShader';
import { mulberry32 } from 'src/viz/util/util';
import type { SceneConfig } from '..';

// Walled rooms full of detailed props: most of the frustum is occluded from anywhere inside.
// `?rooms=` per side, `?props=` per room, `?detail=` torus-knot segments.
const CELL = 18;
const WALL_H = 9;
const DOOR_W = 5;

export const processLoadedScene = (viz: Viz, _loadedWorld: THREE.Group, vizConf: VizConfig): SceneConfig => {
  const params = new URLSearchParams(window.location.search);
  const rooms = +(params.get('rooms') ?? 12);
  const propsPerRoom = +(params.get('props') ?? 16);
  const detail = +(params.get('detail') ?? 64);
  const extent = rooms * CELL;

  viz.scene.add(new THREE.AmbientLight(0xffffff, 0.6));
  const sun = new THREE.DirectionalLight(0xfff0dd, 2);
  sun.position.set(60, 120, 40);
  viz.scene.add(sun, sun.target);

  const mat = (color: number) => buildCustomShader({ color: new THREE.Color(color), roughness: 0.8 });
  const wallMat = mat(0x8d8a84);
  const doorMat = mat(0x9c4f2e);
  const propMats = [0x4f7ca8, 0xa8864f, 0x5f9a62, 0x8d5fa0].map(mat);

  const colliders: THREE.Mesh[] = [];
  const addBox = (
    size: [number, number, number],
    pos: [number, number, number],
    material: THREE.Material
  ) => {
    const mesh = new THREE.Mesh(new THREE.BoxGeometry(...size), material);
    mesh.position.set(...pos);
    viz.scene.add(mesh);
    return mesh;
  };

  colliders.push(addBox([extent, 1, extent], [extent / 2, -0.5, extent / 2], mat(0x5a5d60)));

  const sliding: { mesh: THREE.Mesh; axis: 'x' | 'z'; origin: number; phase: number }[] = [];
  const blinking: THREE.Mesh[] = [];
  const rnd = mulberry32(7);
  const side = (CELL - DOOR_W) / 2;
  for (let i = 0; i <= rooms; i++) {
    for (let j = 0; j < rooms; j++) {
      for (const axis of ['x', 'z'] as const) {
        const place = (along: number, len: number, material: THREE.Material) => {
          const a = j * CELL + along;
          return axis === 'x'
            ? addBox([len, WALL_H, 0.6], [a, WALL_H / 2, i * CELL], material)
            : addBox([0.6, WALL_H, len], [i * CELL, WALL_H / 2, a], material);
        };
        colliders.push(place(side / 2, side, wallMat), place(CELL - side / 2, side, wallMat));
        const kind = rnd();
        if (kind < 0.35) {
          const mesh = place(CELL / 2, DOOR_W, doorMat);
          sliding.push({ mesh, axis, origin: mesh.position[axis], phase: rnd() * Math.PI * 2 });
        } else if (kind < 0.5) {
          blinking.push(place(CELL / 2, DOOR_W, doorMat));
        } else if (kind < 0.75) {
          colliders.push(place(CELL / 2, DOOR_W, wallMat));
        }
      }
    }
  }

  const propGeometries = [
    new THREE.TorusKnotGeometry(0.6, 0.2, detail, 16),
    new THREE.SphereGeometry(0.8, detail, detail / 2),
    new THREE.TorusGeometry(0.7, 0.25, 24, detail),
  ];
  for (let i = 0; i < rooms * rooms * propsPerRoom; i++) {
    const room = Math.floor(i / propsPerRoom);
    const prop = new THREE.Mesh(propGeometries[i % 3], propMats[i % 4]);
    prop.position.set(
      ((room % rooms) + 0.1 + 0.8 * rnd()) * CELL,
      1 + rnd() * (WALL_H - 3),
      (Math.floor(room / rooms) + 0.1 + 0.8 * rnd()) * CELL
    );
    prop.rotation.set(rnd() * 6, rnd() * 6, 0);
    viz.scene.add(prop);
  }

  viz.registerBeforeRenderCb(curTimeSeconds => {
    for (const { mesh, axis, origin, phase } of sliding) {
      mesh.position[axis] = origin + DOOR_W * Math.max(0, Math.sin(curTimeSeconds * 2 + phase));
    }
    blinking.forEach((mesh, i) => {
      mesh.visible = (curTimeSeconds * 1.5 + i * 0.37) % 1 < 0.5;
    });
  });

  viz.collisionWorldLoadedCbs.push(fpCtx => {
    for (const mesh of colliders) fpCtx.addTriMesh(mesh);
  });

  configureDefaultPostprocessingPipeline({
    viz,
    quality: vizConf.graphics.quality,
    occlusionCulling: true,
  });

  const mid = (Math.floor(rooms / 2) + 0.5) * CELL;
  return {
    locations: {
      spawn: { pos: new THREE.Vector3(mid, 2, mid), rot: new THREE.Vector3(0, 0.7, 0) },
      corner: { pos: new THREE.Vector3(CELL / 2, 2, CELL / 2), rot: new THREE.Vector3(0, -2.35, 0) },
      overview: { pos: new THREE.Vector3(-20, 60, -20), rot: new THREE.Vector3(-0.5, -2.35, 0) },
    },
    spawnLocation: 'spawn',
    debugPos: true,
    gravity: 40,
    player: {
      moveSpeed: { onGround: 14, inAir: 14 },
      colliderSize: { height: 2.2, radius: 0.5 },
      jumpVelocity: 18,
    },
  };
};
