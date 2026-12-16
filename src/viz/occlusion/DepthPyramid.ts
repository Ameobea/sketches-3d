import * as THREE from 'three';

interface Level {
  w: number;
  h: number;
  /** Farthest window depth in each texel's footprint. */
  max: Float32Array;
  /** Nearest. */
  min: Float32Array;
  /** Largest depth discontinuity. */
  jump: Float32Array;
}

const DEPTH_EPS = 3e-7;
/** Widest gap, in pixels, tolerated between occluders whose silhouettes the camera motion separates. */
const MAX_GAP_PX = 0.5;
/** Slack on the "new frustum is inside the old one" test so an unmoved camera passes it. */
const SIDE_EPS = 1e-5;

const _m = new THREE.Matrix4();
const _v = new THREE.Vector3();

const rotate = (v: THREE.Vector3, { elements: e }: THREE.Matrix4) =>
  v.set(
    e[0] * v.x + e[4] * v.y + e[8] * v.z,
    e[1] * v.x + e[5] * v.y + e[9] * v.z,
    e[2] * v.x + e[6] * v.y + e[10] * v.z
  );

/** Texel-space rect, inclusive-exclusive, in float texels until it is floored for lookup. */
type Rect = [x0: number, y0: number, x1: number, y1: number];
const _rect: Rect = [0, 0, 0, 0];
const _grown: Rect = [0, 0, 0, 0];
const _clip = new Float64Array(32);

/**
 * A captured min/max depth grid plus the camera that saw it, answering "is this box hidden from a
 * camera that has since moved?".
 *
 * For a point P and camera displacement d, the sight line from the new camera to P projects in the
 * captured view to a segment starting at P's projection and drifting by at most d's parallax at the
 * nearest captured depth it crosses. If every texel along that drift is nearer than P, the line had
 * to pass through a captured surface, or slip between two surfaces whose silhouettes overlapped in
 * the capture. The depth jump between those bounds how far apart the motion can have pulled them.
 */
export class DepthPyramid {
  private levels: Level[] = [];
  private readonly view = new THREE.Matrix4();
  private readonly viewProj = new THREE.Matrix4();
  private readonly camMatrix = new THREE.Matrix4();
  private readonly camPos = new THREE.Vector3();
  private fx = 1;
  private fy = 1;
  private near = 0.1;
  private far = 1000;
  /** NDC → texel scale; fractional because the last tile column/row may be partial. */
  private sx = 1;
  private sy = 1;
  /** Displacement of the querying camera in captured view space, +z forward. */
  private dx = 0;
  private dy = 0;
  private dz = 0;
  private pxPerTexel = 1;
  private moved = false;
  /** Distance from the querying camera to its near plane's corners; nearer surfaces may be clipped away. */
  private nearReach = 0;
  /** Whether everything the querying camera sees lies inside each captured frustum side. */
  private readonly sideCovered = [false, false, false, false];

  // Projected-box outputs of `project`.
  private nearDepth = 0;
  private farZ = 0;
  /** Set by `grow`: pixels of relative parallax per unit of inverse view depth, at worst over the box. */
  private gapScale = 0;

  /** `data` holds `h` rows of max depth then of min depth, bottom row first. */
  load(data: Float32Array, w: number, h: number, widthTexels: number, heightTexels: number, tile: number) {
    this.pxPerTexel = tile;
    if (this.levels[0]?.w !== w || this.levels[0].h !== h) {
      this.levels = [];
      for (let lw = w, lh = h; ; lw = (lw + 1) >> 1, lh = (lh + 1) >> 1) {
        const n = lw * lh;
        this.levels.push({
          w: lw,
          h: lh,
          max: new Float32Array(n),
          min: new Float32Array(n),
          jump: new Float32Array(n),
        });
        if (lw === 1 && lh === 1) break;
      }
    }
    this.sx = widthTexels / 2;
    this.sy = heightTexels / 2;

    const base = this.levels[0];
    base.max.set(data.subarray(0, w * h));
    base.min.set(data.subarray(w * h, 2 * w * h));
    this.findJumps();
    for (let l = 1; l < this.levels.length; l++) {
      const src = this.levels[l - 1];
      const dst = this.levels[l];
      for (let y = 0; y < dst.h; y++) {
        const r0 = 2 * y * src.w;
        const r1 = Math.min(2 * y + 1, src.h - 1) * src.w;
        for (let x = 0; x < dst.w; x++) {
          const c0 = 2 * x;
          const c1 = Math.min(c0 + 1, src.w - 1);
          const i = y * dst.w + x;
          dst.max[i] = Math.max(src.max[r0 + c0], src.max[r0 + c1], src.max[r1 + c0], src.max[r1 + c1]);
          dst.min[i] = Math.min(src.min[r0 + c0], src.min[r0 + c1], src.min[r1 + c0], src.min[r1 + c1]);
          dst.jump[i] = Math.max(src.jump[r0 + c0], src.jump[r0 + c1], src.jump[r1 + c0], src.jump[r1 + c1]);
        }
      }
    }
  }

  /**
   * Window depth is affine across a plane, and so are its per-tile extremes, so their second
   * differences isolate silhouettes.
   */
  private findJumps() {
    const { w, h, max, min, jump } = this.levels[0];
    const { abs } = Math;
    for (let y = 0; y < h; y++) {
      const up = y < h - 1 ? w : 0;
      const down = y > 0 ? w : 0;
      for (let x = 0; x < w; x++) {
        const i = y * w + x;
        const r = x < w - 1 ? 1 : 0;
        const l = x > 0 ? 1 : 0;
        const hi = 2 * max[i];
        const lo = 2 * min[i];
        jump[i] = Math.max(
          l & r && abs(max[i - l] + max[i + r] - hi),
          l & r && abs(min[i - l] + min[i + r] - lo),
          up && down && abs(max[i - down] + max[i + up] - hi),
          up && down && abs(min[i - down] + min[i + up] - lo)
        );
      }
    }
  }

  setCaptureCamera(viewInv: THREE.Matrix4, proj: THREE.Matrix4) {
    this.camMatrix.copy(viewInv);
    this.view.copy(viewInv).invert();
    this.viewProj.multiplyMatrices(proj, this.view);
    this.camPos.setFromMatrixPosition(viewInv);
    const p = proj.elements;
    this.fx = p[0];
    this.fy = p[5];
    this.near = p[14] / (p[10] - 1);
    this.far = p[14] / (p[10] + 1);
  }

  setQueryCamera(camera: THREE.PerspectiveCamera) {
    rotate(_v.setFromMatrixPosition(camera.matrixWorld).sub(this.camPos), this.view);
    this.dx = _v.x;
    this.dy = _v.y;
    this.dz = -_v.z;

    const { fx, fy, sideCovered } = this;
    const inside = (x: number, y: number, z: number, eps: number) => {
      sideCovered[0] &&= fx * x + z >= -eps;
      sideCovered[1] &&= fy * y + z >= -eps;
      sideCovered[2] &&= -fx * x + z >= -eps;
      sideCovered[3] &&= -fy * y + z >= -eps;
    };
    sideCovered.fill(true);
    inside(this.dx, this.dy, this.dz, SIDE_EPS);
    _m.multiplyMatrices(this.view, camera.matrixWorld);
    const p = camera.projectionMatrix.elements;
    this.moved = !this.camMatrix.equals(camera.matrixWorld);
    this.nearReach = camera.near * Math.hypot(1, 1 / p[0], 1 / p[5]);
    for (let i = 0; i < 4; i++) {
      rotate(_v.set((i & 1 ? 1 : -1) / p[0], (i & 2 ? 1 : -1) / p[5], -1), _m);
      inside(_v.x, _v.y, -_v.z, SIDE_EPS);
    }
  }

  /**
   * Writes the captured-view texel rect of the part of the box past the near plane. Returns how many
   * of its 8 corners are past it.
   */
  private project(box: THREE.Box3, matrixWorld: THREE.Matrix4, out: Rect): number {
    const e = _m.multiplyMatrices(this.viewProj, matrixWorld).elements;
    const { near } = this;
    let x0 = Infinity;
    let y0 = Infinity;
    let x1 = -Infinity;
    let y1 = -Infinity;
    let zNear = Infinity;
    let wMax = 0;
    const add = (cx: number, cy: number, cz: number, w: number) => {
      const px = cx / w;
      const py = cy / w;
      const pz = cz / w;
      if (px < x0) x0 = px;
      if (px > x1) x1 = px;
      if (py < y0) y0 = py;
      if (py > y1) y1 = py;
      if (pz < zNear) zNear = pz;
      if (w > wMax) wMax = w;
    };
    let inFront = 0;
    for (let i = 0; i < 8; i++) {
      const x = i & 1 ? box.max.x : box.min.x;
      const y = i & 2 ? box.max.y : box.min.y;
      const z = i & 4 ? box.max.z : box.min.z;
      const c = i * 4;
      _clip[c] = e[0] * x + e[4] * y + e[8] * z + e[12];
      _clip[c + 1] = e[1] * x + e[5] * y + e[9] * z + e[13];
      _clip[c + 2] = e[2] * x + e[6] * y + e[10] * z + e[14];
      _clip[c + 3] = e[3] * x + e[7] * y + e[11] * z + e[15];
      if (_clip[c + 3] > near) {
        inFront += 1;
        add(_clip[c], _clip[c + 1], _clip[c + 2], _clip[c + 3]);
      }
    }
    if (inFront > 0 && inFront < 8) {
      for (let i = 0; i < 8; i++) {
        for (let bit = 1; bit < 8; bit <<= 1) {
          const a = i * 4;
          const b = (i | bit) * 4;
          if (a === b || _clip[a + 3] > near === _clip[b + 3] > near) continue;
          const t = (near - _clip[a + 3]) / (_clip[b + 3] - _clip[a + 3]);
          const at = (o: number) => _clip[a + o] + t * (_clip[b + o] - _clip[a + o]);
          add(at(0), at(1), at(2), near);
        }
      }
    }
    // A pixel of slack, since silhouettes resample differently from frame to frame.
    const pad = 1 / this.pxPerTexel;
    out[0] = (x0 + 1) * this.sx - pad;
    out[1] = (y0 + 1) * this.sy - pad;
    out[2] = (x1 + 1) * this.sx + pad;
    out[3] = (y1 + 1) * this.sy + pad;
    this.nearDepth = zNear * 0.5 + 0.5;
    this.farZ = wMax;
    return inFront;
  }

  /** Clamps to the grid; false if a part past an uncovered side may now be on screen. */
  private clip(r: Rect): boolean {
    const { w, h } = this.levels[0];
    const c = this.sideCovered;
    if ((r[0] < 0 && !c[0]) || (r[1] < 0 && !c[1])) return false;
    if ((r[2] > 2 * this.sx && !c[2]) || (r[3] > 2 * this.sy && !c[3])) return false;
    r[0] = Math.min(Math.max(Math.floor(r[0]), 0), w - 1);
    r[1] = Math.min(Math.max(Math.floor(r[1]), 0), h - 1);
    r[2] = Math.max(Math.min(Math.ceil(r[2]), w), r[0] + 1);
    r[3] = Math.max(Math.min(Math.ceil(r[3]), h), r[1] + 1);
    return true;
  }

  private levelFor(r: Rect): number {
    const span = Math.max(r[2] - r[0], r[3] - r[1]);
    return Math.min(Math.max(Math.ceil(Math.log2(span)) - 1, 0), this.levels.length - 1);
  }

  private minDepth(r: Rect): number {
    const l = this.levelFor(r);
    const { w, min } = this.levels[l];
    let out = 1;
    for (let y = r[1] >> l; y <= (r[3] - 1) >> l; y++) {
      for (let x = r[0] >> l; x <= (r[2] - 1) >> l; x++) {
        out = Math.min(out, min[y * w + x]);
      }
    }
    return out;
  }

  private maxJump(r: Rect): number {
    const l = this.levelFor(r);
    const { w, jump } = this.levels[l];
    let out = 0;
    for (let y = r[1] >> l; y <= (r[3] - 1) >> l; y++) {
      for (let x = r[0] >> l; x <= (r[2] - 1) >> l; x++) {
        out = Math.max(out, jump[y * w + x]);
      }
    }
    return out;
  }

  private allNearer(l: number, x0: number, y0: number, x1: number, y1: number, r: Rect, z: number): boolean {
    const { w, max } = this.levels[l];
    for (let y = Math.max(y0, r[1] >> l); y <= Math.min(y1, (r[3] - 1) >> l); y++) {
      for (let x = Math.max(x0, r[0] >> l); x <= Math.min(x1, (r[2] - 1) >> l); x++) {
        if (max[y * w + x] < z) continue;
        if (l === 0 || !this.allNearer(l - 1, 2 * x, 2 * y, 2 * x + 1, 2 * y + 1, r, z)) return false;
      }
    }
    return true;
  }

  /** Widens `_rect` into `_grown` by the camera displacement's parallax at window depth `depth`. */
  private grow(depth: number): boolean {
    const { dx, dy, dz, fx, fy, sx, sy, near, far } = this;
    const z = (near * far) / (far - depth * (far - near));
    if (z <= dz + this.nearReach || this.farZ <= z) return false;
    const k = (this.farZ - z) / ((this.farZ - dz) * z);
    const vx0 = sx * (fx * dx - (_rect[0] / sx - 1) * dz);
    const vx1 = sx * (fx * dx - (_rect[2] / sx - 1) * dz);
    const vy0 = sy * (fy * dy - (_rect[1] / sy - 1) * dz);
    const vy1 = sy * (fy * dy - (_rect[3] / sy - 1) * dz);
    _grown[0] = _rect[0] + Math.min(k * vx0, 0);
    _grown[1] = _rect[1] + Math.min(k * vy0, 0);
    _grown[2] = _rect[2] + Math.max(k * vx1, 0);
    _grown[3] = _rect[3] + Math.max(k * vy1, 0);
    const { abs, max } = Math;
    this.gapScale = this.pxPerTexel * max(abs(vx0), abs(vx1), abs(vy0), abs(vy1));
    return this.clip(_grown);
  }

  isHidden(box: THREE.Box3, matrixWorld: THREE.Matrix4): boolean {
    if (this.project(box, matrixWorld, _rect) < 8) return false;
    const z = this.nearDepth - DEPTH_EPS;
    for (let i = 0; i < 4; i++) _grown[i] = _rect[i];
    if (!this.clip(_grown)) return false;
    if (this.moved) {
      // Growing can uncover nearer surfaces, which call for growing further.
      let depth = this.minDepth(_grown);
      for (let i = 0; ; i++) {
        if (i === 4 || !this.grow(depth)) return false;
        const next = this.minDepth(_grown);
        if (next >= depth) break;
        depth = next;
      }
      const { near, far } = this;
      const inverseDepthJump = (this.maxJump(_grown) * (far - near)) / (far * near);
      if (inverseDepthJump * this.gapScale > MAX_GAP_PX) return false;
    }
    const top = this.levelFor(_grown);
    return this.allNearer(top, 0, 0, Infinity, Infinity, _grown, z);
  }

  /**
   * Stops trusting depth the box may have contributed, e.g. because it moved since the capture.
   * Texels wholly nearer than the box saw something in front of it and stay valid.
   */
  discount(box: THREE.Box3, matrixWorld: THREE.Matrix4) {
    const { w, h, max } = this.levels[0];
    if (this.project(box, matrixWorld, _rect) === 0) return;
    const z = this.nearDepth - DEPTH_EPS;
    const x1 = Math.min(Math.ceil(_rect[2]), w);
    const y1 = Math.min(Math.ceil(_rect[3]), h);
    for (let y = Math.max(Math.floor(_rect[1]), 0); y < y1; y++) {
      for (let x = Math.max(Math.floor(_rect[0]), 0); x < x1; x++) {
        if (max[y * w + x] < z) continue;
        for (let l = 0; l < this.levels.length; l++) {
          const level = this.levels[l];
          const i = (y >> l) * level.w + (x >> l);
          if (level.max[i] === 1) break;
          level.max[i] = 1;
        }
      }
    }
  }
}
