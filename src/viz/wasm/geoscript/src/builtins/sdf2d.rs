use std::rc::Rc;

use fxhash::FxHashMap;
use nalgebra::Matrix3;

use crate::{
  builtins::trace_path::expect_path,
  path::FillRule,
  sdf2d::{
    smooth::{smooth_f32, Blend},
    Sdf2d,
  },
  ArgRef, ErrorStack, EvalCtx, Sym, Value, Vec2,
};

pub(crate) const SDF_PATH_DEF_IX: usize = 1;
pub(crate) const ADD_SDF_DEF_IX: usize = 21;
pub(crate) const SUB_SDF_DEF_IX: usize = 21;
pub(crate) const MIN_MAX_SDF_DEF_IX: usize = 9;
pub(crate) const LERP_SDF_DEF_IX: usize = 7;
pub(crate) const TRANSLATE_SDF_DEF_IX: usize = 10;
pub(crate) const ROT_SDF_DEF_IX: usize = 11;
pub(crate) const SCALE_SDF_DEF_IX: usize = 7;

fn wrap(sdf: Sdf2d) -> Result<Value, ErrorStack> {
  Ok(Value::Sdf2d(Rc::new(sdf)))
}

fn sdf(v: &Value) -> &Sdf2d {
  v.as_sdf2d().unwrap()
}

pub(crate) fn sdf_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let path = expect_path(arg_refs[0].resolve(args, kwargs), "sdf")?;
  let fill_rule = match arg_refs[1].resolve(args, kwargs) {
    Value::Nil => None,
    v => Some(FillRule::parse(v, "sdf")?),
  };
  let angle = ctx.resolve_curve_angle_degrees(arg_refs[2].resolve(args, kwargs));
  if angle <= 0. {
    return Err(ErrorStack::new(format!(
      "sdf: `curve_angle_degrees` must be > 0, found: {angle}"
    )));
  }
  wrap(Sdf2d::from_path(path, fill_rule, angle.to_radians(), ctx)?)
}

pub(crate) fn neg(val: &Value) -> Result<Value, ErrorStack> {
  wrap(sdf(val).neg())
}

/// `sdf + r`, `r + sdf`: shrink by `r`.
pub(crate) fn add(def_ix: usize, lhs: &Value, rhs: &Value) -> Result<Value, ErrorStack> {
  let (f, r) = if def_ix == ADD_SDF_DEF_IX {
    (lhs, rhs)
  } else {
    (rhs, lhs)
  };
  wrap(sdf(f).offset(-r.as_float().unwrap()))
}

/// `sdf - r` grows by `r`, `r - sdf` is its complement, `a - b` is the difference.
pub(crate) fn sub(def_ix: usize, lhs: &Value, rhs: &Value) -> Result<Value, ErrorStack> {
  wrap(match def_ix - SUB_SDF_DEF_IX {
    0 => sdf(lhs).offset(rhs.as_float().unwrap()),
    1 => sdf(rhs).offset(lhs.as_float().unwrap()).neg(),
    _ => sdf(lhs).max(&sdf(rhs).neg()),
  })
}

pub(crate) fn min_max<const MAX: bool>(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (a, b) = (
    sdf(arg_refs[0].resolve(args, kwargs)),
    sdf(arg_refs[1].resolve(args, kwargs)),
  );
  wrap(if MAX { a.max(b) } else { a.min(b) })
}

pub(crate) fn lerp(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let t = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
  let (a, b) = (
    sdf(arg_refs[1].resolve(args, kwargs)),
    sdf(arg_refs[2].resolve(args, kwargs)),
  );
  wrap(a.lerp(b, t))
}

pub(crate) fn translate(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let num = |ix: usize| arg_refs[ix].resolve(args, kwargs).as_float().unwrap();
  let (x, y, f) = if def_ix == TRANSLATE_SDF_DEF_IX {
    let o = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
    (o.x, o.y, &arg_refs[1])
  } else {
    (num(0), num(1), &arg_refs[2])
  };
  let m = Matrix3::new(1., 0., x, 0., 1., y, 0., 0., 1.);
  wrap(sdf(f.resolve(args, kwargs)).transformed(&m, "translate")?)
}

pub(crate) fn rot(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (sin, cos) = arg_refs[0]
    .resolve(args, kwargs)
    .as_float()
    .unwrap()
    .sin_cos();
  let m = Matrix3::new(cos, -sin, 0., sin, cos, 0., 0., 0., 1.);
  wrap(sdf(arg_refs[1].resolve(args, kwargs)).transformed(&m, "rot")?)
}

pub(crate) fn scale(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let s = arg_refs[0].resolve(args, kwargs);
  let (sx, sy) = match s.as_vec2() {
    Some(v) => (v.x, v.y),
    None => {
      let f = s.as_float().unwrap();
      (f, f)
    }
  };
  let m = Matrix3::new(sx, 0., 0., 0., sy, 0., 0., 0., 1.);
  wrap(sdf(arg_refs[1].resolve(args, kwargs)).transformed(&m, "scale")?)
}

pub(crate) fn sdf_to_path_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let f = sdf(arg_refs[0].resolve(args, kwargs));
  let crease = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
  let angle = ctx.resolve_curve_angle_degrees(arg_refs[2].resolve(args, kwargs));
  if angle <= 0. || crease <= 0. {
    return Err(ErrorStack::new(
      "sdf_to_path: `crease_angle_degrees` and `curve_angle_degrees` must be > 0",
    ));
  }
  Ok(Value::Path(Rc::new(f.to_path(angle.to_radians(), crease)?)))
}

pub(crate) fn smin_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  smooth_impl::<false>(def_ix, arg_refs, args, kwargs)
}

pub(crate) fn smax_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  smooth_impl::<true>(def_ix, arg_refs, args, kwargs)
}

fn smooth_impl<const MAX: bool>(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let name = if MAX { "smax" } else { "smin" };
  let arg = |ix: usize| arg_refs[ix].resolve(args, kwargs);
  let k = arg(2).as_float().unwrap();
  let kind = Blend::parse(arg(3).as_str().unwrap(), name)?;
  if def_ix == 0 {
    let (a, b) = (arg(0).as_float().unwrap(), arg(1).as_float().unwrap());
    return Ok(Value::Float(smooth_f32(kind, MAX, a, b, k)));
  }
  wrap(sdf(arg(0)).smooth(sdf(arg(1)), k, kind, MAX))
}

pub(crate) fn xor(a: &Value, b: &Value) -> Result<Value, ErrorStack> {
  wrap(sdf(a).xor(sdf(b)))
}

pub(crate) fn symmetrize_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let n = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
  sdf(arg_refs[1].resolve(args, kwargs))
    .fold(*n)
    .ok_or_else(|| ErrorStack::new("symmetrize: `normal` must be non-zero"))
    .and_then(wrap)
}

pub(crate) fn elongate_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let h = arg_refs[0].resolve(args, kwargs);
  let h = h
    .as_vec2()
    .copied()
    .unwrap_or_else(|| Vec2::repeat(h.as_float().unwrap()));
  wrap(sdf(arg_refs[1].resolve(args, kwargs)).elongate(h))
}
