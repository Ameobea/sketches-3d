//! `embed_path` pre-pass (docs/field-region-split-design.md): trace the thickness closure's guard
//! zero sets, keep the constructs across which the thickness jumps, cut the domain along their
//! curves, and tessellate each region with a closure pinned to the branch it takes, so a jump
//! becomes a wall instead of a band the refiner can't converge on.  Kinks (thickness or `embed`)
//! stay with the rung-1 guards inside each region.  Anything out of scope returns the reason and
//! the caller proceeds unsplit, unchanged.

use std::{cell::RefCell, rc::Rc};

use fxhash::{FxHashMap, FxHashSet};
use mesh::linked_mesh::Vec3;

use crate::{
  contour::{bisect, inside, trace_contours, Contour, Field},
  guards::{extract_guard_sites, has_opaque_calls, specialise, GuardSite, Guards, Pin, SiteKind},
  mesh_ops::{
    rail_sweep::point_in_polygon2d,
    tessellate_polygon::{estimate_embed_frame, EmbedFrame},
    tessellate_regions::{tessellate_regions_two_caps, Creases, RegionSolid, Surf},
  },
  Callable, ErrorStack, EvalCtx, Value, Vec2, EMPTY_KWARGS,
};

const MAX_CURVES: usize = 64;
const MAX_CURVE_PTS: usize = 8000;
const LATTICE_RUNS: usize = 16;
const LATTICE_RUN_PTS: usize = 128;
const TRACE_BUDGET: usize = 400_000;
const MAX_CHECKS: usize = 64;
const JUMP_SAMPLES: usize = 32;
const MAX_REGIONS: usize = 512;

#[cfg(test)]
thread_local! {
  pub(crate) static DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
  pub(crate) static LAST_SKIP: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// `raw` holds each step lattice's argument (see [`Guards::raw`]); `arms` the arm each conditional
/// takes, by `ord`.
fn pins_for(
  sites: &[GuardSite],
  g: &[f32],
  raw: Option<&[f32]>,
  arms: &[(usize, f32)],
  kept: &FxHashSet<usize>,
) -> Option<FxHashMap<usize, Pin>> {
  let mut pins = FxHashMap::default();
  for (k, s) in sites.iter().enumerate() {
    if !kept.contains(&s.ord) {
      continue;
    }
    let pin = match s.kind {
      SiteKind::Abs if g[k] >= 0. => Pin::Arg(0),
      SiteKind::Abs => Pin::NegArg(0),
      SiteKind::Min => Pin::Arg(if g[k] < 0. { 0 } else { 1 }),
      SiteKind::Max => Pin::Arg(if g[k] > 0. { 0 } else { 1 }),
      SiteKind::ClampLo | SiteKind::ClampHi => {
        let (lo, hi) = match s.kind {
          SiteKind::ClampLo => (k, k + 1),
          _ => (k.checked_sub(1)?, k),
        };
        if [lo, hi].map(|i| sites.get(i).map(|s| (s.ord, s.kind)))
          != [
            Some((s.ord, SiteKind::ClampLo)),
            Some((s.ord, SiteKind::ClampHi)),
          ]
        {
          return None;
        }
        Pin::Arg(if g[lo] < 0. {
          0
        } else if g[hi] > 0. {
          1
        } else {
          2
        })
      }
      SiteKind::Cmp(_) | SiteKind::Cond => Pin::Arm(arms.iter().find(|a| a.0 == s.ord)?.1 as usize),
      SiteKind::Floor => Pin::Const(raw?[k].floor()),
      SiteKind::Ceil => Pin::Const(raw?[k].ceil()),
      SiteKind::Round => Pin::Const(raw?[k].round()),
      SiteKind::Fract => Pin::ArgMinus(raw?[k].trunc()),
    };
    pins.insert(s.ord, pin);
  }
  Some(pins)
}

/// A region's border segments, hashed on a grid so a sample can tell whether it is within `reach`
/// of one.
struct Band {
  segs: Vec<[Vec2; 2]>,
  cells: FxHashMap<[i32; 2], Vec<u32>>,
  cell: f32,
  reach: f32,
}

impl Band {
  fn new(loops: &[Vec<Vec2>], reach: f32, cell: f32) -> Self {
    let segs: Vec<[Vec2; 2]> = (loops.iter())
      .flat_map(|l| (0..l.len()).map(move |k| [l[k], l[(k + 1) % l.len()]]))
      .collect();
    let mut cells: FxHashMap<[i32; 2], Vec<u32>> = FxHashMap::default();
    let ix = |v: f32| (v / cell).floor() as i32;
    for (i, [a, b]) in segs.iter().enumerate() {
      let (lo, hi) = (a.inf(b).add_scalar(-reach), a.sup(b).add_scalar(reach));
      for x in ix(lo.x)..=ix(hi.x) {
        for y in ix(lo.y)..=ix(hi.y) {
          cells.entry([x, y]).or_default().push(i as u32);
        }
      }
    }
    Band {
      segs,
      cells,
      cell,
      reach,
    }
  }

  fn near(&self, p: Vec2) -> bool {
    let key = [p.x, p.y].map(|v| (v / self.cell).floor() as i32);
    self.cells.get(&key).is_some_and(|c| {
      c.iter().any(|&i| {
        let [a, b] = self.segs[i as usize];
        seg_dist(p, a, b) <= self.reach
      })
    })
  }
}

/// Whether `t` jumps by more than `tol` somewhere along `c`, a zero set of `g` traced to `tol_dom`.
/// Each side's limit is extrapolated linearly from samples `δ` and `2δ` off the curve, so slopes
/// and kinks cancel to first order.
fn jumps(c: &Contour, g: Field, t: Field, tol_dom: f32, min_delta: f32, tol: f32) -> bool {
  let n = c.pts.len() - 1;
  (0..n).step_by(n.div_ceil(JUMP_SAMPLES)).any(|i| {
    let (a, b) = (c.pts[i], c.pts[i + 1]);
    let (d, len) = (b - a, (b - a).norm().max(1e-30));
    let delta = (0.1 * tol_dom.min(len)).max(min_delta);
    let reach = (2. * (tol_dom + delta)).min(0.5 * len);
    let nrm = Vec2::new(-d.y, d.x) / len;
    let m = (a + b) * 0.5;
    let (lo, hi) = (m - nrm * reach, m + nrm * reach);
    let p = match (g(lo), g(hi)) {
      (Some(gl), Some(gh)) if (gl >= 0.) != (gh >= 0.) => bisect(g, lo, hi, gl).unwrap_or(m),
      _ => m,
    };
    let side = |s: f32| Some(2. * t(p + nrm * (s * delta))? - t(p + nrm * (2. * s * delta))?);
    matches!((side(1.), side(-1.)), (Some(u), Some(v)) if (u - v).abs() > tol)
  })
}

/// Puts the points where `c` (a zero set of guard `k`) crosses another guard's zero set, polished
/// onto both, into the polyline, so a feature curve corners exactly there instead of within
/// tolerance.  An interior vertex within `snap` of a corner moves onto it instead of leaving a
/// sliver segment.
fn insert_corners(
  c: &mut Contour,
  k: usize,
  gv: &dyn Fn(Vec2) -> Option<Rc<Vec<f32>>>,
  snap: f32,
  found: &RefCell<Vec<((usize, usize), Vec2)>>,
) {
  if c.closed {
    c.pts.push(c.pts[0]);
  }
  let n = c.pts.len();
  let mut pts = c.pts.clone();
  let mut extra: Vec<Vec<(f32, Vec2)>> = vec![Vec::new(); n];
  let gk = |p: Vec2| gv(p).map(|v| v[k]);
  for i in 0..n - 1 {
    let (a, b) = (c.pts[i], c.pts[i + 1]);
    let (Some(ga), Some(gb)) = (gv(a), gv(b)) else {
      continue;
    };
    let reach = (b - a).norm();
    for j in (0..ga.len()).filter(|&j| j != k && (ga[j] >= 0.) != (gb[j] >= 0.)) {
      let gj = |p: Vec2| gv(p).map(|v| v[j]);
      // A guard whose zero set runs along this curve flips on rounding noise, not at a crossing.
      let nrm = Vec2::new(a.y - b.y, b.x - a.x) * (snap * 1e-2 / reach);
      let along = |p: Vec2| matches!((gj(p + nrm), gj(p - nrm)), (Some(u), Some(v)) if (u >= 0.) != (v >= 0.));
      if along(a) && along(b) {
        continue;
      }
      let Some(q0) = bisect(&gj, a, b, ga[j]) else {
        continue;
      };
      let pair = (k.min(j), k.max(j));
      let known = (found.borrow().iter())
        .find(|c| c.0 == pair && (c.1 - q0).norm() <= 2. * snap)
        .map(|c| c.1);
      let Some(q) = known.or_else(|| polish(q0, (b - a) / reach, &gk, &gj, 2. * snap)) else {
        continue;
      };
      if known.is_none() {
        found.borrow_mut().push((pair, q));
      }
      let v = if (q - a).norm() <= (q - b).norm() {
        i
      } else {
        i + 1
      };
      if (q - c.pts[v]).norm() < snap && v != 0 && v != n - 1 {
        pts[v] = q;
      } else {
        extra[i].push(((q - a).dot(&(b - a)), q));
      }
    }
  }
  c.pts = pts
    .into_iter()
    .zip(extra)
    .flat_map(|(p, mut x)| {
      x.sort_by(|a, b| a.0.total_cmp(&b.0));
      std::iter::once(p).chain(x.into_iter().map(|x| x.1))
    })
    .collect();
  if c.closed {
    c.pts.pop();
  }
}

/// The crossing of the zero sets of `f` (running along unit `d` near `q`) and `g` (cutting across
/// it): walks `g`'s zero set, found at each offset across `d` by bisecting along it, to where `f`
/// flips.  Sign brackets only, so either may be kinked there or flip without passing through zero.
fn polish(q: Vec2, d: Vec2, f: Field, g: Field, reach: f32) -> Option<Vec2> {
  let n = Vec2::new(-d.y, d.x);
  let on_g = |s: f32| -> Option<Vec2> {
    let (a, b) = (q + n * s - d * (4. * reach), q + n * s + d * (4. * reach));
    let (ga, gb) = (g(a)?, g(b)?);
    ((ga >= 0.) != (gb >= 0.)).then(|| bisect(g, a, b, ga))?
  };
  let side = |s: f32| Some(f(on_g(s)?)? >= 0.);
  // Shrinks until `g`'s zero set is still bracketed along `d` at both ends.
  let (mut lo, mut hi, pos) = (0..4).find_map(|i| {
    let r = reach * 0.5f32.powi(i);
    let (l, h) = (side(-r)?, side(r)?);
    (l != h).then_some((-r, r, l))
  })?;
  for _ in 0..16 {
    let mid = (lo + hi) * 0.5;
    if side(mid)? == pos {
      lo = mid;
    } else {
      hi = mid;
    }
  }
  on_g((lo + hi) * 0.5)
}

fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
  let ab = b - a;
  let t = ((p - a).dot(&ab) / ab.norm_squared().max(1e-30)).clamp(0., 1.);
  (p - (a + ab * t)).norm()
}

fn segs_cross(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
  let orient = |p: Vec2, q: Vec2, r: Vec2| (q - p).perp(&(r - p));
  let (d1, d2) = (orient(c, d, a), orient(c, d, b));
  let (d3, d4) = (orient(a, b, c), orient(a, b, d));
  d1 * d2 <= 0. && d3 * d4 <= 0. && !(d1 == 0. && d2 == 0.)
}

/// No two segments of `loops` cross, within a loop or across loops.
fn is_simple(loops: &[Vec<Vec2>]) -> bool {
  let segs: Vec<(usize, usize, Vec2, Vec2)> = loops
    .iter()
    .enumerate()
    .flat_map(|(li, l)| (0..l.len()).map(move |i| (li, i, l[i], l[(i + 1) % l.len()])))
    .collect();
  segs.iter().enumerate().all(|(x, &(la, i, a, b))| {
    segs[x + 1..].iter().all(|&(lb, j, c, d)| {
      (la == lb && (j == i + 1 || (i == 0 && j == loops[la].len() - 1))) || !segs_cross(a, b, c, d)
    })
  })
}

/// Grid points inside the region `loops` (outer first) at least `margin` from its boundary, or
/// half the deepest point's depth where the region is too narrow for that.
fn interior_samples(loops: &[Vec<Vec2>], margin: f32) -> Vec<Vec2> {
  let (mut lo, mut hi) = (Vec2::repeat(f32::INFINITY), Vec2::repeat(f32::NEG_INFINITY));
  for p in &loops[0] {
    lo = lo.inf(p);
    hi = hi.sup(p);
  }
  for n in [32, 96] {
    let depths: Vec<(Vec2, f32)> = (0..n * n)
      .map(|i| {
        let f = Vec2::new((i % n) as f32 + 0.5, (i / n) as f32 + 0.5) / n as f32;
        lo + (hi - lo).component_mul(&f)
      })
      .filter(|&p| inside(p, loops))
      .map(|p| {
        let d = loops
          .iter()
          .flat_map(|l| (0..l.len()).map(move |k| seg_dist(p, l[k], l[(k + 1) % l.len()])))
          .fold(f32::INFINITY, f32::min);
        (p, d)
      })
      .collect();
    let deepest = depths.iter().map(|d| d.1).fold(0., f32::max);
    if deepest > 0. {
      let m = margin.min(0.5 * deepest);
      return depths
        .into_iter()
        .filter(|d| d.1 >= m)
        .map(|d| d.0)
        .collect();
    }
  }
  Vec::new()
}

fn root(alias: &mut [usize], mut i: usize) -> usize {
  while alias[i] != i {
    alias[i] = alias[alias[i]];
    i = alias[i];
  }
  i
}

/// Makes the drawing of the first `n_curves` chains planar.  Points of different curves within
/// `weld` become one vertex (a crossing polished onto both curves lands a hair apart on each), and
/// every remaining segment crossing gets a vertex on both curves: an endpoint within `snap` of it,
/// else a new point.
fn planarize(
  pts: &mut Vec<Vec2>,
  chains: &mut [(Vec<usize>, bool)],
  n_curves: usize,
  weld: f32,
  snap: f32,
) {
  let mut alias: Vec<usize> = (0..pts.len()).collect();
  let join = |alias: &mut Vec<usize>, a: usize, b: usize| {
    let (a, b) = (root(alias, a), root(alias, b));
    alias[a.max(b)] = a.min(b);
  };
  let cell = |p: Vec2| ((p.x / weld).floor() as i64, (p.y / weld).floor() as i64);
  let mut grid: FxHashMap<(i64, i64), Vec<(usize, usize)>> = FxHashMap::default();
  for (ci, (ids, _)) in chains[..n_curves].iter().enumerate() {
    for &id in ids {
      let (cx, cy) = cell(pts[id]);
      for near in (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (cx + dx, cy + dy))) {
        for &(other, cj) in grid.get(&near).into_iter().flatten() {
          if cj != ci && (pts[other] - pts[id]).norm() <= weld {
            join(&mut alias, id, other);
          }
        }
      }
      grid.entry((cx, cy)).or_default().push((id, ci));
    }
  }

  struct Seg {
    chain: usize,
    ix: usize,
    a: usize,
    b: usize,
    lo: Vec2,
    hi: Vec2,
  }
  let segs: Vec<Seg> = (chains[..n_curves].iter().enumerate())
    .flat_map(|(chain, (ids, closed))| {
      let (n, pts) = (ids.len(), &*pts);
      (0..if *closed { n } else { n - 1 }).map(move |ix| {
        let (a, b) = (ids[ix], ids[(ix + 1) % n]);
        Seg {
          chain,
          ix,
          a,
          b,
          lo: pts[a].inf(&pts[b]) - Vec2::repeat(snap),
          hi: pts[a].sup(&pts[b]) + Vec2::repeat(snap),
        }
      })
    })
    .collect();
  let mut inserts: Vec<Vec<Vec<(f32, usize)>>> = (chains[..n_curves].iter())
    .map(|(ids, _)| vec![Vec::new(); ids.len()])
    .collect();
  for (x, s) in segs.iter().enumerate() {
    for o in &segs[x + 1..] {
      if s.lo.x > o.hi.x || o.lo.x > s.hi.x || s.lo.y > o.hi.y || o.lo.y > s.hi.y {
        continue;
      }
      let ends = [s.a, s.b, o.a, o.b].map(|i| root(&mut alias, i));
      if ends[..2].iter().any(|e| ends[2..].contains(e)) {
        continue;
      }
      let (a, c) = (pts[s.a], pts[o.a]);
      let (d1, d2) = (pts[s.b] - a, pts[o.b] - c);
      let den = d1.perp(&d2);
      if den.abs() <= 1e-9 * d1.norm() * d2.norm() {
        continue;
      }
      let (t, u) = ((c - a).perp(&d2) / den, (c - a).perp(&d1) / den);
      let (et, eu) = (snap / d1.norm(), snap / d2.norm());
      if t < -et || t > 1. + et || u < -eu || u > 1. + eu {
        continue;
      }
      let at = a + d1 * t;
      let near = |p: usize, q: usize| [p, q].into_iter().find(|&i| (pts[i] - at).norm() <= snap);
      match (near(s.a, s.b), near(o.a, o.b)) {
        (Some(p), Some(q)) => join(&mut alias, p, q),
        (Some(p), None) => inserts[o.chain][o.ix].push((u, p)),
        (None, Some(q)) => inserts[s.chain][s.ix].push((t, q)),
        (None, None) => {
          inserts[s.chain][s.ix].push((t, pts.len()));
          inserts[o.chain][o.ix].push((u, pts.len()));
          alias.push(pts.len());
          pts.push(at);
        }
      }
    }
  }
  for (ci, (ids, closed)) in chains.iter_mut().enumerate() {
    let mut out: Vec<usize> = Vec::with_capacity(ids.len());
    for (i, &id) in ids.iter().enumerate() {
      let mut extra = inserts.get_mut(ci).map(|v| std::mem::take(&mut v[i]));
      let extra = extra.get_or_insert_with(Vec::new);
      extra.sort_by(|a, b| a.0.total_cmp(&b.0));
      for id in std::iter::once(id).chain(extra.iter().map(|e| e.1)) {
        let id = root(&mut alias, id);
        if out.last() != Some(&id) {
          out.push(id);
        }
      }
    }
    if *closed && out.len() > 1 && out[0] == out[out.len() - 1] {
      out.pop();
    }
    *ids = out;
  }
}

/// Faces of the planar graph drawn by `chains` (index paths into `pts`, closed ones wrapping), each
/// as its CCW outer loop followed by the CW loops of the components nested directly inside it.
/// Faces outside `domain` are dropped.  `None` when an edge has one face on both sides.
fn faces(
  pts: &[Vec2],
  chains: &[(Vec<usize>, bool)],
  domain: &[Vec<Vec2>],
) -> Option<Vec<Vec<Vec<usize>>>> {
  let mut nbrs: Vec<Vec<usize>> = vec![Vec::new(); pts.len()];
  for (ids, closed) in chains {
    let n = ids.len();
    for i in 0..if *closed { n } else { n - 1 } {
      let (a, b) = (ids[i], ids[(i + 1) % n]);
      nbrs[a].push(b);
      nbrs[b].push(a);
    }
  }
  for (v, ns) in nbrs.iter_mut().enumerate() {
    ns.sort_unstable();
    ns.dedup();
    ns.retain(|&w| w != v);
    let ang = |w: &usize| {
      let d = pts[*w] - pts[v];
      d.y.atan2(d.x)
    };
    ns.sort_by(|a, b| ang(a).total_cmp(&ang(b)));
  }
  let mut comp = vec![usize::MAX; pts.len()];
  for s in 0..pts.len() {
    if comp[s] != usize::MAX {
      continue;
    }
    let mut stack = vec![s];
    comp[s] = s;
    while let Some(v) = stack.pop() {
      for &w in &nbrs[v] {
        if comp[w] == usize::MAX {
          comp[w] = s;
          stack.push(w);
        }
      }
    }
  }
  // Left-hand walk: leave each vertex along the edge clockwise-next from the arrival edge.
  let mut owner: FxHashMap<(usize, usize), usize> = FxHashMap::default();
  let mut cycles: Vec<(Vec<usize>, f32)> = Vec::new();
  for u in 0..pts.len() {
    for &v in &nbrs[u] {
      if owner.contains_key(&(u, v)) {
        continue;
      }
      let (mut cyc, mut area, (mut a, mut b)) = (Vec::new(), 0., (u, v));
      while owner.insert((a, b), cycles.len()).is_none() {
        cyc.push(a);
        area += pts[a].perp(&pts[b]) * 0.5;
        let ns = &nbrs[b];
        let i = ns.iter().position(|&w| w == a)?;
        (a, b) = (b, ns[(i + ns.len() - 1) % ns.len()]);
      }
      cycles.push((cyc, area));
    }
  }
  if owner.iter().any(|(&(a, b), c)| owner[&(b, a)] == *c) {
    return None;
  }
  let poly = |c: &[usize]| -> Vec<Vec2> { c.iter().map(|&i| pts[i]).collect() };
  let outer: Vec<usize> = (0..cycles.len()).filter(|&c| cycles[c].1 > 0.).collect();
  let mut out: Vec<Vec<Vec<usize>>> = outer.iter().map(|&c| vec![cycles[c].0.clone()]).collect();
  for (cyc, area) in &cycles {
    if *area > 0. {
      continue;
    }
    let p = pts[cyc[0]];
    let host = (0..outer.len())
      .filter(|&f| {
        let o = &cycles[outer[f]].0;
        comp[o[0]] != comp[cyc[0]] && point_in_polygon2d(p, &poly(o))
      })
      .min_by(|&f, &g| cycles[outer[f]].1.total_cmp(&cycles[outer[g]].1));
    if let Some(f) = host {
      out[f].push(cyc.clone());
    }
  }
  out.retain(|f| {
    let o = &f[0];
    let (a, b) = (0..o.len())
      .map(|i| (pts[o[i]], pts[o[(i + 1) % o.len()]]))
      .max_by(|x, y| (x.1 - x.0).norm().total_cmp(&(y.1 - y.0).norm()))
      .unwrap();
    let d = b - a;
    inside((a + b) * 0.5 + Vec2::new(-d.y, d.x) * 1e-3, domain)
  });
  Some(out)
}

/// `Err` carries why the split didn't engage.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_region_split(
  ctx: &EvalCtx,
  paths: &[Vec<Vec2>],
  embed_cb: &Rc<Callable>,
  thickness: &Rc<Callable>,
  embed: Surf,
  frame: &dyn Fn(Vec2) -> Result<EmbedFrame, ErrorStack>,
  offset_sign: f32,
  flipped: bool,
  tol: f32,
  cr: &Creases,
  psi_step: Option<f32>,
) -> Result<RegionSolid, &'static str> {
  #[cfg(test)]
  if DISABLED.with(|d| d.get()) {
    return Err("disabled");
  }
  const EVAL: &str = "a guard or the thickness failed to evaluate";
  let Callable::Closure(tc) = &**thickness else {
    return Err("thickness is not a closure");
  };
  let embed_pure = matches!(&**embed_cb, Callable::Closure(c) if !has_opaque_calls(ctx, c));
  if !embed_pure || has_opaque_calls(ctx, tc) {
    return Err("embed or thickness calls a user-defined, effectful or random function");
  }
  let Guards {
    closure,
    sites,
    raw,
    arms,
    arm_ords,
  } = extract_guard_sites(ctx, tc).ok_or("thickness has no switching constructs")?;
  // `abs`/`min`/`max`/`clamp` are continuous in their arguments: kinks, never borders.
  let can_jump: Vec<usize> = (0..sites.len())
    .filter(|&k| {
      matches!(sites[k].kind, SiteKind::Cmp(_) | SiteKind::Cond) || sites[k].kind.is_step()
    })
    .collect();
  if can_jump.is_empty() {
    return Err("the thickness only kinks");
  }
  if (cr.guards)(paths[0][0]).map(|v| v.len()) != Some(cr.n_embed + sites.len()) {
    return Err("more than 16 guards, or guards failed to evaluate");
  }
  let guards = Rc::new(Callable::Closure(closure));
  let raw = raw.map(|c| Rc::new(Callable::Closure(c)));
  let arms = arms.map(|c| Rc::new(Callable::Closure(c)));
  let eval_t = |cb: &Rc<Callable>, pos: Vec3, uv: Vec2| -> Option<f32> {
    ctx
      .invoke_callable(cb, &[Value::Vec3(pos), Value::Vec2(uv)], EMPTY_KWARGS)
      .ok()?
      .as_float()
  };
  let eval_arr = |cb: &Rc<Callable>, uv: Vec2, len: usize| -> Option<Vec<f32>> {
    let pos = embed(uv).ok()?;
    let out = ctx
      .invoke_callable(cb, &[Value::Vec3(pos), Value::Vec2(uv)], EMPTY_KWARGS)
      .ok()?;
    let vals = out
      .as_sequence()?
      .consume(ctx)
      .map(|v| v.ok()?.as_float())
      .collect::<Option<Vec<f32>>>()?;
    (vals.len() == len).then_some(vals)
  };
  type Cache = RefCell<FxHashMap<[u32; 2], Option<Rc<Vec<f32>>>>>;
  let cached = |cache: &Cache, cb: &Rc<Callable>, uv: Vec2| -> Option<Rc<Vec<f32>>> {
    let key = [uv.x.to_bits(), uv.y.to_bits()];
    if let Some(hit) = cache.borrow().get(&key) {
      return hit.clone();
    }
    let v = eval_arr(cb, uv, sites.len()).map(Rc::new);
    cache.borrow_mut().insert(key, v.clone());
    v
  };
  let (gcache, rcache) = (Cache::default(), Cache::default());
  let gvals = |uv: Vec2| cached(&gcache, &guards, uv);
  let rvals = |uv: Vec2| cached(&rcache, raw.as_ref()?, uv);

  let (mut lo, mut hi) = (Vec2::repeat(f32::INFINITY), Vec2::repeat(f32::NEG_INFINITY));
  for p in paths.iter().flatten() {
    lo = lo.inf(p);
    hi = hi.sup(p);
  }
  let diag = (hi - lo).norm();
  // The trace tolerance is in domain units; scale by φ's largest stretch (one-sided differences,
  // so φ kinks are fine).
  let (h, mut stretch) = (diag * 1e-4, 0f32);
  for i in 0..64 {
    let p =
      lo + (hi - lo).component_mul(&Vec2::new((i % 8) as f32 + 0.5, (i / 8) as f32 + 0.5)) / 8.;
    let e0 = embed(p).map_err(|_| EVAL)?;
    for d in [Vec2::new(h, 0.), Vec2::new(0., h)] {
      stretch = stretch.max((embed(p + d).map_err(|_| EVAL)? - e0).norm() / h);
    }
  }
  if !(stretch > 0.) {
    return Err("embed is degenerate");
  }
  let tol_dom = tol / stretch;

  // A lattice finer than the scan's base cells can't be traced and makes a region per cell: count
  // its lines along rows and columns sampled at twice that resolution first.
  if raw.is_some() {
    let steps: Vec<usize> = (0..sites.len())
      .filter(|&k| sites[k].kind.is_step())
      .collect();
    for axis in 0..2 {
      let cap = MAX_CURVES as f32 * (hi - lo)[axis] / (hi - lo).max();
      for r in 0..LATTICE_RUNS {
        let mut prev: Option<Vec<f32>> = None;
        let mut lines = vec![0f32; steps.len()];
        for j in 0..LATTICE_RUN_PTS {
          let mut f = [
            j as f32 / (LATTICE_RUN_PTS - 1) as f32,
            (r as f32 + 0.5) / LATTICE_RUNS as f32,
          ];
          f.rotate_left(axis);
          let Some(v) = rvals(lo + (hi - lo).component_mul(&Vec2::from(f))) else {
            continue;
          };
          let q: Vec<f32> = steps
            .iter()
            .map(|&k| match sites[k].kind {
              SiteKind::Round => v[k].round(),
              _ => v[k].floor(),
            })
            .collect();
          if let Some(p) = &prev {
            for (n, (a, b)) in lines.iter_mut().zip(p.iter().zip(&q)) {
              *n += (a - b).abs();
            }
          }
          prev = Some(q);
        }
        if lines.iter().any(|&n| n > cap) {
          return Err("a step lattice has too many lines");
        }
      }
    }
  }

  // A construct is a border iff the thickness jumps across one of its curves; the wall collapses
  // where it doesn't.
  let bounds = paths.to_vec();
  let t_at = |p: Vec2| eval_t(thickness, embed(p).ok()?, p);
  let mut traced: Vec<(usize, Contour)> = Vec::new();
  let mut kept: FxHashSet<usize> = FxHashSet::default();
  // A lattice traces on a triangle wave of its argument: same zeros as the `sin` guard, but
  // linear between them, so the scan needn't subdivide around every line.
  let field = |k: usize, p: Vec2| {
    if !sites[k].kind.is_step() {
      return gvals(p).map(|v| v[k]);
    }
    let v = rvals(p)?[k]
      - if sites[k].kind == SiteKind::Round {
        0.5
      } else {
        0.
      };
    let n = v.round();
    Some(if n.rem_euclid(2.) == 0. { v - n } else { n - v })
  };
  for &k in &can_jump {
    let f = |p: Vec2| field(k, p);
    for c in trace_contours(&f, &bounds, tol_dom, TRACE_BUDGET)
      .map_err(|_| "tracing a guard failed or ran out of budget")?
    {
      if !kept.contains(&sites[k].ord) && jumps(&c, &f, &t_at, tol_dom, diag * 1e-5, tol) {
        kept.insert(sites[k].ord);
      }
      traced.push((k, c));
    }
  }
  let mut curves: Vec<(usize, Contour)> = traced
    .into_iter()
    .filter(|(k, _)| kept.contains(&sites[*k].ord))
    .collect();
  if curves.is_empty() {
    return Err("found no value jump");
  }
  if curves.len() > MAX_CURVES
    || curves.iter().map(|(_, c)| c.pts.len()).sum::<usize>() > MAX_CURVE_PTS
  {
    return Err("too many feature curves");
  }
  // Two constructs switching on the same curve (a condition used twice, a comparison against a
  // `fract` at its wrap) trace it twice with different vertices: keep one.
  let on_zero_set = |k: usize, c: &Contour, i: usize| {
    let n = c.pts.len();
    let d = c.pts[(i + 1).min(n - 1)] - c.pts[i.saturating_sub(1)];
    let nrm = Vec2::new(-d.y, d.x).normalize() * (diag * 1e-5);
    matches!(
      (field(k, c.pts[i] + nrm), field(k, c.pts[i] - nrm)),
      (Some(a), Some(b)) if (a >= 0.) != (b >= 0.)
    )
  };
  let mut x = 0;
  while x < curves.len() {
    let (kx, cx) = &curves[x];
    let dup = (0..curves.len()).any(|y| {
      let (ky, cy) = &curves[y];
      let n = cx.pts.len();
      y != x
        && (ky, cy.pts.len(), y) < (kx, n, x)
        && cy.closed == cx.closed
        && (0..n).step_by(n.div_ceil(16)).all(|i| {
          let near = |w: &[Vec2]| seg_dist(cx.pts[i], w[0], w[1]) <= 2. * tol_dom;
          cy.pts.windows(2).any(near) && on_zero_set(*ky, cx, i)
        })
    });
    if dup {
      curves.remove(x);
    } else {
      x += 1;
    }
  }
  let crossings = RefCell::default();
  for (k, c) in &mut curves {
    insert_corners(c, *k, &gvals, tol_dom, &crossings);
  }

  // Partition: splice open curve ends into the path loops, then take the faces of the drawing.
  let mut pts: Vec<Vec2> = paths.concat();
  let mut on_edge: Vec<Vec<Vec<(f32, usize)>>> =
    paths.iter().map(|l| vec![Vec::new(); l.len()]).collect();
  let mut chains: Vec<(Vec<usize>, bool)> = Vec::with_capacity(curves.len() + paths.len());
  for (_, c) in &curves {
    let ids: Vec<usize> = (pts.len()..pts.len() + c.pts.len()).collect();
    pts.extend_from_slice(&c.pts);
    if !c.closed {
      for (id, (li, e)) in [ids[0], ids[ids.len() - 1]].into_iter().zip(c.ends) {
        let l = &paths[li];
        let (a, b) = (l[e], l[(e + 1) % l.len()]);
        on_edge[li][e].push(((pts[id] - a).dot(&(b - a)) / (b - a).norm_squared(), id));
      }
    }
    chains.push((ids, c.closed));
  }
  const CRAMPED: &str = "a feature curve ends too close to a path corner or another curve";
  // An end within half a tolerance of a free path vertex moves onto it rather than leave a sliver.
  let (min_gap, snap) = (diag * 1e-3, (diag * 1e-3).min(0.5 * tol_dom));
  let mut alias: FxHashMap<usize, usize> = FxHashMap::default();
  let mut base = 0;
  for (l, edges) in paths.iter().zip(&mut on_edge) {
    let mut ids = Vec::with_capacity(l.len());
    let n = l.len();
    for (e, ends) in edges.iter_mut().enumerate() {
      ends.sort_by(|a, b| a.0.total_cmp(&b.0));
      ids.push(base + e);
      let (v0, v1) = (base + e, base + (e + 1) % n);
      let mut last: Option<usize> = None;
      for (i, &(_, id)) in ends.iter().enumerate() {
        let free = |v: usize| !alias.values().any(|&w| w == v);
        let gap = (pts[id] - pts[last.unwrap_or(v0)]).norm();
        if last.is_none() && gap < snap && free(v0) {
          alias.insert(id, v0);
        } else if i + 1 == ends.len() && (pts[v1] - pts[id]).norm() < snap && free(v1) {
          alias.insert(id, v1);
        } else if let Some(l) = last.filter(|_| gap < snap) {
          alias.insert(id, l);
        } else if gap < min_gap || (i + 1 == ends.len() && (pts[v1] - pts[id]).norm() < min_gap) {
          return Err(CRAMPED);
        } else {
          ids.push(id);
          last = Some(id);
        }
      }
    }
    base += n;
    chains.push((ids, true));
  }
  for (ids, _) in &mut chains[..curves.len()] {
    for id in ids.iter_mut() {
      *id = alias.get(id).copied().unwrap_or(*id);
    }
  }
  planarize(&mut pts, &mut chains, curves.len(), diag * 1e-5, snap);
  if chains.iter().any(|(ids, _)| ids.len() < 2) {
    return Err(CRAMPED);
  }
  const CROSS: &str = "feature curves touch without crossing";
  let regions =
    faces(&pts, &chains, paths).ok_or("a feature curve doesn't separate two regions")?;
  if regions.len() > MAX_REGIONS {
    return Err("too many regions");
  }

  // Clears the chord-vs-curve sliver, where the polygon and the true sign region disagree.
  let margin = (1.5 * tol_dom).max(diag * 1e-3);
  let pins_at = |p: Vec2| {
    let taken = match &arms {
      Some(cb) => eval_arr(cb, p, arm_ords.len())?,
      None => Vec::new(),
    };
    let taken: Vec<(usize, f32)> = arm_ords.iter().copied().zip(taken).collect();
    pins_for(
      &sites,
      &gvals(p)?,
      rvals(p).as_deref().map(|v| &v[..]),
      &taken,
      &kept,
    )
  };
  let reach = margin.max(2. * psi_step.unwrap_or(0.));
  let mut bands: Vec<Band> = Vec::with_capacity(regions.len());
  let mut specs: Vec<Rc<Callable>> = Vec::with_capacity(regions.len());
  // Per region, the guards rung 1 must ignore: pinned ones (constant inside, except in the chord
  // slivers along the border) and ones whose statement no longer reaches the result.
  let mut quiet: Vec<Vec<bool>> = Vec::with_capacity(regions.len());
  let mut sign = 0;
  for region in &regions {
    let loops: Vec<Vec<Vec2>> = region
      .iter()
      .map(|l| l.iter().map(|&i| pts[i]).collect())
      .collect();
    if !is_simple(&loops) {
      return Err(CROSS);
    }
    let samples = interior_samples(&loops, margin);
    let pins = pins_at(*samples.first().ok_or("a region is too thin to sample")?)
      .ok_or("a jump construct can't be pinned (an `if` without `else`?)")?;
    bands.push(Band::new(&loops, reach, (2. * reach).max(diag / 256.)));
    let (spec, live) = specialise(ctx, tc, &pins).ok_or("pinning the thickness failed")?;
    let spec = Rc::new(Callable::Closure(spec));
    quiet.push(
      std::iter::repeat_n(false, cr.n_embed)
        .chain(sites.iter().map(|s| kept.contains(&s.ord) || !live[s.stmt]))
        .collect(),
    );
    let step = (samples.len() / MAX_CHECKS).max(1);
    for &p in samples.iter().step_by(step) {
      if pins_at(p).ok_or(EVAL)? != pins {
        return Err("an untraced piece of a feature curve lies inside a region");
      }
      let pos = embed(p).map_err(|_| EVAL)?;
      let (want, got) = (
        eval_t(thickness, pos, p).ok_or(EVAL)?,
        eval_t(&spec, pos, p).ok_or(EVAL)?,
      );
      if (want - got).abs() > 1e-5 * (1. + want.abs()) {
        return Err("the pinned thickness disagrees with the original");
      }
      sign |= if want > 0. { 1 } else { 2 };
    }
    specs.push(spec);
  }

  if sign == 3 {
    return Err("the thickness is positive in some regions and zero or negative in others");
  }

  // The pinned thickness is only needed near a border, where a sample can sit across it (the
  // chord-vs-curve sliver, a border vertex, a difference stencil).  Away from one the closure runs
  // as written, so a piece of a feature curve the trace missed still shows up.  A pinned branch
  // probed a hair outside its validity may NaN or error; the unpinned value is right there too.
  let offsets: Vec<Box<dyn Fn(Vec2) -> Result<Vec3, ErrorStack> + '_>> = (specs.iter().zip(&bands))
    .map(|(spec, band)| {
      Box::new(move |uv: Vec2| -> Result<Vec3, ErrorStack> {
        let f = frame(uv)?;
        let pinned = if band.near(uv) {
          eval_t(spec, f.pos, uv).filter(|t| t.is_finite())
        } else {
          None
        };
        let t = match pinned {
          Some(t) => t,
          None => eval_t(thickness, f.pos, uv)
            .ok_or_else(|| ErrorStack::new("embed_path region split: thickness failed"))?,
        };
        Ok(f.pos + f.normal * (offset_sign * t))
      }) as Box<dyn Fn(Vec2) -> Result<Vec3, ErrorStack>>
    })
    .collect();
  let offset_refs: Vec<Surf> = offsets.iter().map(|b| &**b as Surf).collect();
  let mut solid = tessellate_regions_two_caps(
    &pts,
    &regions,
    &chains,
    flipped,
    tol,
    embed,
    &offset_refs,
    cr,
    &quiet,
  )
  .map_err(|_| "region tessellation failed")?
  .ok_or("region boundaries didn't conform")?;
  fill_psi(&mut solid, psi_step, &offset_refs);
  Ok(solid)
}

/// Frames of each region's own offset surface at its smooth offset-cap vertices: the authored
/// normals and tangents there.  Central differences are sound across a border because a region's
/// surface extends smoothly past it.
fn fill_psi(solid: &mut RegionSolid, step: Option<f32>, offsets: &[Surf]) {
  let Some(h) = step else { return };
  for (&vk, cap) in &solid.caps {
    let Some(off) = cap.region.filter(|_| cap.crease == 0).map(|r| offsets[r]) else {
      continue;
    };
    if let Ok(f) = estimate_embed_frame(cap.uv, h, &|uv| off(uv)) {
      solid.psi.insert(vk, f);
    }
  }
}

/// The solid with no feature curves: one region per face of the path.  `Ok(None)` when the path's
/// loops don't partition cleanly (touching loops).
pub(crate) fn unsplit(
  paths: &[Vec<Vec2>],
  flipped: bool,
  tol: f32,
  embed: Surf,
  offset: Surf,
  cr: &Creases,
  psi_step: Option<f32>,
) -> Result<Option<RegionSolid>, ErrorStack> {
  let pts = paths.concat();
  let mut base = 0;
  let chains: Vec<(Vec<usize>, bool)> = (paths.iter())
    .map(|l| {
      base += l.len();
      ((base - l.len()..base).collect(), true)
    })
    .collect();
  let Some(regions) = faces(&pts, &chains, paths) else {
    return Ok(None);
  };
  let offsets = vec![offset; regions.len()];
  let quiet = vec![Vec::new(); regions.len()];
  let solid = tessellate_regions_two_caps(
    &pts, &regions, &chains, flipped, tol, embed, &offsets, cr, &quiet,
  )?;
  Ok(solid.map(|mut solid| {
    fill_psi(&mut solid, psi_step, &offsets);
    solid
  }))
}
