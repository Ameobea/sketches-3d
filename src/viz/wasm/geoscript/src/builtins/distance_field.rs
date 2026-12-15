//! `distance_field`: distance to a mask's marching-squares contour. Contour vertices sit on row or
//! column lines, so the distance to them is separable (1D nearest crossing, then a
//! Felzenszwalb–Huttenlocher envelope across lines); the winning vertex's segments refine it.

use std::mem::MaybeUninit;
use std::rc::Rc;

use fxhash::FxHashMap;

use super::texture::channel_plane;
use crate::par::{par_chunks_mut, par_rows_into, TEXEL_GRAIN};
use crate::{ArgRef, ErrorStack, Sym, TexStorage, TextureHandle, TextureWrap, Value};

const NONE: i16 = i16::MIN;
const WALK: usize = 2;
const FAR_EPS: f32 = 0.03;

#[inline(always)]
fn crossing(a: f32, b: f32, th: f32) -> f32 {
  let t = (a - th) / (a - b);
  if t.is_nan() {
    0.5
  } else {
    t
  }
}

/// `out[i]` = signed offset from `i` to the nearest threshold crossing along the line, inf if none.
fn nearest_crossings(v: &[f32], th: f32, wrap: bool, out: &mut [f32], cs: &mut Vec<f64>) {
  let n = v.len();
  cs.clear();
  for i in 0..if wrap { n } else { n - 1 } {
    let j = (i + 1) % n;
    if (v[i] > th) != (v[j] > th) {
      cs.push(i as f64 + crossing(v[i], v[j], th) as f64);
    }
  }
  let (Some(&first), Some(&last)) = (cs.first(), cs.last()) else {
    return out.fill(f32::INFINITY);
  };
  if wrap {
    cs.insert(0, last - n as f64);
    cs.push(first + n as f64);
  }
  let mut k = 0;
  for (i, o) in out.iter_mut().enumerate() {
    let x = i as f64;
    while k + 1 < cs.len() && cs[k + 1] <= x {
      k += 1;
    }
    let near = match cs.get(k + 1) {
      Some(&c) if c - x < (x - cs[k]).abs() => c,
      _ => cs[k],
    };
    *o = (near - x) as f32;
  }
}

/// Lower envelope of the parabolas `(i - q)² + (scale · g[q])²` over sites `q` (periodic when
/// `wrap`); `out[i]` = winning `q - i`, unwrapped, or `NONE` if the line has no finite site.
fn envelope(g: &[f32], scale: f64, wrap: bool, out: &mut [i16], env: &mut Vec<(i32, f64, f64)>) {
  let n = g.len() as i32;
  // The nearest periodic copy of any site lies within n/2 of the query.
  let (lo, hi) = if wrap {
    (-n / 2 - 1, n + n / 2 + 1)
  } else {
    (0, n)
  };
  env.clear();
  for q in lo..hi {
    let d = g[q.rem_euclid(n) as usize] as f64 * scale;
    if !d.is_finite() {
      continue;
    }
    let (qf, fq) = (q as f64, d * d);
    let mut s = f64::NEG_INFINITY;
    while let Some(&(p, fp, zp)) = env.last() {
      let pf = p as f64;
      s = ((fq + qf * qf) - (fp + pf * pf)) / (2. * (qf - pf));
      if s > zp {
        break;
      }
      env.pop();
      s = f64::NEG_INFINITY;
    }
    env.push((q, fq, s));
  }
  if env.is_empty() {
    return out.fill(NONE);
  }
  let mut k = 0;
  for (i, o) in out.iter_mut().enumerate() {
    while k + 1 < env.len() && env[k + 1].2 < i as f64 {
      k += 1;
    }
    *o = (env[k].0 - i as i32) as i16;
  }
}

#[inline(always)]
fn wrap_ix(i: i64, n: i64) -> usize {
  (if (0..n).contains(&i) {
    i
  } else {
    i.rem_euclid(n)
  }) as usize
}

/// `len` items handed to `f` in `chunk`-sized pieces, each defaulted on the thread that fills
/// it, so no serial memset of the whole buffer precedes the parallel pass.
fn par_build<T: Copy + Send + Default>(
  len: usize,
  chunk: usize,
  f: impl Fn(usize, &mut [T]) + Sync,
) -> Result<Vec<T>, ErrorStack> {
  let mut out = crate::tex_mem::try_reserve::<T>(len)?;
  par_chunks_mut(&mut out.spare_capacity_mut()[..len], chunk, |c, part| {
    part.fill(MaybeUninit::new(T::default()));
    f(c, unsafe {
      &mut *(part as *mut [MaybeUninit<T>] as *mut [T])
    })
  });
  unsafe { out.set_len(len) };
  Ok(out)
}

fn map_lines<T: Copy + Send + Default, S: Default>(
  n: usize,
  count: usize,
  f: impl Fn(usize, &mut [T], &mut S) + Sync,
) -> Result<Vec<T>, ErrorStack> {
  let band = TEXEL_GRAIN.div_ceil(n);
  par_build(n * count, band * n, |c, chunk| {
    let mut scratch = S::default();
    for (i, line) in chunk.chunks_mut(n).enumerate() {
      f(c * band + i, line, &mut scratch);
    }
  })
}

/// `src` is `h` rows of `w`; returns `w` rows of `h`.
fn transpose<T: Copy + Send + Sync + Default>(
  src: &[T],
  w: usize,
  h: usize,
) -> Result<Vec<T>, ErrorStack> {
  const B: usize = 32;
  par_build(w * h, B * h, |c, out| {
    let (x0, bw) = (c * B, out.len() / h);
    for y in 0..h {
      for (i, &v) in src[y * w + x0..][..bw].iter().enumerate() {
        out[i * h + y] = v;
      }
    }
  })
}

/// Cell corners are indexed [(0,0), (1,0), (0,1), (1,1)]; its edges in ring order (bottom, right,
/// top, left) as corner pairs (low corner first, the direction crossings are measured in), with the
/// step to the cell across each edge.
const EDGES: [(usize, usize); 4] = [(0, 1), (1, 3), (2, 3), (0, 2)];
const STEP: [(i64, i64); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];

const fn pack(pairs: &[(usize, usize)]) -> u16 {
  let (mut code, mut i) = (0o4444u16, 0);
  while i < pairs.len() {
    let (a, b) = pairs[i];
    code = code & !(7 << (3 * a) | 7 << (3 * b)) | (b as u16) << (3 * a) | (a as u16) << (3 * b);
    i += 1;
  }
  code
}

/// Links by corner-inside bitmask; the two saddle cases hold the pairing for a center on the
/// opposite side from corner 0, `SADDLE_SAME` the other one.
const LINKS: [u16; 16] = {
  let mut lut = [0o4444u16; 16];
  let mut case = 0;
  while case < 16 {
    let (mut on, mut n, mut k) = ([0usize; 4], 0, 0);
    while k < 4 {
      let (i, j) = EDGES[k];
      if (case >> i & 1) != (case >> j & 1) {
        on[n] = k;
        n += 1;
      }
      k += 1;
    }
    lut[case] = match n {
      2 => pack(&[(on[0], on[1])]),
      4 => pack(&[(3, 0), (1, 2)]),
      _ => 0o4444,
    };
    case += 1;
  }
  lut
};
const SADDLE_SAME: u16 = pack(&[(0, 1), (2, 3)]);

/// Marching-squares links of one cell: for each edge, the edge its contour crossing joins (3 bits
/// each, 4 = none). In a saddle the center's side decides which diagonal pair of corners the
/// contour cuts off.
#[inline(always)]
fn cell_links(c: [f32; 4], th: f32) -> u16 {
  let case = (0..4).fold(0, |m, i| m | ((c[i] > th) as usize) << i);
  if (case == 6 || case == 9) && ((c[0] + c[1] + c[2] + c[3]) * 0.25 > th) == (case == 9) {
    SADDLE_SAME
  } else {
    LINKS[case]
  }
}

#[inline(always)]
fn link(code: u16, k: usize) -> usize {
  (code >> (3 * k) & 7) as usize
}

/// Cell-local position of the crossing on edge `k`.
#[inline(always)]
fn edge_point(c: &[f32; 4], k: usize, th: f32) -> (f32, f32) {
  const POS: [(f32, f32); 4] = [(0., 0.), (1., 0.), (0., 1.), (1., 1.)];
  let ((i, j), t) = (EDGES[k], crossing(c[EDGES[k].0], c[EDGES[k].1], th));
  (
    POS[i].0 + (POS[j].0 - POS[i].0) * t,
    POS[i].1 + (POS[j].1 - POS[i].1) * t,
  )
}

/// Squared distance from the origin to segment `a`–`b`.
#[inline(always)]
fn seg_d2(a: (f32, f32), b: (f32, f32)) -> f32 {
  let (dx, dy) = (b.0 - a.0, b.1 - a.1);
  let l2 = dx * dx + dy * dy;
  let t = if l2 > 0. {
    (-(a.0 * dx + a.1 * dy) / l2).clamp(0., 1.)
  } else {
    0.
  };
  let (px, py) = (a.0 + dx * t, a.1 + dy * t);
  px * px + py * py
}

pub(crate) fn distance_field_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let tex = arg_refs[0].resolve(args, kwargs).as_texture().unwrap();
  let th = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
  let signed = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
  let channel = arg_refs[3].resolve(args, kwargs).as_int().unwrap();
  let src = channel_plane(tex, channel, "distance_field")?;
  let src: &[f32] = &src;
  let (w, h) = (tex.width, tex.height);
  let wrap = tex.wrap == TextureWrap::Repeat;
  let _sized = crate::par::sized((w * h) as f32 * 0.15);

  let src_t = transpose(src, w, h)?;
  // Family A: vertices on row lines. ga = x-offset to the row's nearest crossing; ia = y-offset to
  // the row whose crossing is nearest overall. Family B is the same with the axes swapped.
  let ga = map_lines(w, h, |y, o, cs| {
    nearest_crossings(&src[y * w..][..w], th, wrap, o, cs)
  })?;
  let gb_t = map_lines(h, w, |x, o, cs| {
    nearest_crossings(&src_t[x * h..][..h], th, wrap, o, cs)
  })?;
  drop(src_t);
  let ga_t = transpose(&ga, w, h)?;
  let (hw, wh) = (h as f64 / w as f64, w as f64 / h as f64);
  let ia_t = map_lines(h, w, |x, o, env| {
    envelope(&ga_t[x * h..][..h], hw, wrap, o, env)
  })?;
  drop(ga_t);
  let ia = transpose(&ia_t, h, w)?;
  drop(ia_t);
  let gb = transpose(&gb_t, h, w)?;
  drop(gb_t);
  let ib = map_lines(w, h, |y, o, env| {
    envelope(&gb[y * w..][..w], wh, wrap, o, env)
  })?;

  let (wi, hi) = (w as i64, h as i64);
  let s = (1. / w as f32, 1. / h as f32);
  // Contour segments are at most a cell diagonal `l` long, so one can beat the nearest vertex at
  // distance D by at most D - sqrt(D² - l²/4) ≈ l²/8D: past `far` that is under FAR_EPS texels.
  let l2 = s.0 * s.0 + s.1 * s.1;
  let far2 = (l2 / (8. * FAR_EPS * s.0.min(s.1))).powi(2);
  let mut out = crate::tex_mem::try_reserve(w * h)?;
  par_rows_into(&mut out, w, h, |y, row| {
    let yi = y as i64;
    for (x, slot) in row.iter_mut().enumerate() {
      let (p, xi) = (y * w + x, x as i64);
      let mut best = f32::INFINITY;
      // Walk the contour a few cells each way from the nearest vertex of each family: the
      // nearest contour point is almost always on one of those segments.
      let walk = |mut cx: i64, mut cy: i64, mut k: usize| {
        let mut m = f32::INFINITY;
        for _ in 0..WALK {
          if !wrap && !((0..wi - 1).contains(&cx) && (0..hi - 1).contains(&cy)) {
            break;
          }
          let (x0, x1) = (wrap_ix(cx, wi), wrap_ix(cx + 1, wi));
          let (y0, y1) = (wrap_ix(cy, hi) * w, wrap_ix(cy + 1, hi) * w);
          let c = [src[y0 + x0], src[y0 + x1], src[y1 + x0], src[y1 + x1]];
          let k2 = link(cell_links(c, th), k);
          if k2 == 4 {
            break;
          }
          let at = |k| {
            let q = edge_point(&c, k, th);
            (
              ((cx - xi) as f32 + q.0) * s.0,
              ((cy - yi) as f32 + q.1) * s.1,
            )
          };
          m = m.min(seg_d2(at(k), at(k2)));
          (cx, cy, k) = (cx + STEP[k2].0, cy + STEP[k2].1, (k2 + 2) % 4);
        }
        m
      };
      let (mut a, mut b) = (None, None);
      if ia[p] != NONE {
        let dy = ia[p] as i64;
        let dx = ga[wrap_ix(yi + dy, hi) * w + x];
        let v = (dx * s.0, dy as f32 * s.1);
        best = v.0 * v.0 + v.1 * v.1;
        a = Some((xi + dx.floor() as i64, yi + dy, dx == dx.floor()));
      }
      if ib[p] != NONE {
        let dx = ib[p] as i64;
        let dy = gb[y * w + wrap_ix(xi + dx, wi)];
        let v = (dx as f32 * s.0, dy * s.1);
        best = best.min(v.0 * v.0 + v.1 * v.1);
        b = Some((xi + dx, yi + dy.floor() as i64, dy == dy.floor()));
      }
      if best < far2 {
        // A crossing exactly on a texel (t = 1) belongs to the cell before the floored one.
        if let Some((cx, cy, on)) = a {
          for cx in cx - on as i64..=cx {
            best = best.min(walk(cx, cy, 0)).min(walk(cx, cy - 1, 2));
          }
        }
        if let Some((cx, cy, on)) = b {
          for cy in cy - on as i64..=cy {
            best = best.min(walk(cx, cy, 3)).min(walk(cx - 1, cy, 1));
          }
        }
      }
      let d = if best.is_finite() {
        best.sqrt()
      } else {
        std::f32::consts::SQRT_2
      };
      *slot = if signed && src[p] > th { -d } else { d };
    }
  });

  Ok(Value::Texture(Rc::new(TextureHandle {
    channels: 1,
    storage: TexStorage::from_plane_vecs(vec![out]),
    mips: Default::default(),
    ..(**tex).clone()
  })))
}

#[cfg(test)]
mod tests {
  use super::{cell_links, edge_point, link, seg_d2};
  use crate::{parse_and_eval_program, TextureHandle, Value};
  use std::rc::Rc;

  fn tex(ctx: &crate::EvalCtx, name: &str) -> Rc<TextureHandle> {
    match ctx.get_global(name).unwrap() {
      Value::Texture(t) => t,
      other => panic!("{name}: {other:?}"),
    }
  }

  /// O(n²): every texel against every contour segment (all periodic copies for `repeat`).
  fn brute(v: &[f32], w: usize, h: usize, th: f32, wrap: bool) -> Vec<f32> {
    let (cw, ch) = if wrap { (w, h) } else { (w - 1, h - 1) };
    let copies: &[f32] = if wrap { &[-1., 0., 1.] } else { &[0.] };
    let at = |x: usize, y: usize| v[(y % h) * w + x % w];
    let mut segs = vec![];
    for cy in 0..ch {
      for cx in 0..cw {
        let c = [
          at(cx, cy),
          at(cx + 1, cy),
          at(cx, cy + 1),
          at(cx + 1, cy + 1),
        ];
        let pts = [0, 1, 2, 3].map(|k| edge_point(&c, k, th));
        let code = cell_links(c, th);
        let link = [0, 1, 2, 3].map(|k| link(code, k));
        for k in (0..4).filter(|&k| link[k] != 4 && link[k] > k) {
          for &kx in copies {
            for &ky in copies {
              let o = (cx as f32 + kx * w as f32, cy as f32 + ky * h as f32);
              segs.push([
                (o.0 + pts[k].0, o.1 + pts[k].1),
                (o.0 + pts[link[k]].0, o.1 + pts[link[k]].1),
              ]);
            }
          }
        }
      }
    }
    let s = (1. / w as f32, 1. / h as f32);
    (0..w * h)
      .map(|p| {
        let (px, py) = ((p % w) as f32, (p / w) as f32);
        let uv = |q: (f32, f32)| ((q.0 - px) * s.0, (q.1 - py) * s.1);
        let d = segs
          .iter()
          .map(|[a, b]| seg_d2(uv(*a), uv(*b)))
          .fold(f32::INFINITY, f32::min)
          .sqrt();
        if v[p] > th {
          -d
        } else {
          d
        }
      })
      .collect()
  }

  /// Never below the brute-force contour distance; above it only where a contour island's segment
  /// beats every vertex near enough for the local walk to reach it (white-noise masks).
  #[test]
  fn matches_brute_force_contour_distance() {
    let (mut off, mut total, mut worst) = (0, 0, 0f32);
    for (w, h) in [(16, 16), (13, 9), (7, 23), (32, 5), (64, 48)] {
      for wrap in ["repeat", "clamp"] {
        for (field, hard) in [
          (0, false),
          (1, false),
          (2, false),
          (1, true),
          (2, true),
          (3, true),
        ] {
          let ctx = parse_and_eval_program(&format!(
            r#"
r = texture({w}, {h}, |uv| if {field} == 0 {{ fbm(pos=uv * 3., tileable=true) + 0.6 }} else {{ fract(sin(uv.x * 91.7 + uv.y * 47.3 + {field}) * 43758.5) }}, wrap="{wrap}")
m = if {hard} {{ r -> |v| if v > 0.6 {{ 1. }} else {{ 0. }} }} else {{ r }}
d = distance_field(m, threshold=0.6)
"#
          ))
          .unwrap();
          let m = tex(&ctx, "m").as_interleaved();
          let d = tex(&ctx, "d").as_interleaved();
          let want = brute(&m, w, h, 0.6, wrap == "repeat");
          let texels = w.max(h) as f32;
          for (i, (&a, &b)) in d.iter().zip(&want).enumerate() {
            let case = format!("{w}x{h} {wrap} field {field} hard {hard} texel {i}: {a} vs {b}");
            assert_eq!(a < 0., b < 0., "{case}");
            assert!(a.abs() >= b.abs() - 1e-6, "{case}");
            let err = (a - b).abs() * texels;
            total += 1;
            off += (err > 1e-4) as usize;
            worst = worst.max(err);
          }
        }
      }
    }
    eprintln!("{off}/{total} off, worst {worst} texels");
    assert!(
      worst < 0.15 && off * 200 < total,
      "{off}/{total} off, worst {worst} texels"
    );
  }

  #[test]
  fn tiles_and_handles_boundaryless_masks() {
    let ctx = parse_and_eval_program(
      r#"
m = texture(40, 24, |uv| fbm(pos=uv * 4., tileable=true))
d = distance_field(m, threshold=0.)
d_rolled = m | texture_roll(13, 7) | distance_field(threshold=0.)
rolled_d = d | texture_roll(13, 7)
inside = texture(8, 4, |uv| 1.) | distance_field
outside = texture(8, 4, |uv| 0.) | distance_field(signed=false)
"#,
    )
    .unwrap();
    let (a, b) = (
      tex(&ctx, "d_rolled").as_interleaved(),
      tex(&ctx, "rolled_d").as_interleaved(),
    );
    assert!(a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-6));
    // 1-Lipschitz in UV across every neighbour pair, the wrapped seam pairs included.
    let d = tex(&ctx, "d").as_interleaved();
    let (w, h) = (40, 24);
    for y in 0..h {
      for x in 0..w {
        let p = d[y * w + x];
        assert!((p - d[y * w + (x + 1) % w]).abs() <= 1. / w as f32 + 1e-6);
        assert!((p - d[(y + 1) % h * w + x]).abs() <= 1. / h as f32 + 1e-6);
      }
    }
    let sqrt2 = std::f32::consts::SQRT_2;
    assert!(tex(&ctx, "inside")
      .as_interleaved()
      .iter()
      .all(|&v| v == -sqrt2));
    assert!(tex(&ctx, "outside")
      .as_interleaved()
      .iter()
      .all(|&v| v == sqrt2));
  }

  /// A UV-space circle on square and non-square textures against its analytic distance, value and
  /// direction.
  #[test]
  fn circle_matches_analytic_distance() {
    for (w, h) in [(256, 256), (256, 96)] {
      let ctx = parse_and_eval_program(&format!(
        "d = texture({w}, {h}, |uv| 0.3 - len(uv - v2(0.5, 0.5))) | distance_field(threshold=0.)"
      ))
      .unwrap();
      let d = tex(&ctx, "d").as_interleaved();
      let uv = |x: usize, y: usize| {
        (
          (x as f32 + 0.5) / w as f32 - 0.5,
          (y as f32 + 0.5) / h as f32 - 0.5,
        )
      };
      for y in 1..h - 1 {
        for x in 1..w - 1 {
          let (u, v) = uv(x, y);
          let r = (u * u + v * v).sqrt();
          assert!(
            (d[y * w + x] - (r - 0.3)).abs() * (w.max(h) as f32) < 0.05,
            "{w}x{h} ({x}, {y})"
          );
          let g = (
            (d[y * w + x + 1] - d[y * w + x - 1]) * w as f32,
            (d[(y + 1) * w + x] - d[(y - 1) * w + x]) * h as f32,
          );
          if (r - 0.3).abs() < 0.1 && r > 0.05 {
            let angle = (g.0 * v - g.1 * u)
              .atan2(g.0 * u + g.1 * v)
              .abs()
              .to_degrees();
            assert!(angle < 0.5, "{w}x{h} ({x}, {y}): gradient off by {angle}°");
          }
        }
      }
    }
  }

  /// Every pass splits into many chunks at these sizes; the result must not depend on how.
  #[test]
  fn parallel_matches_serial() {
    let run = || {
      ["repeat", "clamp"].map(|wrap| {
        let ctx = parse_and_eval_program(&format!(
          r#"
f = texture(256, 192, |uv| fbm(pos=uv * 6., tileable=true), wrap="{wrap}")
a = distance_field(f, threshold=0.1)
b = (f -> |v| if v > 0. {{ 1. }} else {{ 0. }}) | transpose | distance_field(signed=false)
"#
        ))
        .unwrap();
        ["a", "b"].map(|n| tex(&ctx, n).as_interleaved())
      })
    };
    let par = run();
    assert!(par == crate::par::serially(run));
  }
}
