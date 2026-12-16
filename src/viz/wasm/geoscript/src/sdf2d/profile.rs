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
  /// Previous ring's loop boxes, and one point on each loop.
  prev: Option<(Vec<[V; 2]>, Vec<V>)>,
}

/// A loop's box, the key it is matched to the previous ring's by: centroids alone cannot tell a
/// shape from a hole centered in it.
fn bounds(pts: &[V]) -> [V; 2] {
  pts
    .iter()
    .fold([pts[0], pts[0]], |[lo, hi], p| [lo.inf(p), hi.sup(p)])
}

/// Restarts a loop at its rightmost point, so a ring with nothing to align to starts where a
/// `circle` does.
fn rightmost_first(mut l: Loop) -> Loop {
  let i = (0..l.pts.len())
    .max_by(|&a, &b| l.pts[a].x.total_cmp(&l.pts[b].x))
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
    let loops = self.trace(f)?;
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
    let hints = self.prev.as_ref().map_or(&[][..], |p| &p.1[..]);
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
    if let Some((prev_boxes, _)) = self.prev.take().filter(|(b, _)| b.len() == loops.len()) {
      // greedy nearest-box matching: tracing orders loops by area, which can swap
      let gap = |a: &[V; 2], b: &[V; 2]| (a[0] - b[0]).norm() + (a[1] - b[1]).norm();
      let mut order = Vec::with_capacity(loops.len());
      for pb in &prev_boxes {
        let j = (0..loops.len())
          .filter(|j| !order.contains(j))
          .min_by(|&a, &b| gap(&boxes[a], pb).total_cmp(&gap(&boxes[b], pb)))
          .unwrap();
        order.push(j);
      }
      let mut taken: Vec<Option<Loop>> = loops.into_iter().map(Some).collect();
      loops = order.iter().map(|&j| taken[j].take().unwrap()).collect();
      boxes = order.iter().map(|&j| boxes[j]).collect();
    }
    // a corner makes a poor seed (its normal is ambiguous), so take the longest chord's middle
    let on_loops: Vec<V> = loops
      .iter()
      .map(|l| {
        let n = l.pts.len();
        let i = (0..n)
          .max_by(|&a, &b| {
            let len = |i: usize| (l.pts[(i + 1) % n] - l.pts[i]).norm_squared();
            len(a).total_cmp(&len(b))
          })
          .unwrap();
        (l.pts[i] + l.pts[(i + 1) % n]) * 0.5
      })
      .collect();
    self.prev = Some((boxes, on_loops));
    Ok(loops)
  }
}
