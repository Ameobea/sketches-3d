window.__id = (() => {
  const r = viz.renderer;
  const cu = viz.postprocessingController.occlusionCuller;
  let RT, mat, W, H, buf;
  // Borrow constructors off live objects; three itself isn't global.
  const ctor = { RT: cu.target.constructor, Raw: cu.reduceMaterial.constructor };
  const init = () => {
    W = r.domElement.width;
    H = r.domElement.height;
    RT = new ctor.RT(W, H, { depthBuffer: true, minFilter: 1003, magFilter: 1003 });
    buf = new Uint8Array(W * H * 4);
    mat = new ctor.Raw({
      glslVersion: '300 es',
      uniforms: { id: { value: cu.camColor ?? { x: 0, y: 0, z: 0, isVector3: true } } },
      blending: 0,
      vertexShader: `invariant gl_Position; in vec3 position; uniform mat4 modelViewMatrix, projectionMatrix;
        #ifdef USE_INSTANCING
        in mat4 instanceMatrix;
        #endif
        void main(){ vec4 p=vec4(position,1.);
        #ifdef USE_INSTANCING
        p=instanceMatrix*p;
        #endif
        gl_Position=projectionMatrix*(modelViewMatrix*p);} `,
      fragmentShader: `precision highp float; precision highp int; uniform float idf; out vec4 o; void main(){ uint i=uint(idf); o=vec4(float(i&255u),float((i>>8)&255u),float((i>>16)&255u),255.)/255.; }`,
    });
    mat.uniforms = { idf: { value: 0 } };
  };
  // Pixels owned by each mesh when nothing is culled, at the current camera.
  const visible = () => {
    if (!RT) init();
    const meshes = [],
      saved = [];
    const nonMesh = [];
    viz.scene.traverseVisible(o => {
      if (!o.isMesh) {
        if (o.isLine || o.isPoints || o.isSprite) nonMesh.push(o);
        return;
      }
      const m = o.material,
        t = !Array.isArray(m) && (m.transparent || m.depthTest === false);
      saved.push([o, o.onBeforeRender, t]);
    });
    const draw = want => {
      for (const [o, , t] of saved) {
        if (t !== want) {
          o.visible = false;
          continue;
        }
        meshes.push(o);
        const id = meshes.length;
        Object.defineProperty(o, 'onBeforeRender', {
          configurable: true,
          writable: true,
          value: () => {
            mat.uniforms.idf.value = id;
            mat.uniformsNeedUpdate = true;
            mat.side = (Array.isArray(o.material) ? o.material[0] : o.material).side;
          },
        });
      }
      mat.depthWrite = !want;
      viz.scene.overrideMaterial = mat;
      r.render(viz.scene, viz.camera);
      for (const [o] of saved) o.visible = true;
    };
    for (const o of nonMesh) o.visible = false;
    const pt = r.getRenderTarget(),
      pb = viz.scene.background,
      po = viz.scene.overrideMaterial,
      ps = r.shadowMap.enabled,
      pa = r.autoClear,
      lm = viz.camera.layers.mask;
    viz.scene.background = null;
    r.shadowMap.enabled = false;
    r.autoClear = false;
    viz.camera.layers.mask = -1;
    // hiding a parent hides children, so flatten by only toggling meshes without mesh children
    r.setRenderTarget(RT);
    r.state.buffers.depth.setMask(true);
    r.state.buffers.color.setMask(true);
    r.setClearColor(0, 0);
    r.clear(true, true, false);
    draw(false);
    draw(true);
    r.readRenderTargetPixels(RT, 0, 0, W, H, buf);
    r.setRenderTarget(pt);
    for (const [o, f] of saved) o.onBeforeRender = f;
    for (const o of nonMesh) o.visible = true;
    viz.scene.background = pb;
    viz.scene.overrideMaterial = po;
    r.shadowMap.enabled = ps;
    r.autoClear = pa;
    viz.camera.layers.mask = lm;
    window.__ids = meshes;
    const px = new Map();
    for (let i = 0; i < buf.length; i += 4) {
      const id = buf[i] | (buf[i + 1] << 8) | (buf[i + 2] << 16);
      if (id) px.set(id, (px.get(id) ?? 0) + 1);
    }
    window.__px = [...px].slice(0, 12);
    window.__mc = meshes.length;
    const out = new Map();
    for (const [id, n] of px) out.set(meshes[id - 1], n);
    return out;
  };
  const tick = () => new Promise(requestAnimationFrame);
  /** speed: u/s, yaw: rad/s. Returns popping stats + how much of the truly-hidden set was culled. */
  const path = async (
    p,
    { frames = 150, speed = 20, yaw = 2, latency = 0, mode = 'strafe', step = 0 } = {}
  ) => {
    vizCapture.pose(p);
    cu.reset();
    cu.minLatencyFrames = latency;
    const cam = viz.camera,
      p0 = cam.position.clone(),
      r0 = cam.rotation.clone();
    const dt = 1 / 60;
    const V3 = p0.constructor,
      right = new V3(1, 0, 0).applyQuaternion(cam.quaternion),
      fwd = new V3(0, 0, -1).applyQuaternion(cam.quaternion);
    fwd.y = 0;
    fwd.normalize();
    const res = {
      frames: 0,
      badFrames: 0,
      badPx: 0,
      worst: 0,
      inView: 0,
      trulyHidden: 0,
      culled: 0,
      lat: {},
      cpu: [],
      names: {},
      worstRun: 0,
    };
    const run = new Map();
    for (let f = 0; f < frames; f++) {
      const t = f * dt;
      if (speed) {
        const w = 1.2;
        const s = (Math.sin(t * w * 2) * speed) / (2 * w);
        cam.position.copy(p0).addScaledVector(mode === 'fwd' ? fwd : right, s);
        if (mode === 'both') cam.position.addScaledVector(fwd, (Math.cos(t * 3) * speed) / 3 - speed / 3);
      }
      cam.rotation.set(r0.x, r0.y + (Math.sin(t * 2) * yaw) / 2, r0.z, 'YXZ');
      cam.updateMatrixWorld();
      await tick();
      viz.captureFrame(step);
      if (f < 10) continue;
      const vis = visible();
      const pr = cu.list.filter(e => e.hidden && e.testedFrame === cu.frame);
      let bad = 0;
      const badNow = new Set();
      for (const e of pr) {
        const n = vis.get(e.mesh);
        if (n) {
          bad += n;
          badNow.add(e.mesh);
          const k = e.mesh.name || String(e.mesh.id);
          res.names[k] = (res.names[k] ?? 0) + n;
        }
      }
      for (const m of badNow) {
        const n = (run.get(m) ?? 0) + 1;
        run.set(m, n);
        res.worstRun = Math.max(res.worstRun, n);
      }
      for (const m of [...run.keys()]) if (!badNow.has(m)) run.delete(m);
      if (bad) {
        const B = new Set(badNow),
          hit = i => B.has(window.__ids[(buf[i * 4] | (buf[i * 4 + 1] << 8) | (buf[i * 4 + 2] << 16)) - 1]);
        let thick = 0;
        for (let y = 1; y < H - 1; y++)
          for (let x = 1; x < W - 1; x++) {
            const i = y * W + x;
            if (hit(i) && (hit(i - 1) || hit(i + 1)) && (hit(i - W) || hit(i + W))) thick++;
          }
        res.thick = Math.max(res.thick ?? 0, thick);
      }
      if (bad > 1000)
        (res.dump ??= []).push({
          f,
          cam: cam.position.toArray(),
          prevCam: window.__pc,
          loaded: cu.frame - cu.loadedFrame,
          d: [cu.pyramid.dx, cu.pyramid.dy, cu.pyramid.dz],
          sides: [...cu.pyramid.sideCovered],
          objs: pr
            .filter(e => vis.get(e.mesh) > 1000)
            .map(e => {
              const py = cu.pyramid,
                R = [0, 0, 0, 0];
              const nf = py.project(e.box, e.matrixWorld, R);
              const nd = py.nearDepth,
                fz = py.farZ;
              py.setQueryCamera(cam);
              return {
                pos: e.mesh.position.toArray(),
                box: [...e.box.min.toArray(), ...e.box.max.toArray()].map(x => +x.toFixed(2)),
                px: vis.get(e.mesh),
                nf,
                nd,
                fz,
                R,
                again: py.isHidden(e.box, e.matrixWorld),
                changed: cu.frame - e.changedFrame,
                since: cu.frame - e.hiddenSince,
              };
            }),
        });
      window.__pc = cam.position.toArray();
      res.frames++;
      if (bad) res.badFrames++;
      res.badPx += bad;
      res.worst = Math.max(res.worst, bad);
      res.cpu.push(cu.stats.cpuMs);
      res.lat[cu.stats.latencyFrames] = (res.lat[cu.stats.latencyFrames] ?? 0) + 1;
      const inF = e => e.mesh.frustumCulled && e.mesh.geometry.boundingSphere && __fr(e.mesh);
      for (const e of cu.list) {
        if (!inF(e)) continue;
        res.inView++;
        if (!vis.get(e.mesh)) {
          res.trulyHidden++;
          if (e.hidden) res.culled++;
        }
      }
    }
    res.cpu.sort((a, b) => a - b);
    res.cpu = [res.cpu[res.cpu.length >> 1], res.cpu[Math.floor(res.cpu.length * 0.95)]];
    cu.minLatencyFrames = 0;
    return res;
  };
  // sphere-vs-frustum from the current camera
  const __fr = m => {
    const s = m.geometry.boundingSphere,
      c = s.center.clone().applyMatrix4(m.matrixWorld),
      rad = s.radius * m.matrixWorld.getMaxScaleOnAxis();
    c.applyMatrix4(viz.camera.matrixWorldInverse);
    const p = viz.camera.projectionMatrix.elements,
      fx = p[0],
      fy = p[5],
      z = -c.z;
    if (z < -rad) return false;
    const nx = Math.hypot(fx, 1),
      ny = Math.hypot(fy, 1);
    return (z - fx * Math.abs(c.x)) / nx > -rad && (z - fy * Math.abs(c.y)) / ny > -rad;
  };
  return { visible, path };
})();
