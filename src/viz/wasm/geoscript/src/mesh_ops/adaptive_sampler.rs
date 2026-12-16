//! Adaptive Sampler
//!
//! This module provides curvature-aware adaptive sampling for curves in `rail_sweep`.
//! Instead of distributing samples uniformly, it concentrates vertices in regions of high
//! curvature (where the curve deviates most from a straight line).
//!
//! Works with both 2D curves (Vec2, for profile sampling) and 3D curves (Vec3, for spine sampling).
//!
//! ## Algorithm
//!
//! Uses a span-based curvature integration approach:
//!
//! ### Span Formation
//!
//! Critical t-values from `initial_ts` act as hard structural boundaries, splitting the domain
//! `[0, 1]` into independent spans. Curvature is never computed across a span boundary, so a
//! sharp corner at a critical point does not bleed density into adjacent spans.
//!
//! ### Per-Span Analysis
//!
//! Each span is independently oversampled (≥64 points, ≥15x target density) to build a density
//! field: `arc_length + CURVATURE_WEIGHT * avg_chord_deviation`. Deviations at span endpoints are
//! forced to 0.0 to enforce the boundary isolation.
//!
//! ### Budget Allocation and Placement
//!
//! The free budget (`target_count - mandatory_count`) is distributed across spans proportional to
//! their *effective mass* using the largest-remainder method.
//!
//! Effective mass is computed per-span as:
//!
//! ```text
//! effective_mass = curvature_mass + baseline_factor * arc_length_mass
//! ```
//!
//! The `baseline_factor` (in `[0, 1]`) is derived from the global curvature ratio — the fraction
//! of total mass attributable to curvature.  When the path is mostly straight with isolated curves,
//! the curvature ratio is high and `baseline_factor` is suppressed toward 0, preventing the
//! arc-length baseline from wasting samples on straight spans.  When the path is uniformly curved
//! (e.g. a circle), the curvature ratio is low and `baseline_factor` stays near 1, preserving the
//! current uniform-like fallback.  The transition uses a smoothstep between
//! `BASELINE_SUPPRESSION_LOW` and `BASELINE_SUPPRESSION_HIGH`.
//!
//! Within each span, `k` interior points are placed at cumulative-mass quantiles `j/(k+1)`,
//! guaranteeing no point can be placed adjacent to a span endpoint unless the budget is extremely
//! large.

use std::cmp::Ordering;
use std::ops::Sub;

use mesh::linked_mesh::Vec3;

use crate::Vec2;

/// Minimum segment length to prevent infinite subdivision on degenerate geometry.
pub(crate) const DEFAULT_MIN_SEGMENT_LENGTH: f32 = 1e-5;

/// Set to `true` to enable verbose per-span logging for the adaptive sampler.
/// Logs curvature/arc-length mass breakdown, baseline suppression factors, and
/// per-span budget allocations.  Flip back to `false` before committing.
#[allow(dead_code)]
const ADAPTIVE_SAMPLER_DEBUG: bool = false;

/// Oversampling factor for Phase 1. Dense enough to catch features missed by a single midpoint
/// check, while remaining practical for WASM execution in a browser.
const OVERSAMPLE_FACTOR: usize = 55;

/// Hard minimum for the number of dense samples regardless of target_count.
const MIN_DENSE_SAMPLES: usize = 64;

/// Returns a recommended `n_dense_per_span` for curvature analysis, matching the formula used
/// internally by `adaptive_sample_fallible`.
pub(crate) fn recommended_n_dense(target_count: usize, n_spans: usize) -> usize {
  MIN_DENSE_SAMPLES.max(OVERSAMPLE_FACTOR * target_count / n_spans.max(1))
}

/// Multiplier for the curvature contribution to the density field.
/// Higher values concentrate more samples at high-curvature regions at the cost of uniformity
/// in low-curvature regions.
const CURVATURE_WEIGHT: f32 = 400.0;

/// Controls when the arc-length baseline starts being suppressed in budget allocation.
///
/// When the fraction of total mass attributable to curvature exceeds this threshold, the
/// arc-length baseline begins to fade out, redirecting samples from straight spans to curved ones.
/// Below this ratio the baseline is fully retained (uniform-like fallback).
const BASELINE_SUPPRESSION_LOW: f32 = 0.03;

/// Controls when the arc-length baseline is fully suppressed.
///
/// When the curvature fraction reaches this threshold, the arc-length component of span mass is
/// zeroed for budget allocation, so straight spans receive no extra samples at all.
const BASELINE_SUPPRESSION_HIGH: f32 = 0.12;

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
  let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
  t * t * (3.0 - 2.0 * t)
}

/// Trait for point types that can be used with adaptive sampling.
///
/// This abstracts over Vec2 and Vec3, allowing the same algorithm to work for both
/// 2D profile curves and 3D spine curves.
pub trait AdaptiveSamplePoint: Copy + Sub<Output = Self> {
  /// Returns the squared norm of the vector.
  fn norm_squared(&self) -> f32;

  /// Returns the norm (length) of the vector.
  fn norm(&self) -> f32 {
    self.norm_squared().sqrt()
  }

  /// Computes the perpendicular distance from this point to a line segment.
  ///
  /// The line segment is defined by `seg_start` and `seg_end`.
  fn distance_to_line(&self, seg_start: Self, seg_end: Self) -> f32;
  /// Computes `sin(turning_angle / 2)` at `self` between incoming `prev -> self` and outgoing
  /// `self -> next`, in `[0, 1]`. Returns 0 for degenerate zero-length edges.
  fn sin_half_turn(&self, prev: Self, next: Self) -> f32;
}

impl AdaptiveSamplePoint for Vec2 {
  fn norm_squared(&self) -> f32 {
    self.norm_squared()
  }

  fn distance_to_line(&self, seg_start: Vec2, seg_end: Vec2) -> f32 {
    let line_vec = seg_end - seg_start;
    let line_len_sq = line_vec.norm_squared();

    // Degenerate case: segment is a point
    if line_len_sq < 1e-12 {
      return (*self - seg_start).norm();
    }

    let point_vec = *self - seg_start;

    // 2D cross product magnitude: |a.x * b.y - a.y * b.x|
    let cross = line_vec.x * point_vec.y - line_vec.y * point_vec.x;

    cross.abs() / line_len_sq.sqrt()
  }

  fn sin_half_turn(&self, prev: Vec2, next: Vec2) -> f32 {
    let a = *self - prev;
    let b = next - *self;
    let (la, lb) = (a.norm(), b.norm());
    if la < 1e-12 || lb < 1e-12 {
      return 0.0;
    }
    let cos_t = (a.dot(&b) / (la * lb)).clamp(-1.0, 1.0);
    ((1.0 - cos_t) * 0.5).max(0.0).sqrt()
  }
}

impl AdaptiveSamplePoint for Vec3 {
  fn norm_squared(&self) -> f32 {
    self.norm_squared()
  }

  fn distance_to_line(&self, seg_start: Vec3, seg_end: Vec3) -> f32 {
    let line_vec = seg_end - seg_start;
    let line_len_sq = line_vec.norm_squared();

    // Degenerate case: segment is a point
    if line_len_sq < 1e-12 {
      return (*self - seg_start).norm();
    }

    let point_vec = *self - seg_start;

    // 3D cross product, then take norm
    let cross = line_vec.cross(&point_vec);

    cross.norm() / line_len_sq.sqrt()
  }

  fn sin_half_turn(&self, prev: Vec3, next: Vec3) -> f32 {
    let a = *self - prev;
    let b = next - *self;
    let (la, lb) = (a.norm(), b.norm());
    if la < 1e-12 || lb < 1e-12 {
      return 0.0;
    }
    let cos_t = (a.dot(&b) / (la * lb)).clamp(-1.0, 1.0);
    ((1.0 - cos_t) * 0.5).max(0.0).sqrt()
  }
}

/// Adaptively samples a curve using curvature-aware density integration.
///
/// # Arguments
///
/// * `target_count` - The desired number of sample points
/// * `initial_ts` - Critical t-values to seed the algorithm (will be included in output). Should
///   include at least 0.0 and 1.0 as boundaries.
/// * `sample_fn` - Function that evaluates the curve at a given t in [0, 1]
/// * `min_segment_length` - Minimum segment length to prevent sliver triangles
///
/// # Returns
///
/// A sorted vector of t-values in [0, 1) with up to `target_count` elements.
/// The returned values do not include 1.0 (matching `build_topology_samples` behavior).
pub fn adaptive_sample<P, F>(
  target_count: usize,
  initial_ts: &[f32],
  sample_fn: F,
  min_segment_length: f32,
) -> Vec<f32>
where
  P: AdaptiveSamplePoint,
  F: Fn(f32) -> P,
{
  adaptive_sample_fallible::<P, std::convert::Infallible>(
    target_count,
    initial_ts,
    |t| Ok(sample_fn(t)),
    min_segment_length,
  )
  .expect("infallible sample_fn should not fail")
}

/// Computed metrics for a single span `[t_start, t_end]`.
///
/// Stores a dense curvature analysis of the span, used to proportionally allocate budget
/// and place samples via center-of-mass integration.
pub(crate) struct SpanData {
  t_start: f32,
  t_end: f32,
  /// sum of all densities (arc_length_mass + curvature_mass)
  mass: f32,
  /// Sum of pure arc-length contributions across all sub-segments.
  arc_length_mass: f32,
  /// Sum of curvature (weighted chord-deviation) contributions across all sub-segments.
  curvature_mass: f32,
  /// Grid t-values including both endpoints; len = n_dense + 1.
  dense_ts: Vec<f32>,
  /// Per-sub-segment density values; len = n_dense.
  densities: Vec<f32>,
  /// Cumulative prefix sum of densities; len = n_dense + 1, starts at 0.0.
  cumulative: Vec<f32>,
}

impl SpanData {
  /// Places `k` t-values strictly inside `(t_start, t_end)` by center-of-mass placement.
  ///
  /// The j-th sample targets cumulative mass `j / (k+1) * total_mass`, which guarantees
  /// samples cannot be adjacent to span endpoints (making slivers structurally impossible).
  /// Candidates too close to the previous sample or to `t_end` are filtered out.
  fn sample_internal(&self, k: usize, min_seg_len: f32) -> Vec<f32> {
    let mut result = Vec::with_capacity(k);
    if k == 0 || self.mass <= 0. {
      return result;
    }
    let mut last_t = self.t_start;
    for j in 1..=k {
      let target = (j as f32 / (k + 1) as f32) * self.mass;
      // Find the first cumulative index where value >= target.
      let ix = self.cumulative.partition_point(|&c| c < target);
      let ix = ix.max(1).min(self.cumulative.len() - 1);
      let t = {
        let seg_density = self.densities[ix - 1];
        if seg_density < 1e-10 {
          self.dense_ts[ix - 1]
        } else {
          let c0 = self.cumulative[ix - 1];
          let t0 = self.dense_ts[ix - 1];
          let t1 = self.dense_ts[ix];
          t0 + (target - c0) / seg_density * (t1 - t0)
        }
      };
      // Filter: must be far enough from the previous sample and from span end.
      if t - last_t >= min_seg_len && self.t_end - t >= min_seg_len {
        result.push(t);
        last_t = t;
      }
    }
    result
  }
}

/// Analyzes a single span `[t_start, t_end]` with a dense curvature pass.
///
/// Samples `n_dense + 1` uniformly-spaced points (both endpoints included), computes chord
/// deviations zeroed at both endpoints (preventing cross-boundary curvature leakage), and
/// builds the density/cumulative arrays used for proportional sample placement.
fn uniform_dense_ts(t_start: f32, t_end: f32, n_dense: usize) -> Vec<f32> {
  let span_len = t_end - t_start;
  (0..=n_dense)
    .map(|i| t_start + span_len * (i as f32 / n_dense as f32))
    .collect()
}

/// Analyzes a span of a piecewise-linear curve directly from its interior joints.
///
/// Each interior joint `k` carries turning curvature mass `CURVATURE_WEIGHT * ds * sin(θ_k / 2)`
/// (where `ds = total_arc_len / n_dense`), matching the exact curvature integral of a smooth curve
/// regardless of polyline discretization density (preventing finely-discretized corners from being
/// suppressed). For smooth curve turns (≤ ~45°), the mass is distributed over the adjacent
/// half-segments (capped by the shorter neighbor so corners don't bleed into straight walls),
/// avoiding staircase spikes and ring-to-ring phase jitter; isolated sharp bends keep their mass
/// localized within `step_t`.
fn analyze_polyline_span<P, E>(
  t_start: f32,
  t_end: f32,
  n_dense: usize,
  joints: &[f32],
  sample_many: &impl Fn(&[f32]) -> Result<Vec<P>, E>,
) -> Result<SpanData, E>
where
  P: AdaptiveSamplePoint,
{
  const EPS: f32 = 1e-6;
  let step_t = (t_end - t_start) / n_dense as f32;
  let min_gap = step_t.max(EPS);
  let lo = joints.partition_point(|&j| j <= t_start + EPS);
  let hi = joints.partition_point(|&j| j < t_end - EPS).max(lo);
  let inner = &joints[lo..hi];
  let mut jts = Vec::with_capacity(inner.len().min(n_dense) + 2);
  jts.push(t_start);
  for &j in inner {
    if j - *jts.last().unwrap() >= min_gap && t_end - j >= min_gap {
      jts.push(j);
    }
  }
  jts.push(t_end);

  let pts = sample_many(&jts)?;
  let n_segs = jts.len() - 1;
  let mut seg_lens = Vec::with_capacity(n_segs);
  let mut total_arc_len = 0.0f32;
  for i in 0..n_segs {
    let l = (pts[i + 1] - pts[i]).norm();
    seg_lens.push(l);
    total_arc_len += l;
  }

  if n_segs <= 1 {
    let mass = total_arc_len;
    return Ok(SpanData {
      t_start,
      t_end,
      mass,
      arc_length_mass: total_arc_len,
      curvature_mass: 0.0,
      dense_ts: jts,
      densities: vec![mass],
      cumulative: vec![0.0, mass],
    });
  }

  let ds = total_arc_len / n_dense as f32;

  // Curvature mass at each vertex (0 at span endpoints to preserve hard corner isolation).
  let n_pts = jts.len();
  let mut sin_half = vec![0.0f32; n_pts];
  let mut joint_curv = vec![0.0f32; n_pts];
  for k in 1..n_pts - 1 {
    let sh = pts[k].sin_half_turn(pts[k - 1], pts[k + 1]);
    sin_half[k] = sh;
    joint_curv[k] = CURVATURE_WEIGHT * ds * sh;
  }

  // Spread width on the left and right of each interior joint k.
  let mut spread_l = vec![0.0f32; n_pts];
  let mut spread_r = vec![0.0f32; n_pts];
  for k in 1..n_pts - 1 {
    let dt_l = jts[k] - jts[k - 1];
    let dt_r = jts[k + 1] - jts[k];
    // Smooth curves (turn <= ~41°) spread across half-segments; isolated sharp corners (>= ~67°)
    // stay tight at `step_t`.
    let smooth = 1.0 - smoothstep(0.35, 0.55, sin_half[k]);
    let cap_l = (0.5 * dt_l).min(dt_r);
    let cap_r = (0.5 * dt_r).min(dt_l);
    spread_l[k] = (step_t + smooth * (cap_l - step_t).max(0.0)).min(0.5 * dt_l);
    spread_r[k] = (step_t + smooth * (cap_r - step_t).max(0.0)).min(0.5 * dt_r);
  }

  // Build piecewise-constant density sub-intervals on each segment [jts[i], jts[i+1]].
  let mut dense_ts = Vec::with_capacity(n_segs * 3 + 1);
  let mut densities = Vec::with_capacity(n_segs * 3);
  let mut total_curv = 0.0f32;
  dense_ts.push(jts[0]);

  for i in 0..n_segs {
    let (a, b) = (jts[i], jts[i + 1]);
    let dt = (b - a).max(1e-12);
    let seg_len = seg_lens[i];
    let left_c = 0.5 * joint_curv[i];
    let right_c = 0.5 * joint_curv[i + 1];
    let wl = spread_r[i];
    let wr = spread_l[i + 1];

    let mut cur_t = a;
    let mut push_sub = |t1: f32, curv: f32| {
      let sub_dt = t1 - cur_t;
      if sub_dt <= 1e-12 && curv <= 0.0 {
        return;
      }
      let arc = seg_len * (sub_dt / dt);
      total_curv += curv;
      dense_ts.push(t1);
      densities.push(arc + curv);
      cur_t = t1;
    };

    if left_c <= 0.0 && right_c <= 0.0 {
      push_sub(b, 0.0);
    } else if wl + wr >= dt - 1e-9 {
      // Spreads meet at the midpoint (normal smooth curve case).
      let mid = a + wl.min(0.5 * dt);
      if left_c > 0.0 && right_c > 0.0 {
        push_sub(mid, left_c);
        push_sub(b, right_c);
      } else if left_c > 0.0 {
        push_sub(b, left_c);
      } else {
        push_sub(b, right_c);
      }
    } else {
      let l_end = if left_c > 0.0 && wl > 1e-12 {
        push_sub(a + wl, left_c);
        a + wl
      } else {
        a
      };
      let r_start = b - wr;
      if r_start > l_end + 1e-12 {
        push_sub(r_start, 0.0);
      }
      push_sub(b, right_c);
    }
  }

  let mut cumulative = Vec::with_capacity(dense_ts.len());
  cumulative.push(0.0);
  for &d in &densities {
    cumulative.push(*cumulative.last().unwrap() + d);
  }
  let mass = *cumulative.last().unwrap();

  Ok(SpanData {
    t_start,
    t_end,
    mass,
    arc_length_mass: total_arc_len,
    curvature_mass: total_curv,
    dense_ts,
    densities,
    cumulative,
  })
}

pub(crate) fn analyze_span<P, E>(
  dense_ts: Vec<f32>,
  sample_many: &impl Fn(&[f32]) -> Result<Vec<P>, E>,
) -> Result<SpanData, E>
where
  P: AdaptiveSamplePoint,
{
  let n_pts = dense_ts.len();
  let n_dense = n_pts - 1;
  let (t_start, t_end) = (dense_ts[0], dense_ts[n_dense]);

  let dense_pts = sample_many(&dense_ts)?;

  // Chord deviations: forced to 0.0 at both span endpoints (hard boundaries) so that corner
  // curvature at t_start or t_end cannot bleed into this span's density field.
  let mut chord_devs: Vec<f32> = vec![0.0; n_pts];
  for i in 1..n_dense {
    chord_devs[i] = dense_pts[i].distance_to_line(dense_pts[i - 1], dense_pts[i + 1]);
  }

  // Per-sub-segment density: arc length baseline + curvature contribution.
  // Track both components separately for budget-allocation reweighting.
  let mut densities: Vec<f32> = Vec::with_capacity(n_dense);
  let mut total_arc_len: f32 = 0.0;
  let mut total_curv: f32 = 0.0;
  for i in 0..n_dense {
    let arc_len = (dense_pts[i + 1] - dense_pts[i]).norm();
    let curvature_avg = (chord_devs[i] + chord_devs[i + 1]) * 0.5;
    let curv_component = CURVATURE_WEIGHT * curvature_avg;
    total_arc_len += arc_len;
    total_curv += curv_component;
    densities.push(arc_len + curv_component);
  }

  // Cumulative prefix sum: cumulative[i] = sum of densities[0..i].
  let mut cumulative: Vec<f32> = Vec::with_capacity(n_pts);
  cumulative.push(0.0);
  for &d in &densities {
    let last = *cumulative.last().unwrap();
    cumulative.push(last + d);
  }

  let mass = *cumulative.last().unwrap();

  Ok(SpanData {
    t_start,
    t_end,
    mass,
    arc_length_mass: total_arc_len,
    curvature_mass: total_curv,
    dense_ts,
    densities,
    cumulative,
  })
}

/// Distributes `free_budget` samples across spans proportional to their effective mass.
///
/// Uses the largest-remainder (Hamilton) method to ensure the integer allocations sum exactly
/// to `free_budget`, minimizing rounding bias across spans.
pub(crate) fn distribute_budget(free_budget: usize, effective_masses: &[f32]) -> Vec<usize> {
  let n = effective_masses.len();
  if n == 0 {
    return Vec::new();
  }

  let mut allocations = vec![0usize; n];

  let total_mass: f64 = effective_masses.iter().map(|&m| m as f64).sum();
  if total_mass <= 0.0 || free_budget == 0 {
    return allocations;
  }

  // Raw proportional allocation (floating-point).
  let raw: Vec<f64> = effective_masses
    .iter()
    .map(|&m| m as f64 / total_mass * free_budget as f64)
    .collect();

  // Floor each allocation; distribute the shortfall via largest-remainder method.
  let floored: Vec<usize> = raw.iter().map(|&r| r.floor() as usize).collect();
  let floor_sum: usize = floored.iter().sum();
  let shortfall = free_budget.saturating_sub(floor_sum);

  let mut order: Vec<usize> = (0..n).collect();
  order.sort_by(|&a, &b| {
    let ra = raw[a] - raw[a].floor();
    let rb = raw[b] - raw[b].floor();
    rb.partial_cmp(&ra).unwrap_or(Ordering::Equal)
  });

  for (rank, &i) in order.iter().enumerate() {
    allocations[i] = if rank < shortfall {
      floored[i] + 1
    } else {
      floored[i]
    };
  }

  allocations
}

/// Computes per-span sample budget allocations using curvature-aware effective-mass weighting.
///
/// This is the cross-span budget distribution logic from `adaptive_sample_fallible`, extracted
/// for reuse when distributing a sample budget across independent path segments (e.g., subpaths)
/// where each sampler covers its own `[0.0, 1.0]` domain.
///
/// Returns allocations of length `span_samplers.len()` that sum exactly to `free_budget`.
/// When `free_budget` is 0 or `span_samplers` is empty, returns an all-zero vec.
pub(crate) fn distribute_samples_by_mass<P, F>(
  free_budget: usize,
  span_samplers: &[F],
  n_dense_per_span: usize,
) -> Vec<usize>
where
  P: AdaptiveSamplePoint,
  F: Fn(f32) -> P,
{
  if span_samplers.is_empty() || free_budget == 0 {
    return vec![0; span_samplers.len()];
  }

  let n_dense = n_dense_per_span.max(2);
  let spans: Vec<SpanData> = span_samplers
    .iter()
    .map(|sample_fn| {
      analyze_span::<P, std::convert::Infallible>(
        uniform_dense_ts(0.0, 1.0, n_dense),
        &|ts: &[f32]| Ok(ts.iter().map(|&t| sample_fn(t)).collect()),
      )
      .expect("infallible sample_fn cannot fail")
    })
    .collect();

  let total_arc_length_mass: f32 = spans.iter().map(|s| s.arc_length_mass).sum();
  let total_curvature_mass: f32 = spans.iter().map(|s| s.curvature_mass).sum();
  let total_mass = total_arc_length_mass + total_curvature_mass;

  let curvature_ratio = if total_mass > 0.0 {
    total_curvature_mass / total_mass
  } else {
    0.0
  };

  let baseline_factor = 1.0
    - smoothstep(
      BASELINE_SUPPRESSION_LOW,
      BASELINE_SUPPRESSION_HIGH,
      curvature_ratio,
    );

  let effective_masses: Vec<f32> = spans
    .iter()
    .map(|s| s.curvature_mass + baseline_factor * s.arc_length_mass)
    .collect();

  distribute_budget(free_budget, &effective_masses)
}

/// Adaptively samples a curve using curvature-aware density integration (fallible version).
///
/// Like `adaptive_sample` but accepts a fallible sample function that can return errors.
/// This is useful when the sample function involves evaluating user-provided callbacks.
///
/// Uses a span-based algorithm: critical t-values from `initial_ts` define hard span
/// boundaries. Each span is analyzed and sampled independently, preventing curvature from
/// bleeding across corners and making slivers near critical points structurally impossible.
///
/// # Arguments
///
/// * `target_count` - The desired number of sample points
/// * `initial_ts` - Critical t-values to seed the algorithm (will be included in output). Should
///   include at least 0.0 and 1.0 as boundaries.
/// * `sample_fn` - Fallible function that evaluates the curve at a given t in [0, 1]
/// * `min_segment_length` - Minimum segment length to prevent sliver triangles
///
/// # Returns
///
/// A sorted vector of t-values in [0, 1) with up to `target_count` elements,
/// or an error if the sample function fails.
pub fn adaptive_sample_fallible<P, E>(
  target_count: usize,
  initial_ts: &[f32],
  sample_fn: impl Fn(f32) -> Result<P, E>,
  min_segment_length: f32,
) -> Result<Vec<f32>, E>
where
  P: AdaptiveSamplePoint,
{
  adaptive_sample_batched(
    target_count,
    initial_ts,
    |ts| ts.iter().map(|&t| sample_fn(t)).collect(),
    min_segment_length,
    None,
  )
}

/// `adaptive_sample_fallible` with the dense probes of each span requested as one batch, for
/// samplers with a cheap bulk path (concrete paths). `linear_joints` (sorted `t`s between which
/// the curve is exactly linear) replaces the uniform probe grid with `polyline_dense_ts`.
pub fn adaptive_sample_batched<P, E>(
  target_count: usize,
  initial_ts: &[f32],
  sample_many: impl Fn(&[f32]) -> Result<Vec<P>, E>,
  min_segment_length: f32,
  linear_joints: Option<&[f32]>,
) -> Result<Vec<f32>, E>
where
  P: AdaptiveSamplePoint,
{
  if target_count == 0 {
    return Ok(Vec::new());
  }

  let min_seg_len = if min_segment_length > 0.0 {
    min_segment_length
  } else {
    DEFAULT_MIN_SEGMENT_LENGTH
  };

  // --- Step 1: Prepare span boundaries ---
  // Critical t-values (including 1.0) form hard structural boundaries between spans.
  // 1.0 is kept here (previously filtered to < 1.0 - 1e-6) so it becomes a span endpoint.
  let mut boundaries: Vec<f32> = initial_ts
    .iter()
    .copied()
    .filter(|t| t.is_finite() && *t >= 0. && *t <= 1.)
    .collect();
  if boundaries.iter().all(|&t| t > 1e-6) {
    boundaries.push(0.0);
  }
  if boundaries.iter().all(|&t| t < 1. - 1e-6) {
    boundaries.push(1.0);
  }
  boundaries.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
  boundaries.dedup_by(|a, b| (*a - *b).abs() < 1e-6);

  // mandatory_count = number of span starts (all boundaries except the final 1.0).
  // These are the t-values emitted as span-start outputs; 1.0 is excluded per API contract.
  let mandatory_count = boundaries.len().saturating_sub(1);

  // --- Step 2: Early exit ---
  // If the mandatory points alone satisfy the target, subsample them directly.
  if mandatory_count >= target_count {
    let mandatory = &boundaries[..mandatory_count];
    let result: Vec<f32> = if target_count == 1 {
      vec![mandatory[0]]
    } else {
      (0..target_count)
        .map(|i| mandatory[i * (mandatory.len() - 1) / (target_count - 1)])
        .collect()
    };
    return Ok(result);
  }

  let free_budget = target_count - mandatory_count;
  let n_spans = mandatory_count; // = boundaries.len() - 1

  // --- Step 3: Per-span analysis ---
  // Each span is independently oversampled. Total evaluations ≈ OVERSAMPLE_FACTOR * target_count,
  // matching the previous global approach.
  let n_dense_per_span = MIN_DENSE_SAMPLES.max(OVERSAMPLE_FACTOR * target_count / n_spans.max(1));

  let mut spans: Vec<SpanData> = Vec::with_capacity(n_spans);
  for i in 0..n_spans {
    let (t0, t1) = (boundaries[i], boundaries[i + 1]);
    let span = match linear_joints {
      Some(joints) => {
        analyze_polyline_span::<P, E>(t0, t1, n_dense_per_span, joints, &sample_many)?
      }
      None => analyze_span::<P, E>(uniform_dense_ts(t0, t1, n_dense_per_span), &sample_many)?,
    };
    spans.push(span);
  }

  // --- Step 4: Budget allocation with baseline suppression ---
  // Compute the fraction of total mass attributable to curvature.  When this is high, it means
  // the path has a mix of curved and straight regions and the arc-length baseline would waste
  // samples on the straight parts.  We smoothly suppress the baseline contribution to budget
  // allocation so that tight budgets send all free samples to curved spans.
  let total_arc_length_mass: f32 = spans.iter().map(|s| s.arc_length_mass).sum();
  let total_curvature_mass: f32 = spans.iter().map(|s| s.curvature_mass).sum();
  let total_mass = total_arc_length_mass + total_curvature_mass;

  let curvature_ratio = if total_mass > 0.0 {
    total_curvature_mass / total_mass
  } else {
    0.0
  };

  // baseline_factor: 1.0 = keep full arc-length baseline (current behavior),
  //                  0.0 = fully suppress it (curvature-only allocation).
  // Smoothstep transitions between LOW and HIGH curvature ratios.
  let baseline_factor = 1.0
    - smoothstep(
      BASELINE_SUPPRESSION_LOW,
      BASELINE_SUPPRESSION_HIGH,
      curvature_ratio,
    );

  let effective_masses: Vec<f32> = spans
    .iter()
    .map(|s| s.curvature_mass + baseline_factor * s.arc_length_mass)
    .collect();

  let allocations = distribute_budget(free_budget, &effective_masses);

  if ADAPTIVE_SAMPLER_DEBUG {
    ::log::info!(
      "adaptive_sampler: target={} mandatory={} free_budget={} n_spans={}",
      target_count,
      mandatory_count,
      free_budget,
      n_spans
    );
    ::log::info!(
      "  total_arc_mass={total_arc_length_mass:.4} total_curv_mass={total_curvature_mass:.4} \
       curvature_ratio={curvature_ratio:.4} baseline_factor={baseline_factor:.4}",
    );
    for (i, (span, (&eff_mass, &alloc))) in spans
      .iter()
      .zip(effective_masses.iter().zip(allocations.iter()))
      .enumerate()
    {
      let span_curv_ratio = if span.mass > 0.0 {
        span.curvature_mass / span.mass
      } else {
        0.0
      };
      ::log::info!(
        "  span[{i:02}] t=[{:.4},{:.4}] arc={:.4} curv={:.4} curv_ratio={span_curv_ratio:.3} \
         eff_mass={eff_mass:.4} alloc={alloc}",
        span.t_start,
        span.t_end,
        span.arc_length_mass,
        span.curvature_mass,
      );
    }
  }

  // --- Step 5: Emit output ---
  // Each span contributes: its start t (mandatory) + interior samples from center-of-mass
  // placement. 1.0 is intentionally not added (API contract: output is in [0, 1)).
  let mut result: Vec<f32> = Vec::with_capacity(target_count);
  for (i, span) in spans.iter().enumerate() {
    result.push(boundaries[i]);
    result.extend(span.sample_internal(allocations[i], min_seg_len));
  }

  result.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
  result.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
  result.truncate(target_count);

  Ok(result)
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::f32::consts::PI;

  fn circle_profile(t: f32) -> Vec2 {
    let angle = t * 2.0 * PI;
    Vec2::new(angle.cos(), angle.sin())
  }

  fn superellipse_profile(exponent: f32) -> impl Fn(f32) -> Vec2 {
    move |t: f32| {
      let angle = t * 2.0 * PI;
      let cos_a = angle.cos();
      let sin_a = angle.sin();

      // Superellipse formula: |x|^n + |y|^n = 1
      // Parametric form with signed power
      let x = cos_a.abs().powf(2.0 / exponent) * cos_a.signum();
      let y = sin_a.abs().powf(2.0 / exponent) * sin_a.signum();

      Vec2::new(x, y)
    }
  }

  fn helix_3d(t: f32) -> Vec3 {
    let angle = t * 4.0 * PI; // Two full turns
    Vec3::new(angle.cos(), angle.sin(), t * 2.0)
  }

  #[test]
  fn test_adaptive_sample_basic() {
    let result = adaptive_sample(10, &[0.0, 1.0], circle_profile, 1e-5);

    assert_eq!(result.len(), 10);
    assert!(result[0] >= 0.0);
    assert!(result.last().unwrap() < &1.0);

    // Verify sorted
    for &[a, b] in result.array_windows::<2>() {
      assert!(a < b, "Results should be sorted");
    }
  }

  #[test]
  fn test_adaptive_sample_circle_roughly_uniform() {
    // For a circle (constant curvature), samples should be roughly uniform
    let result = adaptive_sample(8, &[0.0, 1.0], circle_profile, 1e-5);

    assert_eq!(result.len(), 8);

    // Check that gaps are reasonably uniform (within 2x of each other)
    let mut gaps: Vec<f32> = Vec::new();
    for &[a, b] in result.array_windows::<2>() {
      let next = b;
      let current = a;
      gaps.push(next - current);
    }

    let min_gap = gaps.iter().copied().fold(f32::INFINITY, f32::min);
    let max_gap = gaps.iter().copied().fold(0.0, f32::max);

    // For a circle, gaps should be within 3x of each other
    assert!(
      max_gap < min_gap * 3.0,
      "Circle gaps should be roughly uniform: min={min_gap}, max={max_gap}"
    );
  }

  #[test]
  fn test_adaptive_sample_superellipse_concentrates_at_corners() {
    // High-exponent superellipse has sharp corners at t=0.125, 0.375, 0.625, 0.875
    // (corresponding to angles 45, 135, 225, 315 degrees)
    let profile = superellipse_profile(8.0);
    let result = adaptive_sample(20, &[0.0, 1.0], profile, 1e-5);

    assert_eq!(result.len(), 20);

    // Verify that the algorithm produces non-uniform sampling
    // by checking that the gaps between samples vary significantly.
    // For a high-exponent superellipse, gaps near corners should be smaller
    // than gaps along the flat sides.
    let mut gaps: Vec<f32> = Vec::new();
    for &[a, b] in result.array_windows::<2>() {
      gaps.push(b - a);
    }

    let min_gap = gaps.iter().copied().fold(f32::INFINITY, f32::min);
    let max_gap = gaps.iter().copied().fold(0.0, f32::max);

    // For a superellipse, the max gap should be significantly larger than min gap
    // because the algorithm concentrates samples in high-curvature regions (corners)
    // and spreads them out in low-curvature regions (flat sides)
    assert!(
      max_gap > min_gap * 1.5,
      "Expected non-uniform gap distribution for superellipse: min={min_gap}, max={max_gap}"
    );
  }

  #[test]
  fn test_adaptive_sample_respects_critical_points() {
    // Critical points should always be included in output
    let critical_points = vec![0.0, 0.25, 0.5, 0.75, 1.0];
    let result = adaptive_sample(10, &critical_points, circle_profile, 1e-5);

    assert_eq!(result.len(), 10);

    // All critical points except 1.0 should be in the result
    for &cp in &[0.0, 0.25, 0.5, 0.75] {
      assert!(
        result.iter().any(|&t| (t - cp).abs() < 1e-5),
        "Critical point {cp} should be in result"
      );
    }
  }

  #[test]
  fn test_adaptive_sample_min_segment_length() {
    // With a large min_segment_length, subdivision should stop early
    let result = adaptive_sample(100, &[0.0, 1.0], circle_profile, 0.2);

    // With min_segment_length of 0.2, we can have at most ~5 segments (1.0 / 0.2)
    // So we can't get 100 samples
    assert!(
      result.len() < 100,
      "Min segment length should limit subdivision"
    );
  }

  #[test]
  fn test_adaptive_sample_target_count() {
    for target in [3, 5, 10, 20, 50] {
      let result = adaptive_sample(target, &[0.0, 1.0], circle_profile, 1e-5);
      assert_eq!(
        result.len(),
        target,
        "Should return exactly target_count samples"
      );
    }
  }

  #[test]
  fn test_adaptive_sample_empty() {
    let result = adaptive_sample(0, &[0.0, 1.0], circle_profile, 1e-5);
    assert!(result.is_empty());
  }

  #[test]
  fn test_adaptive_sample_single() {
    let result = adaptive_sample(1, &[0.0, 1.0], circle_profile, 1e-5);
    assert_eq!(result.len(), 1);
    assert!((result[0] - 0.0).abs() < 1e-5);
  }

  #[test]
  fn test_adaptive_sample_3d_helix() {
    // Test that 3D sampling works with a helix
    let result = adaptive_sample(15, &[0.0, 1.0], helix_3d, 1e-5);

    assert_eq!(result.len(), 15);
    assert!(result[0] >= 0.0);
    assert!(result.last().unwrap() < &1.0);

    // Verify sorted
    for &[a, b] in result.array_windows::<2>() {
      assert!(a < b, "Results should be sorted");
    }
  }

  #[test]
  fn test_adaptive_sample_3d_with_sharp_turn() {
    // A path with a sharp turn should concentrate samples at the turn
    fn sharp_turn(t: f32) -> Vec3 {
      if t < 0.5 {
        Vec3::new(t * 2.0, 0.0, 0.0)
      } else {
        Vec3::new(1.0, (t - 0.5) * 2.0, 0.0)
      }
    }

    let result = adaptive_sample(10, &[0.0, 1.0], sharp_turn, 1e-5);

    assert_eq!(result.len(), 10);

    // Should have a sample close to t=0.5 (the turn point)
    let has_sample_near_turn = result.iter().any(|&t| (t - 0.5).abs() < 0.1);
    assert!(
      has_sample_near_turn,
      "Should have sample near turn at t=0.5"
    );
  }

  /// Simulates a circle-union-skinny-rectangle path: two semicircular arcs connected by two
  /// long straight segments ("wings").  With a tight budget (16 samples, 8 critical points),
  /// the straight wings should receive zero extra samples — all free budget should go to the
  /// arcs where curvature actually exists.
  #[test]
  fn test_baseline_suppression_straight_wings_get_no_extras() {
    // Critical points at 0/8, 1/8, ..., 7/8 (plus implicit 1.0 = 0.0 wrap).
    let cps: Vec<f32> = (0..8).map(|i| i as f32 / 8.0).collect();

    // Path: alternating arc and straight segments.
    // Spans [0, 1/8], [2/8, 3/8], [4/8, 5/8], [6/8, 7/8] are semicircular arcs.
    // Spans [1/8, 2/8], [3/8, 4/8], [5/8, 6/8], [7/8, 1.0] are straight lines.
    fn arc_straight_path(t: f32) -> Vec2 {
      let phase = t * 8.0; // 0..8
      let span = (phase.floor() as usize).min(7);
      let local = phase - span as f32; // 0..1 within span

      match span {
        // Arc spans: semicircle with radius 0.5, different center per arc
        0 => {
          // Top-right arc: from (1, 0.5) curving to (0.5, 1)
          let angle = local * std::f32::consts::FRAC_PI_2;
          Vec2::new(1.0 - 0.5 * angle.sin(), 0.5 + 0.5 * angle.cos())
        }
        2 => {
          // Top-left arc: from (-0.5, 1) curving to (-1, 0.5)
          let angle = local * std::f32::consts::FRAC_PI_2;
          Vec2::new(-0.5 - 0.5 * angle.cos(), 1.0 - 0.5 * angle.sin())
        }
        4 => {
          // Bottom-left arc: from (-1, -0.5) curving to (-0.5, -1)
          let angle = local * std::f32::consts::FRAC_PI_2;
          Vec2::new(-1.0 + 0.5 * angle.sin(), -0.5 - 0.5 * angle.cos())
        }
        6 => {
          // Bottom-right arc: from (0.5, -1) curving to (1, -0.5)
          let angle = local * std::f32::consts::FRAC_PI_2;
          Vec2::new(0.5 + 0.5 * angle.cos(), -1.0 + 0.5 * angle.sin())
        }
        // Straight spans: linear interpolation
        1 => {
          // From end of arc0 to start of arc2
          let start = Vec2::new(0.5, 1.0);
          let end = Vec2::new(-0.5, 1.0);
          start + (end - start) * local
        }
        3 => {
          // From end of arc2 to start of arc4
          let start = Vec2::new(-1.0, 0.5);
          let end = Vec2::new(-1.0, -0.5);
          start + (end - start) * local
        }
        5 => {
          // From end of arc4 to start of arc6
          let start = Vec2::new(-0.5, -1.0);
          let end = Vec2::new(0.5, -1.0);
          start + (end - start) * local
        }
        7 => {
          // From end of arc6 to start of arc0
          let start = Vec2::new(1.0, -0.5);
          let end = Vec2::new(1.0, 0.5);
          start + (end - start) * local
        }
        _ => unreachable!(),
      }
    }

    let target = 16;
    let result = adaptive_sample(target, &cps, arc_straight_path, 1e-5);

    assert_eq!(
      result.len(),
      target,
      "Should return exactly {target} samples"
    );

    // With 8 CPs (boundaries at 0/8..7/8 + 1.0), there are 8 spans and 8 mandatory samples.
    // Free budget = 16 - 8 = 8.  The 4 arc spans have curvature; the 4 straight spans don't.
    //
    // With baseline suppression, the straight spans should get 0 extra samples.
    // Count samples that fall strictly inside each straight span.
    let straight_spans = [
      (1.0 / 8.0, 2.0 / 8.0),
      (3.0 / 8.0, 4.0 / 8.0),
      (5.0 / 8.0, 6.0 / 8.0),
      (7.0 / 8.0, 1.0),
    ];

    let mut extras_in_straight = 0;
    for &(lo, hi) in &straight_spans {
      for &t in &result {
        if t > lo + 1e-5 && t < hi - 1e-5 {
          extras_in_straight += 1;
        }
      }
    }

    assert_eq!(
      extras_in_straight, 0,
      "Straight spans should receive no extra samples when budget is tight, but got \
       {extras_in_straight}"
    );

    // Verify the arcs each got ~2 extra samples (8 free / 4 arcs = 2 each)
    let arc_spans = [
      (0.0, 1.0 / 8.0),
      (2.0 / 8.0, 3.0 / 8.0),
      (4.0 / 8.0, 5.0 / 8.0),
      (6.0 / 8.0, 7.0 / 8.0),
    ];

    let mut extras_in_arcs = 0;
    for &(lo, hi) in &arc_spans {
      for &t in &result {
        if t > lo + 1e-5 && t < hi - 1e-5 {
          extras_in_arcs += 1;
        }
      }
    }

    assert_eq!(
      extras_in_arcs, 8,
      "All 8 free samples should go to arc spans, but got {extras_in_arcs}"
    );
  }

  /// Verify that `distribute_samples_by_mass` allocates proportionally and sums correctly.
  #[test]
  fn test_distribute_samples_by_mass_proportional() {
    // Two spans: one is a semicircle (lots of curvature), one is a straight line (none).
    // With a tight budget, the arc span should receive more samples than the straight one.
    let arc_sampler: fn(f32) -> Vec2 = |t: f32| -> Vec2 {
      let angle = t * PI;
      Vec2::new(angle.cos(), angle.sin())
    };
    let line_sampler: fn(f32) -> Vec2 = |t: f32| -> Vec2 { Vec2::new(t, 0.0) };

    let free_budget = 10usize;
    let allocs =
      distribute_samples_by_mass::<Vec2, _>(free_budget, &[arc_sampler, line_sampler], 64);

    assert_eq!(allocs.len(), 2);
    assert_eq!(
      allocs.iter().sum::<usize>(),
      free_budget,
      "allocations must sum to free_budget"
    );

    // Arc span has curvature; straight span does not.  Arc should receive >= straight.
    assert!(
      allocs[0] >= allocs[1],
      "arc span should receive at least as many samples as straight span: {allocs:?}"
    );
  }

  /// Verify that `distribute_samples_by_mass` handles zero free_budget gracefully.
  #[test]
  fn test_distribute_samples_by_mass_zero_budget() {
    let sampler = |t: f32| Vec2::new(t, 0.0);
    let allocs = distribute_samples_by_mass::<Vec2, _>(0, &[sampler, sampler], 64);
    assert_eq!(allocs, vec![0, 0]);
  }

  /// Arc-length parameterized polyline through `points`: its joint `t`s and a batched sampler.
  fn polyline(
    points: &[Vec2],
  ) -> (
    Vec<f32>,
    impl Fn(&[f32]) -> Result<Vec<Vec2>, std::convert::Infallible> + '_,
  ) {
    let mut cum = vec![0.0f32];
    for w in points.windows(2) {
      cum.push(cum.last().unwrap() + (w[1] - w[0]).norm());
    }
    let total = *cum.last().unwrap();
    let joints: Vec<f32> = cum.iter().map(|c| c / total).collect();
    let sample = move |ts: &[f32]| {
      Ok(
        ts.iter()
          .map(|&t| {
            let d = t.clamp(0., 1.) * total;
            let i = cum.partition_point(|&c| c < d).clamp(1, cum.len() - 1);
            let f = ((d - cum[i - 1]) / (cum[i] - cum[i - 1])).clamp(0., 1.);
            points[i - 1] + (points[i] - points[i - 1]) * f
          })
          .collect(),
      )
    };
    (joints, sample)
  }

  fn uniform_and_polyline(target: usize, initial: &[f32], points: &[Vec2]) -> (Vec<f32>, Vec<f32>) {
    let (joints, sample) = polyline(points);
    let uniform = adaptive_sample_batched(target, initial, &sample, 1e-5, None).unwrap();
    let exact = adaptive_sample_batched(target, initial, &sample, 1e-5, Some(&joints)).unwrap();
    assert_eq!(uniform.len(), exact.len());
    (uniform, exact)
  }

  #[test]
  fn polyline_grid_agrees_with_uniform_grid() {
    let v = Vec2::new;
    // Straight spans (every corner critical): identical placement.
    let square = [v(0., 0.), v(1., 0.), v(1., 1.), v(0., 1.), v(0., 0.)];
    let (u, e) = uniform_and_polyline(20, &[0., 0.25, 0.5, 0.75, 1.], &square);
    for (a, b) in u.iter().zip(&e) {
      assert!((a - b).abs() < 1e-5, "{u:?} vs {e:?}");
    }

    // An uncritical right angle at t=0.5 attracts a sample in both, at the same place.
    let l = [v(0., 0.), v(1., 0.), v(1., 1.)];
    let (u, e) = uniform_and_polyline(9, &[0., 1.], &l);
    let nearest = |ts: &[f32]| ts.iter().map(|t| (t - 0.5).abs()).fold(1., f32::min);
    assert!(nearest(&u) < 0.03 && nearest(&e) < 0.03, "{u:?} vs {e:?}");
    for (a, b) in u.iter().zip(&e) {
      assert!((a - b).abs() < 1. / 9., "{u:?} vs {e:?}");
    }

    // A fine jittered circle: every sample within one spacing of the uniform grid's.
    let n = 400;
    let mut seed = 7u32;
    let mut jitter = || {
      seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
      (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    };
    let circle: Vec<Vec2> = (0..=n)
      .map(|i| {
        let a = i as f32 / n as f32 * 2. * PI;
        let r = if i == n { 1. } else { 1. + 0.02 * jitter() };
        v(a.cos() * r, a.sin() * r)
      })
      .collect();
    let (u, e) = uniform_and_polyline(48, &[0., 1.], &circle);
    for (a, b) in u.iter().zip(&e) {
      assert!((a - b).abs() < 1. / 48., "{u:?} vs {e:?}");
    }
  }

  #[test]
  fn polyline_span_preserves_fine_corner_curvature() {
    // A finely-discretized 90° rounded corner on a large rectangle must keep the same curvature
    // mass as a coarse one (no suppression when joint spacing < 2 * uniform step).
    let mut fine = vec![Vec2::new(0., 0.), Vec2::new(10., 0.)];
    for i in 1..90 {
      let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::FRAC_PI_2 / 90.;
      fine.push(Vec2::new(10. + 0.2 * a.cos(), 0.2 + 0.2 * a.sin()));
    }
    fine.push(Vec2::new(10.2, 0.2));
    fine.push(Vec2::new(10.2, 4.2));
    let (joints, sample) = polyline(&fine);
    let ts = adaptive_sample_batched(16, &[0., 1.], &sample, 1e-5, Some(&joints)).unwrap();
    // Corner sits near t ≈ 10 / 14.3 ≈ 0.70..0.72; several samples must land in the bend.
    let in_corner = ts.iter().filter(|&&t| (0.68..=0.74).contains(&t)).count();
    assert!(
      in_corner >= 3,
      "expected samples in tight corner, got {ts:?}"
    );
  }
}
