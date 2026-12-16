// Injected probe: segmented GPU timers, draw log, exact per-object visibility via ANY_SAMPLES_PASSED.
window.__occ = (() => {
  const viz = window.viz,
    r = viz.renderer,
    gl = r.getContext();
  const T = gl.getExtension('EXT_disjoint_timer_query_webgl2');
  const st = {
    timing: false,
    seg: null,
    q: null,
    pend: [],
    cpu: {},
    hidden: new Set(),
    hideShadow: false,
    oracle: null,
    log: null,
    phase: 'other',
  };
  const seg = name => {
    if (st.q) {
      gl.endQuery(T.TIME_ELAPSED_EXT);
      st.q = null;
    }
    const now = performance.now();
    if (st.seg) st.cpu[st.seg] = (st.cpu[st.seg] ?? 0) + now - st.t0;
    st.seg = name;
    st.t0 = now;
    if (name && st.timing && T) {
      st.q = gl.createQuery();
      gl.beginQuery(T.TIME_ELAPSED_EXT, st.q);
      st.pend.push([name, st.q]);
    }
  };
  const passes = viz.postprocessingController?.effectComposer?.passes ?? [];
  const nameOf = p => {
    const n = p.constructor.name.replace(/^_+/, '');
    return n === 'DepthPass' ? 'depth' : n === 'MainRenderPass' ? 'main' : n;
  };
  for (const p of passes) {
    const orig = p.render,
      n = nameOf(p);
    p.render = function (...a) {
      seg(n);
      st.phase = n;
      try {
        return orig.apply(this, a);
      } finally {
        st.phase = 'other';
        seg('other');
      }
    };
  }
  const sm = r.shadowMap,
    smr = sm.render;
  sm.render = function (...a) {
    const active = sm.enabled && (sm.autoUpdate || sm.needsUpdate) && a[0].length;
    if (!active) return smr.apply(this, a);
    const prev = st.phase,
      ps = st.seg;
    st.phase = 'shadow';
    seg('shadow');
    try {
      return smr.apply(this, a);
    } finally {
      st.phase = prev;
      seg(ps);
    }
  };
  const tri = (g, o) => {
    const n = g.index ? g.index.count : (g.attributes.position?.count ?? 0);
    return (Math.min(n, g.drawRange.count) / 3) * (o.isInstancedMesh ? o.count : 1);
  };
  const rbd = r.renderBufferDirect;
  r.renderBufferDirect = function (cam, scene, geom, mat, obj, group) {
    const ph = st.phase;
    if ((ph === 'depth' || ph === 'main') && st.hidden.has(obj)) return;
    if (st.log) {
      const l = (st.log[ph] ??= { calls: 0, tris: 0 });
      l.calls++;
      l.tris += group ? group.count / 3 : tri(geom, obj);
    }
    if (st.oracle && ph === 'main') {
      const q = gl.createQuery();
      gl.beginQuery(gl.ANY_SAMPLES_PASSED, q);
      rbd.call(this, cam, scene, geom, mat, obj, group);
      gl.endQuery(gl.ANY_SAMPLES_PASSED);
      st.oracle.push([obj, q, tri(geom, obj), mat]);
      return;
    }
    return rbd.call(this, cam, scene, geom, mat, obj, group);
  };
  const tick = () =>
    new Promise(res => {
      const c = new MessageChannel();
      c.port1.onmessage = res;
      c.port2.postMessage(0);
    });
  const wait = async q => {
    gl.flush();
    for (let i = 0; i < 20000; i++) {
      if (gl.getQueryParameter(q, gl.QUERY_RESULT_AVAILABLE)) return gl.getQueryParameter(q, gl.QUERY_RESULT);
      await tick();
    }
    return null;
  };
  const info = console.info;
  console.info = (...a) => String(a[0]).startsWith('[vizCapture]') || info(...a);
  const frame = () => {
    seg('other');
    viz.captureFrame(0);
    seg(null);
  };
  const oracle = async () => {
    st.hidden = new Set();
    st.log = {};
    st.oracle = [];
    frame();
    const list = st.oracle,
      log = st.log;
    st.oracle = st.log = null;
    const hid = new Map();
    let trisHidden = 0,
      trisAll = 0,
      n = 0;
    const vis = new Set();
    for (const [o, q, t] of list) {
      const v = await wait(q);
      gl.deleteQuery(q);
      n++;
      trisAll += t;
      if (v) vis.add(o);
      else {
        trisHidden += t;
        hid.set(o, t);
      }
    }
    for (const o of vis) hid.delete(o);
    return { hidden: hid, vis, log, mainDraws: n, hiddenDraws: hid.size, trisAll, trisHidden };
  };
  const time = async n => {
    st.timing = true;
    st.cpu = {};
    st.pend = [];
    const t0 = performance.now();
    for (let i = 0; i < n; i++) frame();
    const cpuTotal = (performance.now() - t0) / n;
    st.timing = false;
    const gpu = {};
    for (const [k, q] of st.pend) {
      const v = await wait(q);
      gl.deleteQuery(q);
      gpu[k] = (gpu[k] ?? 0) + v / 1e6 / n;
    }
    const cpu = {};
    for (const k in st.cpu) cpu[k] = st.cpu[k] / n;
    return { gpu, cpu, cpuTotal, disjoint: gl.getParameter(T.GPU_DISJOINT_EXT) };
  };
  return { st, frame, oracle, time, T: !!T, passes: passes.map(nameOf), tri, wait, rbd, seg, gl, tick };
})();
