//! Grid-free extraction of a field's zero set. Stepping and projection isolate roots with the
//! field's 1-Lipschitz bound, so a feature thinner than the step cannot be skipped; creases are
//! bisected to where the nearest-feature id changes.

use std::{
  cell::Cell,
  f64::consts::{PI, TAU},
};

use fxhash::FxHashSet;

use super::{Node, Sample, V};

pub(crate) enum TraceError {
  Empty,
  Pinch(V),
  Flat(V),
  Budget,
}

pub(crate) struct Loop {
  pub pts: Vec<V>,
  pub anchors: Vec<bool>,
}

const MAX_EVALS: usize = 40_000_000;
const FLAT_GRAD: f64 = 1e-7;

struct Field<'a> {
  node: &'a Node,
  evals: Cell<usize>,
  /// A root's final probe is usually re-evaluated in full right after.
  last: Cell<Option<(V, Sample)>>,
}

impl Field<'_> {
  fn full(&self, p: V) -> Sample {
    if let Some((q, s)) = self.last.get() {
      if q == p {
        return s;
      }
    }
    self.evals.set(self.evals.get() + 1);
    let s = self.node.eval(p);
    self.last.set(Some((p, s)));
    s
  }

  fn f(&self, p: V) -> f64 {
    self.full(p).d
  }
}

fn gang(a: V, b: V) -> f64 {
  (a.dot(&b) / (a.norm() * b.norm()))
    .clamp(-1., 1.)
    .acos()
    .to_degrees()
}

fn cross(a: V, b: V) -> f64 {
  a.x * b.y - a.y * b.x
}

/// Root of `f` (value, slope) in `[a, b]` given `fa = f(a)`; `b` when the interval does not
/// bracket one. Newton from the end with the smaller residual, bisecting whenever that leaves the
/// bracket or two steps fail to halve it.
fn root(
  mut f: impl FnMut(f64) -> (f64, f64),
  mut a: f64,
  mut b: f64,
  (mut fa, mut da): (f64, f64),
  tol: f64,
) -> f64 {
  let (mut fb, mut db) = f(b);
  if fa == 0. {
    return a;
  }
  if fb == 0. || (fb > 0.) == (fa > 0.) {
    return b;
  }
  let mut width = (b - a).abs();
  let mut slow = 0;
  for _ in 0..100 {
    let (x, fx, dx) = if fa.abs() < fb.abs() {
      (a, fa, da)
    } else {
      (b, fb, db)
    };
    let mut c = x - fx / dx;
    if slow >= 2 || !(c > a.min(b) && c < a.max(b)) {
      c = 0.5 * (a + b);
      slow = 0;
    }
    let (fc, dc) = f(c);
    if fc.abs() <= tol || (b - a).abs() <= 1e-15 * (1. + a.abs().max(b.abs())) {
      return c;
    }
    if (fc > 0.) == (fa > 0.) {
      (a, fa, da) = (c, fc, dc);
    } else {
      (b, fb, db) = (c, fc, dc);
    }
    let w = (b - a).abs();
    slow = if w > 0.5 * width { slow + 1 } else { 0 };
    width = w;
  }
  0.5 * (a + b)
}

// Few suffice: an interval is skipped only when the Lipschitz bound excludes a root in it, and
// subdivided otherwise.
const CIRCLE_SAMPLES: usize = 8;

/// Every sign change of the field on the circle `|x - p| = r` as `(angle, forward)`, where a
/// forward crossing is the one a counter-clockwise outline leaves through. `None` when the
/// crossings cannot be resolved at this radius.
fn circle_crossings(field: &Field, p: V, r: f64) -> Option<Vec<(f64, bool)>> {
  let probe = |t: f64| {
    let (sin, cos) = t.sin_cos();
    let s = field.full(p + V::new(cos, sin) * r);
    (s.d, s.g.dot(&V::new(-sin, cos)) * r)
  };
  let theta = |k: usize| -PI + 0.0371 + TAU * k as f64 / CIRCLE_SAMPLES as f64;
  let mut fv: Vec<(f64, f64)> = (0..CIRCLE_SAMPLES).map(|k| probe(theta(k))).collect();
  fv.push(fv[0]);
  let mut stack: Vec<(f64, (f64, f64), f64, f64)> = (0..CIRCLE_SAMPLES)
    .map(|k| (theta(k), fv[k], theta(k + 1), fv[k + 1].0))
    .collect();
  let (mut out, mut pending, mut budget) = (Vec::new(), Vec::new(), 600);
  while let Some((ta, sa, tb, fb)) = stack.pop() {
    let fa = sa.0;
    if (fa > 0.) != (fb > 0.) {
      out.push((root(probe, ta, tb, sa, 1e-12 * r), fa > 0.));
    } else if fa.abs() + fb.abs() <= r * (tb - ta) {
      if tb - ta < 1e-5 || budget == 0 {
        pending.push(0.5 * (ta + tb));
        continue;
      }
      budget -= 1;
      let tm = 0.5 * (ta + tb);
      let sm = probe(tm);
      stack.push((ta, sa, tm, sm.0));
      stack.push((tm, sm, tb, fb));
    }
  }
  // an unresolved sliver is harmless when it only abuts a crossing that was found
  pending
    .iter()
    .all(|t| out.iter().any(|(c, _)| (t - c).abs() < 1e-3))
    .then_some(out)
}

/// Zero-set point on the perpendicular bisector of `pq`, sphere-traced from the chord midpoint.
fn project_mid(field: &Field, p: V, q: V, limit: f64) -> Option<V> {
  let c = (p + q) * 0.5;
  let e = q - p;
  let len = e.norm();
  let s0 = field.full(c);
  if s0.d.abs() < 1e-14 {
    return Some(c);
  }
  // right of travel is outside
  let n = V::new(e.y, -e.x) / len * if s0.d < 0. { 1. } else { -1. };
  let probe = |t: f64| {
    let s = field.full(c + n * t);
    (s.d, s.g.dot(&n))
  };
  let floor = 1e-4 * len;
  let (mut s, mut fd) = (0., (s0.d, s0.g.dot(&n)));
  for _ in 0..4000 {
    let (f, d) = fd;
    // A Newton step overshot just past the root brackets it at once. Stepping further than `floor`
    // beyond the Lipschitz-safe `|f|` could skip a thin feature.
    let newton = if f * d < 0. { -1.001 * f / d } else { 0. };
    let s0 = s;
    s += f.abs().max(newton.max(floor).min(f.abs() + floor));
    if s > limit {
      return None;
    }
    let fd1 = probe(s);
    if (fd1.0 > 0.) != (f > 0.) {
      return Some(c + n * root(probe, s0, s, fd, 1e-12 * len));
    }
    fd = fd1;
  }
  None
}

#[derive(Clone)]
struct Pt {
  x: V,
  g: Option<V>,
  anchor: bool,
  ang: f64,
}

struct Tracer<'a> {
  field: &'a Field<'a>,
  h: f64,
  eps_len: f64,
  sag_ratio: f64,
  crease: f64,
  pts: Vec<Pt>,
}

impl Tracer<'_> {
  fn emit(&mut self, x: V, g: V) {
    self.pts.push(Pt {
      x,
      g: Some(g),
      anchor: false,
      ang: 0.,
    });
  }

  /// Emits everything strictly between `p` and `q`, bisecting feature changes down to `eps_len`.
  fn refine(&mut self, p: V, sp: &Sample, q: V, sq: &Sample, limit: f64, depth: usize) {
    let len = (q - p).norm();
    if len < self.eps_len {
      if sp.feat != sq.feat {
        let ang = gang(sp.g, sq.g);
        self.pts.push(Pt {
          x: (p + q) * 0.5,
          g: None,
          anchor: ang > self.crease,
          ang,
        });
      }
      return;
    }
    let Some(mid) = project_mid(self.field, p, q, limit).filter(|_| depth <= 80) else {
      return;
    };
    let sm = self.field.full(mid);
    let flat = (mid - (p + q) * 0.5).norm() <= self.sag_ratio * len;
    let same = sp.feat == sm.feat && sm.feat == sq.feat;
    let smooth = len < self.h && gang(sp.g, sm.g).max(gang(sm.g, sq.g)) < self.crease / 2.;
    if flat && (same || smooth) {
      return;
    }
    self.refine(p, sp, mid, &sm, limit, depth + 1);
    if !flat {
      self.emit(mid, sm.g);
    }
    self.refine(mid, &sm, q, sq, limit, depth + 1);
  }

  fn run(&mut self, seed: V) -> Result<(), TraceError> {
    let s0 = self.field.full(seed);
    if s0.g.norm() < FLAT_GRAD {
      return Err(TraceError::Flat(seed));
    }
    let normal = s0.g.normalize();
    let t0 = V::new(-normal.y, normal.x);
    let reach = 4. * self.sag_ratio * self.h;
    self.emit(seed, s0.g);
    let (mut p, mut sp) = (seed, s0);
    loop {
      if self.field.evals.get() > MAX_EVALS {
        return Err(TraceError::Budget);
      }
      // largest step whose circle holds a single arc of the outline: one way in, one way out
      let mut r = self.h;
      let theta = loop {
        if let Some(cr) = circle_crossings(self.field, p, r) {
          if cr.len() == 2 && cr[0].1 != cr[1].1 {
            break if cr[0].1 { cr[0].0 } else { cr[1].0 };
          }
        }
        r *= 0.5;
        if r < 64. * self.eps_len {
          return Err(if self.field.full(p).g.norm() < FLAT_GRAD {
            TraceError::Flat(p)
          } else {
            TraceError::Pinch(p)
          });
        }
      };
      let q = p + V::new(theta.cos(), theta.sin()) * r;
      let sq = self.field.full(q);
      if sq.g.norm() < FLAT_GRAD {
        return Err(TraceError::Flat(q));
      }
      let n0 = self.pts.len();
      self.refine(p, &sp, q, &sq, 2. * r, 0);
      self.emit(q, sq.g);
      // closed once a traced segment passes the seed's transversal in the starting direction
      let hit = (n0.saturating_sub(1).max(1)..self.pts.len() - 1).find(|&j| {
        let (x0, e) = (self.pts[j].x, self.pts[j + 1].x - self.pts[j].x);
        let den = cross(e, normal);
        if den.abs() < 1e-300 || e.dot(&t0) <= 0. {
          return false;
        }
        let w = seed - x0;
        (0. ..=1.).contains(&(cross(w, normal) / den)) && (cross(w, e) / den).abs() <= reach
      });
      if let Some(j) = hit {
        self.pts.truncate(j + 1);
        return Ok(());
      }
      (p, sp) = (q, sq);
    }
  }
}

/// Intersection of the line through `a` along `ta` with the one through `b` along `tb`, as
/// `(distance along ta from a, distance along tb from b)`.
fn tangent_meet(a: V, ta: V, b: V, tb: V, min_den: f64) -> Option<(f64, f64)> {
  let den = cross(ta, tb);
  let w = b - a;
  (den.abs() > min_den).then(|| (cross(w, tb) / den, cross(w, ta) / den))
}

/// Merges runs of near-coincident samples; a run whose gradient turns past the crease angle
/// becomes one anchor.
fn collapse(pts: &[Pt], tol: f64, crease: f64) -> Vec<Pt> {
  let n = pts.len();
  let gap = |i: usize| (pts[(i + 1) % n].x - pts[i].x).norm();
  let start = (0..n).max_by(|&a, &b| gap(a).total_cmp(&gap(b))).unwrap() + 1;
  let mut runs: Vec<Vec<usize>> = vec![vec![start % n]];
  for k in 0..n - 1 {
    let (a, b) = ((start + k) % n, (start + k + 1) % n);
    if gap(a) < tol {
      runs.last_mut().unwrap().push(b);
    } else {
      runs.push(vec![b]);
    }
  }
  runs
    .iter()
    .map(|run| {
      let gs: Vec<(usize, V)> = run
        .iter()
        .filter_map(|&i| pts[i].g.map(|g| (i, g)))
        .collect();
      let jump = gs
        .windows(2)
        .map(|w| (gang(w[0].1, w[1].1), (pts[w[0].0].x + pts[w[1].0].x) * 0.5))
        .max_by(|a, b| a.0.total_cmp(&b.0));
      let total = match (gs.first(), gs.last()) {
        (Some(a), Some(b)) if gs.len() > 1 => gang(a.1, b.1),
        _ => 0.,
      };
      let known = run
        .iter()
        .filter(|&&i| pts[i].anchor)
        .map(|&i| pts[i].ang)
        .fold(0., f64::max);
      let ang = total.max(known);
      if ang <= crease {
        return Pt {
          anchor: false,
          ..pts[run[run.len() / 2]].clone()
        };
      }
      let mut x = run
        .iter()
        .find(|&&i| pts[i].anchor)
        .map(|&i| pts[i].x)
        .or(jump.filter(|j| j.0 > 0.).map(|j| j.1))
        .unwrap_or(pts[run[run.len() / 2]].x);
      if gs.len() > 1 {
        let ((i0, ga), (i1, gb)) = (gs[0], gs[gs.len() - 1]);
        let (ta, tb) = (V::new(-ga.y, ga.x), V::new(-gb.y, gb.x));
        let min_den = 1e-9 * ta.norm() * tb.norm();
        if let Some((sa, sb)) = tangent_meet(pts[i0].x, ta, pts[i1].x, tb, min_den) {
          if sa >= 0. && sb <= 0. {
            x = pts[i0].x + ta * sa;
          }
        }
      }
      Pt {
        x,
        g: None,
        anchor: true,
        ang,
      }
    })
    .collect()
}

/// Replaces any stretch shorter than `snap_len` that turns past the crease angle with one anchor
/// where its incoming and outgoing tangent lines meet: an arc that tight is a corner.
fn snap_micro(pts: &[Pt], snap_len: f64, crease: f64) -> Vec<Pt> {
  let n = pts.len();
  let edge = |i: usize| pts[(i + 1) % n].x - pts[i].x;
  let turn = |i: usize| {
    let (e0, e1) = (edge((i + n - 1) % n), edge(i));
    cross(e0, e1).atan2(e0.dot(&e1)).abs().to_degrees()
  };
  let start = (0..n)
    .max_by(|&a, &b| edge(a).norm().total_cmp(&edge(b).norm()))
    .unwrap()
    + 1;
  let idx = |k: usize| (start + k) % n;
  let mut out = Vec::with_capacity(n);
  let mut k = 0;
  while k < n {
    let (mut j, mut length) = (k, 0.);
    while j + 1 < n && length + edge(idx(j)).norm() <= snap_len {
      length += edge(idx(j)).norm();
      j += 1;
    }
    let members: Vec<usize> = (k..=j).filter(|&q| turn(idx(q)) >= 0.5).collect();
    let total: f64 = members.iter().map(|&q| turn(idx(q))).sum();
    let peak = members.iter().map(|&q| turn(idx(q))).fold(0., f64::max);
    if j == k || total <= crease || peak >= 0.8 * total {
      out.push(pts[idx(k)].clone());
      k += 1;
      continue;
    }
    let (a, b) = (members[0], members[members.len() - 1]);
    out.extend((k..a).map(|q| pts[idx(q)].clone()));
    let (ia, ib) = (idx(a), idx(b));
    let (ta, tb) = (edge((ia + n - 1) % n).normalize(), edge(ib).normalize());
    let meet = tangent_meet(pts[ia].x, ta, pts[ib].x, tb, 1e-6).filter(|&(sa, sb)| {
      (0. ..4. * snap_len).contains(&sa) && (0. ..4. * snap_len).contains(&-sb)
    });
    match meet {
      Some((sa, _)) => out.push(Pt {
        x: pts[ia].x + ta * sa,
        g: None,
        anchor: true,
        ang: total,
      }),
      None => out.extend((a..=b).map(|q| Pt {
        anchor: pts[idx(q)].anchor || turn(idx(q)) == peak,
        ..pts[idx(q)].clone()
      })),
    }
    k = b + 1;
  }
  out
}

fn seg_dist(p: V, a: V, b: V) -> f64 {
  let e = b - a;
  let h = ((p - a).dot(&e) / e.norm_squared().max(1e-300)).clamp(0., 1.);
  (p - a - e * h).norm()
}

fn near_outline(field: &Field, lo: V, cs: f64, (i, j): (i64, i64)) -> bool {
  field
    .f(lo + V::new(i as f64 + 0.5, j as f64 + 0.5) * cs)
    .abs()
    <= cs * 0.7072
}

/// Leaf cells of a quadtree over the bounds that the outline crosses. A cell is dropped only when
/// `|f(center)|` exceeds its half-diagonal, so every loop wider than `min_cell` is found. The leaf
/// level is returned unfiltered: the caller tests [`near_outline`] only on cells no traced loop
/// already covers.
fn seed_cells(field: &Field, lo: V, size: f64, min_cell: f64) -> (Vec<(i64, i64)>, f64) {
  let mut cs = size / 8.;
  let mut cells: Vec<(i64, i64)> = (0..8).flat_map(|i| (0..8).map(move |j| (i, j))).collect();
  loop {
    if cs <= min_cell {
      return (cells, cs);
    }
    cells.retain(|&c| near_outline(field, lo, cs, c));
    if cells.is_empty() {
      return (cells, cs);
    }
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
}

/// How [`trace`] looks for loops. The tracer's longest step is `1 / step_div` of the bounds and the
/// seed quadtree resolves loops down to `1 / seed_div` of them. Each of `hints`, a point near
/// an expected loop, is projected onto the outline and traced before the quadtree runs.
pub(crate) struct Opts<'a> {
  pub step_div: f64,
  pub seed_div: f64,
  pub hints: &'a [V],
}

pub(crate) const DEFAULT_OPTS: Opts<'static> = Opts {
  step_div: 60.,
  seed_div: 256.,
  hints: &[],
};

/// Newton projection of `p` onto the zero set, if it converges.
fn project(field: &Field, mut p: V, tol: f64) -> Option<V> {
  for _ in 0..8 {
    let s = field.full(p);
    if s.d.abs() <= tol {
      return Some(p);
    }
    let g2 = s.g.norm_squared();
    if g2 < FLAT_GRAD * FLAT_GRAD {
      return None;
    }
    p -= s.g * (s.d / g2);
  }
  None
}

pub(crate) fn trace(
  node: &Node,
  (lo, hi): (V, V),
  angle_tol: f64,
  crease: f64,
  opts: &Opts,
) -> Result<Vec<Loop>, TraceError> {
  let scale = (hi - lo).max();
  if !(scale > 0.) {
    return Err(TraceError::Empty);
  }
  let field = Field {
    node,
    evals: Cell::new(0),
    last: Cell::new(None),
  };
  let lo = lo - V::repeat(0.03 * scale);
  let (cells, cs) = seed_cells(&field, lo, scale * 1.06, scale * 1.06 / opts.seed_div);
  let corner = |(i, j): (i64, i64), k: usize| {
    lo + V::new((i + [0, 1, 1, 0][k]) as f64, (j + [0, 0, 1, 1][k]) as f64) * cs
  };
  let cell_of = |p: V| {
    (
      ((p.x - lo.x) / cs).floor() as i64,
      ((p.y - lo.y) / cs).floor() as i64,
    )
  };
  let mut crossed: FxHashSet<(i64, i64)> = FxHashSet::default();
  let mut loops: Vec<Vec<Pt>> = Vec::new();
  let (h, sag_ratio) = (scale / opts.step_div, 0.5 * (angle_tol / 4.).tan());
  // a traced loop's chords stray up to `sag_ratio * h` from the outline itself
  let dup_tol = (5e-4 * scale).max(2. * sag_ratio * h);
  let dilate = (dup_tol / cs).floor() as i64;
  let on_loop = |seed: V, loops: &[Vec<Pt>]| {
    loops
      .iter()
      .any(|l| (0..l.len()).any(|i| seg_dist(seed, l[i].x, l[(i + 1) % l.len()].x) < dup_tol))
  };
  let trace_from = |seed: V,
                    cell: (i64, i64),
                    loops: &mut Vec<Vec<Pt>>,
                    crossed: &mut FxHashSet<(i64, i64)>|
   -> Result<(), TraceError> {
    let mut tracer = Tracer {
      field: &field,
      h,
      eps_len: 1e-9 * scale,
      sag_ratio,
      crease,
      pts: Vec::new(),
    };
    tracer.run(seed)?;
    let pts = snap_micro(
      &collapse(&tracer.pts, 1e-6 * scale, crease),
      1e-4 * scale,
      crease,
    );
    crossed.insert(cell);
    for i in 0..pts.len() {
      let (a, b) = (pts[i].x, pts[(i + 1) % pts.len()].x);
      let steps = ((b - a).norm() / (0.5 * cs)).ceil().max(1.) as usize;
      for s in 0..=steps {
        let (i, j) = cell_of(a + (b - a) * (s as f64 / steps as f64));
        let ring = -dilate..=dilate;
        crossed.extend(
          ring
            .clone()
            .flat_map(|di| ring.clone().map(move |dj| (i + di, j + dj))),
        );
      }
    }
    if pts.len() >= 3 {
      loops.push(pts);
    }
    Ok(())
  };
  for &hint in opts.hints {
    if let Some(seed) = project(&field, hint, 1e-12 * scale) {
      if !on_loop(seed, &loops) {
        trace_from(seed, cell_of(seed), &mut loops, &mut crossed)?;
      }
    }
  }
  for &cell in &cells {
    if crossed.contains(&cell) || !near_outline(&field, lo, cs, cell) {
      continue;
    }
    let fv: [Sample; 4] = std::array::from_fn(|k| field.full(corner(cell, k)));
    let Some(k) = (0..4).find(|&k| (fv[k].d > 0.) != (fv[(k + 1) % 4].d > 0.)) else {
      continue;
    };
    let near = (-1..=1).any(|dx| (-1..=1).any(|dy| crossed.contains(&(cell.0 + dx, cell.1 + dy))));
    let (a, b) = (corner(cell, k), corner(cell, (k + 1) % 4));
    let edge = |t: f64| {
      let s = field.full(a + (b - a) * t);
      (s.d, s.g.dot(&(b - a)))
    };
    let seed = a + (b - a) * root(edge, 0., 1., (fv[k].d, fv[k].g.dot(&(b - a))), 1e-12 * cs);
    // a cell beside a traced loop is usually that loop clipping its corner
    if near && on_loop(seed, &loops) {
      continue;
    }
    trace_from(seed, cell, &mut loops, &mut crossed)?;
  }
  if loops.is_empty() {
    return Err(TraceError::Empty);
  }
  let area = |l: &Vec<Pt>| {
    (0..l.len())
      .map(|i| cross(l[i].x, l[(i + 1) % l.len()].x))
      .sum::<f64>()
      .abs()
  };
  loops.sort_by(|a, b| area(b).total_cmp(&area(a)));
  Ok(
    loops
      .into_iter()
      .map(|l| Loop {
        anchors: l.iter().map(|p| p.anchor).collect(),
        pts: l.into_iter().map(|p| p.x).collect(),
      })
      .collect(),
  )
}
