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
  /// Previous ring's outline, loop centroids, and one point on each loop.
  prev: Option<(Rc<Path>, Vec<V>, Vec<V>)>,
}

fn centroid(pts: &[V]) -> V {
  pts.iter().sum::<V>() / pts.len() as f64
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
      prev: None,
    }
  }

  pub(crate) fn next(&mut self, f: &Sdf2d, ctx: &EvalCtx) -> Result<Rc<Path>, ErrorStack> {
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
    let mut centroids: Vec<V> = loops.iter().map(|l| centroid(&l.pts)).collect();
    let prev = self.prev.take().filter(|(_, c, _)| c.len() == loops.len());
    if let Some((_, prev_centroids, _)) = &prev {
      // greedy nearest-centroid matching: tracing orders loops by area, which can swap
      let mut order = Vec::with_capacity(loops.len());
      for pc in prev_centroids {
        let j = (0..loops.len())
          .filter(|j| !order.contains(j))
          .min_by(|&a, &b| {
            (centroids[a] - pc)
              .norm()
              .total_cmp(&(centroids[b] - pc).norm())
          })
          .unwrap();
        order.push(j);
      }
      let mut taken: Vec<Option<Loop>> = loops.into_iter().map(Some).collect();
      loops = order.iter().map(|&j| taken[j].take().unwrap()).collect();
      centroids = order.iter().map(|&j| centroids[j]).collect();
    }
    let on_loops: Vec<V> = loops.iter().map(|l| l.pts[0]).collect();
    let path = Rc::new(loops_to_path(loops.into_iter().map(|l| (l.pts, l.anchors))));
    let path = match &prev {
      Some((prev_path, ..)) => {
        let refs = prev_path.subpaths();
        let mut aligned = path
          .subpaths()
          .iter()
          .zip(&refs)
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
    self.prev = Some((Rc::clone(&path), centroids, on_loops));
    Ok(path)
  }
}
