import { FullScreenQuad } from 'three/examples/jsm/postprocessing/Pass.js';
import * as THREE from 'three';

import { getOcclusionUniforms } from 'src/viz/shaders/customShader';
import { DepthPyramid } from './DepthPyramid';

const MAX_GRID_WIDTH = 128;
const SLOT_COUNT = 4;

interface Entry {
  mesh: THREE.Mesh;
  box: THREE.Box3 | null;
  /** World transform as of `frame`; compared each frame to detect movement. */
  matrixWorld: THREE.Matrix4;
  geometry: THREE.BufferGeometry;
  material: THREE.Material | THREE.Material[];
  instanceVersion: number;
  frame: number;
  changedFrame: number;
  testedFrame: number;
  hidden: boolean;
  hiddenSince: number;
  /** First frame this would have been skipped; drawn anyway so its program compiles up front. */
  warmFrame: number;
}

interface Discount {
  box: THREE.Box3;
  matrixWorld: THREE.Matrix4;
}

interface Slot {
  pbo: WebGLBuffer;
  bytes: number;
  sync: WebGLSync | null;
  frame: number;
  w: number;
  h: number;
  widthTexels: number;
  heightTexels: number;
  tile: number;
  matrixWorld: THREE.Matrix4;
  projection: THREE.Matrix4;
  /** Occluders that changed after this capture, at the transform it saw them with. */
  discounts: Discount[];
}

let patched = false;
const ensureMeshGate = (getActive: () => OcclusionCuller | null) => {
  if (patched) return;
  patched = true;
  const inFrustum = THREE.Mesh.prototype.intersectsFrustum;
  THREE.Mesh.prototype.intersectsFrustum = function (frustum) {
    return inFrustum.call(this, frustum) && !getActive()?.shouldSkip(this);
  };
};

const isCullable = (mesh: THREE.Mesh) => {
  if (!mesh.frustumCulled || mesh.userData.noOcclusionCull || (mesh as THREE.SkinnedMesh).isSkinnedMesh) {
    return false;
  }
  const ok = (m: THREE.Material) => m.depthTest && !m.userData.displacesVertices;
  return Array.isArray(mesh.material) ? mesh.material.every(ok) : ok(mesh.material);
};

const computeBox = (mesh: THREE.Mesh): THREE.Box3 | null => {
  if ((mesh as THREE.InstancedMesh).isInstancedMesh) {
    const inst = mesh as THREE.InstancedMesh;
    inst.computeBoundingBox();
    return inst.boundingBox;
  }
  if (!mesh.geometry.attributes.position) return null;
  if (!mesh.geometry.boundingBox) mesh.geometry.computeBoundingBox();
  return mesh.geometry.boundingBox;
};

/**
 * Skips meshes hidden behind the depth prepass. Each frame's prepass depth is reduced to a small
 * grid and read back without stalling; the newest grid to arrive (normally last frame's)
 * is tested against every mesh's box from the current camera. See `DepthPyramid` for how camera
 * motion since the capture is accounted for.
 */
export class OcclusionCuller {
  /** The culler whose `run` is in progress. */
  private static active: OcclusionCuller | null = null;

  public enabled = true;
  /** Ignores captures newer than this many frames, to simulate a GPU running behind. */
  public minLatencyFrames = 0;
  public readonly stats = { tested: 0, hidden: 0, latencyFrames: -1, cpuMs: 0 };

  private readonly renderer: THREE.WebGLRenderer;
  private readonly gl: WebGL2RenderingContext;
  private readonly pyramid = new DepthPyramid();
  private readonly entries = new WeakMap<THREE.Object3D, Entry>();
  private list: Entry[] = [];
  private prevList: Entry[] = [];
  private readonly slots: Slot[] = [];
  /** Frame of the capture in `pyramid`; -1 until one lands. */
  private loadedFrame = -1;
  private frame = 0;
  private ditherActive = false;
  private data = new Float32Array(0);
  private readonly target = new THREE.WebGLRenderTarget(1, 1, { depthBuffer: false, count: 2 });
  private readonly quad: FullScreenQuad;
  private readonly reduceMaterial = new THREE.RawShaderMaterial({
    glslVersion: THREE.GLSL3,
    depthTest: false,
    depthWrite: false,
    blending: THREE.NoBlending,
    defines: { TILE: 8 },
    uniforms: { depthTex: { value: null } },
    vertexShader: /* glsl */ `
      in vec3 position;
      void main() { gl_Position = vec4(position.xy, 0., 1.); }
    `,
    // Writes raw float bytes, so the readback lands directly in a Float32Array.
    fragmentShader: /* glsl */ `
      precision highp float;
      precision highp int;
      uniform highp sampler2D depthTex;
      layout(location = 0) out vec4 outFarthest;
      layout(location = 1) out vec4 outNearest;
      vec4 toBytes(float v) {
        return vec4((uvec4(floatBitsToUint(v)) >> uvec4(0u, 8u, 16u, 24u)) & 255u) / 255.;
      }
      void main() {
        ivec2 lo = ivec2(gl_FragCoord.xy) * TILE;
        ivec2 last = textureSize(depthTex, 0) - 1;
        float nearest = 1.;
        float farthest = 0.;
        for (int y = 0; y < TILE; y++) {
          for (int x = 0; x < TILE; x++) {
            float d = texelFetch(depthTex, min(lo + ivec2(x, y), last), 0).r;
            nearest = min(nearest, d);
            farthest = max(farthest, d);
          }
        }
        outFarthest = toBytes(farthest);
        outNearest = toBytes(nearest);
      }
    `,
  });

  constructor(renderer: THREE.WebGLRenderer) {
    this.renderer = renderer;
    this.gl = renderer.getContext() as WebGL2RenderingContext;
    this.quad = new FullScreenQuad(this.reduceMaterial);
    ensureMeshGate(() => OcclusionCuller.active);

    // Shadow maps render nested inside the main pass, and a caster hidden from the camera still casts.
    const { shadowMap } = renderer;
    const renderShadows = shadowMap.render;
    shadowMap.render = (...args) => {
      const outer = OcclusionCuller.active;
      OcclusionCuller.active = null;
      renderShadows.apply(shadowMap, args);
      OcclusionCuller.active = outer;
    };
  }

  /** Runs `render` with hidden meshes skipped in every camera pass it makes. */
  run(scene: THREE.Scene, camera: THREE.Camera, render: () => void) {
    if (!this.enabled || !(camera instanceof THREE.PerspectiveCamera)) {
      this.reset();
      render();
      return;
    }
    const start = performance.now();
    this.update(scene, camera);
    this.stats.cpuMs = performance.now() - start;
    const { matrixWorldAutoUpdate } = scene;
    scene.matrixWorldAutoUpdate = false;
    OcclusionCuller.active = this;
    try {
      render();
    } finally {
      OcclusionCuller.active = null;
      scene.matrixWorldAutoUpdate = matrixWorldAutoUpdate;
    }
  }

  /** Drops every capture, so nothing is skipped until a new one lands. */
  reset() {
    this.loadedFrame = -1;
    for (const slot of this.slots) this.release(slot);
    this.stats.tested = this.stats.hidden = 0;
  }

  private update(scene: THREE.Scene, camera: THREE.PerspectiveCamera) {
    this.frame += 1;
    scene.updateMatrixWorld();
    camera.updateMatrixWorld();

    const ditherActive = getOcclusionUniforms().occlusionParams.z > 0.5;
    if (ditherActive !== this.ditherActive) {
      this.ditherActive = ditherActive;
      this.reset();
    }

    this.trackScene(scene);
    this.consume();

    this.stats.tested = this.stats.hidden = 0;
    this.stats.latencyFrames = this.loadedFrame < 0 ? -1 : this.frame - this.loadedFrame;
    if (this.loadedFrame >= 0) this.pyramid.setQueryCamera(camera);
  }

  /** Evaluated once per frame per mesh, by the first pass that finds it in the frustum. */
  shouldSkip(mesh: THREE.Object3D): boolean {
    const entry = this.entries.get(mesh);
    if (!entry || this.loadedFrame < 0) return false;
    const { frame, stats } = this;
    if (entry.testedFrame !== frame) {
      entry.testedFrame = frame;
      let hidden = false;
      if (entry.box && isCullable(entry.mesh)) {
        stats.tested += 1;
        hidden = this.pyramid.isHidden(entry.box, entry.matrixWorld);
      }
      if (hidden) {
        stats.hidden += 1;
        if (entry.warmFrame < 0) entry.warmFrame = frame;
      }
      hidden &&= entry.warmFrame !== frame;
      if (hidden !== entry.hidden) {
        entry.hidden = hidden;
        entry.hiddenSince = hidden ? frame : Infinity;
      }
    }
    return entry.hidden;
  }

  private trackScene(scene: THREE.Scene) {
    const { frame } = this;
    [this.list, this.prevList] = [this.prevList, this.list];
    this.list.length = 0;
    scene.traverseVisible(obj => {
      if (!(obj instanceof THREE.Mesh)) return;
      const mesh = obj as THREE.Mesh;
      const instanceVersion = (mesh as THREE.InstancedMesh).instanceMatrix?.version ?? 0;
      let entry = this.entries.get(mesh);
      if (!entry) {
        entry = {
          mesh,
          box: computeBox(mesh),
          matrixWorld: mesh.matrixWorld.clone(),
          geometry: mesh.geometry,
          material: mesh.material,
          instanceVersion,
          frame,
          changedFrame: -1,
          testedFrame: -1,
          hidden: false,
          hiddenSince: Infinity,
          warmFrame: -1,
        };
        this.entries.set(mesh, entry);
      } else if (
        entry.geometry !== mesh.geometry ||
        entry.material !== mesh.material ||
        entry.instanceVersion !== instanceVersion ||
        (mesh as THREE.SkinnedMesh).isSkinnedMesh ||
        !entry.matrixWorld.equals(mesh.matrixWorld)
      ) {
        this.discount(entry);
        if (entry.geometry !== mesh.geometry || entry.instanceVersion !== instanceVersion) {
          entry.box = computeBox(mesh);
        }
        entry.matrixWorld.copy(mesh.matrixWorld);
        entry.geometry = mesh.geometry;
        entry.material = mesh.material;
        entry.instanceVersion = instanceVersion;
      }
      entry.frame = frame;
      this.list.push(entry);
    });
    for (const entry of this.prevList) {
      if (entry.frame !== frame) this.discount(entry);
    }
  }

  /** Voids `entry` as an occluder in every capture taken since it last changed. */
  private discount(entry: Entry) {
    const { box, changedFrame } = entry;
    entry.changedFrame = this.frame;
    if (!box || (entry.material as THREE.Material).transparent) return;
    const stale = (capture: number) => capture >= changedFrame && capture < entry.hiddenSince;
    if (this.loadedFrame >= 0 && stale(this.loadedFrame)) {
      this.pyramid.discount(box, entry.matrixWorld);
    }
    for (const slot of this.slots) {
      if (slot.sync && stale(slot.frame)) {
        slot.discounts.push({ box: box.clone(), matrixWorld: entry.matrixWorld.clone() });
      }
    }
  }

  private release(slot: Slot) {
    if (slot.sync) this.gl.deleteSync(slot.sync);
    slot.sync = null;
    slot.discounts.length = 0;
  }

  /** Loads the newest capture the GPU has finished and frees any it supersedes. */
  private consume() {
    const { gl } = this;
    let newest: Slot | null = null;
    for (const slot of this.slots) {
      if (
        slot.sync &&
        this.frame - slot.frame >= this.minLatencyFrames &&
        slot.frame > (newest?.frame ?? -1) &&
        gl.getSyncParameter(slot.sync, gl.SYNC_STATUS) === gl.SIGNALED
      ) {
        newest = slot;
      }
    }
    if (!newest) return;

    const len = newest.bytes / 4;
    if (this.data.length !== len) this.data = new Float32Array(len);
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER, newest.pbo);
    gl.getBufferSubData(gl.PIXEL_PACK_BUFFER, 0, this.data);
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
    this.pyramid.load(this.data, newest.w, newest.h, newest.widthTexels, newest.heightTexels, newest.tile);
    this.pyramid.setCaptureCamera(newest.matrixWorld, newest.projection);
    for (const { box, matrixWorld } of newest.discounts) this.pyramid.discount(box, matrixWorld);
    this.loadedFrame = newest.frame;
    for (const slot of this.slots) {
      if (slot.frame <= this.loadedFrame) this.release(slot);
    }
  }

  /** Queues a readback of `depthTexture`, which must hold only opaque prepass depth from `camera`. */
  capture(depthTexture: THREE.Texture, width: number, height: number, camera: THREE.Camera) {
    if (OcclusionCuller.active !== this) return;
    const { gl, renderer, target } = this;
    let slot = this.slots.find(s => !s.sync);
    if (!slot) {
      if (this.slots.length >= SLOT_COUNT) return;
      slot = {
        pbo: gl.createBuffer(),
        bytes: 0,
        sync: null,
        frame: -1,
        w: 0,
        h: 0,
        widthTexels: 0,
        heightTexels: 0,
        tile: 1,
        matrixWorld: new THREE.Matrix4(),
        projection: new THREE.Matrix4(),
        discounts: [],
      };
      this.slots.push(slot);
    }

    const tile = Math.ceil(width / MAX_GRID_WIDTH);
    const w = Math.ceil(width / tile);
    const h = Math.ceil(height / tile);
    target.setSize(w, h);
    const { uniforms, defines } = this.reduceMaterial;
    uniforms.depthTex.value = depthTexture;
    if (defines.TILE !== tile) {
      defines.TILE = tile;
      this.reduceMaterial.needsUpdate = true;
    }
    const prevTarget = renderer.getRenderTarget();
    renderer.setRenderTarget(target);
    this.quad.render(renderer);

    const bandBytes = w * h * 4;
    const bytes = 2 * bandBytes;
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER, slot.pbo);
    if (slot.bytes !== bytes) gl.bufferData(gl.PIXEL_PACK_BUFFER, bytes, gl.STREAM_READ);
    for (let i = 0; i < 2; i++) {
      gl.readBuffer(gl.COLOR_ATTACHMENT0 + i);
      gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, i * bandBytes);
    }
    gl.readBuffer(gl.COLOR_ATTACHMENT0);
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
    renderer.setRenderTarget(prevTarget);

    slot.bytes = bytes;
    slot.sync = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
    slot.frame = this.frame;
    slot.w = w;
    slot.h = h;
    slot.widthTexels = width / tile;
    slot.heightTexels = height / tile;
    slot.tile = tile;
    slot.matrixWorld.copy(camera.matrixWorld);
    slot.projection.copy(camera.projectionMatrix);
  }

  dispose() {
    for (const slot of this.slots) {
      this.release(slot);
      this.gl.deleteBuffer(slot.pbo);
    }
    this.target.dispose();
    this.quad.dispose();
    this.reduceMaterial.dispose();
  }
}
