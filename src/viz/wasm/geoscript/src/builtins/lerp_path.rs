use std::rc::Rc;

use fxhash::FxHashMap;

use crate::{
  builtins::trace_path::expect_path,
  path::{lazy::LerpPath, Path},
  seq::EagerSeq,
  ArgRef, ErrorStack, EvalCtx, Sym, Value,
};

pub fn lerp_paths_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let path_a = expect_path(arg_refs[0].resolve(args, kwargs), "lerp_paths")?;
  let path_b = expect_path(arg_refs[1].resolve(args, kwargs), "lerp_paths")?;
  let mix = arg_refs[2]
    .resolve(args, kwargs)
    .as_float()
    .ok_or_else(|| ErrorStack::new("lerp_paths: `mix` must be a number"))?
    .clamp(0.0, 1.0);
  let sample_count = arg_refs[3]
    .resolve(args, kwargs)
    .as_int()
    .ok_or_else(|| ErrorStack::new("lerp_paths: `sample_count` must be an integer"))?
    as usize;

  let lerp = |a: &Rc<Path>, b: &Rc<Path>| {
    Rc::new(Path::lazy(Rc::new(LerpPath::new(
      Rc::clone(a),
      Rc::clone(b),
      mix,
      sample_count,
    ))))
  };
  let (subs_a, subs_b) = (path_a.subpaths(), path_b.subpaths());
  if subs_a.len() == 1 && subs_b.len() == 1 {
    return Ok(Value::Path(lerp(path_a, path_b)));
  }
  if subs_a.len() != subs_b.len() {
    return Err(ErrorStack::new(format!(
      "lerp_paths: subpath counts differ ({} vs {}); multi-subpath inputs are lerped pairwise",
      subs_a.len(),
      subs_b.len()
    )));
  }
  let pairs = subs_a
    .iter()
    .zip(&subs_b)
    .map(|(a, b)| lerp(a, b))
    .collect();
  Ok(Value::Path(Rc::new(Path::group_items(
    pairs,
    path_a.fill_rule.or(path_b.fill_rule),
    ctx,
  )?)))
}

/// `p` restarted where it best matches `r` at equal `t` (least squares over a cyclic shift).
pub(crate) fn align_one(p: &Rc<Path>, r: &Rc<Path>, ctx: &EvalCtx) -> Result<Rc<Path>, ErrorStack> {
  const N: usize = 256;
  let closed = match p.subpath_topology() {
    Some(t) => t.iter().all(|t| t.closed),
    None => (p.eval_at(0., ctx)? - p.eval_at(1., ctx)?).norm() < 1e-4,
  };
  if !closed {
    return Ok(Rc::clone(p));
  }
  let ts: Vec<f32> = (0..N).map(|i| i as f32 / N as f32).collect();
  let (mut a, mut b) = (p.eval_many(&ts, ctx)?, r.eval_many(&ts, ctx)?);
  // Mean-center so alignment is translation-invariant and avoids f32 cancellation far from origin.
  let mean_a = a.iter().copied().sum::<crate::Vec2>() / N as f32;
  let mean_b = b.iter().copied().sum::<crate::Vec2>() / N as f32;
  for v in &mut a {
    *v -= mean_a;
  }
  for v in &mut b {
    *v -= mean_b;
  }
  let score: Vec<f32> = (0..N)
    .map(|j| (0..N).map(|i| a[(i + j) % N].dot(&b[i])).sum())
    .collect();
  let best = (0..N)
    .max_by(|&i, &j| score[i].total_cmp(&score[j]))
    .unwrap();
  let energy: f32 = a.iter().chain(&b).map(|v| v.norm_squared()).sum();
  // near-ties (a circle onto a circle) keep the existing start
  if score[best] - score[0] <= 1e-5 * energy {
    return Ok(Rc::clone(p));
  }
  let (lo, hi) = (score[(best + N - 1) % N], score[(best + 1) % N]);
  let curv = lo - 2. * score[best] + hi;
  let frac = if curv < 0. {
    0.5 * (lo - hi) / curv
  } else {
    0.
  };
  let mut shift = ((best as f32 + frac) / N as f32).rem_euclid(1.);
  let cyclic = |c: f32| ((c - shift).abs()).min(1. - (c - shift).abs());
  if let Some(c) = p
    .critical_t_values()
    .into_iter()
    .min_by(|&x, &y| cyclic(x).total_cmp(&cyclic(y)))
    .filter(|&c| cyclic(c) < 1. / N as f32)
  {
    shift = c;
  }
  if shift < 1e-6 || shift > 1. - 1e-6 {
    return Ok(Rc::clone(p));
  }
  Ok(Rc::new(p.start_shifted(shift)))
}

pub fn align_start_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let reference = expect_path(arg_refs[0].resolve(args, kwargs), "align_start")?;
  let path = expect_path(arg_refs[1].resolve(args, kwargs), "align_start")?;
  let (subs, refs) = (path.subpaths(), reference.subpaths());
  if subs.len() != refs.len() {
    return Err(ErrorStack::new(format!(
      "align_start: subpath counts differ ({} vs {}); subpaths are aligned pairwise",
      subs.len(),
      refs.len()
    )));
  }
  if subs.len() == 1 && Rc::ptr_eq(&subs[0], path) {
    return Ok(Value::Path(align_one(path, &refs[0], ctx)?));
  }
  let aligned = subs
    .iter()
    .zip(&refs)
    .map(|(p, r)| align_one(p, r, ctx))
    .collect::<Result<_, _>>()?;
  Ok(Value::Path(Rc::new(Path::group_items(
    aligned,
    path.fill_rule,
    ctx,
  )?)))
}

pub fn critical_points_impl(
  _ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let path = expect_path(arg_refs[0].resolve(args, kwargs), "critical_points")?;
  let values: Vec<Value> = path
    .critical_t_values()
    .into_iter()
    .map(Value::Float)
    .collect();
  Ok(Value::Sequence(Rc::new(EagerSeq::new(values))))
}
