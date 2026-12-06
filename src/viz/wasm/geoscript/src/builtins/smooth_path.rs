use std::rc::Rc;

use fxhash::FxHashMap;
use mesh::linked_mesh::Vec3;

use super::fillet_path::{collect_points, FilletVec as PathVec};
use crate::{seq::EagerSeq, ArgRef, ErrorStack, EvalCtx, Sym, Value, Vec2};

fn lerp<V: PathVec>(a: V, b: V, t: f32) -> V {
  a + (b - a) * t
}

fn dedup<V: PathVec>(pts: &[V], closed: bool) -> Vec<V> {
  let mut pts = pts.to_vec();
  pts.dedup();
  if closed && pts.len() > 1 && pts[0] == pts[pts.len() - 1] {
    pts.pop();
  }
  pts
}

/// Points every `spacing` of arc length along the polyline (adjusted so a whole number of steps
/// fits), endpoints included; a closed one omits the repeat of its first point.
pub(crate) fn resample_polyline<V: PathVec>(pts: &[V], spacing: f32, closed: bool) -> Vec<V> {
  let pts = dedup(pts, closed);
  if pts.len() < if closed { 3 } else { 2 } {
    return pts;
  }
  let n_segs = if closed { pts.len() } else { pts.len() - 1 };
  let seg = |i: usize| (pts[i], pts[(i + 1) % pts.len()]);
  let seg_len = |i: usize| (seg(i).1 - seg(i).0).vnorm();
  let total: f32 = (0..n_segs).map(seg_len).sum();
  let steps = ((total / spacing).round() as usize).max(if closed { 3 } else { 1 });
  let step = total / steps as f32;

  let mut out = Vec::with_capacity(steps + 1);
  let (mut ix, mut walked) = (0, 0.);
  for k in 0..steps {
    let target = k as f32 * step;
    while walked + seg_len(ix) < target && ix + 1 < n_segs {
      walked += seg_len(ix);
      ix += 1;
    }
    let (a, b) = seg(ix);
    out.push(lerp(a, b, ((target - walked) / seg_len(ix)).clamp(0., 1.)));
  }
  if !closed {
    out.push(pts[pts.len() - 1]);
  }
  out
}

/// Neighbor `i + offset` of a uniformly sampled polyline. Past the end of an open one this is the
/// point reflection through that end, which keeps the endpoint and its tangent fixed under any
/// symmetric kernel.
fn neighbor<V: PathVec>(pts: &[V], i: usize, offset: isize, closed: bool) -> V {
  let n = pts.len() as isize;
  let j = i as isize + offset;
  if closed {
    pts[j.rem_euclid(n) as usize]
  } else if j < 0 {
    pts[0] * 2. - pts[(-j).min(n - 1) as usize]
  } else if j >= n {
    pts[(n - 1) as usize] * 2. - pts[(2 * (n - 1) - j).max(0) as usize]
  } else {
    pts[j as usize]
  }
}

fn gaussian<V: PathVec>(pts: &[V], sigma: f32, spacing: f32, closed: bool) -> Vec<V> {
  let half = (3. * sigma / spacing).ceil() as isize;
  let weights: Vec<f32> = (-half..=half)
    .map(|k| (-0.5 * (k as f32 * spacing / sigma).powi(2)).exp())
    .collect();
  let norm: f32 = weights.iter().sum();
  (0..pts.len())
    .map(|i| {
      let zero = pts[i] - pts[i];
      let sum = (-half..=half)
        .zip(&weights)
        .fold(zero, |acc, (k, w)| acc + neighbor(pts, i, k, closed) * *w);
      sum * (1. / norm)
    })
    .collect()
}

/// Radius of the circle through three points; infinite when they are collinear.
fn bend_radius<V: PathVec>(a: V, b: V, c: V) -> f32 {
  let (ab, bc) = (b - a, c - b);
  let (ab2, bc2, dot) = (ab.vdot(ab), bc.vdot(bc), ab.vdot(bc));
  // |ab x bc|, written with dot products so it holds in 2D too
  let cross = (ab2 * bc2 - dot * dot).max(0.).sqrt();
  (ab2 * bc2).sqrt() * (c - a).vnorm() / (2. * cross)
}

/// Relaxes vertices that bend tighter than `min_radius` toward their neighbors' midpoint until
/// none are left (or the pass limit).
fn limit_curvature<V: PathVec>(pts: &mut [V], min_radius: f32, closed: bool) -> bool {
  let n = pts.len();
  let range = if closed { 0..n } else { 1..n.saturating_sub(1) };
  let mut moved = false;
  let mut targets = Vec::new();
  for _ in 0..2000 {
    targets.clear();
    for i in range.clone() {
      let (a, b, c) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n]);
      if bend_radius(a, b, c) < min_radius {
        targets.push((i, lerp(b, (a + c) * 0.5, 0.5)));
      }
    }
    if targets.is_empty() {
      break;
    }
    moved = true;
    for &(i, p) in &targets {
      pts[i] = p;
    }
  }
  moved
}

#[derive(Clone, Copy)]
pub(crate) struct SmoothOpts {
  pub radius: f32,
  pub spacing: f32,
  pub min_bend_radius: f32,
  /// 0 returns the resampled input, 1 the fully smoothed path.
  pub amount: f32,
  pub closed: bool,
  pub pin_ends: bool,
}

pub(crate) fn smooth_polyline<V: PathVec>(pts: &[V], opts: SmoothOpts) -> Vec<V> {
  let SmoothOpts {
    radius,
    spacing,
    min_bend_radius,
    amount,
    closed,
    pin_ends,
  } = opts;
  let resampled = resample_polyline(pts, spacing, closed);
  if resampled.len() < 3 {
    return resampled;
  }
  let mut out = resampled.clone();
  if radius > 0. {
    out = gaussian(&out, radius, spacing, closed);
    if !closed {
      // The reflected kernel holds the ends in place up to rounding; free ends follow their
      // neighbors instead.
      let last = out.len() - 1;
      (out[0], out[last]) = if pin_ends {
        (resampled[0], resampled[last])
      } else {
        (
          lerp(out[0], out[1], 0.5),
          lerp(out[last], out[last - 1], 0.5),
        )
      };
    }
    if amount < 1. {
      out
        .iter_mut()
        .zip(&resampled)
        .for_each(|(p, orig)| *p = lerp(*orig, *p, amount));
    }
    // Averaging out a zigzag shortens the path, bunching the samples up.
    out = resample_polyline(&out, spacing, closed);
  }
  if min_bend_radius > 0. && limit_curvature(&mut out, min_bend_radius, closed) {
    out = resample_polyline(&out, spacing, closed);
  }
  out
}

fn to_seq<V: PathVec>(pts: Vec<V>) -> Value {
  Value::Sequence(Rc::new(EagerSeq::new(
    pts.into_iter().map(V::into_value).collect(),
  )))
}

fn smooth_path_generic<V: PathVec>(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  fn_name: &str,
) -> Result<Value, ErrorStack> {
  let radius = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
  let seq = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
  let spacing = arg_refs[2].resolve(args, kwargs).as_float();
  let min_bend_radius = arg_refs[3].resolve(args, kwargs).as_float().unwrap();
  let amount = arg_refs[4].resolve(args, kwargs).as_float().unwrap();
  let closed = arg_refs[5].resolve(args, kwargs).as_bool().unwrap();
  let pin_ends = arg_refs[6].resolve(args, kwargs).as_bool().unwrap();

  if radius < 0. || min_bend_radius < 0. || !(0. ..=1.).contains(&amount) {
    return Err(ErrorStack::new(format!(
      "{fn_name}: `radius` and `min_bend_radius` must not be negative and `amount` must be in [0, \
       1]"
    )));
  }
  let spacing = spacing.unwrap_or(radius.max(min_bend_radius) * 0.5);
  if !(spacing > 0.) {
    return Err(ErrorStack::new(format!(
      "{fn_name}: `spacing` must be positive (it defaults to half of the larger of `radius` and \
       `min_bend_radius`, which are both 0)"
    )));
  }
  let pts: Vec<V> = collect_points(ctx, &seq, fn_name)?;
  let opts = SmoothOpts {
    radius,
    spacing,
    min_bend_radius,
    amount,
    closed,
    pin_ends,
  };
  Ok(to_seq(smooth_polyline(&pts, opts)))
}

pub fn smooth_path_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  smooth_path_generic::<Vec2>(ctx, arg_refs, args, kwargs, "smooth_path")
}

pub fn smooth_path_3d_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  smooth_path_generic::<Vec3>(ctx, arg_refs, args, kwargs, "smooth_path_3d")
}

fn resample_path_generic<V: PathVec>(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  fn_name: &str,
) -> Result<Value, ErrorStack> {
  let spacing = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
  let seq = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
  let closed = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
  if !(spacing > 0.) {
    return Err(ErrorStack::new(format!(
      "{fn_name}: `spacing` must be positive"
    )));
  }
  let pts: Vec<V> = collect_points(ctx, &seq, fn_name)?;
  Ok(to_seq(resample_polyline(&pts, spacing, closed)))
}

pub fn resample_path_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  resample_path_generic::<Vec2>(ctx, arg_refs, args, kwargs, "resample_path")
}

pub fn resample_path_3d_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  resample_path_generic::<Vec3>(ctx, arg_refs, args, kwargs, "resample_path_3d")
}

#[cfg(test)]
mod tests {
  use super::*;

  fn opts(radius: f32, spacing: f32, min_bend_radius: f32, closed: bool) -> SmoothOpts {
    SmoothOpts {
      radius,
      spacing,
      min_bend_radius,
      amount: 1.,
      closed,
      pin_ends: true,
    }
  }

  // A noisy zigzag with near-duplicate points, like a geodesic walk over a faceted surface.
  #[test]
  fn zigzag_becomes_evenly_spaced_and_gently_curved() {
    let pts: Vec<Vec3> = (0..200)
      .flat_map(|i| {
        let x = i as f32 * 0.1;
        let p = Vec3::new(x, if i % 2 == 0 { 0.08 } else { -0.08 }, (x * 0.3).sin());
        [p, p + Vec3::new(1e-4, 0., 0.)]
      })
      .collect();
    let (spacing, min_bend) = (0.1, 0.3);
    let out = smooth_polyline(&pts, opts(0.3, spacing, min_bend, false));

    assert_eq!(out[0], pts[0]);
    assert_eq!(out[out.len() - 1], pts[pts.len() - 1]);
    for w in out.windows(2) {
      let len = (w[1] - w[0]).norm();
      assert!(
        (len - spacing).abs() < 0.2 * spacing,
        "segment length {len}"
      );
    }
    for w in out.windows(3) {
      let r = bend_radius(w[0], w[1], w[2]);
      assert!(r > 0.9 * min_bend, "bend radius {r}");
    }
    // the zigzag is gone but the slow sine underneath survives
    let mid = out[out.len() / 2];
    assert!(
      mid.y.abs() < 0.01 && (mid.z - (mid.x * 0.3).sin()).abs() < 0.05,
      "{mid:?}"
    );
  }

  #[test]
  fn closed_2d_loop_stays_round() {
    let pts: Vec<Vec2> = (0..64)
      .map(|i| {
        let a = i as f32 / 64. * std::f32::consts::TAU;
        Vec2::new(a.cos(), a.sin()) * (2. + if i % 2 == 0 { 0.1 } else { -0.1 })
      })
      .collect();
    let out = smooth_polyline(&pts, opts(0.4, 0.2, 0., true));
    assert!(out.iter().all(|p| (p.norm() - 2.).abs() < 0.05));
    assert!((out[0] - out[out.len() - 1]).norm() < 0.3);
  }
}
