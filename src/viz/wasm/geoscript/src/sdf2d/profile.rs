//! `sdf2d` profiles for `rail_sweep`. Each ring's outline is traced only finely enough to place
//! that ring's samples (they are projected onto the exact zero set afterwards), and its loops are
//! matched and start-aligned to the previous ring's so rings correspond the way a chain of
//! `align_start` calls would make them.

use std::rc::Rc;

use super::{
  loops_to_path,
  trace::{Loop, Opts},
  Sdf2d, V,
};
use crate::{builtins::lerp_path::align_one, path::Path, ErrorStack, EvalCtx, Value};

/// `sdf_to_path`'s default.
const CREASE_DEGREES: f32 = 8.;

/// Seed quadtree resolution once the previous ring's loops seed the tracing: it then only has to
/// notice loops that appeared since, which `rail_sweep` rejects anyway.
const WARM_SEED_DIV: f64 = 32.;

pub(crate) struct ProfileTracer {
  angle_tol: f32,
  prev_path: Option<Rc<Path>>,
  /// Previous ring's loop boxes, winding signs (true = CCW/outer), and one point on each loop.
  prev: Option<(Vec<[V; 2]>, Vec<bool>, Vec<V>)>,
}

/// A loop's box, the key it is matched to the previous ring's by: centroids alone cannot tell a
/// shape from a hole centered in it.
fn bounds(pts: &[V]) -> [V; 2] {
  pts
    .iter()
    .fold([pts[0], pts[0]], |[lo, hi], p| [lo.inf(p), hi.sup(p)])
}

fn signed_area(pts: &[V]) -> f64 {
  let n = pts.len();
  (0..n)
    .map(|i| {
      let (a, b) = (pts[i], pts[(i + 1) % n]);
      a.x * b.y - a.y * b.x
    })
    .sum::<f64>()
}

/// Restarts a loop at its rightmost point (breaking near-ties on a vertical edge in favor of an
/// anchor, then highest y), so a ring with nothing to align to starts cleanly without creating a
/// sliver next to a corner.
fn rightmost_first(mut l: Loop) -> Loop {
  let [lo, hi] = bounds(&l.pts);
  let tol = 1e-5 * (hi - lo).max().max(1e-12);
  let max_x = l.pts.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
  let i = (0..l.pts.len())
    .max_by(|&a, &b| {
      let (pa, pb) = (l.pts[a], l.pts[b]);
      let near_a = max_x - pa.x <= tol;
      let near_b = max_x - pb.x <= tol;
      near_a.cmp(&near_b).then_with(|| {
        if near_a {
          l.anchors[a]
            .cmp(&l.anchors[b])
            .then_with(|| pa.y.total_cmp(&pb.y))
        } else {
          pa.x.total_cmp(&pb.x)
        }
      })
    })
    .unwrap();
  l.pts.rotate_left(i);
  l.anchors.rotate_left(i);
  l
}

impl ProfileTracer {
  /// `samples` is the most any loop of a ring gets.
  pub(crate) fn new(ctx: &EvalCtx, samples: usize) -> Self {
    let ambient = ctx.resolve_curve_angle_degrees(&Value::Nil);
    Self {
      angle_tol: (360. / samples as f32).min(20.).max(ambient).to_radians(),
      prev_path: None,
      prev: None,
    }
  }

  pub(crate) fn next(&mut self, f: &Sdf2d, ctx: &EvalCtx) -> Result<Rc<Path>, ErrorStack> {
    let mut loops = self.trace(f)?;
    if self.prev_path.is_none() {
      // On the first ring, if a loop has corners, start at one so t=0 does not waste a sample on
      // an arbitrary seam while subsequent rings track continuously via `align_one`.
      for l in &mut loops {
        if let Some(i) = l.anchors.iter().position(|&a| a) {
          l.pts.rotate_left(i);
          l.anchors.rotate_left(i);
        }
      }
    }
    let path = Rc::new(loops_to_path(loops.into_iter().map(|l| (l.pts, l.anchors))));
    let path = match self
      .prev_path
      .take()
      .filter(|p| p.subpaths().len() == path.subpaths().len())
    {
      Some(prev_path) => {
        let mut aligned = path
          .subpaths()
          .iter()
          .zip(&prev_path.subpaths())
          .map(|(p, r)| align_one(p, r, ctx))
          .collect::<Result<Vec<_>, _>>()?;
        if aligned.len() == 1 {
          aligned.pop().unwrap()
        } else {
          Rc::new(Path::group_items(aligned, path.fill_rule, ctx)?)
        }
      }
      None => path,
    };
    self.prev_path = Some(Rc::clone(&path));
    Ok(path)
  }

  /// This ring's loops, matched in order to the previous ring's.
  pub(crate) fn trace(&mut self, f: &Sdf2d) -> Result<Vec<Loop>, ErrorStack> {
    let angle_tol = self.angle_tol as f64;
    let hints = self.prev.as_ref().map_or(&[][..], |p| &p.2[..]);
    let opts = Opts {
      step_div: (2. / angle_tol).min(60.),
      seed_div: if hints.is_empty() {
        256.
      } else {
        WARM_SEED_DIV
      },
      hints,
    };
    let mut loops: Vec<Loop> = f
      .trace_loops(self.angle_tol, CREASE_DEGREES, &opts)?
      .into_iter()
      .map(rightmost_first)
      .collect();
    let mut boxes: Vec<[V; 2]> = loops.iter().map(|l| bounds(&l.pts)).collect();
    let mut windings: Vec<bool> = loops.iter().map(|l| signed_area(&l.pts) > 0.).collect();
    let mut prev_hints: Option<Vec<V>> = None;
    if let Some((prev_boxes, prev_windings, hints)) =
      self.prev.take().filter(|(b, _, _)| b.len() == loops.len())
    {
      // Globally-sorted nearest-box matching restricted to matching winding signs (so an outer
      // loop never gets paired with an expanding/shrinking thin hole).
      let gap = |a: &[V; 2], b: &[V; 2]| (a[0] - b[0]).norm() + (a[1] - b[1]).norm();
      let n = loops.len();
      let mut pairs: Vec<(f64, usize, usize)> = Vec::with_capacity(n * n);
      for i in 0..n {
        for j in 0..n {
          if windings[j] == prev_windings[i] {
            pairs.push((gap(&boxes[j], &prev_boxes[i]), i, j));
          }
        }
      }
      pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
      let mut order = vec![usize::MAX; n];
      let mut used = vec![false; n];
      for (_, i, j) in pairs {
        if order[i] == usize::MAX && !used[j] {
          order[i] = j;
          used[j] = true;
        }
      }
      // Fallback for any unmatched index (only if winding counts changed, which rail_sweep rejects)
      for slot in &mut order {
        if *slot == usize::MAX {
          let j = used.iter().position(|&u| !u).unwrap();
          *slot = j;
          used[j] = true;
        }
      }
      let mut taken: Vec<Option<Loop>> = loops.into_iter().map(Some).collect();
      loops = order.iter().map(|&j| taken[j].take().unwrap()).collect();
      boxes = order.iter().map(|&j| boxes[j]).collect();
      windings = order.iter().map(|&j| windings[j]).collect();
      prev_hints = Some(hints);
    }
    // Keep each loop's previous seed projected onto the new outline so tracer phase evolves
    // continuously across rings (re-picking longest-chord midpoint every ring shifts phase by
    // half a step each ring, causing washboard ripples). Fall back to longest-chord midpoint
    // on ring 0, topology changes, or if the projected hint drifts near a corner.
    let longest_mid = |l: &Loop| {
      let n = l.pts.len();
      let i = (0..n)
        .max_by(|&a, &b| {
          let len = |i: usize| (l.pts[(i + 1) % n] - l.pts[i]).norm_squared();
          len(a).total_cmp(&len(b))
        })
        .unwrap();
      (l.pts[i] + l.pts[(i + 1) % n]) * 0.5
    };
    let on_loops: Vec<V> = loops
      .iter()
      .enumerate()
      .map(|(li, l)| {
        if let Some(prev) = prev_hints.as_ref().and_then(|hs| hs.get(li)).copied() {
          let proj = f.project(crate::Vec2::new(prev.x as f32, prev.y as f32));
          let p = V::new(proj.x as f64, proj.y as f64);
          let [lo, hi] = boxes[li];
          let scale = (hi - lo).max().max(1e-12);
          let near_anchor = l
            .pts
            .iter()
            .zip(&l.anchors)
            .any(|(&q, &a)| a && (q - p).norm() < 0.02 * scale);
          let on_this_loop = l.pts.iter().any(|&q| (q - p).norm() < 0.25 * scale);
          if !near_anchor && on_this_loop && f.root.eval(p).d.abs() < 1e-4 * scale {
            return p;
          }
        }
        longest_mid(l)
      })
      .collect();
    self.prev = Some((boxes, windings, on_loops));
    Ok(loops)
  }
}
