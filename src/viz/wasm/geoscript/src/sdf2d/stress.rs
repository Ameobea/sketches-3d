//! Tracer stress harness: sweeps fields through `sdf_to_path`'s and `rail_sweep`'s tracing and
//! scores each outline against an independent fine quadtree of the zero set.
//!
//! `just test -p geoscript sdf2d::stress::stress -- --exact --ignored --nocapture` runs every case
//! in parallel (`STRESS_SEQ=1` for one thread, for timing); `STRESS_CASES=a,b` filters, and
//! `STRESS_DUMP=case:mode:k;…` writes PNGs of those traces to `STRESS_OUT` (default: the temp
//! dir). `stress_one` (`STRESS_ONE=case:mode:k`, optional `STRESS_VIEW=x0,y0,x1,y1`) images one
//! trace; `stress_bench` (`STRESS_CASES`, optional `STRESS_MODE`) only traces, for profiling.

use std::{collections::HashMap, rc::Rc, time::Instant};

use fxhash::FxHashMap;

use super::{
  profile::ProfileTracer,
  trace::{self, Loop, BUDGET, EVALS},
  Node, Sdf2d, V,
};
use crate::{parse_and_eval_program, EvalCtx};

const N: usize = 48;

/// `(name, expression of u in [0, 1] giving an sdf2d)`.
pub(crate) const CASES: &[(&str, &str)] = &[
  (
    "x_lerp_rect4",
    "{ t = pow(cos(u * tau) * 0.5 + 0.5, 4)
       x = (path() | move(-1, -1) | line(1, 1) | scale(2) | sdf | sub(b=0.4))
         | smin(b=path() | move(1, -1) | line(-1, 1) | scale(2) | sdf | sub(b=0.4), k=1, \
     kind='exp')
       mix(t, x, rect(v2(0), v2(4, 1)) | sdf) }",
  ),
  (
    "x_lerp_rect20",
    "{ t = pow(cos(u * tau) * 0.5 + 0.5, 4)
       x = (path() | move(-1, -1) | line(1, 1) | scale(2) | sdf | sub(b=0.4))
         | smin(b=path() | move(1, -1) | line(-1, 1) | scale(2) | sdf | sub(b=0.4), k=1, \
     kind='exp')
       mix(t, x, rect(v2(0), v2(20, 1)) | sdf) }",
  ),
  (
    "x_rot",
    "{ x = (path() | move(-1, -1) | line(1, 1) | scale(2) | sdf | sub(b=0.4))
         | smin(b=path() | move(1, -1) | line(-1, 1) | scale(2) | sdf | sub(b=0.4), k=0.3 + u * \
     0.5)
       x | rot(u * 1.3) | translate(v2(0.01 * u, -0.02)) }",
  ),
  (
    "rect_rot",
    "sdf(rect(v2(0.3, -0.1), v2(3, 1.2))) | rot(u * pi / 2)",
  ),
  (
    "star_smin",
    "{ star = 0..10 -> |i| { a = i * pi / 5; r = if i % 2 == 0 { 6 } else { 3 }; v2(cos(a), \
     sin(a)) * r }
       smin(sdf(polygon(star)), sdf(circle(v2(6.5, 0), 1.5)), 0.2 + u * 0.4) | rot(u * 0.6) }",
  ),
  (
    "gear",
    "{ pts = 0..48 -> |i| { a = i * tau / 48; r = if i % 4 < 2 { 5 } else { 4 }; v2(cos(a), \
     sin(a)) * r }
       sdf(polygon(pts)) | rot(u * 0.4) }",
  ),
  (
    "spiky",
    "{ pts = 0..14 -> |i| { a = i * tau / 14; r = if i % 2 == 0 { 5 } else { 1.2 + u }; \
     v2(cos(a), sin(a)) * r }
       sdf(polygon(pts)) | rot(u) }",
  ),
  (
    "islands_trade",
    "min(sdf(circle(v2(-3, 0), 1 + u)), sdf(circle(v2(3, 0), 2 - u)))",
  ),
  (
    "lumpy_ring",
    "{ cs = 0..12 -> |i| { a = i * tau / 12 + u; sdf(circle(v2(cos(a), sin(a)) * 4, 1.2 + 0.5 * \
     sin(i * 1.7 + u * 5))) }
       cs | reduce(|a, b| smin(a, b, 0.6)) }",
  ),
  (
    "lumpy_ring_exp",
    "{ cs = 0..12 -> |i| { a = i * tau / 12 + u; sdf(circle(v2(cos(a), sin(a)) * 4, 1.2 + 0.5 * \
     sin(i * 1.7 + u * 5))) }
       cs | reduce(|a, b| smin(a, b, 0.6, 'exp')) }",
  ),
  (
    "holes",
    "{ hs = 0..5 -> |i| sdf(circle(v2(-4 + i * 2, 0.3 * sin(i + u * 3)), 0.5 + 0.2 * u))
       difference(sdf(rect(v2(0), v2(12, 3))), hs | reduce(|a, b| min(a, b))) }",
  ),
  (
    "thin_ring",
    "abs(sdf(circle(v2(0.2, 0), 3 + u))) - (0.02 + 0.05 * u)",
  ),
  (
    "thin_stroke",
    "sdf(polyline([v2(-4, 0), v2(0, 1 + u), v2(4, 0), v2(3, -2)])) - 0.03",
  ),
  (
    "lerp_far",
    "lerp(0.2 + u * 0.6, sdf(rect(v2(0), v2(30, 1))), sdf(circle(v2(0), 2)))",
  ),
  (
    "xor_squares",
    "xor(sdf(rect(v2(0), 4)) | rot(u), sdf(rect(v2(0.3, 0.1), 2)))",
  ),
  (
    "bezier_blob",
    "{ p = path() | move(v2(-3, -2)) | quadratic_bezier(v2(0, 5 + u), v2(3, -2)) | \
     cubic_bezier(v2(2, -4 + u), v2(-2, -4), v2(-3, -2)) | close
       smin(sdf(p), sdf(circle(v2(2, 1), 1)), 0.5) }",
  ),
  (
    "elongate_sym",
    "symmetrize(v2(1, 0.3), elongate(v2(1 + u, 0.3), sdf(circle(v2(0), 1))) | translate(v2(0.8, \
     0.2)) | rot(u))",
  ),
  (
    "tiny_scale",
    "smin(sdf(rect(v2(0), v2(0.004, 0.001))), sdf(circle(v2(0.002, 0), 0.0008)), 0.0003) | rot(u)",
  ),
  (
    "comb",
    "{ teeth = 0..9 -> |i| sdf(rect(v2(-4 + i, 1), v2(0.25 + 0.1 * u, 2)))
       teeth | reduce(|a, b| min(a, b)) | union(sdf(rect(v2(0), v2(9, 0.5)))) }",
  ),
  (
    "c163",
    "{ t = u * tau
       k = 0.2 + sin(t * 4) * 0.5 + 0.5
       smin(sdf(circle(v2(0), 5)), sdf(circle(v2(cos(t), sin(t)) * 7, 3 + k * 3)), k) }",
  ),
  (
    "rand_poly",
    "{ h = |x| fract(abs(sin(x * 12.9898 + u * 78.233) * 43758.55))
       pts = 0..17 -> |i| { a = i * tau / 17; r = 2 + 3 * h(i); v2(cos(a), sin(a)) * r }
       sdf(polygon(pts)) }",
  ),
  (
    "rand_blobs",
    "{ h = |x| fract(abs(sin(x * 12.9898 + floor(u * 47) * 78.233) * 43758.55))
       cs = 0..9 -> |i| sdf(circle(v2(h(i) * 10 - 5, h(i + 20) * 10 - 5), 0.4 + h(i + 40) * 1.6))
       cs | reduce(|a, b| smin(a, b, 0.3 + h(99) * 0.6)) }",
  ),
  (
    "island_grid",
    "{ cs = 0..25 -> |i| sdf(circle(v2(i % 5 - 2, floor(i / 5) - 2) * 1.5, 0.3 + 0.3 * fract(i * \
     0.37 + u)))
       cs | reduce(|a, b| min(a, b)) }",
  ),
  (
    "nested_rings",
    "{ rs = 0..4 -> |i| abs(sdf(circle(v2(0.05 * i, 0), 1 + i * (0.8 + 0.3 * u)))) - 0.15
       rs | reduce(|a, b| min(a, b)) }",
  ),
  (
    "near_touch",
    "min(sdf(circle(v2(-1.5, 0), 1)), sdf(circle(v2(0.5 + 0.03 + u * 0.5, 0), 1)))",
  ),
  (
    "curvy_stroke",
    "{ pts = 0..60 -> |i| { t = i / 59 * 3 * pi; v2(t - 4.7, sin(t * (1 + u)) * 2) }
       sdf(polyline(pts)) - 0.12 }",
  ),
  (
    "sliver",
    "difference(sdf(circle(v2(0), 3)), sdf(circle(v2(0.13 + 0.25 * u, 0), 2.9)))",
  ),
  (
    "far_origin",
    "smin(sdf(rect(v2(1000, -2000), v2(3, 1))), sdf(circle(v2(1001.5, -2000), 1)), 0.4) | rot(u * \
     0.01)",
  ),
  (
    "huge",
    "{ star = 0..10 -> |i| { a = i * pi / 5; r = if i % 2 == 0 { 600 } else { 300 }; v2(cos(a), \
     sin(a)) * r }
       sdf(polygon(star)) | rot(u) }",
  ),
  (
    "lens_smax",
    "smax(sdf(circle(v2(-1 + u, 0), 2)), sdf(circle(v2(1, 0.2), 2)), 0.3, 'cubic')",
  ),
  (
    "teeth_ring",
    "{ ts = 0..16 -> |i| sdf(rect(v2(0, 3.2), v2(0.3, 1))) | rot(i * tau / 16)
       union(abs(sdf(circle(v2(0), 3))) - 0.3, ts | reduce(|a, b| min(a, b))) | rot(u) }",
  ),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Mode {
  Path,
  Profile(usize),
}

impl Mode {
  fn label(&self) -> String {
    match self {
      Mode::Path => "path".into(),
      Mode::Profile(n) => format!("prof{n}"),
    }
  }
}

pub(crate) struct Reference {
  pub pts: Vec<V>,
  pub area: f64,
  pub cell: f64,
}

/// Every cell whose center is farther from the outline than its half-diagonal is dropped (exact
/// for a 1-Lipschitz field), down to `size / div`; edge roots of the leaf cells are the outline.
pub(crate) fn reference(node: &Node, div: f64) -> Reference {
  let (lo, hi) = node.sublevel(0.).unwrap();
  let size = (hi - lo).max() * 1.06;
  let lo = lo - V::repeat(0.03 * (hi - lo).max());
  let mut cs = size;
  let mut cells = vec![(0i64, 0i64)];
  let mut area = 0.;
  let f = |p: V| node.eval(p).d;
  while cs > size / div {
    cells.retain(|&(i, j)| {
      let d = f(lo + V::new(i as f64 + 0.5, j as f64 + 0.5) * cs);
      if d.abs() > cs * 0.7072 {
        if d < 0. {
          area += cs * cs;
        }
        return false;
      }
      true
    });
    cs *= 0.5;
    cells = cells
      .iter()
      .flat_map(|&(i, j)| {
        [
          (2 * i, 2 * j),
          (2 * i + 1, 2 * j),
          (2 * i, 2 * j + 1),
          (2 * i + 1, 2 * j + 1),
        ]
      })
      .collect();
  }
  let corner = |i: i64, j: i64| lo + V::new(i as f64, j as f64) * cs;
  let mut cache: FxHashMap<(i64, i64), f64> = FxHashMap::default();
  let mut val = |i: i64, j: i64| *cache.entry((i, j)).or_insert_with(|| f(corner(i, j)));
  let mut pts = Vec::new();
  for &(i, j) in &cells {
    let c = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
    let v: Vec<f64> = c.iter().map(|&(a, b)| val(a, b)).collect();
    area += v.iter().filter(|&&d| d < 0.).count() as f64 / 4. * cs * cs;
    for k in 0..2 {
      // each cell owns its bottom and left edges so shared edges count once
      let (a, b) = [(0, 1), (0, 3)][k];
      if (v[a] < 0.) != (v[b] < 0.) {
        let (mut pa, mut pb) = (corner(c[a].0, c[a].1), corner(c[b].0, c[b].1));
        let mut fa = v[a];
        for _ in 0..40 {
          let m = (pa + pb) * 0.5;
          let fm = f(m);
          if (fm < 0.) == (fa < 0.) {
            (pa, fa) = (m, fm);
          } else {
            pb = m;
          }
        }
        pts.push((pa + pb) * 0.5);
      }
    }
  }
  Reference {
    pts,
    area,
    cell: cs,
  }
}

struct Grid {
  bucket: f64,
  map: HashMap<(i64, i64), Vec<V>>,
}

impl Grid {
  fn new(pts: &[V], bucket: f64) -> Self {
    let mut map: HashMap<(i64, i64), Vec<V>> = HashMap::new();
    for &p in pts {
      map.entry(Self::key(p, bucket)).or_default().push(p);
    }
    Self { bucket, map }
  }

  fn key(p: V, b: f64) -> (i64, i64) {
    ((p.x / b).floor() as i64, (p.y / b).floor() as i64)
  }

  /// Distance to the nearest point, capped at `cap`.
  fn dist(&self, p: V, cap: f64) -> f64 {
    let (ci, cj) = Self::key(p, self.bucket);
    let mut best = cap;
    let reach = (cap / self.bucket).ceil() as i64 + 1;
    for ring in 0..=reach {
      if ring as f64 * self.bucket - self.bucket > best {
        break;
      }
      for di in -ring..=ring {
        for dj in -ring..=ring {
          if di.abs().max(dj.abs()) != ring {
            continue;
          }
          if let Some(v) = self.map.get(&(ci + di, cj + dj)) {
            for q in v {
              best = best.min((p - q).norm());
            }
          }
        }
      }
    }
    best
  }
}

fn densify(loops: &[Vec<V>], step: f64) -> Vec<V> {
  let mut out = Vec::new();
  for l in loops {
    for i in 0..l.len() {
      let (a, b) = (l[i], l[(i + 1) % l.len()]);
      let n = ((b - a).norm() / step).ceil().max(1.) as usize;
      out.extend((0..n).map(|s| a + (b - a) * (s as f64 / n as f64)));
    }
  }
  out
}

fn signed_area(l: &[V]) -> f64 {
  (0..l.len())
    .map(|i| {
      let (a, b) = (l[i], l[(i + 1) % l.len()]);
      a.x * b.y - a.y * b.x
    })
    .sum::<f64>()
    * 0.5
}

pub(crate) struct Score {
  pub loops: usize,
  /// Duplicated loops double their area.
  pub area_err: f64,
  /// Reference outline → traced: features or whole loops the trace cut off or missed.
  pub coverage: f64,
  /// Traced → reference: chords straying from the outline.
  pub fidelity: f64,
}

pub(crate) fn score(loops: &[Vec<V>], r: &Reference, cap: f64) -> Score {
  let dense = densify(loops, r.cell);
  let traced = Grid::new(&dense, cap / 4.);
  let reference = Grid::new(&r.pts, cap / 4.);
  let coverage = r
    .pts
    .iter()
    .map(|&p| traced.dist(p, cap))
    .fold(0., f64::max);
  let fidelity = dense
    .iter()
    .map(|&p| reference.dist(p, cap))
    .fold(0., f64::max);
  let area: f64 = loops.iter().map(|l| signed_area(l)).sum();
  Score {
    loops: loops.len(),
    area_err: (area - r.area).abs() / r.area.max(1e-300),
    coverage,
    fidelity,
  }
}

/// Field sign as a gray image, reference points in green, traced loops in per-loop colors with
/// their vertices dotted.
pub(crate) fn dump_png(
  path: &str,
  node: &Node,
  loops: &[Vec<V>],
  r: &Reference,
  view: Option<(V, V)>,
) {
  let (lo, hi) = view.unwrap_or_else(|| {
    let (lo, hi) = node.sublevel(0.).unwrap();
    let pad = (hi - lo).max() * 0.05;
    (lo - V::repeat(pad), hi + V::repeat(pad))
  });
  let w = 1000usize;
  let s = (hi - lo).max() / w as f64;
  let h = (((hi.y - lo.y) / s).ceil() as usize).max(1);
  let w = (((hi.x - lo.x) / s).ceil() as usize).max(1);
  let mut img = vec![[0u8; 3]; w * h];
  for y in 0..h {
    for x in 0..w {
      let p = lo + V::new(x as f64 + 0.5, (h - 1 - y) as f64 + 0.5) * s;
      let d = node.eval(p).d;
      let band = ((d / (20. * s)).fract().abs() < 0.08) as u8 * 25;
      img[y * w + x] = if d < 0. {
        [90 + band, 90, 110]
      } else {
        [200 - band, 200, 200]
      };
    }
  }
  let mut put = |p: V, c: [u8; 3], rad: i64| {
    let x = ((p.x - lo.x) / s) as i64;
    let y = h as i64 - 1 - ((p.y - lo.y) / s) as i64;
    for dx in -rad..=rad {
      for dy in -rad..=rad {
        let (xx, yy) = (x + dx, y + dy);
        if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h {
          img[yy as usize * w + xx as usize] = c;
        }
      }
    }
  };
  for &p in &r.pts {
    put(p, [0, 170, 0], 0);
  }
  let colors = [
    [220, 30, 30],
    [30, 60, 230],
    [230, 140, 0],
    [160, 0, 200],
    [0, 160, 160],
  ];
  for (li, l) in loops.iter().enumerate() {
    let c = colors[li % colors.len()];
    for p in densify(std::slice::from_ref(l), s * 0.5) {
      put(p, c, 0);
    }
    for (k, &p) in l.iter().enumerate() {
      put(
        p,
        if k == 0 { [0, 0, 0] } else { c },
        if k == 0 { 4 } else { 2 },
      );
    }
  }
  let ppm = format!("{path}.ppm");
  let mut bytes = format!("P6 {w} {h} 255\n").into_bytes();
  bytes.extend(img.iter().flatten());
  std::fs::write(&ppm, bytes).unwrap();
  std::process::Command::new("convert")
    .args([&ppm, path])
    .status()
    .unwrap();
  std::fs::remove_file(&ppm).unwrap();
}

fn out_path(file: &str) -> String {
  let dir = std::env::var("STRESS_OUT").map_or_else(|_| std::env::temp_dir(), Into::into);
  dir.join(file).to_string_lossy().into_owned()
}

pub(crate) fn fields(ctx_src: &str) -> (EvalCtx, Vec<Rc<Sdf2d>>) {
  let src = format!(
    "out = 0..{N} -> |k| {{ u = k / {}; {ctx_src} }} | collect",
    N - 1
  );
  let ctx = parse_and_eval_program(src).unwrap();
  let out = ctx.get_global("out").unwrap();
  let fields = out
    .as_sequence()
    .unwrap()
    .consume(&ctx)
    .map(|v| Rc::clone(v.unwrap().as_sdf2d().unwrap()))
    .collect();
  (ctx, fields)
}

pub(crate) struct Trial {
  pub result: Result<Vec<Loop>, String>,
  pub evals: usize,
  pub secs: f64,
  /// The tracer's longest step.
  pub h: f64,
  pub angle_deg: f64,
}

pub(crate) fn run_mode(ctx: &EvalCtx, fs: &[Rc<Sdf2d>], mode: Mode) -> Vec<Trial> {
  let mut tracer = match mode {
    Mode::Profile(n) => Some(ProfileTracer::new(ctx, n)),
    Mode::Path => None,
  };
  fs.iter()
    .map(|f| {
      let (lo, hi) = f.root.sublevel(0.).unwrap();
      let scale = (hi - lo).max();
      let (h, angle) = match mode {
        Mode::Path => (
          scale / trace::DEFAULT_OPTS.step_div,
          ctx.resolve_curve_angle_degrees(&crate::Value::Nil),
        ),
        Mode::Profile(n) => {
          let a = (360. / n as f32)
            .min(20.)
            .max(ctx.resolve_curve_angle_degrees(&crate::Value::Nil));
          (scale / (2. / (a as f64).to_radians()).min(60.), a)
        }
      };
      EVALS.with(|e| e.set(0));
      let t0 = Instant::now();
      let result = match &mut tracer {
        Some(t) => t.trace(f),
        None => f.trace_loops(angle.to_radians(), 8., &trace::DEFAULT_OPTS),
      }
      .map_err(|e| {
        format!("{e}")
          .lines()
          .last()
          .unwrap_or("")
          .trim()
          .to_owned()
      });
      Trial {
        result,
        evals: EVALS.with(|e| e.get()),
        secs: t0.elapsed().as_secs_f64(),
        h,
        angle_deg: angle as f64,
      }
    })
    .collect()
}

pub(crate) const MODES: &[Mode] = &[
  Mode::Path,
  Mode::Profile(8),
  Mode::Profile(16),
  Mode::Profile(22),
  Mode::Profile(30),
  Mode::Profile(48),
  Mode::Profile(96),
];

fn run_case(name: &str, src: &str, dump: Option<&str>) -> (String, bool, usize, f64) {
  BUDGET.with(|b| b.set(2_000_000));
  let mut out = String::new();
  let (mut any_fail, mut tot_evals, mut tot_secs) = (false, 0, 0.);
  let (ctx, fs) = fields(src);
  let refs: Vec<Reference> = fs.iter().map(|f| reference(&f.root, 4096.)).collect();
  for &mode in MODES {
    let trials = run_mode(&ctx, &fs, mode);
    let (mut err, mut area, mut cov) = (0, 0, 0);
    let (mut max_cov, mut max_fid, mut evals, mut secs) = (0f64, 0f64, 0, 0.);
    let mut fails = Vec::new();
    for (k, (t, r)) in trials.iter().zip(&refs).enumerate() {
      evals += t.evals;
      secs += t.secs;
      let loops = match &t.result {
        Err(e) => {
          err += 1;
          fails.push(format!("k={k} {e}"));
          continue;
        }
        Ok(l) => l.iter().map(|l| l.pts.clone()).collect::<Vec<_>>(),
      };
      let sc = score(&loops, r, t.h * 2.);
      // a 20° chord alone loses ~2% of a circle's area
      let bad_area = sc.area_err > 0.01 + t.angle_deg.to_radians().powi(2) / 3.;
      let bad_cov = sc.coverage > 0.08 * t.h + 3. * r.cell;
      area += bad_area as usize;
      cov += bad_cov as usize;
      max_cov = max_cov.max(sc.coverage / t.h);
      max_fid = max_fid.max(sc.fidelity / t.h);
      if bad_area || bad_cov {
        fails.push(format!(
          "k={k} loops {} area_err {:.4} cov/h {:.3} fid/h {:.3}",
          sc.loops,
          sc.area_err,
          sc.coverage / t.h,
          sc.fidelity / t.h
        ));
      }
      if dump.is_some_and(|d| {
        d.split(';')
          .any(|d| d == format!("{name}:{}:{k}", mode.label()))
      }) {
        let path = out_path(&format!("{name}_{}_{k}.png", mode.label()));
        dump_png(&path, &fs[k].root, &loops, r, None);
        out += &format!("wrote {path}\n");
      }
    }
    any_fail |= err + area + cov > 0;
    tot_evals += evals;
    tot_secs += secs;
    out += &format!(
      "{:<16} {:<6} {:>4} {:>4} {:>4} {:>8.3} {:>8.3} {:>9} {:>8.2}\n",
      name,
      mode.label(),
      err,
      area,
      cov,
      max_cov,
      max_fid,
      evals / trials.len(),
      secs * 1e3
    );
    for f in fails.iter().take(3) {
      out += &format!("    {f}\n");
    }
  }
  (out, any_fail, tot_evals, tot_secs)
}

#[test]
#[ignore]
fn stress() {
  let filter: Option<Vec<String>> = std::env::var("STRESS_CASES")
    .ok()
    .map(|s| s.split(',').map(str::to_owned).collect());
  let dump = std::env::var("STRESS_DUMP").ok();
  let cases: Vec<_> = CASES
    .iter()
    .filter(|(name, _)| filter.as_ref().is_none_or(|f| f.iter().any(|x| x == name)))
    .collect();
  let results: Vec<_> = if std::env::var("STRESS_SEQ").is_ok() {
    cases
      .iter()
      .map(|&&(name, src)| run_case(name, src, dump.as_deref()))
      .collect()
  } else {
    std::thread::scope(|s| {
      let hs: Vec<_> = cases
        .iter()
        .map(|&&(name, src)| {
          let dump = dump.as_deref();
          std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(s, move || run_case(name, src, dump))
            .unwrap()
        })
        .collect();
      hs.into_iter().map(|h| h.join().unwrap()).collect()
    })
  };
  println!(
    "{:<16} {:<6} {:>4} {:>4} {:>4} {:>8} {:>8} {:>9} {:>8}",
    "case", "mode", "err", "area", "cov", "max_cov/h", "max_fid/h", "evals/tr", "ms"
  );
  let (mut fails, mut evals, mut secs) = (0, 0, 0.);
  for (out, f, e, t) in &results {
    print!("{out}");
    fails += *f as usize;
    evals += e;
    secs += t;
  }
  println!(
    "failing cases: {fails}/{}; total evals {evals}; total trace time {:.1} ms",
    results.len(),
    secs * 1e3
  );
}

/// Traces ring `k` of `STRESS_ONE=case:mode:k` (after the rings before it, which seed a profile
/// mode) and images it.
#[test]
#[ignore]
fn stress_one() {
  let spec = std::env::var("STRESS_ONE").unwrap();
  let parts: Vec<&str> = spec.split(':').collect();
  let src = CASES.iter().find(|c| c.0 == parts[0]).unwrap().1;
  let mode = MODES
    .iter()
    .copied()
    .find(|m| m.label() == parts[1])
    .unwrap();
  let k: usize = parts[2].parse().unwrap();
  let (ctx, fs) = fields(src);
  let mut tracer = match mode {
    Mode::Profile(n) => {
      let mut t = ProfileTracer::new(&ctx, n);
      for f in &fs[..k] {
        let _ = t.trace(f);
      }
      Some(t)
    }
    Mode::Path => None,
  };
  BUDGET.with(|b| b.set(200_000));
  let res = match &mut tracer {
    Some(t) => t.trace(&fs[k]),
    None => {
      let angle = ctx.resolve_curve_angle_degrees(&crate::Value::Nil);
      fs[k].trace_loops(angle.to_radians(), 8., &trace::DEFAULT_OPTS)
    }
  };
  match res {
    Ok(loops) => {
      let r = reference(&fs[k].root, 4096.);
      let loops: Vec<Vec<V>> = loops.into_iter().map(|l| l.pts).collect();
      for (i, l) in loops.iter().enumerate() {
        eprintln!(
          "loop {i}: {} pts {:.4?}",
          l.len(),
          l.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>()
        );
      }
      let view = std::env::var("STRESS_VIEW").ok().map(|v| {
        let n: Vec<f64> = v.split(',').map(|x| x.parse().unwrap()).collect();
        (V::new(n[0], n[1]), V::new(n[2], n[3]))
      });
      let path = out_path(&format!("one_{}.png", spec.replace(':', "_")));
      dump_png(&path, &fs[k].root, &loops, &r, view);
      eprintln!("wrote {path}");
    }
    Err(e) => eprintln!("ERR {e}"),
  }
}

/// Traces `STRESS_CASES` in every mode without scoring, for profiling.
#[test]
#[ignore]
fn stress_bench() {
  let names = std::env::var("STRESS_CASES").unwrap();
  for name in names.split(',') {
    let src = CASES.iter().find(|c| c.0 == name).unwrap().1;
    let (ctx, fs) = fields(src);
    let t0 = Instant::now();
    let mut evals = 0;
    let only = std::env::var("STRESS_MODE").ok();
    for _ in 0..3 {
      for &mode in MODES {
        if only.as_ref().is_some_and(|m| *m != mode.label()) {
          continue;
        }
        evals += run_mode(&ctx, &fs, mode)
          .iter()
          .map(|t| t.evals)
          .sum::<usize>();
      }
    }
    eprintln!(
      "{name}: {evals} evals, {:.1} ms",
      t0.elapsed().as_secs_f64() * 1e3
    );
  }
}
