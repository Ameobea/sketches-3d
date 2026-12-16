//! Grid-free extraction of a field's zero set. Stepping and projection isolate roots with the
//! field's 1-Lipschitz bound, so a feature thinner than the step cannot be skipped; creases are
//! bisected to where the nearest-feature id changes. A loop that comes out lapped or traced twice
//! means a step skipped a narrow stretch of it, and the whole outline is retraced with half the
//! step.

use std::{
  cell::Cell,
  f64::consts::{PI, TAU},
};

use fxhash::FxHashMap;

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

#[cfg(test)]
thread_local! {
  pub(crate) static EVALS: Cell<usize> = const { Cell::new(0) };
  pub(crate) static BUDGET: Cell<usize> = const { Cell::new(MAX_EVALS) };
}

fn budget() -> usize {
  #[cfg(test)]
  return BUDGET.with(|b| b.get());
  #[cfg(not(test))]
  MAX_EVALS
}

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
    #[cfg(test)]
    EVALS.with(|e| e.set(e.get() + 1));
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
    .all(|t| {
      out.iter().any(|(c, _)| {
        let d = (t - c).abs();
        d.min(TAU - d) < 1e-3
      })
    })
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
  /// Largest angle a flat chord may make with the outline's tangent at its ends and middle.
  tangent_tol: f64,
  crease: f64,
  pts: Vec<Pt>,
  step_start: usize,
}

/// More points than one step's arc can need: its bisection has wandered off it.
const MAX_STEP_PTS: usize = 4096;

/// Unit tangent of a counter-clockwise outline (inside on the left) where the gradient is `g`.
fn tangent(g: V) -> V {
  V::new(-g.y, g.x) / g.norm()
}

/// The first traced segment that crosses the outline's normal line through `x` (normal `n`) within
/// `reach` of `x`, running the way the outline runs there.
fn crosses(pts: &[Pt], range: std::ops::Range<usize>, x: V, n: V, reach: f64) -> Option<usize> {
  let t = V::new(-n.y, n.x);
  range.into_iter().find(|&j| {
    let (x0, e) = (pts[j].x, pts[j + 1].x - pts[j].x);
    let den = cross(e, n);
    if den.abs() < 1e-300 || e.dot(&t) <= 0. {
      return false;
    }
    let w = x - x0;
    (0. ..=1.).contains(&(cross(w, n) / den)) && (cross(w, e) / den).abs() <= reach
  })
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
  /// `Err` when the arc from `p` to `q` is too convoluted for its chord's bisectors to follow:
  /// the step has to shrink.
  fn refine(
    &mut self,
    p: V,
    sp: &Sample,
    q: V,
    sq: &Sample,
    limit: f64,
    depth: usize,
  ) -> Result<(), ()> {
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
      return Ok(());
    }
    if depth > 80 {
      return Ok(());
    }
    if self.pts.len() > self.step_start + MAX_STEP_PTS {
      return Err(());
    }
    let Some(mid) = project_mid(self.field, p, q, limit) else {
      return Err(());
    };
    let sm = self.field.full(mid);
    if sm.g.norm() < FLAT_GRAD {
      return Err(());
    }
    let e = (q - p) / len;
    let same = sp.feat == sm.feat && sm.feat == sq.feat;
    let along = [sp.g, sm.g, sq.g].map(|g| tangent(g).dot(&e));
    // within one smooth piece the arc must advance along its chord, or the bisector projections
    // that refine it can land on a different stretch of it
    if same && along.iter().any(|&c| c <= 0.) {
      return Err(());
    }
    let flat = (mid - (p + q) * 0.5).norm() <= self.sag_ratio * len
      && along.iter().all(|&c| c >= self.tangent_tol.cos());
    let smooth = len < self.h && gang(sp.g, sm.g).max(gang(sm.g, sq.g)) < self.crease / 2.;
    if flat && (same || smooth) {
      return Ok(());
    }
    self.refine(p, sp, mid, &sm, limit, depth + 1)?;
    if !flat {
      self.emit(mid, sm.g);
    }
    self.refine(mid, &sm, q, sq, limit, depth + 1)
  }

  /// `first` caps the first step, which cannot yet tell its own loop from one passing nearby.
  fn run(&mut self, seed: V, first: f64) -> Result<(), TraceError> {
    let s0 = self.field.full(seed);
    if s0.g.norm() < FLAT_GRAD {
      return Err(TraceError::Flat(seed));
    }
    let reach = 4. * self.sag_ratio * self.h;
    self.emit(seed, s0.g);
    // The loop closes where it passes the seed again; the first step's end is a second chance for
    // when the seed sits on a corner, whose one-sided normal the returning segments can miss.
    let mut second: Option<(usize, V, V)> = None;
    // step ends so far: a step circle is only trusted when one lies outside it, since a loop that
    // reaches outside a circle about one of its points crosses it at least twice, so two crossings
    // are then both its own
    let mut ends = vec![seed];
    // the walk is deterministic: an end reached twice means it is circling a loop whose closure
    // it keeps missing, so the loop is whatever lies between the two visits
    let mut visited: FxHashMap<(u64, u64), usize> = FxHashMap::default();
    let (mut p, mut sp) = (seed, s0);
    let mut prev_r = self.h;
    loop {
      if self.field.evals.get() > budget() {
        return Err(TraceError::Budget);
      }
      // largest step whose circle holds a single arc of the outline (one way in, one way out)
      // and whose chord refines cleanly
      let max_r = if ends.len() == 1 {
        first.min(self.h)
      } else {
        let mut far = 0f64;
        for x in ends.iter().rev() {
          far = far.max((x - p).norm());
          if far > self.h {
            break;
          }
        }
        self.h.min(0.999 * far)
      };
      let mut r = if ends.len() == 1 {
        max_r
      } else {
        max_r.min(2. * prev_r)
      };
      let mut retried_full = r >= max_r;
      let n0 = self.pts.len();
      let (q, sq) = loop {
        let theta = loop {
          if let Some(cr) = circle_crossings(self.field, p, r) {
            if cr.len() == 2 && cr[0].1 != cr[1].1 {
              break if cr[0].1 { cr[0].0 } else { cr[1].0 };
            }
          }
          r *= 0.5;
          if r < 64. * self.eps_len {
            if !retried_full {
              retried_full = true;
              r = max_r;
              continue;
            }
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
        self.step_start = n0;
        // below a few thousandths of the step, a chord is as good as its arc
        if self.refine(p, &sp, q, &sq, 2. * r, 0).is_ok() || r < self.h * 1e-3 {
          break (q, sq);
        }
        self.pts.truncate(n0);
        r *= 0.5;
      };
      prev_r = r.max(1e-3 * self.h);
      self.emit(q, sq.g);
      ends.push(q);
      let from = n0.saturating_sub(1).max(1)..self.pts.len() - 1;
      if let Some(j) = crosses(&self.pts, from.clone(), seed, s0.g.normalize(), reach) {
        self.pts.truncate(j + 1);
        return Ok(());
      }
      match second {
        Some((k, x, n)) => {
          if let Some(j) = crosses(&self.pts, from.start.max(k + 1)..from.end, x, n, reach) {
            self.pts.truncate(j + 1);
            self.pts.drain(..k);
            return Ok(());
          }
        }
        None => second = Some((self.pts.len() - 1, q, sq.g.normalize())),
      }
      let at = self.pts.len() - 1;
      if let Some(&j) = visited.get(&(q.x.to_bits(), q.y.to_bits())) {
        self.pts.truncate(at);
        self.pts.drain(..j);
        return Ok(());
      }
      visited.insert((q.x.to_bits(), q.y.to_bits()), at);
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
        let (na, nb) = (ta.norm(), tb.norm());
        let min_den = 1e-9 * na * nb;
        if let Some((sa, sb)) = tangent_meet(pts[i0].x, ta, pts[i1].x, tb, min_den) {
          if sa >= 0. && sb <= 0. && sa * na <= 4. * tol && -sb * nb <= 4. * tol {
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

/// Leaf cells of a quadtree over the bounds that the outline crosses, with samples at their
/// corners that the quadtree already took (each parent's center). A cell is dropped only when
/// `|f(center)|` exceeds its half-diagonal, so every loop wider than `min_cell` is found. The leaf
/// level itself is returned unfiltered.
fn seed_cells(
  field: &Field,
  lo: V,
  size: f64,
  min_cell: f64,
) -> (Vec<(i64, i64)>, f64, FxHashMap<(i64, i64), Sample>) {
  let mut cs = size / 8.;
  let mut cells: Vec<(i64, i64)> = (0..8).flat_map(|i| (0..8).map(move |j| (i, j))).collect();
  let mut corners = FxHashMap::default();
  loop {
    if cs <= min_cell {
      return (cells, cs, corners);
    }
    corners.clear();
    cells.retain(|&(i, j)| {
      let s = field.full(lo + V::new(i as f64 + 0.5, j as f64 + 0.5) * cs);
      corners.insert((2 * i + 1, 2 * j + 1), s);
      s.d.abs() <= cs * 0.7072
    });
    if cells.is_empty() {
      return (cells, cs, corners);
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
  if lo.x > hi.x || lo.y > hi.y {
    return Err(TraceError::Empty);
  }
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
  let (cells, cs, corners) = seed_cells(&field, lo, scale * 1.06, scale * 1.06 / opts.seed_div);
  let grid = Grid { lo, cs };
  let mut step_div = opts.step_div;
  let mut loops = loop {
    let last = step_div >= 8. * opts.step_div;
    let traced = attempt(
      &field,
      &grid,
      &cells,
      corners.clone(),
      scale,
      step_div,
      angle_tol,
      crease,
      opts,
      last,
    )?;
    match traced {
      Some(loops) => break loops,
      None => step_div *= 2.,
    }
  };
  if loops.is_empty() {
    return Err(TraceError::Empty);
  }
  loops.sort_by(|a, b| signed_area(b).abs().total_cmp(&signed_area(a).abs()));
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

struct Grid {
  lo: V,
  cs: f64,
}

impl Grid {
  fn cell(&self, p: V) -> (i64, i64) {
    (
      ((p.x - self.lo.x) / self.cs).floor() as i64,
      ((p.y - self.lo.y) / self.cs).floor() as i64,
    )
  }

  fn corner(&self, (i, j): (i64, i64)) -> V {
    self.lo + V::new(i as f64, j as f64) * self.cs
  }
}

/// Traced loops' segments by the cells they pass through.
#[derive(Default)]
struct SegIndex {
  cells: FxHashMap<(i64, i64), Vec<(u32, u32)>>,
}

/// Whether segment `ab` meets the box `lo..hi` (slab clipping).
fn seg_hits_box(a: V, b: V, lo: V, hi: V) -> bool {
  let (mut t0, mut t1) = (0f64, 1f64);
  for k in 0..2 {
    let d = b[k] - a[k];
    if d.abs() < 1e-300 {
      if a[k] < lo[k] || a[k] > hi[k] {
        return false;
      }
    } else {
      let (u, v) = ((lo[k] - a[k]) / d, (hi[k] - a[k]) / d);
      t0 = t0.max(u.min(v));
      t1 = t1.min(u.max(v));
    }
  }
  t0 <= t1
}

impl SegIndex {
  fn add(&mut self, grid: &Grid, li: usize, l: &[Pt]) {
    // cells grown by a hair so a segment along a cell edge is listed on both sides
    let pad = V::repeat(1e-9 * grid.cs);
    for si in 0..l.len() {
      let (a, b) = (l[si].x, l[(si + 1) % l.len()].x);
      let (c0, c1) = (grid.cell(a.inf(&b)), grid.cell(a.sup(&b)));
      for i in c0.0..=c1.0 {
        for j in c0.1..=c1.1 {
          let lo = grid.corner((i, j));
          if seg_hits_box(a, b, lo - pad, lo + V::repeat(grid.cs) + pad) {
            self
              .cells
              .entry((i, j))
              .or_default()
              .push((li as u32, si as u32));
          }
        }
      }
    }
  }

  fn near(&self, c: (i64, i64), ring: i64) -> impl Iterator<Item = (u32, u32)> + '_ {
    (-ring..=ring)
      .flat_map(move |di| (-ring..=ring).map(move |dj| (c.0 + di, c.1 + dj)))
      .filter_map(|c| self.cells.get(&c))
      .flatten()
      .copied()
  }

  /// How many traced segments cross the edge `ab` between cells `ca` and `cb`.
  fn crossings(&self, loops: &[Vec<Pt>], a: V, b: V, ca: (i64, i64), cb: (i64, i64)) -> usize {
    let none = Vec::new();
    let (la, lb) = (
      self.cells.get(&ca).unwrap_or(&none),
      self.cells.get(&cb).unwrap_or(&none),
    );
    let crosses = |&id: &(u32, u32)| {
      let (p, q) = seg(loops, id);
      segments_cross(a, b, p, q)
    };
    la.iter().filter(|id| crosses(id)).count()
      + lb
        .iter()
        .filter(|id| !la.contains(id) && crosses(id))
        .count()
  }
}

fn seg(loops: &[Vec<Pt>], (li, si): (u32, u32)) -> (V, V) {
  let l = &loops[li as usize];
  (l[si as usize].x, l[(si as usize + 1) % l.len()].x)
}

fn signed_area(l: &[Pt]) -> f64 {
  (0..l.len())
    .map(|i| cross(l[i].x, l[(i + 1) % l.len()].x))
    .sum::<f64>()
}

/// One pass over the outline with steps of `scale / step_div`. `None` when a loop came out lapped
/// or traced twice, which means a step skipped a narrow stretch of it; on the `last` pass such a
/// loop is kept instead, minus any second copy.
#[allow(clippy::too_many_arguments)]
fn attempt(
  field: &Field,
  grid: &Grid,
  cells: &[(i64, i64)],
  mut corners: FxHashMap<(i64, i64), Sample>,
  scale: f64,
  step_div: f64,
  angle_tol: f64,
  crease: f64,
  opts: &Opts,
  last: bool,
) -> Result<Option<Vec<Vec<Pt>>>, TraceError> {
  let cs = grid.cs;
  let (h, sag_ratio) = (scale / step_div, 0.5 * (angle_tol / 4.).tan());
  // a traced loop's chords stray up to `sag_ratio * h` from the outline itself
  let dup_tol = (5e-4 * scale).max(2. * sag_ratio * h);
  let ring = (dup_tol / cs).ceil() as i64 + 1;
  let mut loops: Vec<Vec<Pt>> = Vec::new();
  // loops traced twice, kept only so their cells count as covered
  let mut ghosts: Vec<bool> = Vec::new();
  let mut index = SegIndex::default();
  // on a traced loop: near one of its segments (within that segment's own sag bound), with the
  // outline facing the same way there (the two sides of a thin wall or ring are near each other
  // but face apart)
  let seg_tol = |len: f64| (5e-4 * scale).max(2. * sag_ratio * len);
  let on_loop = |seed: V, g: V, loops: &[Vec<Pt>], index: &SegIndex| {
    index.near(grid.cell(seed), ring).any(|id| {
      let (a, b) = seg(loops, id);
      let e = b - a;
      seg_dist(seed, a, b) < seg_tol(e.norm()) && V::new(e.y, -e.x).dot(&g) > 0.
    })
  };
  let trace_from = |seed: V,
                    first: f64,
                    loops: &mut Vec<Vec<Pt>>,
                    ghosts: &mut Vec<bool>,
                    index: &mut SegIndex|
   -> Result<bool, TraceError> {
    let mut tracer = Tracer {
      field,
      h,
      eps_len: 1e-9 * scale,
      sag_ratio,
      tangent_tol: angle_tol.max(2f64.to_radians()),
      crease,
      pts: Vec::new(),
      step_start: 0,
    };
    tracer.run(seed, first)?;
    let pts = snap_micro(
      &collapse(&tracer.pts, 1e-6 * scale, crease),
      1e-4 * scale,
      crease,
    );
    if pts.len() < 3 {
      return Ok(false);
    }
    let dup = duplicate_of(&pts, loops, ghosts, 5e-4 * scale, 2. * sag_ratio);
    // a simple loop turns once; more means the walk lapped it, cutting part of it short
    let lapped = turns(&pts).abs() != 1;
    index.add(grid, loops.len(), &pts);
    loops.push(pts);
    ghosts.push(dup);
    Ok(dup || lapped)
  };
  for &hint in opts.hints {
    if let Some(seed) = project(field, hint, 1e-12 * scale) {
      let g = field.full(seed).g;
      if !on_loop(seed, g, &loops, &index)
        && trace_from(seed, cs, &mut loops, &mut ghosts, &mut index)?
        && !last
      {
        return Ok(None);
      }
    }
  }
  // Every cell edge the outline crosses an odd number of times needs a traced loop crossing it
  // an odd number of times too; where none does, the edge's root starts a new loop.
  corners.reserve(2 * cells.len());
  // once the previous ring's loops have been followed, only loops that appeared since are left
  // to find, and those away from the traced ones are enough to notice a change of topology
  let warm = !opts.hints.is_empty();
  for &cell in cells {
    let crossed = index.cells.contains_key(&cell);
    if warm && crossed {
      continue;
    }
    // a cell no loop passes through is usually far from the outline, which its center shows
    // more cheaply than its corners
    if !crossed
      && field.f(grid.corner(cell) + V::repeat(0.5 * cs)).abs()
        > cs * std::f64::consts::FRAC_1_SQRT_2
    {
      continue;
    }
    let ks = [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(di, dj)| (cell.0 + di, cell.1 + dj));
    let fv = ks.map(|k| {
      *corners
        .entry(k)
        .or_insert_with(|| field.full(grid.corner(k)))
    });
    let mut any_sign_change = false;
    for k in 0..4 {
      let (ka, kb) = (ks[k], ks[(k + 1) % 4]);
      // an edge shared with a cell already visited is checked again, but then found covered
      if (fv[k].d > 0.) == (fv[(k + 1) % 4].d > 0.) {
        continue;
      }
      any_sign_change = true;
      let (a, b) = (grid.corner(ka), grid.corner(kb));
      // the cell on the edge's other side
      let other = [(0, -1), (1, 0), (0, 1), (-1, 0)][k];
      let crossings = index.crossings(&loops, a, b, cell, (cell.0 + other.0, cell.1 + other.1));
      if crossings % 2 == 1 {
        continue;
      }
      let edge = |t: f64| {
        let s = field.full(a + (b - a) * t);
        (s.d, s.g.dot(&(b - a)))
      };
      let t = root(edge, 0., 1., (fv[k].d, fv[k].g.dot(&(b - a))), 1e-12 * cs);
      let seed = a + (b - a) * t;
      if on_loop(seed, field.full(seed).g, &loops, &index) {
        continue;
      }
      if trace_from(seed, cs, &mut loops, &mut ghosts, &mut index)? && !last {
        return Ok(None);
      }
    }
    // A thin stroke or tiny hole narrower than `cs` can hide inside one cell with all four
    // corners sharing a sign, but the field must have a local extremum inside it, so corner
    // gradients oppose. Subdivide only those uncrossed cells down to `cs / 16`.
    if !warm
      && !any_sign_change
      && !index.cells.contains_key(&cell)
      && (fv[0].g.dot(&fv[2].g) < 0.
        || fv[1].g.dot(&fv[3].g) < 0.
        || fv[0].g.dot(&fv[1].g) < 0.
        || fv[1].g.dot(&fv[2].g) < 0.
        || fv[2].g.dot(&fv[3].g) < 0.
        || fv[3].g.dot(&fv[0].g) < 0.)
    {
      let cell_lo = grid.corner(cell);
      let mut sub = vec![(cell_lo, cs)];
      let min_sub = cs / 16.;
      let want_sign = fv[0].d > 0.;
      while let Some((slo, scs)) = sub.pop() {
        let mid = slo + V::repeat(0.5 * scs);
        let sm = field.full(mid);
        if (sm.d > 0.) != want_sign {
          let edge = |t: f64| {
            let s = field.full(cell_lo + (mid - cell_lo) * t);
            (s.d, s.g.dot(&(mid - cell_lo)))
          };
          let t = root(
            edge,
            0.,
            1.,
            (fv[0].d, fv[0].g.dot(&(mid - cell_lo))),
            1e-12 * scs,
          );
          let seed = cell_lo + (mid - cell_lo) * t;
          if !on_loop(seed, field.full(seed).g, &loops, &index)
            && trace_from(seed, scs, &mut loops, &mut ghosts, &mut index)?
            && !last
          {
            return Ok(None);
          }
          break;
        }
        if sm.d.abs() <= scs * 0.7072 && scs > min_sub {
          let h = 0.5 * scs;
          sub.push((slo, h));
          sub.push((slo + V::new(h, 0.), h));
          sub.push((slo + V::new(0., h), h));
          sub.push((slo + V::new(h, h), h));
        }
      }
    }
  }
  Ok(Some(
    loops
      .into_iter()
      .zip(ghosts)
      .filter_map(|(l, ghost)| (!ghost).then_some(l))
      .collect(),
  ))
}

/// Turning number of a closed polyline.
fn turns(l: &[Pt]) -> i64 {
  let n = l.len();
  let edge = |i: usize| l[(i + 1) % n].x - l[i].x;
  let total: f64 = (0..n)
    .map(|i| {
      let (a, b) = (edge((i + n - 1) % n), edge(i));
      cross(a, b).atan2(a.dot(&b))
    })
    .sum();
  (total / TAU).round() as i64
}

/// Whether segment `ab` crosses `pq`, counting a touch at `ab`'s start but not its end so a
/// crossing through a shared cell corner counts once.
fn segments_cross(a: V, b: V, p: V, q: V) -> bool {
  let (e, f) = (b - a, q - p);
  let den = cross(e, f);
  if den == 0. {
    return false;
  }
  let w = p - a;
  let (t, u) = (cross(w, f) / den, cross(w, e) / den);
  (0. ..1.).contains(&t) && (0. ..1.).contains(&u)
}

/// Whether `pts` retraces a loop already in `loops`: wound the same way, with most of its points
/// on it.
fn duplicate_of(
  pts: &[Pt],
  loops: &[Vec<Pt>],
  ghosts: &[bool],
  base_tol: f64,
  sag_mul: f64,
) -> bool {
  let a = signed_area(pts);
  let probes: Vec<V> = (0..16).map(|k| pts[k * pts.len() / 16].x).collect();
  loops.iter().zip(ghosts).any(|(l, &ghost)| {
    !ghost
      && (signed_area(l) > 0.) == (a > 0.)
      && probes
        .iter()
        .filter(|&&x| {
          (0..l.len()).any(|i| {
            let (p, q) = (l[i].x, l[(i + 1) % l.len()].x);
            let tol = 2. * base_tol.max(sag_mul * (q - p).norm());
            seg_dist(x, p, q) < tol
          })
        })
        .count()
        >= 12
  })
}
