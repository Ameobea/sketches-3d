use std::ops::Mul;

use mesh::linked_mesh::Vec3;

use crate::Vec2;

pub(crate) const PERLIN_PERM_TABLE: [u8; 256] = [
  246, 24, 167, 112, 231, 134, 42, 88, 182, 251, 121, 236, 125, 149, 31, 68, 62, 210, 113, 12, 85,
  96, 27, 18, 25, 191, 26, 173, 89, 225, 249, 101, 81, 32, 218, 205, 206, 207, 174, 192, 80, 232,
  226, 6, 30, 127, 74, 201, 2, 245, 184, 241, 223, 19, 144, 248, 48, 255, 146, 165, 102, 109, 238,
  235, 75, 53, 237, 76, 47, 214, 180, 129, 148, 70, 39, 254, 16, 138, 197, 29, 41, 150, 0, 122,
  242, 73, 161, 213, 87, 35, 115, 215, 11, 166, 98, 216, 37, 65, 56, 142, 9, 229, 93, 195, 103,
  178, 140, 136, 172, 247, 22, 155, 34, 154, 243, 224, 105, 253, 78, 94, 162, 193, 160, 187, 55, 3,
  49, 233, 86, 114, 5, 227, 36, 183, 118, 159, 230, 200, 61, 46, 38, 143, 7, 217, 83, 119, 84, 28,
  23, 104, 79, 8, 99, 66, 69, 239, 64, 133, 59, 58, 153, 17, 124, 240, 170, 40, 108, 107, 219, 147,
  185, 188, 52, 33, 158, 196, 176, 163, 151, 111, 135, 92, 10, 177, 169, 21, 228, 117, 4, 175, 209,
  198, 20, 120, 1, 43, 220, 106, 54, 186, 244, 44, 63, 130, 131, 199, 67, 110, 71, 123, 189, 234,
  157, 222, 45, 194, 128, 95, 252, 212, 204, 60, 152, 82, 116, 202, 156, 14, 50, 190, 145, 179,
  203, 139, 164, 77, 91, 221, 208, 171, 181, 137, 72, 57, 211, 97, 13, 126, 141, 132, 100, 51, 250,
  168, 90, 15,
];

// Byte-exact port of `noise` 0.4.1's surflet perlin (perlin2/perlin3 + PermutationTable
// hashing + gradient tables), kept f32-native — the reason the old crate was pinned.

#[inline(always)]
fn perm1(x: isize) -> usize {
  PERLIN_PERM_TABLE[(x & 0xff) as usize] as usize
}

/// `grad2(perm(j))` folded into one table: the second hash level and the gradient choice
/// collapse into a pair of indexed loads per corner.
const fn perm_grad2() -> [[f32; 2]; 256] {
  const N: f32 = 0.7071067811865475f64 as f32;
  let mut g = [[0f32; 2]; 256];
  let mut i = 0;
  while i < 256 {
    g[i] = match PERLIN_PERM_TABLE[i] % 8 {
      0 => [1., 0.],
      1 => [-1., 0.],
      2 => [0., 1.],
      3 => [0., -1.],
      4 => [N, N],
      5 => [-N, N],
      6 => [N, -N],
      _ => [-N, -N],
    };
    i += 1;
  }
  g
}

pub(crate) static PERM_GRAD2: [[f32; 2]; 256] = perm_grad2();

#[inline(always)]
pub(crate) fn surflet2_at(j: usize, dx: f32, dy: f32) -> f32 {
  let attn = 1. - (dx * dx + dy * dy);
  let g = PERM_GRAD2[j];
  // Evaluated unconditionally so this lowers to a select: the corner test is
  // data-dependent noise and mispredicts on roughly a third of corners.
  let v = (attn * attn * attn * attn) * (dx * g[0] + dy * g[1]);
  if attn > 0. {
    v
  } else {
    0.
  }
}

const fn perm_grad3() -> [[f32; 4]; 256] {
  const N: f32 = 0.7071067811865475f64 as f32;
  const N2: f32 = 0.5773502691896258f64 as f32;
  let mut g = [[0f32; 4]; 256];
  let mut i = 0;
  while i < 256 {
    let [x, y, z] = match PERLIN_PERM_TABLE[i] % 32 {
      0 | 12 => [N, N, 0.],
      1 | 13 => [-N, N, 0.],
      2 | 14 => [N, -N, 0.],
      3 | 15 => [-N, -N, 0.],
      4 | 16 => [N, 0., N],
      5 | 17 => [-N, 0., N],
      6 | 18 => [N, 0., -N],
      7 | 19 => [-N, 0., -N],
      8 | 20 => [0., N, N],
      9 | 21 => [0., -N, N],
      10 | 22 => [0., N, -N],
      11 | 23 => [0., -N, -N],
      24 => [N2, N2, N2],
      25 => [-N2, N2, N2],
      26 => [N2, -N2, N2],
      27 => [-N2, -N2, N2],
      28 => [N2, N2, -N2],
      29 => [-N2, N2, -N2],
      30 => [N2, -N2, -N2],
      _ => [-N2, -N2, -N2],
    };
    g[i] = [x, y, z, 0.];
    i += 1;
  }
  g
}

pub(crate) static PERM_GRAD3: [[f32; 4]; 256] = perm_grad3();

#[inline(always)]
pub(crate) fn perm2(x: isize, y: isize) -> usize {
  PERLIN_PERM_TABLE[perm1(x) ^ ((y & 0xff) as usize)] as usize
}

#[inline(always)]
pub(crate) fn surflet3_at(j: usize, dx: f32, dy: f32, dz: f32) -> f32 {
  let attn = 1. - (dx * dx + dy * dy + dz * dz);
  let g = PERM_GRAD3[j];
  let v = (attn * attn * attn * attn) * (dx * g[0] + dy * g[1] + dz * g[2]);
  if attn > 0. {
    v
  } else {
    0.
  }
}

/// `surflet2_at` and its gradient in `(dx, dy)`; the value is the same f32 ops.
#[inline(always)]
fn surflet2_grad(j: usize, dx: f32, dy: f32) -> [f32; 3] {
  let attn = 1. - (dx * dx + dy * dy);
  let g = PERM_GRAD2[j];
  let a3 = attn * attn * attn;
  let (a4, dot) = (a3 * attn, dx * g[0] + dy * g[1]);
  let t = a3 * dot * 8.;
  if attn > 0. {
    [a4 * dot, a4 * g[0] - t * dx, a4 * g[1] - t * dy]
  } else {
    [0.; 3]
  }
}

#[inline(always)]
fn surflet3_grad(j: usize, dx: f32, dy: f32, dz: f32) -> [f32; 4] {
  let attn = 1. - (dx * dx + dy * dy + dz * dz);
  let g = PERM_GRAD3[j];
  let a3 = attn * attn * attn;
  let (a4, dot) = (a3 * attn, dx * g[0] + dy * g[1] + dz * g[2]);
  let t = a3 * dot * 8.;
  if attn > 0. {
    [
      a4 * dot,
      a4 * g[0] - t * dx,
      a4 * g[1] - t * dy,
      a4 * g[2] - t * dz,
    ]
  } else {
    [0.; 4]
  }
}

/// `perlin2` (`period == 0`) / `periodic_perlin2` and their gradient, value bit-identical.
pub(crate) fn perlin2_grad(x: f32, y: f32, period: isize) -> [f32; 3] {
  let (fx, fy) = (x.floor(), y.floor());
  let (nx, ny) = (fx as isize, fy as isize);
  let (dx, dy) = (x - fx, y - fy);
  let (fdx, fdy) = (dx - 1., dy - 1.);
  let h = if period > 0 {
    let (x0, y0) = (nx.rem_euclid(period), ny.rem_euclid(period));
    corner_hashes2(x0, y0, wrap_next(x0, period), wrap_next(y0, period))
  } else {
    corner_hashes2(nx, ny, nx.wrapping_add(1), ny.wrapping_add(1))
  };
  let s = [
    surflet2_grad(h[0], dx, dy),
    surflet2_grad(h[1], fdx, dy),
    surflet2_grad(h[2], dx, fdy),
    surflet2_grad(h[3], fdx, fdy),
  ];
  std::array::from_fn(|c| (s[0][c] + s[1][c] + s[2][c] + s[3][c]) * PERLIN2_SCALE)
}

pub(crate) fn perlin3_grad(x: f32, y: f32, z: f32) -> [f32; 4] {
  let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
  let (nx, ny, nz) = (fx as isize, fy as isize, fz as isize);
  let (dx, dy, dz) = (x - fx, y - fy, z - fz);
  let (fdx, fdy, fdz) = (dx - 1., dy - 1., dz - 1.);
  let (p00, p10) = (perm2(nx, ny), perm2(nx.wrapping_add(1), ny));
  let (p01, p11) = (
    perm2(nx, ny.wrapping_add(1)),
    perm2(nx.wrapping_add(1), ny.wrapping_add(1)),
  );
  let (q0, q1) = ((nz & 0xff) as usize, (nz.wrapping_add(1) & 0xff) as usize);
  let s = [
    surflet3_grad(p00 ^ q0, dx, dy, dz),
    surflet3_grad(p10 ^ q0, fdx, dy, dz),
    surflet3_grad(p01 ^ q0, dx, fdy, dz),
    surflet3_grad(p11 ^ q0, fdx, fdy, dz),
    surflet3_grad(p00 ^ q1, dx, dy, fdz),
    surflet3_grad(p10 ^ q1, fdx, dy, fdz),
    surflet3_grad(p01 ^ q1, dx, fdy, fdz),
    surflet3_grad(p11 ^ q1, fdx, fdy, fdz),
  ];
  std::array::from_fn(|c| {
    (s[0][c] + s[1][c] + s[2][c] + s[3][c] + s[4][c] + s[5][c] + s[6][c] + s[7][c]) * PERLIN3_SCALE
  })
}

pub(crate) const PERLIN2_SCALE: f32 = 3.1604938271604937f64 as f32;
pub(crate) const PERLIN3_SCALE: f32 = 3.8898553255531074f64 as f32;

/// The four corner indices into [`PERM_GRAD2`] for the lattice cell at `(nx, ny)`; `wrap`
/// maps a cell index into the tiling period (identity for non-tiling perlin).
#[inline(always)]
pub(crate) fn corner_hashes2(x0: isize, y0: isize, x1: isize, y1: isize) -> [usize; 4] {
  let p0 = perm1(x0);
  let p1 = perm1(x1);
  let (q0, q1) = ((y0 & 0xff) as usize, (y1 & 0xff) as usize);
  [p0 ^ q0, p1 ^ q0, p0 ^ q1, p1 ^ q1]
}

#[inline(always)]
fn perlin2(x: f32, y: f32) -> f32 {
  let (fx, fy) = (x.floor(), y.floor());
  let (nx, ny) = (fx as isize, fy as isize);
  let (dx, dy) = (x - fx, y - fy);
  let (fdx, fdy) = (dx - 1., dy - 1.);

  let [h00, h10, h01, h11] = corner_hashes2(nx, ny, nx.wrapping_add(1), ny.wrapping_add(1));
  let f00 = surflet2_at(h00, dx, dy);
  let f10 = surflet2_at(h10, fdx, dy);
  let f01 = surflet2_at(h01, dx, fdy);
  let f11 = surflet2_at(h11, fdx, fdy);

  (f00 + f10 + f01 + f11) * PERLIN2_SCALE
}

#[inline(always)]
fn perlin3(x: f32, y: f32, z: f32) -> f32 {
  let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
  let (nx, ny, nz) = (fx as isize, fy as isize, fz as isize);
  let (dx, dy, dz) = (x - fx, y - fy, z - fz);
  let (fdx, fdy, fdz) = (dx - 1., dy - 1., dz - 1.);

  let (p00, p10) = (perm2(nx, ny), perm2(nx.wrapping_add(1), ny));
  let (p01, p11) = (
    perm2(nx, ny.wrapping_add(1)),
    perm2(nx.wrapping_add(1), ny.wrapping_add(1)),
  );
  let (q0, q1) = ((nz & 0xff) as usize, (nz.wrapping_add(1) & 0xff) as usize);

  let f000 = surflet3_at(p00 ^ q0, dx, dy, dz);
  let f100 = surflet3_at(p10 ^ q0, fdx, dy, dz);
  let f010 = surflet3_at(p01 ^ q0, dx, fdy, dz);
  let f110 = surflet3_at(p11 ^ q0, fdx, fdy, dz);
  let f001 = surflet3_at(p00 ^ q1, dx, dy, fdz);
  let f101 = surflet3_at(p10 ^ q1, fdx, dy, fdz);
  let f011 = surflet3_at(p01 ^ q1, dx, fdy, fdz);
  let f111 = surflet3_at(p11 ^ q1, fdx, fdy, fdz);

  (f000 + f100 + f010 + f110 + f001 + f101 + f011 + f111) * PERLIN3_SCALE
}

pub(crate) fn seed_offset_3d(seed: u32) -> Vec3 {
  let h1 = seed.wrapping_mul(0x9E3779B1);
  let h2 = seed.wrapping_mul(0x85EBCA77);
  let h3 = seed.wrapping_mul(0xC2B2AE3D);

  Vec3::new(
    ((h1 >> 0) & 0xFFFF) as f32 / 65536. * 256.,
    ((h2 >> 8) & 0xFFFF) as f32 / 65536. * 256.,
    ((h3 >> 16) & 0xFFFF) as f32 / 65536. * 256.,
  )
}

pub(crate) fn seed_offset_2d(seed: u32) -> Vec2 {
  let h1 = seed.wrapping_mul(0x9E3779B1);
  let h2 = seed.wrapping_mul(0x85EBCA77);

  Vec2::new(
    ((h1 >> 0) & 0xFFFF) as f32 / 65536. * 256.,
    ((h2 >> 8) & 0xFFFF) as f32 / 65536. * 256.,
  )
}

#[inline]
pub fn perlin_noise_3d(seed: u32, pos: Vec3) -> f32 {
  let pos = pos + seed_offset_3d(seed);
  perlin3(pos.x, pos.y, pos.z)
}

#[inline]
pub fn perlin_noise_2d(seed: u32, pos: Vec2) -> f32 {
  let pos = pos + seed_offset_2d(seed);
  perlin2(pos.x, pos.y)
}

/// Exact-tiling perlin: corner indices wrap `mod period` before hashing, so the noise
/// repeats every `period` lattice cells. The fractional seed offset survives this — it
/// translates uniformly and cell indices advance by exactly `period` per tile.
#[inline(always)]
pub(crate) fn wrap_next(w: isize, period: isize) -> isize {
  let n = w + 1;
  if n == period {
    0
  } else {
    n
  }
}

#[inline(always)]
fn periodic_perlin2(x: f32, y: f32, period: isize) -> f32 {
  let (fx, fy) = (x.floor(), y.floor());
  let (nx, ny) = (fx as isize, fy as isize);
  let (dx, dy) = (x - fx, y - fy);
  let (fdx, fdy) = (dx - 1., dy - 1.);
  let (x0, y0) = (nx.rem_euclid(period), ny.rem_euclid(period));

  let [h00, h10, h01, h11] = corner_hashes2(x0, y0, wrap_next(x0, period), wrap_next(y0, period));
  let f00 = surflet2_at(h00, dx, dy);
  let f10 = surflet2_at(h10, fdx, dy);
  let f01 = surflet2_at(h01, dx, fdy);
  let f11 = surflet2_at(h11, fdx, fdy);

  (f00 + f10 + f01 + f11) * PERLIN2_SCALE
}

#[inline]
pub fn periodic_perlin_noise_2d(seed: u32, period: isize, pos: Vec2) -> f32 {
  let pos = pos + seed_offset_2d(seed);
  periodic_perlin2(pos.x, pos.y, period)
}

/// Seamlessly tiling fbm: `pos` spans `[0, period)` per tile. Each octave's frequency is
/// snapped so a whole number of lattice cells fits the period — that quantization is what
/// makes the tiling exact (a no-op for integer `period * frequency`).
pub fn fbm_2d_tileable(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  period: f32,
  pos: Vec2,
) -> f32 {
  let mut value = 0.;
  let mut freq = frequency;
  let mut amp = 1.;

  for octave_ix in 0..octaves {
    let cells = (period * freq).round().max(1.);
    value += periodic_perlin_noise_2d(
      seed.wrapping_add(octave_ix as u32),
      cells as isize,
      pos * (cells / period),
    ) * amp;
    freq *= lacunarity;
    amp *= persistence;
  }

  value
}

fn fbm_generic<P: Copy + Mul<f32, Output = P>>(
  perlin_fn: impl Fn(u32, P) -> f32,
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  pos: P,
) -> f32 {
  let mut value = 0.;
  let mut freq = frequency;
  let mut amp = 1.;

  for octave_ix in 0..octaves {
    value += perlin_fn(seed.wrapping_add(octave_ix as u32), pos * freq) * amp;
    freq *= lacunarity;
    amp *= persistence;
  }

  value
}

pub fn fbm_3d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  pos: Vec3,
) -> f32 {
  fbm_generic(
    perlin_noise_3d,
    seed,
    octaves,
    frequency,
    persistence,
    lacunarity,
    pos,
  )
}

pub fn fbm_2d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  pos: Vec2,
) -> f32 {
  fbm_generic(
    perlin_noise_2d,
    seed,
    octaves,
    frequency,
    persistence,
    lacunarity,
    pos,
  )
}

pub fn fbm_1d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  pos: f32,
) -> f32 {
  fbm_generic(
    |seed, pos| perlin_noise_2d(seed, Vec2::new(pos, 0.)),
    seed,
    octaves,
    frequency,
    persistence,
    lacunarity,
    pos,
  )
}

/// `fbm` (tileable or not) and its gradient in `pos`: `[value, d/dx, d/dy]`, the value
/// bit-identical to [`fbm_2d`] / [`fbm_2d_tileable`].
pub fn fbm_grad_2d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  tileable: Option<f32>,
  pos: Vec2,
) -> [f32; 3] {
  let (mut out, mut freq, mut amp) = ([0f32; 3], frequency, 1f32);
  for i in 0..octaves {
    let (scale, period) = match tileable {
      Some(p) => {
        let cells = (p * freq).round().max(1.);
        (cells / p, cells as isize)
      }
      None => (freq, 0),
    };
    let q = pos * scale + seed_offset_2d(seed.wrapping_add(i as u32));
    let [v, gx, gy] = perlin2_grad(q.x, q.y, period);
    out[0] += v * amp;
    out[1] += gx * amp * scale;
    out[2] += gy * amp * scale;
    freq *= lacunarity;
    amp *= persistence;
  }
  out
}

pub fn fbm_grad_3d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  pos: Vec3,
) -> [f32; 4] {
  let (mut out, mut freq, mut amp) = ([0f32; 4], frequency, 1f32);
  for i in 0..octaves {
    let q = pos * freq + seed_offset_3d(seed.wrapping_add(i as u32));
    let g = perlin3_grad(q.x, q.y, q.z);
    out[0] += g[0] * amp;
    for c in 1..4 {
      out[c] += g[c] * amp * freq;
    }
    freq *= lacunarity;
    amp *= persistence;
  }
  out
}

pub(crate) const CURL_EPSILON: f32 = 0.001;

pub fn curl_noise_3d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  pos: Vec3,
) -> Vec3 {
  let fbm = |seed, pos| fbm_3d(seed, octaves, frequency, persistence, lacunarity, pos);

  let eps_x = Vec3::new(CURL_EPSILON, 0., 0.);
  let eps_y = Vec3::new(0., CURL_EPSILON, 0.);
  let eps_z = Vec3::new(0., 0., CURL_EPSILON);

  let (s1, s2) = (seed.wrapping_add(1), seed.wrapping_add(2));
  let f_dy = (fbm(seed, pos + eps_y) - fbm(seed, pos - eps_y)) / (2. * CURL_EPSILON);
  let f_dz = (fbm(seed, pos + eps_z) - fbm(seed, pos - eps_z)) / (2. * CURL_EPSILON);

  let g_dx = (fbm(s1, pos + eps_x) - fbm(s1, pos - eps_x)) / (2. * CURL_EPSILON);
  let g_dz = (fbm(s1, pos + eps_z) - fbm(s1, pos - eps_z)) / (2. * CURL_EPSILON);

  let h_dx = (fbm(s2, pos + eps_x) - fbm(s2, pos - eps_x)) / (2. * CURL_EPSILON);
  let h_dy = (fbm(s2, pos + eps_y) - fbm(s2, pos - eps_y)) / (2. * CURL_EPSILON);

  Vec3::new(h_dy - g_dz, f_dz - h_dx, g_dx - f_dy)
}

pub fn curl_noise_2d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  pos: Vec2,
) -> Vec2 {
  let fbm = |pos| fbm_2d(seed, octaves, frequency, persistence, lacunarity, pos);

  let eps_x = Vec2::new(CURL_EPSILON, 0.);
  let eps_y = Vec2::new(0., CURL_EPSILON);

  let deriv_x = (fbm(pos + eps_x) - fbm(pos - eps_x)) / (2. * CURL_EPSILON);
  let deriv_y = (fbm(pos + eps_y) - fbm(pos - eps_y)) / (2. * CURL_EPSILON);

  Vec2::new(deriv_y, -deriv_x)
}

pub fn ridged_3d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  gain: f32,
  pos: Vec3,
) -> f32 {
  let mut value = 0.;
  let mut freq = frequency;
  let mut amp = 1.;
  let mut weight = 1.;

  for _ in 0..octaves {
    let mut signal = perlin_noise_3d(seed, pos * freq);
    signal = 1. - signal.abs();
    signal *= signal;
    signal *= weight;

    weight = (signal * gain).clamp(0., 1.);

    value += signal * amp;
    freq *= lacunarity;
    amp *= persistence;
  }

  value
}

pub fn ridged_2d(
  seed: u32,
  octaves: usize,
  frequency: f32,
  persistence: f32,
  lacunarity: f32,
  gain: f32,
  pos: Vec2,
) -> f32 {
  let mut value = 0.;
  let mut freq = frequency;
  let mut amp = 1.;
  let mut weight = 1.;

  for _ in 0..octaves {
    let mut signal = perlin_noise_2d(seed, pos * freq);
    signal = 1. - signal.abs();
    signal *= signal;
    signal *= weight;

    weight = (signal * gain).clamp(0., 1.);

    value += signal * amp;
    freq *= lacunarity;
    amp *= persistence;
  }

  value
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Golden values captured from `noise` 0.4.1 before the dep was dropped; the port was
  /// proven bit-identical over a dense grid at that point. These pin it forever.
  #[test]
  fn perlin_port_matches_noise_crate_goldens() {
    for (x, y, bits) in [
      (0.113f32, 300.7f32, 0xbe236298u32),
      (-7.31, 12.9, 0xbf00ad06),
      (251.77, -0.4, 0xbf45146b),
      (33.3, 77.7, 0x3f1b324a),
    ] {
      assert_eq!(perlin2(x, y).to_bits(), bits, "perlin2({x}, {y})");
    }
    for (x, y, z, bits) in [
      (0.05f32, -3.9f32, 251.3f32, 0x3f0c15b7u32),
      (-9.99, 8.1, 0.77, 0x3e259b35),
      (100.5, 200.25, -50.125, 0x3eb40057),
    ] {
      assert_eq!(perlin3(x, y, z).to_bits(), bits, "perlin3({x}, {y}, {z})");
    }
  }

  #[test]
  fn fbm_tileable_arg_dispatch() {
    let ctx = crate::parse_and_eval_program(
      r#"
a = fbm(pos=vec2(0., 0.3), tileable=true)
b = fbm(pos=vec2(1., 0.3), tileable=true)
c = fbm(seed=3, octaves=5, frequency=4., pos=vec2(0.2, 0.), tileable=2.5)
d = fbm(seed=3, octaves=5, frequency=4., pos=vec2(0.2, 2.5), tileable=2.5)
plain = fbm(pos=vec2(0.4, 0.7))
"#,
    )
    .unwrap();
    let getf = |name: &str| {
      ctx
        .globals
        .get(ctx.interned_symbols.intern(name))
        .unwrap()
        .as_float()
        .unwrap()
    };
    assert_eq!(getf("a").to_bits(), getf("b").to_bits());
    assert_eq!(getf("c").to_bits(), getf("d").to_bits());
    assert_eq!(
      getf("plain").to_bits(),
      fbm_2d(0, 4, 1., 0.5, 2., Vec2::new(0.4, 0.7)).to_bits()
    );

    let err = crate::parse_and_eval_program("fbm(pos=vec2(0., 0.), tileable=-1.)").unwrap_err();
    assert!(err.to_string().contains("must be positive"));
  }

  /// `fbm_grad`'s value is `fbm` bit for bit and its gradient matches central differences;
  /// `fbm2`/`fbm3` channel `k` is `fbm(seed + k)`; `grad`/`deriv` of `fbm` (kwargs included) go
  /// through `fbm_grad`.
  #[test]
  fn fbm_grad_and_channels() {
    let (seed, oct, freq, pers, lac) = (7, 4, 2., 0.5, 2.);
    let close = |a: f32, b: f32, what: &str| {
      assert!(
        (a - b).abs() <= 0.02 * (1. + b.abs()),
        "{what}: {a} vs fd {b}"
      );
    };
    let h = 1e-3;
    for tile in [None, Some(2.5), Some(1.)] {
      let f = |p: Vec2| match tile {
        Some(t) => fbm_2d_tileable(seed, oct, freq, pers, lac, t, p),
        None => fbm_2d(seed, oct, freq, pers, lac, p),
      };
      for i in 0..200 {
        let p = Vec2::new(
          (i as f32 * 0.37).sin() * 3.,
          (i as f32 * 0.23).cos() * 2. + 0.1,
        );
        let g = fbm_grad_2d(seed, oct, freq, pers, lac, tile, p);
        assert_eq!(g[0].to_bits(), f(p).to_bits());
        let (dx, dy) = (Vec2::new(h, 0.), Vec2::new(0., h));
        close(g[1], (f(p + dx) - f(p - dx)) / (2. * h), "d/dx");
        close(g[2], (f(p + dy) - f(p - dy)) / (2. * h), "d/dy");
      }
    }
    let f3 = |p: Vec3| fbm_3d(seed, oct, freq, pers, lac, p);
    for i in 0..200 {
      let t = i as f32;
      let p = Vec3::new((t * 0.37).sin() * 3., (t * 0.23).cos() * 2., t * 0.01 - 1.);
      let g = fbm_grad_3d(seed, oct, freq, pers, lac, p);
      assert_eq!(g[0].to_bits(), f3(p).to_bits());
      for c in 0..3 {
        let mut e = Vec3::zeros();
        e[c] = h;
        close(g[c + 1], (f3(p + e) - f3(p - e)) / (2. * h), "3d grad");
      }
    }

    let ctx = crate::parse_and_eval_program(
      r#"
p = v2(0.31, 1.7)
q = v3(0.31, 1.7, -0.4)
g = fbm_grad(pos=p, seed=4, octaves=3, tileable=2.)
gf = grad(|x: vec2| fbm(pos=x, seed=4, octaves=3, tileable=2.))
d3 = deriv(|x: vec3| fbm(x) * 2., v3(0, 1, 0))
d2 = deriv(|x: vec2| fbm(1, 3, 2., 2., 0.5, x * 3.), v2(1, 0))
checks = [
  g.x == fbm(pos=p, seed=4, octaves=3, tileable=2.),
  fbm_grad(q).x == fbm(q),
  fbm2(pos=p, seed=4, frequency=3., tileable=true).y == fbm(pos=p, seed=5, frequency=3., tileable=true),
  fbm3(9, 3, 2., 2., 0.5, q) == v3(fbm(9, 3, 2., 2., 0.5, q), fbm(10, 3, 2., 2., 0.5, q), fbm(11, 3, 2., 2., 0.5, q)),
  gf(p) == g.yz,
  d3(q) == fbm_grad(q).z * 2.,
  d2(p) == fbm_grad(1, 3, 2., 2., 0.5, p * 3.).y * 3.,
]
"#,
    )
    .unwrap();
    let checks = ctx.get_global("checks").unwrap();
    let checks: Vec<crate::Value> = checks
      .as_sequence()
      .unwrap()
      .consume(&ctx)
      .map(|v| v.unwrap())
      .collect();
    for (i, c) in checks.iter().enumerate() {
      assert!(matches!(c, crate::Value::Bool(true)), "check {i}: {c:?}");
    }
    let err = crate::parse_and_eval_program(
      "f = |f: float| fbm(pos=v2(1, 2), frequency=f)\nd = deriv(f, 1.)",
    )
    .unwrap_err();
    assert!(
      err.to_string().contains("only differentiable in `pos`"),
      "{err}"
    );
  }

  #[test]
  fn tileable_fbm_is_exactly_periodic() {
    for period in [1., 2.5] {
      for i in 0..64 {
        let t = i as f32 / 64. * period;
        for (a, b) in [
          (Vec2::new(0., t), Vec2::new(period, t)),
          (Vec2::new(t, 0.), Vec2::new(t, period)),
        ] {
          let va = fbm_2d_tileable(7, 5, 3., 0.5, 2., period, a);
          let vb = fbm_2d_tileable(7, 5, 3., 0.5, 2., period, b);
          assert_eq!(
            va.to_bits(),
            vb.to_bits(),
            "period {period} at {a:?} vs {b:?}"
          );
        }
      }
    }
  }
}
