//! Integer lattice hash and cellular (voronoi) noise. The voronoi kernel runs `LANES` queries
//! at once; a single scalar query runs as a block of identical lanes, so the scalar builtins
//! and the plan steps execute the same f32 ops per lane and agree bit for bit.

use std::{
  simd::{prelude::*, StdFloat},
  sync::OnceLock,
};

use crate::{ErrorStack, Value};

pub(crate) const LANES: usize = 4;
const GOLDEN: u32 = 0x9e37_79b9;

/// lowbias32 (C. Wellons, "Prospecting for Hash Functions").
#[inline(always)]
fn mix(mut x: u32) -> u32 {
  x ^= x >> 16;
  x = x.wrapping_mul(0x7feb_352d);
  x ^= x >> 15;
  x = x.wrapping_mul(0x846c_a68b);
  x ^ (x >> 16)
}

/// `-0.0` keys as `+0.0`, and every NaN alike.
#[inline(always)]
pub(crate) fn key_bits(x: f32) -> u32 {
  if x.is_nan() {
    0x7fc0_0000
  } else {
    (x + 0.).to_bits()
  }
}

#[inline(always)]
pub(crate) fn seed_state(seed: u32) -> u32 {
  mix(seed ^ GOLDEN)
}

#[inline(always)]
pub(crate) fn absorb(h: u32, bits: u32) -> u32 {
  mix(h ^ bits)
}

#[inline(always)]
pub(crate) fn chan(h: u32, k: u32) -> u32 {
  if k == 0 {
    h
  } else {
    mix(h ^ k.wrapping_mul(GOLDEN))
  }
}

#[inline(always)]
pub(crate) fn unit(h: u32) -> f32 {
  (h >> 8) as f32 * (1. / 16_777_216.)
}

pub(crate) fn hash(comps: &[f32], seed: u32, k: u32) -> f32 {
  let h = comps
    .iter()
    .fold(seed_state(seed), |h, &c| absorb(h, key_bits(c)));
  unit(chan(h, k))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Metric {
  Euclidean,
  Manhattan,
  Chebyshev,
}

const EUC: u8 = 0;
const MAN: u8 = 1;
const CHEB: u8 = 2;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Vor {
  /// Cells per axis before the lattice repeats; 0 = no repeat.
  pub period: [u32; 3],
  pub seed: u32,
  pub jitter: f32,
  pub metric: Metric,
}

/// Output slots: f1, f2, cell id, edge distance, seed position xyz.
pub(crate) const N_OUT: usize = 7;
pub(crate) const LIVE_F2: u8 = 1 << 1;
pub(crate) const LIVE_EDGE: u8 = 1 << 3;
pub(crate) const LIVE_ALL: u8 = 0x7f;

/// The two `return` modes as slot picks, and the live mask they need.
pub(crate) fn return_slots(mode: &str, dim: usize) -> Option<([usize; 4], u8)> {
  let cell = 1 | 1 << 2 | 1 << 4;
  match mode {
    "distances" => Some(([0, 1, 2, 3], 0xf)),
    "cell" if dim == 3 => Some(([4, 5, 6, 0], cell)),
    "cell" => Some(([4, 5, 2, 0], cell)),
    _ => None,
  }
}

pub(crate) fn vor_params(
  dim: usize,
  period: &Value,
  seed: &Value,
  jitter: &Value,
  metric: &Value,
) -> Result<Vor, ErrorStack> {
  let per = |p: f32| -> Result<u32, ErrorStack> {
    if p >= 0. && p <= (1 << 24) as f32 && p.fract() == 0. {
      Ok(p as u32)
    } else {
      Err(ErrorStack::new(format!(
        "voronoi `period` components must be whole numbers in [0, 2^24]; found {p}"
      )))
    }
  };
  let period = match period {
    Value::Int(i) => [per(*i as f32)?; 3],
    Value::Float(f) => [per(*f)?; 3],
    Value::Vec2(v) if dim == 2 => [per(v.x)?, per(v.y)?, 0],
    Value::Vec3(v) if dim == 3 => [per(v.x)?, per(v.y)?, per(v.z)?],
    v => {
      return Err(ErrorStack::new(format!(
        "voronoi `period` must be a number or a vec{dim}; found {v:?}"
      )))
    }
  };
  let jitter = jitter.as_float().unwrap();
  if jitter.is_nan() {
    return Err(ErrorStack::new("voronoi `jitter` is NaN"));
  }
  let metric = match metric.as_str().unwrap() {
    "euclidean" => Metric::Euclidean,
    "manhattan" => Metric::Manhattan,
    "chebyshev" => Metric::Chebyshev,
    m => {
      return Err(ErrorStack::new(format!(
        "voronoi `metric` must be \"euclidean\", \"manhattan\" or \"chebyshev\"; found {m:?}"
      )))
    }
  };
  Ok(Vor {
    period,
    seed: seed.as_int().unwrap() as u32,
    jitter: jitter.clamp(0., 1.),
    metric,
  })
}

/// Search reach in cells around the query cell. With jitter ≤ 1 every site lies within √D of
/// any point of its own Voronoi cell, which bounds f1/f2 and the bisector that sets the edge
/// distance to sites within `2√D` of the query: 3 cells in 2D, 4 in 3D. Everything past the
/// 3^D core is gated per lane on a lower bound of its distance, so the reach is rarely paid.
const fn reach(d: usize) -> i32 {
  if d == 2 {
    3
  } else {
    4
  }
}

struct Outer {
  k: [usize; 3],
  /// Squared euclidean lower bound on the distance to this cell's site at jitter 1.
  b2: f32,
}

fn outer_cells(d: usize) -> &'static [Outer] {
  static TABLES: [OnceLock<Vec<Outer>>; 2] = [OnceLock::new(), OnceLock::new()];
  TABLES[d - 2].get_or_init(|| {
    let r = reach(d);
    let zs = if d == 3 { -r..=r } else { 0..=0 };
    let mut v = Vec::new();
    for x in -r..=r {
      for y in -r..=r {
        for z in zs.clone() {
          let o = [x, y, z];
          if o.iter().all(|c| c.abs() <= 1) {
            continue;
          }
          let b2 = o
            .iter()
            .map(|c| ((c.abs() - 1).max(0) as f32).powi(2))
            .sum();
          v.push(Outer {
            k: o.map(|c| (c + r) as usize),
            b2,
          });
        }
      }
    }
    v.sort_by(|a, b| a.b2.total_cmp(&b.b2));
    v
  })
}

type F = Simd<f32, LANES>;
type U = Simd<u32, LANES>;

#[inline(always)]
fn mixv(mut x: U) -> U {
  x ^= x >> 16;
  x *= U::splat(0x7feb_352d);
  x ^= x >> 15;
  x *= U::splat(0x846c_a68b);
  x ^ (x >> 16)
}

#[inline(always)]
fn chanv(h: U, k: u32) -> U {
  if k == 0 {
    h
  } else {
    mixv(h ^ U::splat(k.wrapping_mul(GOLDEN)))
  }
}

#[inline(always)]
fn unitv(h: U) -> F {
  // Signed: < 2^24 either way, and wasm has no direct unsigned conversion.
  (h >> 8).cast::<i32>().cast::<f32>() * F::splat(1. / 16_777_216.)
}

#[inline(always)]
fn vmax(a: F, b: F) -> F {
  b.simd_gt(a).select(b, a)
}

#[inline(always)]
fn metric_of<const D: usize, const M: u8>(x: F, y: F, z: F) -> F {
  match (M, D) {
    (EUC, 2) => x * x + y * y,
    (EUC, _) => x * x + y * y + z * z,
    (MAN, 2) => x.abs() + y.abs(),
    (MAN, _) => x.abs() + y.abs() + z.abs(),
    (_, 2) => vmax(x.abs(), y.abs()),
    _ => vmax(vmax(x.abs(), y.abs()), z.abs()),
  }
}

/// A metric-domain distance as a squared euclidean one it can't undercut.
#[inline(always)]
fn as_e2<const D: usize, const M: u8>(t: F) -> F {
  match M {
    EUC => t,
    MAN => t * t,
    _ => F::splat(D as f32) * t * t,
  }
}

/// Lower bounds are compared with slack, so a gated-off cell is one whose computed distance
/// can't come out below the threshold under rounding either: evaluating it anyway (another
/// lane needed it) leaves this lane's result unchanged.
#[inline(always)]
fn under(lb: F, thr: F) -> Mask<i32, LANES> {
  lb.simd_le(thr * F::splat(1.001) + F::splat(1e-3))
}

/// Largest finite-or-infinite lane; NaN lanes (non-finite `pos`) need nothing.
#[inline(always)]
fn lane_max(t: F) -> f32 {
  t.is_nan().select(F::splat(0.), t).reduce_max()
}

/// Per-lane lattice state: hash prefixes per x offset, and per axis the wrapped cell key and
/// the site-distance lower bound for each offset.
struct Grid {
  hx: [U; 9],
  bits: [[U; 9]; 3],
  gap: [[F; 9]; 3],
  /// Offset from the query to a site whose hash channel is 0, so a site sits at
  /// `off + (hash >> 8) * jscale` from the query: `cell + 0.5 + (u - 0.5) * jitter - pos`.
  off: [[F; 9]; 3],
  fr: [F; 3],
  /// Lattice cell per axis, wrapped into the period.
  cell: [Simd<i32, LANES>; 3],
  period: [i32; 3],
  seed: U,
  r: i32,
  hw: f32,
  jscale: F,
}

impl Grid {
  #[inline(always)]
  fn fill(&mut self, a: usize, k: usize) {
    let (o, p) = (k as i32 - self.r, self.period[a]);
    let c = if p > 0 {
      let c = self.cell[a] + Simd::splat(o.rem_euclid(p));
      c.simd_ge(Simd::splat(p)).select(c - Simd::splat(p), c)
    } else {
      self.cell[a] + Simd::splat(o)
    };
    self.bits[a][k] = c.cast::<f32>().to_bits();
    let (of, fr) = (o as f32, self.fr[a]);
    let lo = F::splat(of + (0.5 - self.hw)) - fr;
    self.off[a][k] = lo;
    self.gap[a][k] = match o.signum() {
      1 => lo,
      -1 => fr - F::splat(of + (0.5 + self.hw)),
      _ => F::splat(0.),
    };
    if a == 0 {
      self.hx[k] = mixv(self.seed ^ self.bits[0][k]);
    }
  }

  #[inline(always)]
  fn site<const D: usize>(&self, k: [usize; 3]) -> (U, [F; 3]) {
    let mut h = mixv(self.hx[k[0]] ^ self.bits[1][k[1]]);
    if D == 3 {
      h = mixv(h ^ self.bits[2][k[2]]);
    }
    (h, self.point::<D>(h, k))
  }

  /// The site relative to the query.
  #[inline(always)]
  fn point<const D: usize>(&self, h: U, k: [usize; 3]) -> [F; 3] {
    let mut p = [F::splat(0.); 3];
    for (a, p) in p.iter_mut().enumerate().take(D) {
      let u = (chanv(h, a as u32) >> 8).cast::<i32>().cast::<f32>();
      *p = self.off[a][k[a]] + u * self.jscale;
    }
    p
  }

  #[inline(always)]
  fn lb<const D: usize, const M: u8>(&self, k: [usize; 3]) -> F {
    metric_of::<D, M>(self.gap[0][k[0]], self.gap[1][k[1]], self.gap[2][k[2]])
  }
}

#[inline(always)]
fn dist<const D: usize, const M: u8>(p: &[F; 3]) -> F {
  metric_of::<D, M>(p[0], p[1], p[2])
}

/// One block of lanes. `g` and `core` are scratch carried between blocks only to skip
/// re-zeroing them; every entry read is written first.
#[inline(always)]
fn block<const D: usize, const M: u8>(
  g: &mut Grid,
  core: &mut [[F; 3]; 27],
  pos: &[F; 3],
  live: u8,
  out: &mut [F; N_OUT],
) {
  let r = g.r;
  let w = (2 * r + 1) as usize;
  let zero = F::splat(0.);
  let c0 = r as usize - 1;
  let fl = pos.map(|p| p.floor());
  // A lane with any non-finite coordinate finds no site: NaN on every axis, so no metric can
  // still rank sites by the finite ones.
  let nan = (0..D).fold(Mask::splat(false), |m, a| m | (pos[a] - fl[a]).is_nan());
  for a in 0..D {
    g.fr[a] = nan.select(F::splat(f32::NAN), pos[a] - fl[a]);
    let (c, p) = (fl[a].cast::<i32>(), g.period[a]);
    g.cell[a] = if p > 0 {
      Simd::from_array(c.to_array().map(|c| c.rem_euclid(p)))
    } else {
      c
    };
    for k in c0..c0 + 3 {
      g.fill(a, k);
    }
  }
  let mut outer_ready = false;
  let mut ready = |g: &mut Grid| {
    if !std::mem::replace(&mut outer_ready, true) {
      for a in 0..D {
        for k in (0..w).filter(|k| !(c0..c0 + 3).contains(k)) {
          g.fill(a, k);
        }
      }
    }
  };

  let inf = F::splat(f32::INFINITY);
  let (mut d1, mut d2, mut wh, mut wp) = (inf, inf, U::splat(0), [zero; 3]);
  let n_core = if D == 3 { 27 } else { 9 };
  macro_rules! visit {
    ($hp:expr) => {{
      let (h, p) = $hp;
      let d = dist::<D, M>(&p);
      let (lt1, lt2) = (d.simd_lt(d1), d.simd_lt(d2));
      d2 = lt1.select(d1, lt2.select(d, d2));
      d1 = lt1.select(d, d1);
      wh = lt1.select(h, wh);
      for a in 0..D {
        wp[a] = lt1.select(p[a], wp[a]);
      }
      p
    }};
  }
  let mut i = 0;
  for kx in c0..c0 + 3 {
    for ky in c0..c0 + 3 {
      let hy = mixv(g.hx[kx] ^ g.bits[1][ky]);
      for kz in if D == 3 { c0..c0 + 3 } else { 0..1 } {
        let h = if D == 3 { mixv(hy ^ g.bits[2][kz]) } else { hy };
        let p = visit!((h, g.point::<D>(h, [kx, ky, kz])));
        if live & LIVE_EDGE != 0 {
          core[i] = p;
        }
        i += 1;
      }
    }
  }
  for o in outer_cells(D) {
    let thr = if live & LIVE_F2 != 0 { d2 } else { d1 };
    if o.b2 > lane_max(as_e2::<D, M>(thr)) * 1.001 + 1e-3 {
      break;
    }
    ready(g);
    if under(g.lb::<D, M>(o.k), thr).any() {
      visit!(g.site::<D>(o.k));
    }
  }

  if live & LIVE_EDGE != 0 {
    let fe = dist::<D, EUC>(&wp).sqrt();
    let mut e = inf;
    // Distance to the bisector of the winning site and `p` (NaN where they coincide).
    let edge = |p: &[F; 3], e: &mut F| {
      let (mut mn, mut nn) = (zero, zero);
      for a in 0..D {
        let n = p[a] - wp[a];
        mn += (wp[a] + p[a]) * F::splat(0.5) * n;
        nn += n * n;
      }
      let b = mn / nn.sqrt();
      *e = b.simd_lt(*e).select(b, *e);
    };
    for c in core.iter().take(n_core) {
      edge(c, &mut e);
    }
    for o in outer_cells(D) {
      let t = fe + F::splat(2.) * e;
      let t2 = t * t;
      if o.b2 > lane_max(t2) * 1.001 + 1e-3 {
        break;
      }
      ready(g);
      if under(g.lb::<D, EUC>(o.k), t2).any() {
        edge(&g.site::<D>(o.k).1, &mut e);
      }
    }
    out[3] = nan.select(F::splat(f32::NAN), e);
  }

  let dist = |d: F| nan.select(F::splat(f32::NAN), if M == EUC { d.sqrt() } else { d });
  out[0] = dist(d1);
  out[1] = dist(d2);
  out[2] = unitv(chanv(wh, D as u32));
  for a in 0..3 {
    out[4 + a] = if a < D { pos[a] + wp[a] } else { zero };
  }
}

fn run<const D: usize, const M: u8>(
  v: &Vor,
  pos: &[&[f32]],
  live: u8,
  out: &mut [&mut [f32]; N_OUT],
) {
  let zero = F::splat(0.);
  let mut g = Grid {
    hx: [U::splat(0); 9],
    bits: [[U::splat(0); 9]; 3],
    gap: [[zero; 9]; 3],
    off: [[zero; 9]; 3],
    fr: [zero; 3],
    cell: [Simd::splat(0); 3],
    period: v.period.map(|p| p as i32),
    seed: U::splat(seed_state(v.seed)),
    r: reach(D),
    hw: v.jitter * 0.5,
    jscale: F::splat(v.jitter * (1. / 16_777_216.)),
  };
  let mut core = [[zero; 3]; 27];
  let (mut p, mut o) = ([zero; 3], [zero; N_OUT]);
  let n = out[0].len();
  for base in (0..n).step_by(LANES) {
    let m = LANES.min(n - base);
    for (a, src) in pos.iter().enumerate() {
      let mut lanes = [src[base + m - 1]; LANES];
      lanes[..m].copy_from_slice(&src[base..base + m]);
      p[a] = F::from_array(lanes);
    }
    block::<D, M>(&mut g, &mut core, &p, live, &mut o);
    for (dst, src) in out.iter_mut().zip(&o) {
      dst[base..base + m].copy_from_slice(&src.as_array()[..m]);
    }
  }
}

/// The kernel over whole planes; slots not in `live` are left unspecified. A short tail
/// block repeats its last lane.
pub(crate) fn voronoi_planes(v: &Vor, pos: &[&[f32]], live: u8, out: &mut [&mut [f32]; N_OUT]) {
  match (pos.len(), v.metric) {
    (2, Metric::Euclidean) => run::<2, EUC>(v, pos, live, out),
    (2, Metric::Manhattan) => run::<2, MAN>(v, pos, live, out),
    (2, Metric::Chebyshev) => run::<2, CHEB>(v, pos, live, out),
    (_, Metric::Euclidean) => run::<3, EUC>(v, pos, live, out),
    (_, Metric::Manhattan) => run::<3, MAN>(v, pos, live, out),
    (_, Metric::Chebyshev) => run::<3, CHEB>(v, pos, live, out),
  }
}

/// One position, as a block of identical lanes: the same ops as the plane kernel.
pub(crate) fn voronoi_at(v: &Vor, pos: &[f32], live: u8) -> [f32; N_OUT] {
  let mut o = [0f32; N_OUT];
  let ps: arrayvec::ArrayVec<&[f32], 3> = pos.iter().map(std::slice::from_ref).collect();
  voronoi_planes(v, &ps, live, &mut o.each_mut().map(std::slice::from_mut));
  o
}

#[cfg(test)]
mod tests {
  use super::*;

  fn vor(period: u32, jitter: f32, metric: Metric) -> Vor {
    Vor {
      period: [period; 3],
      seed: 7,
      jitter,
      metric,
    }
  }

  /// Brute force over a wide window: what the gated search must reproduce exactly.
  fn brute(v: &Vor, x: &[f32]) -> [f32; 3] {
    let d = x.len();
    let r = 6i32;
    let fl: Vec<f32> = x.iter().map(|c| c.floor()).collect();
    let fr: Vec<f32> = x.iter().zip(&fl).map(|(c, f)| c - f).collect();
    let mut sites = Vec::new();
    let zs = if d == 3 { -r..=r } else { 0..=0 };
    for i in -r..=r {
      for j in -r..=r {
        for k in zs.clone() {
          let o = [i, j, k];
          let key: Vec<f32> = (0..d)
            .map(|a| {
              let c = fl[a] as i32 + o[a];
              let p = v.period[a] as i32;
              (if p > 0 { c.rem_euclid(p) } else { c }) as f32
            })
            .collect();
          let s: Vec<f32> = (0..d)
            .map(|a| o[a] as f32 + (0.5 + (hash(&key, v.seed, a as u32) - 0.5) * v.jitter) - fr[a])
            .collect();
          sites.push(s);
        }
      }
    }
    let dist = |s: &Vec<f32>| -> f64 {
      let it = s.iter().map(|c| c.abs() as f64);
      match v.metric {
        Metric::Euclidean => it.map(|c| c * c).sum::<f64>().sqrt(),
        Metric::Manhattan => it.sum(),
        Metric::Chebyshev => it.fold(0., f64::max),
      }
    };
    let mut ds: Vec<(f64, usize)> = sites
      .iter()
      .enumerate()
      .map(|(i, s)| (dist(s), i))
      .collect();
    ds.sort_by(|a, b| a.0.total_cmp(&b.0));
    let a = &sites[ds[0].1];
    let e = sites
      .iter()
      .filter(|b| *b != a)
      .map(|b| {
        let (mut mn, mut nn) = (0f64, 0f64);
        for i in 0..d {
          let n = (b[i] - a[i]) as f64;
          mn += (a[i] as f64 + b[i] as f64) * 0.5 * n;
          nn += n * n;
        }
        mn / nn.sqrt()
      })
      .fold(f64::INFINITY, f64::min);
    [ds[0].0 as f32, ds[1].0 as f32, e as f32]
  }

  #[test]
  fn gated_search_matches_brute_force() {
    let mut s = 1u32;
    let mut rnd = || {
      s = mix(s.wrapping_add(GOLDEN));
      unit(s)
    };
    for metric in [Metric::Euclidean, Metric::Manhattan, Metric::Chebyshev] {
      for (period, jitter) in [(0, 1.), (3, 1.), (1, 1.), (0, 0.6), (5, 0.)] {
        let v = vor(period, jitter, metric);
        for dim in [2, 3] {
          let pts: Vec<Vec<f32>> = (0..1500)
            .map(|_| (0..dim).map(|_| rnd() * 40. - 20.).collect())
            .collect();
          for x in &pts {
            let got = voronoi_at(&v, x, LIVE_ALL);
            let want = brute(&v, x);
            for (c, tol) in [(0, 1e-5), (1, 1e-5)] {
              assert!(
                (got[c] - want[c]).abs() <= tol,
                "{metric:?} p={period} j={jitter} {dim}d slot {c} at {x:?}: {} vs {}",
                got[c],
                want[c]
              );
            }
            if metric == Metric::Euclidean {
              assert!(
                (got[3] - want[2]).abs() <= 1e-4,
                "edge {dim}d p={period} j={jitter} at {x:?}: {} vs {}",
                got[3],
                want[2]
              );
            }
          }
          // The lane-batched kernel, with dead slots, is the per-lane kernel bit for bit.
          let planes: Vec<Vec<f32>> = (0..dim)
            .map(|a| pts.iter().map(|p| p[a]).collect())
            .collect();
          let pos: Vec<&[f32]> = planes.iter().map(|p| &p[..]).collect();
          for live in [LIVE_ALL, 1, 1 | 4 | 16, LIVE_EDGE | 1] {
            let mut bufs = vec![vec![0f32; pts.len()]; N_OUT];
            {
              let mut outs = bufs.iter_mut().map(|b| &mut b[..]);
              let mut outs: [&mut [f32]; N_OUT] = std::array::from_fn(|_| outs.next().unwrap());
              voronoi_planes(&v, &pos, live, &mut outs);
            }
            for (i, x) in pts.iter().enumerate() {
              let want = voronoi_at(&v, x, LIVE_ALL);
              for c in 0..N_OUT {
                let slot_live = live & (if c >= 4 { 16 } else { 1 << c }) != 0;
                if slot_live && !(c == 6 && dim == 2) {
                  assert_eq!(
                    want[c].to_bits(),
                    bufs[c][i].to_bits(),
                    "slot {c} live {live}"
                  );
                }
              }
            }
          }
        }
      }
    }
  }

  #[test]
  fn hash_statistics_and_keys() {
    let n = 1024;
    let at = |x: usize, y: usize, k: u32| hash(&[x as f32, y as f32], 0, k) as f64;
    let (mut s, mut s2, mut sx, mut sy, mut sc) = (0f64, 0f64, 0f64, 0f64, 0f64);
    let mut seen = std::collections::HashSet::new();
    for y in 0..n {
      for x in 0..n {
        let v = at(x, y, 0) - 0.5;
        s += v;
        s2 += v * v;
        sx += v * (at(x + 1, y, 0) - 0.5);
        sy += v * (at(x, y + 1, 0) - 0.5);
        sc += v * (at(x, y, 1) - 0.5);
        seen.insert(at(x, y, 0).to_bits());
      }
    }
    let m = (n * n) as f64;
    let var = s2 / m;
    assert!((s / m).abs() < 2e-3, "mean {}", s / m + 0.5);
    assert!((var - 1. / 12.).abs() < 1e-3, "var {var}");
    for (r, what) in [(sx, "x+1"), (sy, "y+1"), (sc, "chan 1")] {
      assert!(
        (r / m / var).abs() < 5e-3,
        "{what} correlation {}",
        r / m / var
      );
    }
    // 2^20 draws from 2^24 values: ~3% collide if every value is reachable.
    assert!(seen.len() as f64 > m * 0.96, "{} distinct", seen.len());

    assert_eq!(hash(&[-0.], 3, 0), hash(&[0.], 3, 0));
    assert_eq!(
      hash(&[f32::NAN], 0, 1),
      hash(&[-f32::from_bits(0x7fa0_0001)], 0, 1)
    );
    assert_ne!(hash(&[1., 2.], 0, 0), hash(&[2., 1.], 0, 0));
    assert_ne!(hash(&[1.], 0, 0), hash(&[1.], 1, 0));
  }

  #[test]
  fn periodic_voronoi_tiles_exactly() {
    for (dim, period, metric) in [
      (2, [4, 4, 0], Metric::Euclidean),
      (2, [3, 5, 0], Metric::Chebyshev),
      (3, [2, 3, 1], Metric::Euclidean),
      (3, [5, 5, 5], Metric::Manhattan),
    ] {
      let v = Vor {
        period,
        seed: 11,
        jitter: 1.,
        metric,
      };
      for i in 0..4096u32 {
        let p: Vec<f32> = (0..dim)
          .map(|a| (mix(i * 3 + a as u32) >> 18) as f32 / 64. * period[a] as f32 / 64.)
          .collect();
        let base = voronoi_at(&v, &p, LIVE_ALL);
        for a in 0..dim {
          let mut q = p.clone();
          q[a] += period[a] as f32;
          let o = voronoi_at(&v, &q, LIVE_ALL);
          for c in 0..4 {
            assert_eq!(
              base[c].to_bits(),
              o[c].to_bits(),
              "{dim}d slot {c} at {p:?} + axis {a}"
            );
          }
          for b in 0..dim {
            let want = base[4 + b] + if a == b { period[a] as f32 } else { 0. };
            assert!(
              (o[4 + b] - want).abs() <= 1e-5,
              "seed {b} at {p:?} + axis {a}"
            );
          }
        }
      }
    }
  }
}
