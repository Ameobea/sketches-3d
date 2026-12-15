//! Whole-buffer noise kernels for the texture paths, where every parameter but `pos` is
//! uniform across the buffer. Restructured octave-major over cache-sized tiles and
//! 4-wide SIMD, but bit-identical to the per-texel kernels in `noise`: same operand
//! order, same rounding, same integer hashing.

use arrayvec::ArrayVec;
use wide::f32x4;

use crate::{
  noise::{
    perlin2_grad, perlin3_grad, perm2, seed_offset_2d, seed_offset_3d, PERLIN2_SCALE,
    PERLIN3_SCALE, PERLIN_PERM_TABLE as PERM, PERM_GRAD2, PERM_GRAD3,
  },
  Vec2, Vec3,
};

pub(crate) const TILE: usize = 4096;
/// Above this the `f32 -> i32` cell index and the float-modulo wrap stop being exact, so
/// the tile falls back to the reference kernel.
const COORD_LIMIT: f64 = 4_194_304.;
const MAX_OCTAVES: usize = 32;

#[derive(Clone, Copy)]
struct Oct2 {
  scale: f32,
  off: Vec2,
  amp: f32,
  /// Lattice period in cells; `0` = non-tiling.
  period: i32,
  period_f: f32,
  inv_period: f32,
  /// Wrapped cell index `& 0xff` as one mask when the period divides 256 or is a multiple of
  /// it (non-tiling acts as period 256); `-1` needs the modulo.
  mask: i32,
}

type Octs<T> = ArrayVec<T, MAX_OCTAVES>;

/// `seed_step` is 1 for fbm (octave `i` hashes with `seed + i`) and 0 for ridged.
fn octaves_2d(
  seed: u32,
  seed_step: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  tileable: Option<f32>,
) -> Octs<Oct2> {
  let (mut freq, mut amp) = (frequency, 1f32);
  (0..octaves)
    .map(|i| {
      let (scale, period) = match tileable {
        Some(period) => {
          let cells = (period * freq).round().max(1.);
          (cells / period, cells as i32)
        }
        None => (freq, 0),
      };
      let mask = match period {
        0 => 0xff,
        p if p & (p - 1) == 0 => (p - 1).min(0xff),
        p if p % 256 == 0 => 0xff,
        _ => -1,
      };
      let o = Oct2 {
        scale,
        off: seed_offset_2d(seed.wrapping_add(seed_step.wrapping_mul(i as u32))),
        amp,
        period,
        period_f: period as f32,
        inv_period: 1. / period as f32,
        mask,
      };
      freq *= lacunarity;
      amp *= persistence;
      o
    })
    .collect()
}

#[derive(Clone, Copy)]
struct Oct3 {
  scale: f32,
  off: Vec3,
  amp: f32,
}

fn octaves_3d(
  seed: u32,
  seed_step: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
) -> Octs<Oct3> {
  let (mut freq, mut amp) = (frequency, 1f32);
  (0..octaves)
    .map(|i| {
      let o = Oct3 {
        scale: freq,
        off: seed_offset_3d(seed.wrapping_add(seed_step.wrapping_mul(i as u32))),
        amp,
      };
      freq *= lacunarity;
      amp *= persistence;
      o
    })
    .collect()
}

#[inline(always)]
fn max_abs(s: &[f32]) -> f32 {
  s.iter().fold(0f32, |a, &v| a.max(v.abs()))
}

/// `cell.rem_euclid(period)` without the integer divide. Exact while `|cell| < 2^23`: `cell /
/// period` is `k + r / period` with integer `r`, and `cell * inv`'s error is under `1 / period`,
/// so `q` can only come out one low, and only at `r == 0` (giving `w == period`).
#[inline(always)]
fn wrap_cells(cell: f32x4, period: f32x4, inv: f32x4) -> f32x4 {
  let w = cell - (cell * inv).floor() * period;
  w.simd_ge(period).select(w - period, w)
}

/// Lattice wrap modes: none (or a period that's a multiple of 256), a period dividing 256, any
/// other period via [`Tab`], or via [`wrap_cells`] when the tile spans too many cells.
const PLAIN: u8 = 0;
const MASK: u8 = 1;
const MOD: u8 = 2;
const TAB: u8 = 3;

const TAB_LEN: usize = 2048;

/// One octave's wrapped hashes over a tile's cell range: `x[k] = PERM[(x0 + k) mod P & 0xff]`,
/// `y[k] = (y0 + k) mod P & 0xff`.
struct Tab {
  x0: i32,
  y0: i32,
  x: [u8; TAB_LEN],
  y: [u8; TAB_LEN],
}

static NO_TAB: Tab = Tab {
  x0: 0,
  y0: 0,
  x: [0; TAB_LEN],
  y: [0; TAB_LEN],
};

/// `b` = the tile's finite `[x_min, x_max, y_min, y_max]`; cells come from the same f32 ops
/// as the lanes', and those are monotone in the coordinate.
fn tab(o: &Oct2, b: [f32; 4], t: &mut Tab) -> bool {
  let cell = |v: f32, off: f32| (v * o.scale + off).floor() as i64;
  let (x0, x1) = (cell(b[0], o.off.x), cell(b[1], o.off.x));
  let (y0, y1) = (cell(b[2], o.off.y), cell(b[3], o.off.y));
  if !(x0 <= x1 && y0 <= y1 && x1 - x0 + 2 <= TAB_LEN as i64 && y1 - y0 + 2 <= TAB_LEN as i64) {
    return false;
  }
  let p = o.period as i64;
  let fill = |c0: i64, c1: i64, out: &mut [u8], f: &dyn Fn(usize) -> u8| {
    let mut w = c0.rem_euclid(p);
    for o in &mut out[..(c1 - c0 + 2) as usize] {
      *o = f(w as usize & 0xff);
      w = if w + 1 == p { 0 } else { w + 1 };
    }
  };
  fill(x0, x1, &mut t.x, &|w| PERM[w]);
  fill(y0, y1, &mut t.y, &|w| w as u8);
  (t.x0, t.y0) = (x0 as i32, y0 as i32);
  true
}

/// Floored coordinates `c` as lattice cells and their successors, wrapped into the period
/// when `MOD`.
#[inline(always)]
fn cells<const W: u8>(o: &Oct2, c: f32x4) -> ([i32; 4], [i32; 4]) {
  if W == MOD {
    let p = f32x4::splat(o.period_f);
    let w = wrap_cells(c, p, f32x4::splat(o.inv_period));
    let w1 = w + f32x4::splat(1.);
    let w1 = w1.simd_ge(p).select(f32x4::splat(0.), w1);
    (
      w.fast_trunc_int().to_array(),
      w1.fast_trunc_int().to_array(),
    )
  } else {
    let n = c.fast_trunc_int().to_array();
    (n, n.map(|n| n + 1))
  }
}

#[inline(always)]
fn surflet4<const GRAD: bool>((gx, gy): (f32x4, f32x4), dx: f32x4, dy: f32x4) -> [f32x4; 3] {
  let z = f32x4::splat(0.);
  let attn = f32x4::splat(1.) - (dx * dx + dy * dy);
  let a3 = (attn * attn) * attn;
  let (a4, dot) = (a3 * attn, dx * gx + dy * gy);
  let m = attn.simd_gt(z);
  if !GRAD {
    return [m.select(a4 * dot, z), z, z];
  }
  let t = (a3 * dot) * f32x4::splat(8.);
  [
    m.select(a4 * dot, z),
    m.select(a4 * gx - t * dx, z),
    m.select(a4 * gy - t * dy, z),
  ]
}

#[inline(always)]
fn gather(j: [usize; 4]) -> (f32x4, f32x4) {
  let g = &PERM_GRAD2;
  let (a, b, c, d) = (g[j[0]], g[j[1]], g[j[2]], g[j[3]]);
  (
    f32x4::from([a[0], b[0], c[0], d[0]]),
    f32x4::from([a[1], b[1], c[1], d[1]]),
  )
}

#[inline(always)]
fn v4(c: &[f32]) -> f32x4 {
  f32x4::from(<[f32; 4]>::try_from(c).unwrap())
}

/// Raw 2D perlin (and gradient in the octave's lattice frame) of 4 lanes.
#[inline(always)]
fn perlin2x4<const W: u8, const GRAD: bool>(o: &Oct2, t: &Tab, px: f32x4, py: f32x4) -> [f32x4; 3] {
  let x = px * f32x4::splat(o.scale) + f32x4::splat(o.off.x);
  let y = py * f32x4::splat(o.scale) + f32x4::splat(o.off.y);
  let (fx, fy) = (x.floor(), y.floor());
  let (dx, dy) = (x - fx, y - fy);
  let one = f32x4::splat(1.);
  let (fdx, fdy) = (dx - one, dy - one);
  let ((nx, nx1), (ny, ny1)) = (cells::<W>(o, fx), cells::<W>(o, fy));
  // `& 0xff` after the mask keeps the table indices provably in bounds.
  let m = if W == MASK { o.mask } else { 0xff };
  let mut j = [[0usize; 4]; 4];
  for l in 0..4 {
    let (p0, p1, q0, q1);
    if W == TAB {
      // Clamped so padding and NaN lanes (whose surflets are all zero) stay in bounds.
      let ix = (nx[l].wrapping_sub(t.x0) as u32 as usize).min(TAB_LEN - 2);
      let iy = (ny[l].wrapping_sub(t.y0) as u32 as usize).min(TAB_LEN - 2);
      (p0, p1) = (t.x[ix] as usize, t.x[ix + 1] as usize);
      (q0, q1) = (t.y[iy] as usize, t.y[iy + 1] as usize);
    } else {
      let (x1, y1) = (nx1[l], ny1[l]);
      p0 = PERM[(nx[l] & m & 0xff) as usize] as usize;
      p1 = PERM[(x1 & m & 0xff) as usize] as usize;
      (q0, q1) = ((ny[l] & m & 0xff) as usize, (y1 & m & 0xff) as usize);
    }
    j[0][l] = p0 ^ q0;
    j[1][l] = p1 ^ q0;
    j[2][l] = p0 ^ q1;
    j[3][l] = p1 ^ q1;
  }
  let s = [
    surflet4::<GRAD>(gather(j[0]), dx, dy),
    surflet4::<GRAD>(gather(j[1]), fdx, dy),
    surflet4::<GRAD>(gather(j[2]), dx, fdy),
    surflet4::<GRAD>(gather(j[3]), fdx, fdy),
  ];
  let k = f32x4::splat(PERLIN2_SCALE);
  std::array::from_fn(|c| (((s[0][c] + s[1][c]) + s[2][c]) + s[3][c]) * k)
}

#[inline(always)]
fn add4(out: &mut [f32], i: usize, v: f32x4) {
  if let Some(o) = out.get_mut(i..i + 4) {
    o.copy_from_slice(&(v4(o) + v).to_array());
  } else {
    for (o, v) in out[i..].iter_mut().zip(v.to_array()) {
      *o += v;
    }
  }
}

#[inline(always)]
fn pad(p: &[f32]) -> f32x4 {
  let mut a = [0f32; 4];
  a[..p.len()].copy_from_slice(p);
  f32x4::from(a)
}

/// Consumes one octave's raw perlin (and lattice-frame gradient) 4 lanes at a time from lane `i`.
trait Sink<const N: usize> {
  fn put(&mut self, i: usize, v: [f32x4; N]);
}

struct Acc<'a> {
  out: &'a mut [f32],
  amp: f32x4,
}

impl<const N: usize> Sink<N> for Acc<'_> {
  #[inline(always)]
  fn put(&mut self, i: usize, v: [f32x4; N]) {
    add4(self.out, i, v[0] * self.amp);
  }
}

/// fbm_grad: the value, then each gradient component scaled into `pos` units.
struct AccGrad<'a, 'b> {
  out: &'a mut [&'b mut [f32]],
  amp: f32x4,
  scale: f32x4,
}

impl<const N: usize> Sink<N> for AccGrad<'_, '_> {
  #[inline(always)]
  fn put(&mut self, i: usize, v: [f32x4; N]) {
    add4(self.out[0], i, v[0] * self.amp);
    for c in 1..N {
      add4(self.out[c], i, (v[c] * self.amp) * self.scale);
    }
  }
}

struct Ridged<'a> {
  out: &'a mut [f32],
  weight: &'a mut [f32],
  amp: f32,
  gain: f32,
}

impl<const N: usize> Sink<N> for Ridged<'_> {
  #[inline(always)]
  fn put(&mut self, i: usize, v: [f32x4; N]) {
    let n = 4.min(self.out.len() - i);
    let (out, w) = (&mut self.out[i..i + n], &mut self.weight[i..i + n]);
    let v = v[0].to_array();
    for l in 0..n {
      let mut s = 1. - v[l].abs();
      s *= s;
      s *= w[l];
      w[l] = (s * self.gain).clamp(0., 1.);
      out[l] += s * self.amp;
    }
  }
}

#[inline(never)]
fn run2<const W: u8, const GRAD: bool, S: Sink<3>>(
  o: &Oct2,
  t: &Tab,
  xs: &[f32],
  ys: &[f32],
  s: &mut S,
) {
  let body = xs.len() & !3;
  let chunks = xs[..body].chunks_exact(4).zip(ys[..body].chunks_exact(4));
  for (k, (x, y)) in chunks.enumerate() {
    s.put(k * 4, perlin2x4::<W, GRAD>(o, t, v4(x), v4(y)));
  }
  if body < xs.len() {
    s.put(
      body,
      perlin2x4::<W, GRAD>(o, t, pad(&xs[body..]), pad(&ys[body..])),
    );
  }
}

#[inline(never)]
fn ref2<S: Sink<3>>(o: &Oct2, xs: &[f32], ys: &[f32], s: &mut S) {
  for (k, (x, y)) in xs.chunks(4).zip(ys.chunks(4)).enumerate() {
    let r: [[f32; 3]; 4] = std::array::from_fn(|l| match (x.get(l), y.get(l)) {
      (Some(x), Some(y)) => {
        let q = Vec2::new(x * o.scale, y * o.scale) + o.off;
        perlin2_grad(q.x, q.y, o.period as isize)
      }
      _ => [0.; 3],
    });
    s.put(k * 4, std::array::from_fn(|c| f32x4::from(r.map(|r| r[c]))));
  }
}

/// A tile's coordinate bounds `[x_min, x_max, y_min, y_max]`, NaN lanes skipped.
fn bounds2(xs: &[f32], ys: &[f32]) -> [f32; 4] {
  let mm = |p: &[f32]| {
    let (mut lo, mut hi) = (f32x4::splat(f32::INFINITY), f32x4::splat(f32::NEG_INFINITY));
    let c = p.chunks_exact(4);
    let rest = pad(c.remainder()).to_array().map(|v| (v, v));
    for v in c.map(v4) {
      lo = v.simd_lt(lo).select(v, lo);
      hi = v.simd_gt(hi).select(v, hi);
    }
    let (lo, hi) = (lo.to_array(), hi.to_array());
    let tail = &rest[..p.len() % 4];
    (lo
      .iter()
      .zip(&hi)
      .map(|(&l, &h)| (l, h))
      .chain(tail.iter().copied()))
    .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), (l, h)| {
      (a.min(l), b.max(h))
    })
  };
  let ((x0, x1), (y0, y1)) = (mm(xs), mm(ys));
  [x0, x1, y0, y1]
}

#[inline(never)]
fn periodic2<const GRAD: bool, S: Sink<3>>(
  o: &Oct2,
  b: [f32; 4],
  xs: &[f32],
  ys: &[f32],
  s: &mut S,
) {
  let mut t = Tab {
    x0: 0,
    y0: 0,
    x: [0; TAB_LEN],
    y: [0; TAB_LEN],
  };
  if tab(o, b, &mut t) {
    run2::<TAB, GRAD, S>(o, &t, xs, ys, s)
  } else {
    run2::<MOD, GRAD, S>(o, &NO_TAB, xs, ys, s)
  }
}

#[inline(always)]
fn octave2<const GRAD: bool, S: Sink<3>>(o: &Oct2, b: [f32; 4], xs: &[f32], ys: &[f32], s: &mut S) {
  let m = b.iter().fold(0f32, |a, v| a.max(v.abs())) as f64;
  if m * o.scale as f64 + 256. >= COORD_LIMIT {
    ref2(o, xs, ys, s)
  } else if o.mask < 0 {
    periodic2::<GRAD, S>(o, b, xs, ys, s)
  } else if o.mask < 0xff {
    run2::<MASK, GRAD, S>(o, &NO_TAB, xs, ys, s)
  } else {
    run2::<PLAIN, GRAD, S>(o, &NO_TAB, xs, ys, s)
  }
}

fn fbm2_tile(octs: &[Oct2], xs: &[f32], ys: &[f32], out: &mut [&mut [f32]]) {
  let m = bounds2(xs, ys);
  for o in out.iter_mut() {
    o.fill(0.);
  }
  for o in octs {
    let (amp, scale) = (f32x4::splat(o.amp), f32x4::splat(o.scale));
    match &mut *out {
      [v] => octave2::<false, _>(o, m, xs, ys, &mut Acc { out: v, amp }),
      out => octave2::<true, _>(o, m, xs, ys, &mut AccGrad { out, amp, scale }),
    }
  }
}

#[inline(always)]
fn tiles(n: usize, mut f: impl FnMut(usize, usize)) {
  let mut base = 0;
  while base < n {
    let len = TILE.min(n - base);
    f(base, base + len);
    base += len;
  }
}

/// `out[0][i] = fbm(...pos = (xs[i], ys[i]))` for the whole buffer; with three outputs, also
/// its gradient as `fbm_grad`.
pub fn fbm_2d_batch(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  tileable: Option<f32>,
  xs: &[f32],
  ys: &[f32],
  out: &mut [&mut [f32]],
) {
  let octs = octaves_2d(
    seed,
    1,
    octaves,
    frequency,
    persistence,
    lacunarity,
    tileable,
  );
  tiles(xs.len(), |lo, hi| {
    let mut o: ArrayVec<&mut [f32], 3> = out.iter_mut().map(|o| &mut o[lo..hi]).collect();
    fbm2_tile(&octs, &xs[lo..hi], &ys[lo..hi], &mut o);
  });
}

#[inline(always)]
fn surflet3_4<const GRAD: bool>(
  g: (f32x4, f32x4, f32x4),
  dx: f32x4,
  dy: f32x4,
  dz: f32x4,
) -> [f32x4; 4] {
  let z = f32x4::splat(0.);
  let attn = f32x4::splat(1.) - (dx * dx + dy * dy + dz * dz);
  let a3 = (attn * attn) * attn;
  let (a4, dot) = (a3 * attn, dx * g.0 + dy * g.1 + dz * g.2);
  let m = attn.simd_gt(z);
  if !GRAD {
    return [m.select(a4 * dot, z), z, z, z];
  }
  let t = (a3 * dot) * f32x4::splat(8.);
  [
    m.select(a4 * dot, z),
    m.select(a4 * g.0 - t * dx, z),
    m.select(a4 * g.1 - t * dy, z),
    m.select(a4 * g.2 - t * dz, z),
  ]
}

#[inline(always)]
fn gather3(j: [usize; 4]) -> (f32x4, f32x4, f32x4) {
  let g = &PERM_GRAD3;
  let (a, b, c, d) = (g[j[0]], g[j[1]], g[j[2]], g[j[3]]);
  (
    f32x4::from([a[0], b[0], c[0], d[0]]),
    f32x4::from([a[1], b[1], c[1], d[1]]),
    f32x4::from([a[2], b[2], c[2], d[2]]),
  )
}

#[inline(always)]
fn perlin3x4<const GRAD: bool>(o: &Oct3, px: f32x4, py: f32x4, pz: f32x4) -> [f32x4; 4] {
  let scale = f32x4::splat(o.scale);
  let x = px * scale + f32x4::splat(o.off.x);
  let y = py * scale + f32x4::splat(o.off.y);
  let z = pz * scale + f32x4::splat(o.off.z);
  let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
  let (dx, dy, dz) = (x - fx, y - fy, z - fz);
  let one = f32x4::splat(1.);
  let (fdx, fdy, fdz) = (dx - one, dy - one, dz - one);
  let nx = fx.fast_trunc_int().to_array();
  let ny = fy.fast_trunc_int().to_array();
  let nz = fz.fast_trunc_int().to_array();

  let mut j = [[0usize; 4]; 8];
  for l in 0..4 {
    let (cx, cy) = (nx[l] as isize, ny[l] as isize);
    let (p00, p10) = (perm2(cx, cy), perm2(cx + 1, cy));
    let (p01, p11) = (perm2(cx, cy + 1), perm2(cx + 1, cy + 1));
    let (q0, q1) = (
      (nz[l] & 0xff) as usize,
      (nz[l].wrapping_add(1) & 0xff) as usize,
    );
    for (k, p) in [
      p00 ^ q0,
      p10 ^ q0,
      p01 ^ q0,
      p11 ^ q0,
      p00 ^ q1,
      p10 ^ q1,
      p01 ^ q1,
      p11 ^ q1,
    ]
    .into_iter()
    .enumerate()
    {
      j[k][l] = p;
    }
  }

  let s = [
    surflet3_4::<GRAD>(gather3(j[0]), dx, dy, dz),
    surflet3_4::<GRAD>(gather3(j[1]), fdx, dy, dz),
    surflet3_4::<GRAD>(gather3(j[2]), dx, fdy, dz),
    surflet3_4::<GRAD>(gather3(j[3]), fdx, fdy, dz),
    surflet3_4::<GRAD>(gather3(j[4]), dx, dy, fdz),
    surflet3_4::<GRAD>(gather3(j[5]), fdx, dy, fdz),
    surflet3_4::<GRAD>(gather3(j[6]), dx, fdy, fdz),
    surflet3_4::<GRAD>(gather3(j[7]), fdx, fdy, fdz),
  ];
  let k = f32x4::splat(PERLIN3_SCALE);
  std::array::from_fn(|c| {
    (s[0][c] + s[1][c] + s[2][c] + s[3][c] + s[4][c] + s[5][c] + s[6][c] + s[7][c]) * k
  })
}

#[inline(never)]
fn run3<const GRAD: bool, S: Sink<4>>(o: &Oct3, [xs, ys, zs]: [&[f32]; 3], s: &mut S) {
  let body = xs.len() & !3;
  let [xc, yc, zc] = [xs, ys, zs].map(|p| p[..body].chunks_exact(4));
  for (k, ((x, y), z)) in xc.zip(yc).zip(zc).enumerate() {
    s.put(k * 4, perlin3x4::<GRAD>(o, v4(x), v4(y), v4(z)));
  }
  if body < xs.len() {
    let [x, y, z] = [xs, ys, zs].map(|p| pad(&p[body..]));
    s.put(body, perlin3x4::<GRAD>(o, x, y, z));
  }
}

#[inline(never)]
fn ref3<S: Sink<4>>(o: &Oct3, [xs, ys, zs]: [&[f32]; 3], s: &mut S) {
  for (k, ((x, y), z)) in xs.chunks(4).zip(ys.chunks(4)).zip(zs.chunks(4)).enumerate() {
    let r: [[f32; 4]; 4] = std::array::from_fn(|l| match (x.get(l), y.get(l), z.get(l)) {
      (Some(x), Some(y), Some(z)) => {
        let q = Vec3::new(x * o.scale, y * o.scale, z * o.scale) + o.off;
        perlin3_grad(q.x, q.y, q.z)
      }
      _ => [0.; 4],
    });
    s.put(k * 4, std::array::from_fn(|c| f32x4::from(r.map(|r| r[c]))));
  }
}

#[inline(always)]
fn octave3<const GRAD: bool, S: Sink<4>>(o: &Oct3, m: f64, pos: [&[f32]; 3], s: &mut S) {
  if m * o.scale as f64 + 256. >= COORD_LIMIT {
    ref3(o, pos, s)
  } else {
    run3::<GRAD, S>(o, pos, s)
  }
}

fn fbm3_tile(octs: &[Oct3], pos: [&[f32]; 3], out: &mut [&mut [f32]]) {
  let m = pos.iter().fold(0f32, |a, p| a.max(max_abs(p))) as f64;
  for o in out.iter_mut() {
    o.fill(0.);
  }
  for o in octs {
    let (amp, scale) = (f32x4::splat(o.amp), f32x4::splat(o.scale));
    match &mut *out {
      [v] => octave3::<false, _>(o, m, pos, &mut Acc { out: v, amp }),
      out => octave3::<true, _>(o, m, pos, &mut AccGrad { out, amp, scale }),
    }
  }
}

/// 3D [`fbm_2d_batch`]: one output for the value, four for value + gradient.
pub fn fbm_3d_batch(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  xs: &[f32],
  ys: &[f32],
  zs: &[f32],
  out: &mut [&mut [f32]],
) {
  let octs = octaves_3d(seed, 1, octaves, frequency, persistence, lacunarity);
  tiles(xs.len(), |lo, hi| {
    let mut o: ArrayVec<&mut [f32], 4> = out.iter_mut().map(|o| &mut o[lo..hi]).collect();
    fbm3_tile(&octs, [&xs[lo..hi], &ys[lo..hi], &zs[lo..hi]], &mut o);
  });
}

/// `ridged_multifractal` over 2 or 3 position planes, as `noise::ridged_2d` / `ridged_3d`;
/// `weight` is scratch as long as `out`.
pub fn ridged_batch(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  gain: f32,
  pos: &[&[f32]],
  out: &mut [f32],
  weight: &mut [f32],
) {
  tiles(out.len(), |lo, hi| {
    let (out, weight) = (&mut out[lo..hi], &mut weight[lo..hi]);
    out.fill(0.);
    weight.fill(1.);
    match *pos {
      [xs, ys] => {
        let (xs, ys) = (&xs[lo..hi], &ys[lo..hi]);
        let m = bounds2(xs, ys);
        for o in octaves_2d(seed, 0, octaves, frequency, persistence, lacunarity, None) {
          let (out, weight, amp) = (&mut *out, &mut *weight, o.amp);
          octave2::<false, _>(
            &o,
            m,
            xs,
            ys,
            &mut Ridged {
              out,
              weight,
              amp,
              gain,
            },
          );
        }
      }
      [xs, ys, zs] => {
        let p = [&xs[lo..hi], &ys[lo..hi], &zs[lo..hi]];
        let m = p.iter().fold(0f32, |a, p| a.max(max_abs(p))) as f64;
        for o in octaves_3d(seed, 0, octaves, frequency, persistence, lacunarity) {
          let (out, weight, amp) = (&mut *out, &mut *weight, o.amp);
          octave3::<false, _>(
            &o,
            m,
            p,
            &mut Ridged {
              out,
              weight,
              amp,
              gain,
            },
          );
        }
      }
      _ => unreachable!(),
    }
  });
}

/// `curl_noise` over 2 or 3 position planes, as `noise::curl_noise_2d` / `curl_noise_3d`:
/// the same central differences of `fbm`, each tap a batched fbm pass. `scratch` planes are
/// as long as the outputs.
pub fn curl_batch(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  pos: &[&[f32]],
  out: &mut [&mut [f32]],
  scratch: [&mut [f32]; 4],
) {
  const EPS: f32 = crate::noise::CURL_EPSILON;
  let [sh, a, b, t] = scratch;
  let octs2: [Octs<Oct2>; 3] = std::array::from_fn(|k| {
    octaves_2d(
      seed.wrapping_add(k as u32),
      1,
      octaves,
      frequency,
      persistence,
      lacunarity,
      None,
    )
  });
  let octs3: [Octs<Oct3>; 3] = std::array::from_fn(|k| {
    octaves_3d(
      seed.wrapping_add(k as u32),
      1,
      octaves,
      frequency,
      persistence,
      lacunarity,
    )
  });
  tiles(out[0].len(), |lo, hi| {
    let p: ArrayVec<&[f32], 3> = pos.iter().map(|p| &p[lo..hi]).collect();
    let (sh, a, b, t) = (
      &mut sh[lo..hi],
      &mut a[lo..hi],
      &mut b[lo..hi],
      &mut t[lo..hi],
    );
    let mut deriv = |k: usize, axis: usize, d: &mut [f32]| {
      for (buf, e) in [(&mut *a, EPS), (&mut *b, -EPS)] {
        for (s, x) in sh.iter_mut().zip(p[axis]) {
          *s = *x + e;
        }
        let mut q = p.clone();
        q[axis] = &*sh;
        if q.len() == 2 {
          fbm2_tile(&octs2[k], q[0], q[1], &mut [buf]);
        } else {
          fbm3_tile(&octs3[k], [q[0], q[1], q[2]], &mut [buf]);
        }
      }
      for ((d, a), b) in d.iter_mut().zip(&*a).zip(&*b) {
        *d = (a - b) / (2. * EPS);
      }
    };
    let mut o: ArrayVec<&mut [f32], 3> = out.iter_mut().map(|o| &mut o[lo..hi]).collect();
    if p.len() == 2 {
      deriv(0, 1, o[0]);
      deriv(0, 0, o[1]);
      for d in o[1].iter_mut() {
        *d = -*d;
      }
    } else {
      for (c, (k0, a0), (k1, a1)) in [
        (0, (2, 1), (1, 2)),
        (1, (0, 2), (2, 0)),
        (2, (1, 0), (0, 1)),
      ] {
        deriv(k0, a0, o[c]);
        deriv(k1, a1, t);
        for (d, t) in o[c].iter_mut().zip(&*t) {
          *d -= t;
        }
      }
    }
  });
}
#[cfg(test)]
mod tests {
  use super::*;
  use crate::noise::{
    curl_noise_2d, curl_noise_3d, fbm_2d, fbm_2d_tileable, fbm_3d, fbm_grad_2d, fbm_grad_3d,
    ridged_2d, ridged_3d,
  };

  /// The batch kernels must be bit-identical to the per-texel ones: the vectorizer picks
  /// between them freely, and every published texture golden depends on the exact bits.
  #[test]
  fn batch_matches_per_texel_kernels() {
    let (w, h) = (67, 131);
    let n = w * h;
    let mut xs = Vec::with_capacity(n);
    let mut ys = Vec::with_capacity(n);
    let mut zs = Vec::with_capacity(n);
    for y in 0..h {
      for x in 0..w {
        xs.push((x as f32 + 0.5) / w as f32 * 8. - 2.);
        ys.push((y as f32 + 0.5) / h as f32 * 8.8);
        zs.push(0.3 + x as f32 * 0.01);
      }
    }
    // The last coordinate exceeds COORD_LIMIT, forcing that tile onto the reference arm; NaN
    // lanes ride the fast arms.
    xs[n - 1] = 1e30;
    (xs[5], ys[77]) = (f32::NAN, f32::NAN);

    for p in [1i32, 3, 5, 12, 24, 100, 1000, 4095] {
      let (pf, inv) = (f32x4::splat(p as f32), f32x4::splat(1. / p as f32));
      for c in (-4_194_560..4_194_560)
        .step_by(997)
        .chain((-3..3).map(|k| k * p * 1021 - 1))
        .chain([-1, 1].map(|s| s * (4_194_000 / p) * p - 1))
      {
        let cs = [c, c + 1, c + 2, c + 3];
        let w = wrap_cells(f32x4::from(cs.map(|c| c as f32)), pf, inv).to_array();
        assert_eq!(
          w,
          cs.map(|c| c.rem_euclid(p) as f32),
          "cells {cs:?} period {p}"
        );
      }
    }

    let mut o: [Vec<f32>; 8] = std::array::from_fn(|_| vec![0f32; n]);
    let eq = |want: f32, got: f32, what: &str| assert_eq!(want.to_bits(), got.to_bits(), "{what}");
    for (seed, oct, freq, pers, lac) in [
      (0u32, 6usize, 1f32, 0.7f32, 2.5f32),
      (7, 5, 3., 0.5, 2.),
      (3, 1, 17., 0.5, 2.),
      (2, 4, 40., 0.5, 2.),
      (1, 0, 1., 0.5, 2.),
    ] {
      // 1, 2.5: table/modulo wraps; 4, 0.125: mask wraps; 64: 256-multiples.
      for tile in [Some(1.), Some(2.5), Some(4.), Some(0.125), Some(64.), None] {
        let [v, gv, gx, gy, ..] = &mut o;
        fbm_2d_batch(seed, oct, freq, pers, lac, tile, &xs, &ys, &mut [v]);
        fbm_2d_batch(
          seed,
          oct,
          freq,
          pers,
          lac,
          tile,
          &xs,
          &ys,
          &mut [gv, gx, gy],
        );
        for i in 0..n {
          let p = Vec2::new(xs[i], ys[i]);
          let want = match tile {
            Some(t) => fbm_2d_tileable(seed, oct, freq, pers, lac, t, p),
            None => fbm_2d(seed, oct, freq, pers, lac, p),
          };
          let what = format!("2d {tile:?} seed={seed} i={i}");
          eq(want, v[i], &what);
          let g = fbm_grad_2d(seed, oct, freq, pers, lac, tile, p);
          eq(want, g[0], &what);
          for (c, got) in [gv[i], gx[i], gy[i]].into_iter().enumerate() {
            eq(g[c], got, &what);
          }
        }
      }

      let [v, gv, gx, gy, gz, ..] = &mut o;
      fbm_3d_batch(seed, oct, freq, pers, lac, &xs, &ys, &zs, &mut [v]);
      fbm_3d_batch(
        seed,
        oct,
        freq,
        pers,
        lac,
        &xs,
        &ys,
        &zs,
        &mut [gv, gx, gy, gz],
      );
      for i in 0..n {
        let p = Vec3::new(xs[i], ys[i], zs[i]);
        let want = fbm_3d(seed, oct, freq, pers, lac, p);
        eq(want, v[i], &format!("3d seed={seed} i={i}"));
        let g = fbm_grad_3d(seed, oct, freq, pers, lac, p);
        for (c, got) in [gv[i], gx[i], gy[i], gz[i]].into_iter().enumerate() {
          eq(g[c], got, &format!("3d grad seed={seed} i={i}"));
        }
      }

      let [r2, r3, w, ..] = &mut o;
      ridged_batch(seed, oct, freq, pers, lac, 1.7, &[&xs, &ys], r2, w);
      ridged_batch(seed, oct, freq, pers, lac, 1.7, &[&xs, &ys, &zs], r3, w);
      for i in 0..n {
        let (p2, p3) = (Vec2::new(xs[i], ys[i]), Vec3::new(xs[i], ys[i], zs[i]));
        eq(
          ridged_2d(seed, oct, freq, pers, lac, 1.7, p2),
          r2[i],
          &format!("ridged2 {i}"),
        );
        eq(
          ridged_3d(seed, oct, freq, pers, lac, 1.7, p3),
          r3[i],
          &format!("ridged3 {i}"),
        );
      }

      let [c0, c1, c2, s0, s1, s2, s3, _] = &mut o;
      curl_batch(
        seed,
        oct,
        freq,
        pers,
        lac,
        &[&xs, &ys],
        &mut [c0, c1],
        [s0, s1, s2, s3],
      );
      for i in 0..n {
        let c = curl_noise_2d(seed, oct, freq, pers, lac, Vec2::new(xs[i], ys[i]));
        eq(c.x, c0[i], &format!("curl2 {i}"));
        eq(c.y, c1[i], &format!("curl2 {i}"));
      }
      curl_batch(
        seed,
        oct,
        freq,
        pers,
        lac,
        &[&xs, &ys, &zs],
        &mut [c0, c1, c2],
        [s0, s1, s2, s3],
      );
      for i in 0..n {
        let c = curl_noise_3d(seed, oct, freq, pers, lac, Vec3::new(xs[i], ys[i], zs[i]));
        for (want, got) in [(c.x, c0[i]), (c.y, c1[i]), (c.z, c2[i])] {
          eq(want, got, &format!("curl3 {i}"));
        }
      }
    }
  }
}
