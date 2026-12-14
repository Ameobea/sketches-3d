//! Level sets of black-box `vec2 -> num` fields (design: docs/field-region-split-design.md).
//!
//! Scan → polish → chain → clip → fidelity.  The scan is a quadtree over the bounds' bbox; a cell
//! subdivides only when a crossing could hide in it (zero within ~slope·radius of its centre, and
//! the field visibly non-linear or the corner signs ambiguous), down to a floor tied to the bbox
//! diagonal.  Leaves are contoured over their full boundary cycle, including smaller neighbours'
//! corners, so every crossing is shared by both sides of its lattice edge and levels can't crack.

use std::{cell::RefCell, f32::consts::FRAC_1_SQRT_2, rc::Rc};

use fxhash::{FxHashMap, FxHashSet};

use crate::{
  builtins::discretize_fillable_paths, mesh_ops::rail_sweep::point_in_polygon2d, path::Path,
  ArgRef, ErrorStack, EvalCtx, Sym, Value, Vec2, EMPTY_KWARGS,
};

const BASE_CELLS: f32 = 64.;
/// Matches the embedded refiner's rung-0 split floor: nothing finer is resolvable downstream.
const FLOOR_FRAC: f32 = 3e-4;
const BISECT_ITERS: u32 = 24;
const MAX_FIDELITY_DEPTH: u32 = 12;

#[derive(Debug)]
pub(crate) enum ContourError {
  Eval,
  Budget,
}

pub(crate) struct Contour {
  pub pts: Vec<Vec2>,
  pub closed: bool,
  /// `(loop, edge)` of the bounds edge each end of an open contour lies on.
  pub ends: [(usize, usize); 2],
}

pub(crate) type Field<'a> = &'a dyn Fn(Vec2) -> Option<f32>;
type Lat = (i32, i32);
type Key = (Lat, Lat);

fn cross(a: Vec2, b: Vec2) -> f32 {
  a.x * b.y - a.y * b.x
}

struct Scan<'a> {
  f: Field<'a>,
  origin: Vec2,
  unit: f32,
  vals: FxHashMap<Lat, f32>,
  budget: usize,
}

fn sides(x: i32, y: i32, s: i32) -> [Lat; 4] {
  let h = s / 2;
  [(x + h, y), (x + s, y + h), (x + h, y + s), (x, y + h)]
}

/// Whether a cell of size `s` with corner values `g` and centre `gc` subdivides: only when a
/// crossing could hide in it.  `None` when that hinges on its side midpoints (see [`bent`]).
fn divides(unit: f32, s: i32, g: [f32; 4], gc: f32) -> Option<bool> {
  if s <= 2 {
    return Some(false);
  }
  let r = s as f32 * unit * FRAC_1_SQRT_2;
  let slope = g.iter().map(|v| (v - gc).abs()).fold(0., f32::max) / r;
  let pos = g.map(|v| v >= 0.);
  let ambiguous = pos[0] == pos[2] && pos[1] == pos[3] && pos[0] != pos[1];
  let curved = (gc - g.iter().sum::<f32>() * 0.25).abs() > 0.05 * slope * r;
  let near = gc.abs() <= 1.5 * slope * r;
  match (near, curved || ambiguous) {
    (false, _) => Some(false),
    (true, true) => Some(true),
    (true, false) => None,
  }
}

/// Where two branches of the zero set cross, the corners and centre can look like a single
/// straight crossing; the field along the sides (`m`, in [`sides`] order) gives the kink or the
/// second crossing away.
fn bent(unit: f32, s: i32, g: [f32; 4], gc: f32, m: [f32; 4]) -> bool {
  let r = s as f32 * unit * FRAC_1_SQRT_2;
  let slope = g.iter().map(|v| (v - gc).abs()).fold(0., f32::max) / r;
  (0..4).any(|i| {
    let (a, b) = (g[i], g[(i + 1) % 4]);
    (m[i] - 0.5 * (a + b)).abs() > 0.05 * slope * r
      || ((a >= 0.) == (b >= 0.) && (m[i] >= 0.) != (a >= 0.))
  })
}

impl Scan<'_> {
  fn at(&self, p: Lat) -> Vec2 {
    self.origin + Vec2::new(p.0 as f32, p.1 as f32) * self.unit
  }

  fn eval(&mut self, p: Vec2) -> Result<f32, ContourError> {
    self.budget = self.budget.checked_sub(1).ok_or(ContourError::Budget)?;
    (self.f)(p)
      .filter(|v| v.is_finite())
      .ok_or(ContourError::Eval)
  }

  fn val(&mut self, p: Lat) -> Result<f32, ContourError> {
    if let Some(&v) = self.vals.get(&p) {
      return Ok(v);
    }
    let v = self.eval(self.at(p))?;
    self.vals.insert(p, v);
    Ok(v)
  }

  fn build(
    &mut self,
    x: i32,
    y: i32,
    s: i32,
    leaves: &mut Vec<(i32, i32, i32)>,
  ) -> Result<(), ContourError> {
    let h = s / 2;
    let g = [
      self.val((x, y))?,
      self.val((x + s, y))?,
      self.val((x + s, y + s))?,
      self.val((x, y + s))?,
    ];
    let gc = self.val((x + h, y + h))?;
    let divides = match divides(self.unit, s, g, gc) {
      Some(d) => d,
      None => {
        let mut m = [0.; 4];
        for (i, p) in sides(x, y, s).into_iter().enumerate() {
          m[i] = self.val(p)?;
        }
        bent(self.unit, s, g, gc, m)
      }
    };
    if divides {
      for (dx, dy) in [(0, 0), (h, 0), (0, h), (h, h)] {
        self.build(x + dx, y + dy, h, leaves)?;
      }
      return Ok(());
    }
    leaves.push((x, y, s));
    Ok(())
  }

  /// Shows `prime` every point `build` will evaluate from `roots`, a quadtree level at a time, so
  /// it can evaluate them in batches; `prime` returning false ends the pass.  Reads `f` without
  /// touching `vals` or the budget, and stops at the first failure, which `build` then meets for
  /// itself.
  fn prefetch(&self, prime: &dyn Fn(&[Vec2]) -> bool, roots: Vec<(i32, i32, i32)>) {
    let mut seen: FxHashMap<Lat, f32> = FxHashMap::default();
    let fill = |pts: &mut dyn Iterator<Item = Lat>, seen: &mut FxHashMap<Lat, f32>| {
      let mut fresh: Vec<Lat> = pts.filter(|p| !seen.contains_key(p)).collect();
      fresh.sort_unstable();
      fresh.dedup();
      if seen.len() + fresh.len() > self.budget {
        return false;
      }
      prime(&fresh.iter().map(|&p| self.at(p)).collect::<Vec<_>>())
        && fresh.into_iter().all(|p| {
          let v = (self.f)(self.at(p)).filter(|v| v.is_finite());
          v.map(|v| seen.insert(p, v)).is_some()
        })
    };
    let mut cells = roots;
    while !cells.is_empty() {
      let corners = cells.iter().flat_map(|&(x, y, s)| {
        let h = s / 2;
        [
          (x, y),
          (x + s, y),
          (x + s, y + s),
          (x, y + s),
          (x + h, y + h),
        ]
      });
      if !fill(&mut corners.into_iter(), &mut seen) {
        return;
      }
      let at = |seen: &FxHashMap<Lat, f32>, (x, y, s): (i32, i32, i32)| {
        let h = s / 2;
        let g = [(x, y), (x + s, y), (x + s, y + s), (x, y + s)].map(|p| seen[&p]);
        (g, seen[&(x + h, y + h)])
      };
      let shapes: Vec<_> = cells
        .iter()
        .map(|&c| {
          let (g, gc) = at(&seen, c);
          divides(self.unit, c.2, g, gc)
        })
        .collect();
      let need = cells.iter().zip(&shapes).filter(|(_, d)| d.is_none());
      if !fill(
        &mut need.flat_map(|(&(x, y, s), _)| sides(x, y, s)),
        &mut seen,
      ) {
        return;
      }
      cells = (cells.iter().zip(shapes))
        .filter(|&(&(x, y, s), d)| {
          d.unwrap_or_else(|| {
            let (g, gc) = at(&seen, (x, y, s));
            bent(self.unit, s, g, gc, sides(x, y, s).map(|p| seen[&p]))
          })
        })
        .flat_map(|(&(x, y, s), _)| {
          let h = s / 2;
          [(0, 0), (h, 0), (0, h), (h, h)].map(|(dx, dy)| (x + dx, y + dy, h))
        })
        .collect();
    }
  }

  /// Boundary cycle (CCW) of a leaf: its corners plus every smaller neighbour's corner on its
  /// sides.
  fn cycle(&self, (x, y, s): (i32, i32, i32)) -> Vec<Lat> {
    let mut c = Vec::with_capacity(8);
    for ((sx, sy), (dx, dy)) in [
      ((x, y), (2, 0)),
      ((x + s, y), (0, 2)),
      ((x + s, y + s), (-2, 0)),
      ((x, y + s), (0, -2)),
    ] {
      c.push((sx, sy));
      for k in 1..s / 2 {
        let p = (sx + dx * k, sy + dy * k);
        if self.vals.contains_key(&p) {
          c.push(p);
        }
      }
    }
    c
  }
}

/// Root of `f` on the segment `a→b` given `ga = f(a)` (opposite in sign to `f(b)`).
pub(crate) fn bisect(f: Field, a: Vec2, b: Vec2, ga: f32) -> Option<Vec2> {
  let (mut lo, mut hi) = (0f32, 1f32);
  let pos = ga >= 0.;
  for _ in 0..BISECT_ITERS {
    let mid = (lo + hi) * 0.5;
    if (f(a + (b - a) * mid)? >= 0.) == pos {
      lo = mid;
    } else {
      hi = mid;
    }
  }
  Some(a + (b - a) * ((lo + hi) * 0.5))
}

/// Brackets the curve along the chord's normal through its midpoint and bisects, so a guard that
/// flips sign without passing through zero (a comparison against `fract` at its wrap) is followed
/// like any other; Newton on one lands on whatever real zero is nearest.
fn refine_span(f: Field, a: Vec2, b: Vec2, tol: f32, depth: u32, out: &mut Vec<Vec2>) {
  let len = (b - a).norm();
  if depth == 0 || len <= tol {
    return;
  }
  let (mid, d) = ((a + b) * 0.5, (b - a) / len);
  let nrm = Vec2::new(-d.y, d.x);
  let Some(g0) = f(mid) else { return };
  let differs = |q: Vec2| f(q).map(|g| (g >= 0.) != (g0 >= 0.));
  let mut s = tol;
  let p = loop {
    let (Some(up), Some(down)) = (differs(mid + nrm * s), differs(mid - nrm * s)) else {
      return;
    };
    if s == tol && (up || down) || s > 0.5 * len {
      return;
    }
    if up || down {
      let q = mid + nrm * if up { s } else { -s };
      match bisect(f, mid, q, g0) {
        Some(p) => break p,
        None => return,
      }
    }
    s *= 2.;
  };
  refine_span(f, a, p, tol, depth - 1, out);
  out.push(p);
  refine_span(f, p, b, tol, depth - 1, out);
}

/// Two branches of a zero set that pass within a floor cell of each other cross, as far as
/// anything downstream can resolve: where they come closest, both get the same point.
fn weld(chains: &mut [(Vec<Vec2>, bool)], r: f32) {
  let cell = |p: Vec2| ((p.x / r).floor() as i32, (p.y / r).floor() as i32);
  let mut grid: FxHashMap<Lat, Vec<(usize, usize)>> = FxHashMap::default();
  for (ci, (pts, _)) in chains.iter().enumerate() {
    for (pi, &p) in pts.iter().enumerate() {
      grid.entry(cell(p)).or_default().push((ci, pi));
    }
  }
  let at = |c: usize, i: isize| -> Option<Vec2> {
    let (pts, closed) = &chains[c];
    let n = pts.len() as isize;
    if *closed {
      Some(pts[i.rem_euclid(n) as usize])
    } else {
      (0..n).contains(&i).then(|| pts[i as usize])
    }
  };
  let mut pairs = Vec::new();
  for (ci, (pts, closed)) in chains.iter().enumerate() {
    for (pi, &p) in pts.iter().enumerate() {
      let (cx, cy) = cell(p);
      let around = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (cx + dx, cy + dy)));
      for &(cj, pj) in around.filter_map(|c| grid.get(&c)).flatten() {
        let gap = pj.abs_diff(pi);
        let along = if *closed {
          gap.min(pts.len() - gap)
        } else {
          gap
        };
        if (cj, pj) <= (ci, pi) || (cj == ci && along <= 4) {
          continue;
        }
        let q = chains[cj].0[pj];
        let d = (q - p).norm();
        // Closest approach only: branches running side by side stay apart.
        let closer = |c: usize, i: usize, to: Vec2| {
          [-1, 1]
            .into_iter()
            .any(|o| at(c, i as isize + o).is_some_and(|n| (n - to).norm() <= d))
        };
        if d <= r && !closer(ci, pi, q) && !closer(cj, pj, p) {
          pairs.push(((ci, pi), (cj, pj)));
        }
      }
    }
  }
  for ((ci, pi), (cj, pj)) in pairs {
    let m = (chains[ci].0[pi] + chains[cj].0[pj]) * 0.5;
    chains[ci].0[pi] = m;
    chains[cj].0[pj] = m;
  }
}

/// Ramer–Douglas–Peucker over the scan-resolution points (all on the curve), endpoints kept.
fn decimate(pts: &[Vec2], tol: f32) -> Vec<Vec2> {
  let mut keep = vec![false; pts.len()];
  keep[0] = true;
  keep[pts.len() - 1] = true;
  let mut stack = vec![(0, pts.len() - 1)];
  while let Some((a, b)) = stack.pop() {
    let (pa, d) = (pts[a], pts[b] - pts[a]);
    let len = d.norm().max(1e-30);
    let far = (a + 1..b)
      .map(|i| (i, cross(d, pts[i] - pa).abs() / len))
      .max_by(|x, y| x.1.total_cmp(&y.1));
    if let Some((i, _)) = far.filter(|&(_, dist)| dist > tol) {
      keep[i] = true;
      stack.push((a, i));
      stack.push((i, b));
    }
  }
  pts
    .iter()
    .zip(keep)
    .filter(|(_, k)| *k)
    .map(|(p, _)| *p)
    .collect()
}

pub(crate) fn inside(p: Vec2, bounds: &[Vec<Vec2>]) -> bool {
  bounds.iter().filter(|l| point_in_polygon2d(p, l)).count() % 2 == 1
}

struct Hit {
  s: f32,
  at: Vec2,
  edge: (usize, usize),
}

/// Crossings of `p→q` with the bounds edges, sorted along the segment and polished onto the zero
/// set along the bounds edge when the field brackets a root near the linear hit.
fn hits(f: Field, p: Vec2, q: Vec2, bounds: &[Vec<Vec2>]) -> Vec<Hit> {
  let d = q - p;
  let mut out = Vec::new();
  for (li, l) in bounds.iter().enumerate() {
    for ei in 0..l.len() {
      let (u, v) = (l[ei], l[(ei + 1) % l.len()]);
      let e = v - u;
      let den = cross(d, e);
      if den.abs() <= 1e-20 {
        continue;
      }
      let s = cross(u - p, e) / den;
      let t = cross(u - p, d) / den;
      if !(0. ..1.).contains(&s) || !(0. ..=1.).contains(&t) {
        continue;
      }
      let dt = (d.norm() / e.norm()).max(1e-6);
      let (a, b) = (u + e * (t - dt).max(0.), u + e * (t + dt).min(1.));
      let at = match (f(a), f(b)) {
        (Some(ga), Some(gb)) if (ga >= 0.) != (gb >= 0.) => bisect(f, a, b, ga),
        _ => None,
      }
      .unwrap_or(u + e * t);
      out.push(Hit {
        s,
        at,
        edge: (li, ei),
      });
    }
  }
  out.sort_by(|a, b| a.s.total_cmp(&b.s));
  // Through a bounds vertex both of its edges report the crossing.
  out.dedup_by(|b, a| b.s - a.s < 1e-5);
  out
}

/// Splits a traced chain at the bounds, keeping the inside runs.
fn clip(f: Field, mut chain: Vec<Vec2>, closed: bool, bounds: &[Vec<Vec2>]) -> Vec<Contour> {
  if closed {
    chain.push(chain[0]);
  }
  let start_in = inside(chain[0], bounds);
  let mut runs: Vec<(Vec<Vec2>, Option<(usize, usize)>, Option<(usize, usize)>)> = Vec::new();
  let mut cur: Option<(Vec<Vec2>, Option<(usize, usize)>)> =
    start_in.then(|| (vec![chain[0]], None));
  for w in chain.windows(2) {
    // Hits only say where the chain may change sides; whether it does is read off the piece
    // after each one, so grazing a bounds vertex or passing exactly through one both come out
    // right.
    let hs = hits(f, w[0], w[1], bounds);
    for (i, h) in hs.iter().enumerate() {
      let until = hs.get(i + 1).map_or(1., |n| n.s);
      if inside(w[0] + (w[1] - w[0]) * (0.5 * (h.s + until)), bounds) == cur.is_some() {
        continue;
      }
      match cur.take() {
        Some((mut pts, from)) => {
          pts.push(h.at);
          runs.push((pts, from, Some(h.edge)));
        }
        None => cur = Some((vec![h.at], Some(h.edge))),
      }
    }
    if let Some((pts, _)) = &mut cur {
      pts.push(w[1]);
    }
  }
  if let Some((pts, from)) = cur {
    if closed && runs.is_empty() && from.is_none() {
      let mut pts = pts;
      pts.pop();
      return vec![Contour {
        pts,
        closed: true,
        ends: [(0, 0); 2],
      }];
    }
    match (closed, runs.first_mut()) {
      (true, Some(first)) if first.1.is_none() => {
        let mut merged = pts;
        merged.extend_from_slice(&first.0[1..]);
        *first = (merged, from, first.2);
      }
      _ => runs.push((pts, from, None)),
    }
  }
  runs
    .into_iter()
    .filter_map(|(pts, a, b)| {
      Some(Contour {
        pts,
        closed: false,
        ends: [a?, b?],
      })
    })
    .collect()
}

/// Traces `f == 0` inside `bounds` (even-odd loops).  `tol` is the max domain distance between
/// the returned polylines and the true curve; `budget` caps field evaluations.
/// With `prime`, the scan first shows it each quadtree level's points (see [`Scan::prefetch`]).
pub(crate) fn trace_contours(
  f: Field,
  prime: Option<&dyn Fn(&[Vec2]) -> bool>,
  bounds: &[Vec<Vec2>],
  tol: f32,
  budget: usize,
) -> Result<Vec<Contour>, ContourError> {
  let (mut lo, mut hi) = (Vec2::repeat(f32::INFINITY), Vec2::repeat(f32::NEG_INFINITY));
  for p in bounds.iter().flatten() {
    lo = lo.inf(p);
    hi = hi.sup(p);
  }
  let diag = (hi - lo).norm();
  if !(diag > 0.) {
    return Ok(Vec::new());
  }
  // The margin keeps bounds edges off grid lines, so every exit is a transversal crossing.
  lo -= Vec2::repeat(diag * 0.01);
  hi += Vec2::repeat(diag * 0.01);
  let ext = hi - lo;
  let cell = ext.max() / BASE_CELLS;
  let depth = (cell / (diag * FLOOR_FRAC)).log2().ceil().max(0.) as u32;
  let s0 = 2i32 << depth;
  let mut scan = Scan {
    f,
    origin: lo,
    unit: cell / s0 as f32,
    vals: FxHashMap::default(),
    budget,
  };
  let (nx, ny) = ((ext.x / cell).ceil() as i32, (ext.y / cell).ceil() as i32);
  if let Some(prime) = prime {
    let roots = (0..ny).flat_map(|j| (0..nx).map(move |i| (i * s0, j * s0, s0)));
    scan.prefetch(prime, roots.collect());
  }
  let mut leaves = Vec::new();
  for j in 0..ny {
    for i in 0..nx {
      scan.build(i * s0, j * s0, s0, &mut leaves)?;
    }
  }

  let key = |a: Lat, b: Lat| if a < b { (a, b) } else { (b, a) };
  let mut adj: FxHashMap<Key, Vec<Key>> = FxHashMap::default();
  let mut link = |a: Key, b: Key| {
    adj.entry(a).or_default().push(b);
    adj.entry(b).or_default().push(a);
  };
  for &leaf in &leaves {
    let cyc = scan.cycle(leaf);
    let n = cyc.len();
    let sg: Vec<bool> = cyc.iter().map(|p| scan.vals[p] >= 0.).collect();
    let cr: Vec<(Key, bool)> = (0..n)
      .filter(|&e| sg[e] != sg[(e + 1) % n])
      .map(|e| (key(cyc[e], cyc[(e + 1) % n]), sg[(e + 1) % n]))
      .collect();
    match cr.len() {
      0 => {}
      2 => link(cr[0].0, cr[1].0),
      m => {
        // Arcs of the centre's sign connect through the middle; cut off each opposite arc.
        let (x, y, s) = leaf;
        let c = scan.vals[&(x + s / 2, y + s / 2)] >= 0.;
        for i in 0..m {
          if cr[i].1 != c {
            link(cr[i].0, cr[(i + 1) % m].0);
          }
        }
      }
    }
  }

  let mut pos: FxHashMap<Key, Vec2> = FxHashMap::default();
  let mut point = |scan: &mut Scan, k: Key| -> Result<Vec2, ContourError> {
    if let Some(&p) = pos.get(&k) {
      return Ok(p);
    }
    let (a, b) = (scan.at(k.0), scan.at(k.1));
    scan.budget = scan.budget.saturating_sub(BISECT_ITERS as usize);
    let p = bisect(f, a, b, scan.vals[&k.0]).ok_or(ContourError::Eval)?;
    pos.insert(k, p);
    Ok(p)
  };

  let mut seen: FxHashSet<Key> = FxHashSet::default();
  let mut starts: Vec<(Key, bool)> = adj
    .iter()
    .filter(|(_, n)| n.len() == 1)
    .map(|(&k, _)| (k, false))
    .collect();
  starts.sort();
  let mut rest: Vec<Key> = adj.keys().copied().collect();
  rest.sort();
  starts.extend(rest.into_iter().map(|k| (k, true)));
  let mut chains = Vec::new();
  for (start, closed) in starts {
    if !seen.insert(start) {
      continue;
    }
    let mut chain = vec![point(&mut scan, start)?];
    let (mut prev, mut cur) = (start, start);
    while let Some(&next) = adj[&cur].iter().find(|&&n| n != prev && !seen.contains(&n)) {
      seen.insert(next);
      chain.push(point(&mut scan, next)?);
      (prev, cur) = (cur, next);
    }
    if chain.len() >= 2 {
      chains.push((chain, closed));
    }
    if scan.budget == 0 {
      return Err(ContourError::Budget);
    }
  }
  weld(&mut chains, 3. * scan.unit);
  let mut out = Vec::new();
  for (chain, closed) in chains {
    for mut c in clip(f, chain, closed, bounds) {
      if c.closed {
        let p0 = c.pts[0];
        let m = (0..c.pts.len())
          .max_by(|&i, &j| (c.pts[i] - p0).norm().total_cmp(&(c.pts[j] - p0).norm()))
          .unwrap();
        c.pts.push(p0);
        let mut pts = decimate(&c.pts[..=m], tol);
        pts.extend_from_slice(&decimate(&c.pts[m..], tol)[1..]);
        pts.pop();
        let n = c.pts.len() - 1;
        if pts.len() < 3 && n >= 3 {
          // A loop within `tol` of a chord still bounds a real feature: keep it as a triangle.
          pts = (0..3).map(|i| c.pts[i * n / 3]).collect();
        }
        if pts.len() < 3 {
          continue;
        }
        c.pts = pts;
      } else {
        c.pts = decimate(&c.pts, tol);
      }
      let n = c.pts.len();
      let mut refined = Vec::with_capacity(n * 2);
      for i in 0..if c.closed { n } else { n - 1 } {
        let (a, b) = (c.pts[i], c.pts[(i + 1) % n]);
        refined.push(a);
        refine_span(f, a, b, tol, MAX_FIDELITY_DEPTH, &mut refined);
      }
      if !c.closed {
        refined.push(c.pts[n - 1]);
      }
      c.pts = refined;
      out.push(c);
    }
  }
  Ok(out)
}

/// Closed loops around where `f < 0` (`f > 0` with `above`) inside `bounds`: the traced curves,
/// joined along the stretches of the bounds on that side.  That side is on each loop's left
/// (outer loops counter-clockwise, holes clockwise).
pub(crate) fn trace_region(
  f: Field,
  bounds: &[Vec<Vec2>],
  tol: f32,
  budget: usize,
  above: bool,
) -> Result<Vec<Vec<Vec2>>, ContourError> {
  let val = |p: Vec2| f(p).ok_or(ContourError::Eval);
  let filled = |p: Vec2| val(p).map(|v| if above { v > 0. } else { v < 0. });
  let left = |a: Vec2, b: Vec2, h: f32| {
    let d = (b - a).normalize();
    (a + b) * 0.5 + Vec2::new(-d.y, d.x) * h
  };
  let (curves, runs): (Vec<Contour>, Vec<Contour>) =
    (trace_contours(f, None, bounds, tol, budget)?)
      .into_iter()
      .partition(|c| c.closed);
  let mut out = Vec::new();

  for mut c in curves {
    let n = c.pts.len();
    let mut score = 0;
    for i in (0..n).step_by((n / 8).max(1)) {
      let (a, b) = (c.pts[i], c.pts[(i + 1) % n]);
      let h = (2. * tol).min(0.5 * (b - a).norm());
      if h > 0. {
        let rises = val(left(a, b, h))? > val(left(a, b, -h))?;
        score += if rises == above { 1 } else { -1 };
      }
    }
    if score < 0 {
      c.pts.reverse();
    }
    out.push(c.pts);
  }

  // Whether walking each bounds loop in its own order keeps the bounds' inside on the left.
  let forward: Vec<bool> = (bounds.iter())
    .map(|l| {
      let n = l.len();
      let i = (0..n).find(|&i| l[i] != l[(i + 1) % n]).unwrap_or(0);
      let (a, b) = (l[i], l[(i + 1) % n]);
      inside(left(a, b, (b - a).norm() * 1e-3), bounds)
    })
    .collect();
  // Run ends by position along their bounds loop: `(edge + t, run, which end)`.
  let mut ends: Vec<Vec<(f32, usize, usize)>> = vec![Vec::new(); bounds.len()];
  for (r, c) in runs.iter().enumerate() {
    for (w, &(l, e)) in c.ends.iter().enumerate() {
      let p = if w == 0 {
        c.pts[0]
      } else {
        c.pts[c.pts.len() - 1]
      };
      let (a, b) = (bounds[l][e], bounds[l][(e + 1) % bounds[l].len()]);
      let t = ((p - a).dot(&(b - a)) / (b - a).norm_squared()).clamp(0., 1.);
      ends[l].push((e as f32 + if t.is_finite() { t } else { 0. }, r, w));
    }
  }
  // From each run end, the stretch of bounds on the filled side: its vertices, the run end it
  // reaches, and whether it follows the loop's order.
  type Link = (Vec<Vec2>, (usize, usize), bool, usize);
  let mut links: FxHashMap<(usize, usize), Link> = FxHashMap::default();
  for (l, es) in ends.iter_mut().enumerate() {
    let lp = &bounds[l];
    let n = lp.len();
    if es.is_empty() {
      if filled((lp[0] + lp[1 % n]) * 0.5)? {
        out.push(match forward[l] {
          true => lp.clone(),
          false => lp.iter().rev().copied().collect(),
        });
      }
      continue;
    }
    es.sort_by(|a, b| a.0.total_cmp(&b.0));
    let at = |(_, r, w): (f32, usize, usize)| {
      let pts = &runs[r].pts;
      if w == 0 {
        pts[0]
      } else {
        pts[pts.len() - 1]
      }
    };
    for j in 0..es.len() {
      let (from, to) = (es[j], es[(j + 1) % es.len()]);
      let (e0, e1) = (from.0.floor() as usize, to.0.floor() as usize);
      let last = if j + 1 == es.len() { e1 + n } else { e1 };
      let verts: Vec<Vec2> = (e0 + 1..=last).map(|i| lp[i % n]).collect();
      let line: Vec<Vec2> = [at(from)]
        .into_iter()
        .chain(verts.iter().copied())
        .chain([at(to)])
        .collect();
      let len: f32 = line.windows(2).map(|w| (w[1] - w[0]).norm()).sum();
      let mut rest = len * 0.5;
      let seg = line.windows(2).find(|w| {
        let d = (w[1] - w[0]).norm();
        let here = rest <= d;
        rest -= if here { 0. } else { d };
        here && d > 0.
      });
      let Some(seg) = seg else {
        continue;
      };
      if !filled(seg[0] + (seg[1] - seg[0]).normalize() * rest)? {
        continue;
      }
      links.insert((from.1, from.2), (verts.clone(), (to.1, to.2), true, l));
      links.insert(
        (to.1, to.2),
        (
          verts.into_iter().rev().collect(),
          (from.1, from.2),
          false,
          l,
        ),
      );
    }
  }

  let mut used = vec![false; runs.len()];
  for start in 0..runs.len() {
    if used[start] {
      continue;
    }
    let mut pts: Vec<Vec2> = Vec::new();
    let mut flip = false;
    let (mut r, mut exit) = (start, 1);
    loop {
      used[r] = true;
      match exit {
        1 => pts.extend(&runs[r].pts),
        _ => pts.extend(runs[r].pts.iter().rev()),
      }
      let Some((verts, (r2, w2), plus, l)) = links.get(&(r, exit)) else {
        break;
      };
      if pts.len() == runs[start].pts.len() {
        flip = *plus != forward[*l];
      }
      pts.extend(verts);
      if used[*r2] {
        break;
      }
      (r, exit) = (*r2, 1 - *w2);
    }
    pts.dedup_by(|a, b| (*a - *b).norm() <= 1e-6);
    if flip {
      pts.reverse();
    }
    out.push(pts);
  }
  Ok(out)
}

pub(crate) fn contour_region_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let above = match arg_refs[4].resolve(args, kwargs).as_str() {
    Some("below") => false,
    Some("above") => true,
    other => {
      return Err(ErrorStack::new(format!(
        "Invalid `side` for `contour_region`; expected \"below\" or \"above\", found: {other:?}"
      )))
    }
  };
  trace_impl(ctx, def_ix, arg_refs, args, kwargs, Some(above))
}

pub(crate) fn contour_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  trace_impl(ctx, def_ix, arg_refs, args, kwargs, None)
}

fn trace_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  region: Option<bool>,
) -> Result<Value, ErrorStack> {
  let name = if region.is_some() {
    "contour_region"
  } else {
    "contour"
  };
  let (field_ix, bounds_ix) = if def_ix == 0 { (0, 1) } else { (1, 0) };
  let cb = arg_refs[field_ix]
    .resolve(args, kwargs)
    .as_callable()
    .unwrap()
    .clone();
  let angle = ctx.resolve_curve_angle_degrees(&Value::Nil).to_radians();
  let bounds = discretize_fillable_paths(
    ctx,
    arg_refs[bounds_ix].resolve(args, kwargs),
    angle,
    64,
    name,
  )?;
  let level = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
  let tol = match arg_refs[3].resolve(args, kwargs) {
    Value::Nil => {
      let (mut lo, mut hi) = (Vec2::repeat(f32::INFINITY), Vec2::repeat(f32::NEG_INFINITY));
      for p in bounds.iter().flatten() {
        lo = lo.inf(p);
        hi = hi.sup(p);
      }
      (hi - lo).norm() * 1e-3
    }
    v => v.as_float().filter(|t| *t > 0.).ok_or_else(|| {
      ErrorStack::new(format!(
        "Invalid tolerance for `{name}`; expected a positive number or nil, found: {v:?}"
      ))
    })?,
  };

  let err: RefCell<Option<ErrorStack>> = RefCell::new(None);
  let f = |p: Vec2| -> Option<f32> {
    let res = ctx
      .invoke_callable(&cb, &[Value::Vec2(p)], EMPTY_KWARGS)
      .and_then(|v| {
        v.as_float().ok_or_else(|| {
          ErrorStack::new(format!(
            "Expected number from `field` in `{name}`, found: {v:?}"
          ))
        })
      });
    match res {
      Ok(v) => Some(v - level),
      Err(e) => {
        err.borrow_mut().get_or_insert(e);
        None
      }
    }
  };
  let polylines = match region {
    Some(above) => trace_region(&f, &bounds, tol, 4_000_000, above)
      .map(|loops| loops.into_iter().map(|pts| (pts, true)).collect()),
    None => trace_contours(&f, None, &bounds, tol, 4_000_000)
      .map(|cs| cs.into_iter().map(|c| (c.pts, c.closed)).collect()),
  };
  match polylines {
    Ok(polylines) => Ok(Value::Path(Rc::new(Path::from_polylines(polylines, None)))),
    Err(ContourError::Eval) => Err(err.take().unwrap_or_else(|| {
      ErrorStack::new(format!(
        "`{name}`: the field returned a non-finite value inside the bounds"
      ))
    })),
    Err(ContourError::Budget) => Err(ErrorStack::new(format!(
      "`{name}`: the field is too intricate to trace within the evaluation budget"
    ))),
  }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;

  fn sq(lo: f32, hi: f32) -> Vec<Vec<Vec2>> {
    vec![vec![
      Vec2::new(lo, lo),
      Vec2::new(hi, lo),
      Vec2::new(hi, hi),
      Vec2::new(lo, hi),
    ]]
  }

  fn trace(f: impl Fn(Vec2) -> f32, bounds: &[Vec<Vec2>], tol: f32) -> Vec<Contour> {
    trace_contours(&|p| Some(f(p)), None, bounds, tol, 4_000_000).unwrap()
  }

  #[test]
  fn prefetch_shows_every_point_build_evaluates() {
    // Two crossing branches plus a small closed loop: ambiguous, curved and bent cells all occur.
    let f = |p: Vec2| {
      (p.x - 0.3 * p.y.sin())
        * (p.y - 0.2 * (p.x * 3.).cos())
        * ((p - Vec2::new(1.5, 1.5)).norm() - 0.4)
    };
    let bits = |p: Vec2| [p.x.to_bits(), p.y.to_bits()];
    let shown: RefCell<FxHashSet<[u32; 2]>> = RefCell::default();
    let prime = |pts: &[Vec2]| {
      shown.borrow_mut().extend(pts.iter().map(|&p| bits(p)));
      true
    };
    let field = |p: Vec2| Some(f(p));
    let mut scan = Scan {
      f: &field,
      origin: Vec2::new(-2., -2.),
      unit: 4. / 64. / 32.,
      vals: FxHashMap::default(),
      budget: 4_000_000,
    };
    let roots: Vec<_> = (0..64)
      .flat_map(|j| (0..64).map(move |i| (i * 32, j * 32, 32)))
      .collect();
    scan.prefetch(&prime, roots.clone());
    let mut leaves = Vec::new();
    for &(x, y, s) in &roots {
      scan.build(x, y, s, &mut leaves).unwrap();
    }
    assert!(leaves.len() > roots.len(), "the field never subdivided");
    let shown = shown.borrow();
    assert!(scan.vals.keys().all(|&p| shown.contains(&bits(scan.at(p)))));
    assert_eq!(shown.len(), scan.vals.len());

    let pts = |cs: &[Contour]| {
      let c = cs
        .iter()
        .map(|c| c.pts.iter().map(|&p| bits(p)).collect::<Vec<_>>());
      c.collect::<Vec<_>>()
    };
    let none = |_: &[Vec2]| false;
    let with = trace_contours(&field, Some(&none), &sq(-2., 2.), 1e-3, 4_000_000).unwrap();
    assert_eq!(pts(&with), pts(&trace(f, &sq(-2., 2.), 1e-3)));
  }

  /// Every vertex on the curve, every chord within `tol` of it (probed at chord quarter points by
  /// projecting along the gradient of a distance-like field).
  fn assert_on_curve(cs: &[Contour], f: &impl Fn(Vec2) -> f32, vert_eps: f32, tol: f32) {
    for c in cs {
      let n = c.pts.len();
      for i in 0..if c.closed { n } else { n - 1 } {
        let (a, b) = (c.pts[i], c.pts[(i + 1) % n]);
        assert!(f(a).abs() < vert_eps, "vertex off curve: {a:?} -> {}", f(a));
        for t in [0.25, 0.5, 0.75] {
          let p = a + (b - a) * t;
          assert!(f(p).abs() < tol * 1.5, "chord off curve at {p:?}: {}", f(p));
        }
      }
    }
  }

  fn area(loops: &[Vec<Vec2>]) -> f32 {
    let shoelace = |l: &Vec<Vec2>| {
      (0..l.len())
        .map(|i| cross(l[i], l[(i + 1) % l.len()]))
        .sum::<f32>()
    };
    loops.iter().map(shoelace).sum::<f32>() * 0.5
  }

  fn crossings(loops: &[Vec<Vec2>]) -> usize {
    let segs: Vec<[Vec2; 2]> = (loops.iter())
      .flat_map(|l| (0..l.len()).map(move |i| [l[i], l[(i + 1) % l.len()]]))
      .collect();
    let proper = |[a, b]: [Vec2; 2], [c, d]: [Vec2; 2]| {
      let side = |p, q, r: Vec2| cross(q - p, r - p);
      side(a, b, c) * side(a, b, d) < 0. && side(c, d, a) * side(c, d, b) < 0.
    };
    (segs.iter().enumerate())
      .map(|(i, s)| segs[..i].iter().filter(|t| proper(*s, **t)).count())
      .sum()
  }

  // Regions close along the bounds, on the side asked for, wound with that side on the left;
  // the two sides tile the bounds.
  #[test]
  fn regions_close_along_the_bounds() {
    let region = |f: &dyn Fn(Vec2) -> f32, bounds: &[Vec<Vec2>], above| {
      trace_region(&|p| Some(f(p)), bounds, 0.002, 4_000_000, above).unwrap()
    };
    let pi = std::f32::consts::PI;

    let half_disc = |p: Vec2| (p - Vec2::new(0., 1.)).norm() - 0.8;
    let (below, above) = (
      region(&half_disc, &sq(0., 2.), false),
      region(&half_disc, &sq(0., 2.), true),
    );
    assert_eq!((below.len(), above.len()), (1, 1));
    assert!((area(&below) - pi * 0.32).abs() < 0.01, "{}", area(&below));
    assert!(
      (area(&above) - (4. - pi * 0.32)).abs() < 0.01,
      "{}",
      area(&above)
    );

    // A curve that never reaches the bounds: the far side is the bounds with a hole.
    let disc = |p: Vec2| (p - Vec2::new(1., 1.)).norm() - 0.5;
    let above = region(&disc, &sq(0., 2.), true);
    assert_eq!(above.len(), 2);
    assert!(
      (area(&above) - (4. - pi * 0.25)).abs() < 0.01,
      "{}",
      area(&above)
    );
    assert!((area(&region(&disc, &sq(0., 2.), false)) - pi * 0.25).abs() < 0.01);

    let flat = |_: Vec2| -1.;
    assert_eq!(region(&flat, &sq(0., 2.), false), sq(0., 2.));
    assert!(region(&flat, &sq(0., 2.), true).is_empty());

    // Bounds with a hole the curve runs through.
    let mut ring = sq(0., 4.);
    ring.push(vec![
      Vec2::new(1., 1.),
      Vec2::new(1., 3.),
      Vec2::new(3., 3.),
      Vec2::new(3., 1.),
    ]);
    let split = |p: Vec2| p.x - 2.2 + 0.3 * (p.y * 2.).sin();
    let (below, above) = (region(&split, &ring, false), region(&split, &ring, true));
    assert!(
      (area(&below) + area(&above) - 12.).abs() < 0.02,
      "{} {}",
      area(&below),
      area(&above)
    );
    assert!(area(&below) > 5. && area(&above) > 4.);
    assert_eq!(crossings(&below) + crossings(&above), 0);

    // Many runs leaving through every side, some nested between another's ends.
    let waves = |p: Vec2| {
      (p.x * 1.7 + 0.4).sin() * (p.y * 1.3 - 0.9).cos() + 0.15 * (p.x * p.y * 0.4).sin() - 0.1
    };
    let (below, above) = (
      region(&waves, &sq(0., 10.), false),
      region(&waves, &sq(0., 10.), true),
    );
    assert!(
      below.len() > 2 && above.len() > 2,
      "{} {}",
      below.len(),
      above.len()
    );
    assert!(
      (area(&below) + area(&above) - 100.).abs() < 0.2,
      "{} {}",
      area(&below),
      area(&above)
    );
    assert_eq!(crossings(&below) + crossings(&above), 0);
    for l in below.iter().chain(&above) {
      assert!(l.len() >= 3);
    }
  }

  #[test]
  fn contour_region_builtin() {
    let run = crate::parse_and_eval_program;
    let ctx = run(
      "p = rect(v2(0), v2(10)) | contour_region(|uv| fbm(pos=uv * 0.3 + v2(9, -8), octaves=3), \
       tolerance=0.01, side=\"above\")",
    )
    .unwrap();
    assert!(matches!(ctx.get_global("p").unwrap(), Value::Path(_)));
    let ctx = run("f = |uv| fbm(pos=uv * 0.3 + v2(9, -8), octaves=3)").unwrap();
    let cb = ctx.get_global("f").unwrap().as_callable().unwrap().clone();
    let f = |p: Vec2| {
      (ctx
        .invoke_callable(&cb, &[Value::Vec2(p)], EMPTY_KWARGS)
        .ok())?
      .as_float()
    };
    let [below, above] =
      [false, true].map(|side| trace_region(&f, &sq(0., 10.), 0.01, 4_000_000, side).unwrap());
    assert!((area(&below) + area(&above) - 100.).abs() < 0.2);
    assert_eq!(crossings(&below) + crossings(&above), 0);
    assert!(run("p = contour_region(|uv| uv.x, rect(v2(0), v2(1)), side=\"left\")").is_err());
  }

  // An X-shaped zero set comes back as two Vs meeting at the crossing, also when its arms leave
  // exactly through the bounds' corners.
  #[test]
  fn crossing_zero_sets_through_corners() {
    for c in [Vec2::new(1., 1.), Vec2::new(0.9, 1.13)] {
      let cs = trace(
        move |p| (p.x - c.x).abs() - (p.y - c.y).abs(),
        &sq(0., 2.),
        0.01,
      );
      assert_eq!(cs.len(), 2, "{c:?}");
      for k in &cs {
        assert!(!k.closed && k.pts.len() == 3, "{:?}", k.pts);
        assert!((k.pts[1] - c).norm() < 1e-3, "{:?}", k.pts);
      }
    }
  }

  #[test]
  fn ridge_edges_run_boundary_to_boundary() {
    let g = |p: Vec2| (p.x - 15. - (p.y * 0.2).sin() * 2.).abs() - 2.;
    let cs = trace(g, &sq(0., 30.), 0.01);
    assert_eq!(cs.len(), 2);
    for c in &cs {
      assert!(!c.closed);
      let (a, b) = (c.pts[0], *c.pts.last().unwrap());
      assert!(a.y.min(b.y).abs() < 1e-4 && (a.y.max(b.y) - 30.).abs() < 1e-4);
      assert_eq!(c.ends[0].0, 0);
    }
    assert_on_curve(&cs, &g, 1e-4, 0.01);
  }

  #[test]
  fn circles_rings_and_lattice() {
    let circle = |p: Vec2| (p - Vec2::new(5., 5.)).norm() - 3.;
    let cs = trace(circle, &sq(0., 10.), 0.005);
    assert_eq!(cs.len(), 1);
    assert!(cs[0].closed);
    assert_on_curve(&cs, &circle, 1e-4, 0.005);

    // Overhanging circle: leaves and re-enters through all four sides.
    let big = |p: Vec2| (p - Vec2::new(5., 5.)).norm() - 6.;
    let cs = trace(big, &sq(0., 10.), 0.005);
    assert_eq!(cs.len(), 4);
    assert!(cs.iter().all(|c| !c.closed));
    assert_on_curve(&cs, &big, 1e-4, 0.005);

    let rings = |p: Vec2| ((p - Vec2::new(5., 5.)).norm() * 2.).cos();
    let cs = trace(rings, &sq(1., 9.), 0.01);
    // r = π/4·(2k+1): 0.79, 2.36, 3.93 inside; 5.50 leaves four corner arcs (corners at 5.66).
    assert_eq!(cs.iter().filter(|c| c.closed).count(), 3);
    assert_eq!(cs.iter().filter(|c| !c.closed).count(), 4);

    let lattice = |p: Vec2| (std::f32::consts::PI * p.x * 1.5).sin();
    let cs = trace(lattice, &sq(0.1, 9.9), 0.01);
    // zeros at x = 2k/3 in (0.1, 9.9): 0.67 .. 9.33
    assert_eq!(cs.len(), 14);
    for c in &cs {
      let x = c.pts[0].x;
      assert!(
        c.pts.iter().all(|p| (p.x - x).abs() < 1e-4),
        "lattice line not straight"
      );
      assert_eq!(c.pts.len(), 2, "straight lines need no fidelity points");
    }
  }

  // A cone-like field funnels the scan into its apex (slope never vanishes), so a loop far
  // smaller than a base cell is still found; a narrow bump on a flat field is invisible to the
  // sampled slope and is missed — the documented black-box limit.
  #[test]
  fn sub_cell_features() {
    let c = Vec2::new(3.37, 6.21);
    let cone = |p: Vec2| (p - c).norm() - 0.02;
    let cs = trace(cone, &sq(0., 10.), 0.001);
    assert_eq!(cs.len(), 1);
    assert!(cs[0].closed && cs[0].pts.len() >= 3);
    assert_on_curve(&cs, &cone, 1e-4, 0.001);

    let bump = |p: Vec2| 1. - 2. * (-(p - c).norm_squared() / 1e-4).exp();
    assert!(trace(bump, &sq(0., 10.), 0.001).is_empty());
  }

  #[test]
  fn empty_and_plateau_fields() {
    assert!(trace(|p| p.x + 100., &sq(0., 10.), 0.01).is_empty());
    let d = |p: Vec2| (p - Vec2::new(5., 5.)).norm() - 2.;
    // The exactly-zero area counts as the non-negative side: only its border with `< 0` traces.
    let cs = trace(|p| d(p).min(0.), &sq(0., 10.), 0.01);
    assert_eq!(cs.len(), 1);
    assert!(cs[0].closed);
    assert_on_curve(&cs, &d, 1e-3, 0.01);
    assert!(trace(|p| d(p).max(0.), &sq(0., 10.), 0.01).is_empty());
  }

  #[test]
  fn contour_builtin() {
    let ctx = crate::parse_and_eval_program(
      r#"
a = contour(|uv| len(uv - v2(5)), rect(v2(5), v2(10)), level=3, tolerance=0.01)
b = rect(v2(5), v2(10)) | contour(|uv| uv.x - 4)
"#,
    )
    .unwrap();
    let leaves = |name: &str| {
      let v = ctx.get_global(name).unwrap();
      v.as_path()
        .unwrap()
        .leaves()
        .iter()
        .map(|sp| (sp.closed, sp.segments.len()))
        .collect::<Vec<_>>()
    };
    let a = leaves("a");
    assert_eq!(a.len(), 1);
    assert!(a[0].0 && a[0].1 > 20);
    assert_eq!(leaves("b"), vec![(false, 1)]);
  }
}
