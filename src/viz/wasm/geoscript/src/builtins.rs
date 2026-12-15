use crate::dmath;
use crate::ValueMap;
use mesh::triangle_intersection::TriTriIntersectionType;
use paste::paste;
use rand_pcg::Pcg32;
use std::cmp::Reverse;
use std::hash::Hash;
use std::marker::ConstParamTy;
use std::rc::Rc;
use std::str::FromStr;
use std::{
  cell::{Cell, RefCell},
  fmt::Display,
};

use fxhash::{FxHashMap, FxHashSet};
use mesh::{
  attrs::{self, tangent_channel, uv_channel},
  linked_mesh::{mesh_flags, DisplacementNormalMethod, FaceKey, Plane, Vec3, VertexKey, Weld},
  LinkedMesh, OwnedIndexedMesh,
};
use nalgebra::{Matrix3, Matrix4, Rotation3, Unit, UnitQuaternion};
use rand::RngExt;
use rand::{Rng, SeedableRng};

use crate::builtins::path_boolean::BooleanOp;
use crate::builtins::trace_path::{expect_path, sample_path_subpaths, PathSegmentsSeq};
use crate::contour;
use crate::materials::{Material, Sampler};
use crate::mesh_ops::compute_uvs::{compute_uvs, UvParams, UvType};
use crate::mesh_ops::extrude_pipe::PipeRadius;
use crate::mesh_ops::mesh_ops::{
  alpha_wrap_mesh, alpha_wrap_points, baked_model_mesh, delaunay_remesh, get_cached_svg_path_str,
  get_geodesics_loaded, isotropic_remesh, remesh_planar_patches, self_union, smooth_mesh,
  tessellate_svg_path_with_lyon, SmoothType,
};
use crate::mesh_ops::primitive_uvs;
use crate::mesh_ops::tessellate_polygon::GuardEval;
use crate::mesh_ops::voxels::sample_voxels;
use crate::noise::{
  curl_noise_2d, curl_noise_3d, fbm_1d, fbm_2d, fbm_2d_tileable, fbm_grad_2d, fbm_grad_3d,
  ridged_2d, ridged_3d,
};
use crate::path::Path;
use crate::path::{
  builder::{circle_subpath, polygon_subpath, polyline_subpath, rect_subpath},
  lazy::ClosurePath,
  DrawCommand,
};
use crate::path_building::build_lissajous_knot_path;
use crate::{
  lights::{AmbientLight, DirectionalLight, HemisphereLight, Light, RectAreaLight, ShadowCamera},
  mesh_ops::{
    extrude::{
      extrude, extrude_along_normals, extrude_along_normals_with_normal_override, extruded_vertices,
    },
    extrude_path::extrude_path,
    extrude_pipe::{extrude_pipe, EndMode},
    fan_fill::{fan_fill, fan_fill_subpaths},
    mesh_boolean::{eval_mesh_boolean, MeshBooleanOp},
    mesh_ops::{
      convex_hull_from_verts, get_geodesic_error, simplify_mesh, split_mesh_by_plane,
      trace_geodesic_path,
    },
    stitch_contours::stitch_contours,
  },
  noise::fbm_3d,
  path_building::{
    build_torus_knot_path, cubic_bezier_3d_path, get_superellipse_point, superellipse_path,
  },
  seq::{
    ApplyTransformsSeq, ChainSeq, EagerSeq, FilterSeq, FlattenSeq, IteratorSeq, MapIterMode,
    MeshVertsSeq, PointDistributeSeq, ScanSeq, SkipSeq, SkipWhileSeq, TakeSeq, TakeWhileSeq,
  },
  seq_as_eager, take_mesh_data, ArgRef, Callable, Closure, ComposedFn, ErrorStack, EvalCtx, MapSeq,
  MeshShell, Value, Vec2, Vec4,
};
use crate::{vertex_cb::VertexCb, ManifoldHandle, MeshHandle, Sequence, Sym, EMPTY_KWARGS};

pub(crate) mod alpha_wrap_2d;
pub(crate) mod bake;
pub(crate) mod blit;
pub(crate) mod catmull_rom;
pub mod defs;
pub(crate) mod displace;
pub(crate) mod distance_field;
pub(crate) mod embed_regions;
pub(crate) mod fillet_path;
#[cfg(target_arch = "wasm32")]
pub(crate) mod flat_memo;
pub mod fn_defs;
pub(crate) mod img_ops;
pub(crate) mod lerp_path;
pub(crate) mod load_image;
pub(crate) mod map_ops;
pub(crate) mod offset_path;
pub mod par_map;
pub(crate) mod path_boolean;
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) mod path_critical_points;
pub(crate) mod path_raster;
pub(crate) mod polyline_frames;
pub(crate) mod ramp;
pub(crate) mod sampling;
pub(crate) mod sdf2d;
pub mod sig_types;
pub(crate) mod simplify_path;
pub(crate) mod smooth_path;
pub(crate) mod sort;
pub(crate) mod spectral_noise;
pub(crate) mod tex_kernels;
pub(crate) mod texture;
pub(crate) mod trace_path;
pub mod vertex_attrs;

pub use fn_defs::FUNCTION_ALIASES;
use fn_defs::{fn_sigs, BuiltinFnImpl};
#[derive(ConstParamTy, PartialEq, Eq, Clone, Copy)]
pub(crate) enum BoolOp {
  Gte,
  Lte,
  Gt,
  Lt,
}

pub(crate) fn numeric_bool_op_impl<const OP: BoolOp>(
  def_ix: usize,
  a: &Value,
  b: &Value,
) -> Result<Value, ErrorStack> {
  fn compare<T: PartialOrd, const OP: BoolOp>(a: T, b: T) -> bool {
    match OP {
      BoolOp::Gte => a >= b,
      BoolOp::Lte => a <= b,
      BoolOp::Gt => a > b,
      BoolOp::Lt => a < b,
    }
  }

  Ok(Value::Bool(match def_ix {
    0 => compare::<_, OP>(a.as_int().unwrap(), b.as_int().unwrap()),
    1 => compare::<_, OP>(a.as_float().unwrap(), b.as_float().unwrap()),
    _ => unimplemented!(),
  }))
}

pub(crate) fn add_impl(def_ix: usize, lhs: Value, rhs: Value) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      // vec3 + vec3
      let a = lhs.as_vec3().unwrap();
      let b = rhs.as_vec3().unwrap();
      Ok(Value::Vec3(*a + *b))
    }
    1 => {
      // float + float
      let a = lhs.as_float().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Float(a + b))
    }
    2 => {
      // float + int
      let a = lhs.as_float().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Float(a + b as f32))
    }
    3 => {
      // int + int
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Int(a + b))
    }
    4 => {
      // combine meshes w/o boolean operation
      let (Value::Mesh(lhs), Value::Mesh(rhs)) = (lhs, rhs) else {
        unreachable!()
      };
      let maybe_combined_aabb = match (&*lhs.aabb.borrow(), &*rhs.aabb.borrow()) {
        (Some(a), Some(b)) => Some(a.union(b)),
        _ => None,
      };
      let material = lhs.material.clone();

      let (mut combined, transform, inv) = crate::mesh_ops::mesh_ops::mesh_append_base(lhs);
      let r = &rhs.mesh;
      combined.reserve_exact(r.vertices.len(), r.faces.len(), r.edges.len());
      combined.append(r, &(inv * rhs.transform));

      Ok(Value::Mesh(Rc::new(MeshHandle {
        mesh: Rc::new(combined),
        transform,
        manifold_handle: Rc::new(ManifoldHandle::new_empty()),
        aabb: RefCell::new(maybe_combined_aabb),
        bvh: RefCell::new(None),
        material,
      })))
    }
    5 => translate_impl(
      0,
      &[ArgRef::Positional(1), ArgRef::Positional(0)],
      &[lhs.clone(), rhs.clone()],
      EMPTY_KWARGS,
    ),
    // vec3 + float
    6 => {
      let a = lhs.as_vec3().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec3(a + Vec3::new(b, b, b)))
    }
    // vec2 + vec2
    7 => {
      let a = lhs.as_vec2().unwrap();
      let b = rhs.as_vec2().unwrap();
      Ok(Value::Vec2(Vec2::new(a.x + b.x, a.y + b.y)))
    }
    // vec2 + num
    8 => {
      let a = lhs.as_vec2().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec2(a + Vec2::new(b, b)))
    }
    // string + string
    9 => {
      let (Value::String(mut a), Value::String(b)) = (lhs, rhs) else {
        unreachable!()
      };
      a.push_str(&b);
      Ok(Value::String(a))
    }
    // vec4 + vec4
    10 => {
      let a = lhs.as_vec4().unwrap();
      let b = rhs.as_vec4().unwrap();
      Ok(Value::Vec4(Rc::new(a + b)))
    }
    // vec4 + num
    11 => {
      let a = lhs.as_vec4().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec4(Rc::new(a.add_scalar(b))))
    }
    // texture + texture
    12 => texture::texture_zip_owned(
      lhs.into_texture().unwrap(),
      rhs.into_texture().unwrap(),
      "+",
      |x, y| x + y,
    ),
    // texture + num / num + texture
    13 => {
      let s = rhs.as_float().unwrap();
      texture::texture_map_unary_owned(lhs.into_texture().unwrap(), move |x| x + s)
    }
    14 => {
      let s = lhs.as_float().unwrap();
      texture::texture_map_unary_owned(rhs.into_texture().unwrap(), move |x| x + s)
    }
    // texture + vecN / vecN + texture
    15 | 17 | 19 => {
      let (v, n) = as_vec_comps(&rhs);
      texture::texture_zip_vec_owned(lhs.into_texture().unwrap(), &v[..n], "+", |a, b| a + b)
    }
    16 | 18 | 20 => {
      let (v, n) = as_vec_comps(&lhs);
      texture::texture_zip_vec_owned(rhs.into_texture().unwrap(), &v[..n], "+", |a, b| a + b)
    }
    ADD_PATH_DEF_IX => Ok(apply_path_transform(
      lhs.as_path().unwrap(),
      Matrix3::new_translation(rhs.as_vec2().unwrap()),
    )),
    _ => sdf2d::add(def_ix, &lhs, &rhs),
  }
}

/// Total clamp: bit-identical to `f32::clamp` for valid bounds (NaN in → NaN out), but never
/// panics on inverted or NaN bounds — std's assert would abort the whole interpreter on
/// user-supplied bounds.
#[inline]
pub(crate) fn clampf(x: f32, lo: f32, hi: f32) -> f32 {
  if x < lo {
    lo
  } else if x > hi {
    hi
  } else {
    x
  }
}

#[inline]
fn clampi(x: i64, lo: i64, hi: i64) -> i64 {
  if x < lo {
    lo
  } else if x > hi {
    hi
  } else {
    x
  }
}

/// `f` over every component of `v`.  `def_ix` follows the signature order shared by the
/// componentwise math builtins: float, vec3, vec2, texture, vec4.
/// Only a texture arg is taken (to reuse its planes in place); scalars and vectors are read.
pub(crate) fn map_components(
  def_ix: usize,
  c: &mut BuiltinCall,
  ix: usize,
  f: impl Fn(f32) -> f32,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => Ok(Value::Float(f(c.arg(ix).as_float().unwrap()))),
    1 => Ok(Value::Vec3(c.arg(ix).as_vec3().unwrap().map(f))),
    2 => Ok(Value::Vec2(c.arg(ix).as_vec2().unwrap().map(f))),
    3 => match c.take(ix) {
      Value::Texture(t) => texture::texture_map_unary_owned(t, f),
      _ => unreachable!(),
    },
    4 => Ok(Value::Vec4(Rc::new(c.arg(ix).as_vec4().unwrap().map(f)))),
    _ => unimplemented!(),
  }
}

/// Shared by `min` and `max`, whose signatures line up: (int, int), (num, num), (vec3, vec3),
/// (vec2, vec2), (texture, texture), (texture, num), (num, texture), (vec4, vec4).
pub(crate) fn min_max_impl(
  def_ix: usize,
  a: &Value,
  b: &Value,
  op: &str,
  pick_int: impl Fn(i64, i64) -> i64,
  pick: impl Fn(f32, f32) -> f32,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => Ok(Value::Int(pick_int(
      a.as_int().unwrap(),
      b.as_int().unwrap(),
    ))),
    1 => Ok(Value::Float(pick(
      a.as_float().unwrap(),
      b.as_float().unwrap(),
    ))),
    2 => Ok(Value::Vec3(
      a.as_vec3().unwrap().zip_map(b.as_vec3().unwrap(), pick),
    )),
    3 => Ok(Value::Vec2(
      a.as_vec2().unwrap().zip_map(b.as_vec2().unwrap(), pick),
    )),
    4 => texture::texture_zip(a.as_texture().unwrap(), b.as_texture().unwrap(), op, pick),
    5 => {
      let b = b.as_float().unwrap();
      texture::texture_map_unary(a.as_texture().unwrap(), |x| pick(x, b))
    }
    6 => {
      let a = a.as_float().unwrap();
      texture::texture_map_unary(b.as_texture().unwrap(), |x| pick(x, a))
    }
    7 => Ok(Value::Vec4(Rc::new(
      a.as_vec4().unwrap().zip_map(b.as_vec4().unwrap(), pick),
    ))),
    _ => unimplemented!(),
  }
}

/// Components of a vec2/vec3/vec4 value for texture broadcast ops.
fn as_vec_comps(v: &Value) -> ([f32; 4], usize) {
  match v {
    Value::Vec2(v) => ([v.x, v.y, 0., 0.], 2),
    Value::Vec3(v) => ([v.x, v.y, v.z, 0.], 3),
    Value::Vec4(v) => ([v.x, v.y, v.z, v.w], 4),
    _ => unreachable!(),
  }
}

/// `f` per component over numbers and equal-length vectors, a number applying to every component.
pub(crate) fn zip_comps<const N: usize>(vals: [&Value; N], f: impl Fn([f32; N]) -> f32) -> Value {
  let comps = vals.map(|v| match v {
    Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) => as_vec_comps(v),
    _ => ([v.as_float().unwrap(); 4], 1),
  });
  let n = comps.iter().map(|c| c.1).max().unwrap();
  let mut o = [0f32; 4];
  for (i, o) in o.iter_mut().enumerate().take(n) {
    *o = f(comps.map(|(c, _)| c[i]));
  }
  match n {
    1 => Value::Float(o[0]),
    2 => Value::Vec2(Vec2::new(o[0], o[1])),
    3 => Value::Vec3(Vec3::new(o[0], o[1], o[2])),
    _ => Value::Vec4(Rc::new(Vec4::from(o))),
  }
}

// Shared with the texel-closure vectorizer's kernels, which must match them bit for bit.
#[inline(always)]
pub(crate) fn fract_floor(x: f32) -> f32 {
  x - x.floor()
}
#[inline(always)]
pub(crate) fn mod_floor(a: f32, b: f32) -> f32 {
  a - b * (a / b).floor()
}
#[inline(always)]
pub(crate) fn step(edge: f32, x: f32) -> f32 {
  (x >= edge) as u32 as f32
}
/// nalgebra's vector `lerp` (axpy), which skips the `(1 - t) * a` term when `1 - t == 0`.
#[inline(always)]
pub(crate) fn lerp_axpy(a: f32, b: f32, t: f32) -> f32 {
  let c = 1. - t;
  if c == 0. {
    t * b
  } else {
    t * b + c * a
  }
}

/// Signature indices of the `path, path` overloads of `sub` and of `bit_and` / `bit_or`.
pub(crate) const SUB_PATH_DEF_IX: usize = 20;
/// Signature indices of the `path, vec2` overloads of `add` / `sub`.
const ADD_PATH_DEF_IX: usize = 23;
const SUB_PATH_VEC2_DEF_IX: usize = 24;
pub(crate) const BIT_PATH_DEF_IX: usize = 2;

pub(crate) fn sub_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  lhs: Value,
  rhs: Value,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      // vec3 - vec3
      let a = lhs.as_vec3().unwrap();
      let b = rhs.as_vec3().unwrap();
      Ok(Value::Vec3(*a - *b))
    }
    1 => {
      // float - float
      let a = lhs.as_float().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Float(a - b))
    }
    2 => {
      // float - int
      let a = lhs.as_float().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Float(a - b as f32))
    }
    3 => {
      // int - int
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Int(a - b))
    }
    4 => {
      // mesh - mesh
      eval_mesh_boolean(
        0,
        &[ArgRef::Positional(0), ArgRef::Positional(1)],
        &[lhs.clone(), rhs.clone()],
        EMPTY_KWARGS,
        ctx,
        MeshBooleanOp::Difference,
        false,
        None,
      )
    }
    5 => translate_impl(
      0,
      &[ArgRef::Positional(1), ArgRef::Positional(0)],
      &[lhs.clone(), Value::Vec3(-rhs.as_vec3().unwrap())],
      EMPTY_KWARGS,
    ),
    // vec3 - float
    6 => {
      let a = lhs.as_vec3().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec3(a - Vec3::new(b, b, b)))
    }
    // vec2 - vec2
    7 => {
      let a = lhs.as_vec2().unwrap();
      let b = rhs.as_vec2().unwrap();
      Ok(Value::Vec2(a - b))
    }
    // vec2 - num
    8 => {
      let a = lhs.as_vec2().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec2(a - Vec2::new(b, b)))
    }
    // vec4 - vec4
    9 => {
      let a = lhs.as_vec4().unwrap();
      let b = rhs.as_vec4().unwrap();
      Ok(Value::Vec4(Rc::new(a - b)))
    }
    // vec4 - num
    10 => {
      let a = lhs.as_vec4().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec4(Rc::new(a.add_scalar(-b))))
    }
    // texture - texture
    11 => texture::texture_zip_owned(
      lhs.into_texture().unwrap(),
      rhs.into_texture().unwrap(),
      "-",
      |x, y| x - y,
    ),
    // texture - num / num - texture
    12 => {
      let s = rhs.as_float().unwrap();
      texture::texture_map_unary_owned(lhs.into_texture().unwrap(), move |x| x - s)
    }
    13 => {
      let s = lhs.as_float().unwrap();
      texture::texture_map_unary_owned(rhs.into_texture().unwrap(), move |x| s - x)
    }
    // texture - vecN / vecN - texture
    14 | 16 | 18 => {
      let (v, n) = as_vec_comps(&rhs);
      texture::texture_zip_vec_owned(lhs.into_texture().unwrap(), &v[..n], "-", |a, b| a - b)
    }
    15 | 17 | 19 => {
      let (v, n) = as_vec_comps(&lhs);
      texture::texture_zip_vec_owned(rhs.into_texture().unwrap(), &v[..n], "-", |a, b| b - a)
    }
    SUB_PATH_DEF_IX => path_boolean::path_binop(ctx, lhs, rhs, BooleanOp::Difference),
    SUB_PATH_VEC2_DEF_IX => Ok(apply_path_transform(
      lhs.as_path().unwrap(),
      Matrix3::new_translation(&-rhs.as_vec2().unwrap()),
    )),
    _ => sdf2d::sub(def_ix, &lhs, &rhs),
  }
}

pub(crate) fn mul_impl(def_ix: usize, lhs: Value, rhs: Value) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      // vec3 * vec3
      let a = lhs.as_vec3().unwrap();
      let b = rhs.as_vec3().unwrap();
      Ok(Value::Vec3(Vec3::new(a.x * b.x, a.y * b.y, a.z * b.z)))
    }
    1 => {
      // vec3 * float
      let a = lhs.as_vec3().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec3(a * b))
    }
    2 => {
      // float * float
      let a = lhs.as_float().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Float(a * b))
    }
    3 => {
      // float * int
      let a = lhs.as_float().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Float(a * b as f32))
    }
    4 => {
      // int * int
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Int(a * b))
    }
    // mesh * num, mesh * vec3
    5 | 6 => scale_impl(
      1,
      &[ArgRef::Positional(1), ArgRef::Positional(0)],
      &[lhs.clone(), rhs.clone()],
      EMPTY_KWARGS,
    ),
    // vec2 * vec2
    7 => {
      let a = lhs.as_vec2().unwrap();
      let b = rhs.as_vec2().unwrap();
      Ok(Value::Vec2(Vec2::new(a.x * b.x, a.y * b.y)))
    }
    // vec2 * float
    8 => {
      let a = lhs.as_vec2().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec2(a * b))
    }
    // float * vec2
    9 => {
      let a = lhs.as_float().unwrap();
      let b = rhs.as_vec2().unwrap();
      Ok(Value::Vec2(Vec2::new(a * b.x, a * b.y)))
    }
    // float * vec3
    10 => {
      let a = lhs.as_float().unwrap();
      let b = rhs.as_vec3().unwrap();
      Ok(Value::Vec3(Vec3::new(a * b.x, a * b.y, a * b.z)))
    }
    // mat4 * mat4: compose (rhs applied to a point first)
    11 => {
      let a = lhs.as_mat4().unwrap();
      let b = rhs.as_mat4().unwrap();
      Ok(Value::Mat4(Rc::new(a * b)))
    }
    // mat4 * vec3: transform as a position (w = 1)
    12 => {
      let m = lhs.as_mat4().unwrap();
      let p = rhs.as_vec3().unwrap();
      Ok(Value::Vec3((m * p.push(1.)).xyz()))
    }
    // vec4 * vec4
    13 => {
      let a = lhs.as_vec4().unwrap();
      let b = rhs.as_vec4().unwrap();
      Ok(Value::Vec4(Rc::new(a.component_mul(b))))
    }
    // vec4 * num
    14 => {
      let a = lhs.as_vec4().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec4(Rc::new(a * b)))
    }
    // num * vec4
    15 => {
      let a = lhs.as_float().unwrap();
      let b = rhs.as_vec4().unwrap();
      Ok(Value::Vec4(Rc::new(b * a)))
    }
    // texture * num
    16 => {
      let s = rhs.as_float().unwrap();
      texture::texture_scale_owned(lhs.into_texture().unwrap(), s)
    }
    // num * texture
    17 => {
      let s = lhs.as_float().unwrap();
      texture::texture_scale_owned(rhs.into_texture().unwrap(), s)
    }
    // texture * texture
    18 => texture::texture_zip_owned(
      lhs.into_texture().unwrap(),
      rhs.into_texture().unwrap(),
      "*",
      |x, y| x * y,
    ),
    // texture * vecN / vecN * texture
    19 | 21 | 23 => {
      let (v, n) = as_vec_comps(&rhs);
      texture::texture_zip_vec_owned(lhs.into_texture().unwrap(), &v[..n], "*", |a, b| a * b)
    }
    20 | 22 | 24 => {
      let (v, n) = as_vec_comps(&lhs);
      texture::texture_zip_vec_owned(rhs.into_texture().unwrap(), &v[..n], "*", |a, b| a * b)
    }
    // path * num, path * vec2
    25 | 26 => {
      let s = match &rhs {
        Value::Vec2(s) => *s,
        _ => Vec2::repeat(rhs.as_float().unwrap()),
      };
      Ok(apply_path_transform(
        lhs.as_path().unwrap(),
        Matrix3::new_nonuniform_scaling(&s),
      ))
    }
    _ => unimplemented!(),
  }
}

pub(crate) fn div_impl(def_ix: usize, lhs: Value, rhs: Value) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      // vec3 / vec3
      let a = lhs.as_vec3().unwrap();
      let b = rhs.as_vec3().unwrap();
      Ok(Value::Vec3(Vec3::new(a.x / b.x, a.y / b.y, a.z / b.z)))
    }
    1 => {
      // vec3 / float
      let a = lhs.as_vec3().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec3(a / b))
    }
    2 => {
      // float / float
      let a = lhs.as_float().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Float(a / b))
    }
    3 => {
      // float / int
      let a = lhs.as_float().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Float(a / b as f32))
    }
    4 => {
      // int / int
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      // there's basically no reason to do real integer division, so just treating things as
      // floats in this case makes so much more sense
      Ok(Value::Float((a as f32) / (b as f32)))
    }
    5 => {
      // vec2 / vec2
      let a = lhs.as_vec2().unwrap();
      let b = rhs.as_vec2().unwrap();
      Ok(Value::Vec2(Vec2::new(a.x / b.x, a.y / b.y)))
    }
    6 => {
      // vec2 / float
      let a = lhs.as_vec2().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec2(a / b))
    }
    7 => {
      // vec4 / vec4
      let a = lhs.as_vec4().unwrap();
      let b = rhs.as_vec4().unwrap();
      Ok(Value::Vec4(Rc::new(a.component_div(b))))
    }
    8 => {
      // vec4 / num
      let a = lhs.as_vec4().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Vec4(Rc::new(a / b)))
    }
    // texture / texture
    9 => texture::texture_zip_owned(
      lhs.into_texture().unwrap(),
      rhs.into_texture().unwrap(),
      "/",
      |x, y| x / y,
    ),
    // texture / num / num / texture
    10 => {
      let s = rhs.as_float().unwrap();
      texture::texture_map_unary_owned(lhs.into_texture().unwrap(), move |x| x / s)
    }
    11 => {
      let s = lhs.as_float().unwrap();
      texture::texture_map_unary_owned(rhs.into_texture().unwrap(), move |x| s / x)
    }
    // texture / vecN / vecN / texture
    12 | 14 | 16 => {
      let (v, n) = as_vec_comps(&rhs);
      texture::texture_zip_vec_owned(lhs.into_texture().unwrap(), &v[..n], "/", |a, b| a / b)
    }
    13 | 15 | 17 => {
      let (v, n) = as_vec_comps(&lhs);
      texture::texture_zip_vec_owned(rhs.into_texture().unwrap(), &v[..n], "/", |a, b| b / a)
    }
    _ => unimplemented!(),
  }
}

pub(crate) fn mod_impl(def_ix: usize, lhs: Value, rhs: Value) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      // int % int
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      a.checked_rem(b)
        .map(Value::Int)
        .ok_or_else(|| ErrorStack::new("Integer modulo by zero"))
    }
    1 => {
      // float % float
      let a = lhs.as_float().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Float(a % b))
    }
    2 => texture::texture_zip_owned(
      lhs.into_texture().unwrap(),
      rhs.into_texture().unwrap(),
      "%",
      |x, y| x % y,
    ),
    3 => {
      let s = rhs.as_float().unwrap();
      texture::texture_map_unary_owned(lhs.into_texture().unwrap(), move |x| x % s)
    }
    4 => {
      let s = lhs.as_float().unwrap();
      texture::texture_map_unary_owned(rhs.into_texture().unwrap(), move |x| s % x)
    }
    5..=7 => Ok(zip_comps([&lhs, &rhs], |[a, b]| a % b)),
    _ => unimplemented!(),
  }
}

pub(crate) fn eq_impl(def_ix: usize, lhs: &Value, rhs: &Value) -> Result<Value, ErrorStack> {
  match def_ix {
    // int == int
    0 => {
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Bool(a == b))
    }
    // float == float
    1 => {
      let a = lhs.as_float().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Bool(a == b))
    }
    // either one of a or b is nil
    2 | 3 => {
      let a_is_nil = lhs.is_nil();
      let b_is_nil = rhs.is_nil();

      Ok(Value::Bool(a_is_nil && b_is_nil))
    }
    // a and b are both bools
    4 => {
      let a = lhs.as_bool().unwrap();
      let b = rhs.as_bool().unwrap();
      Ok(Value::Bool(a == b))
    }
    // a and b are both strings
    5 => {
      let a = lhs.as_str().unwrap();
      let b = rhs.as_str().unwrap();
      Ok(Value::Bool(a == b))
    }
    6..=8 => Ok(Value::Bool(as_vec_comps(lhs) == as_vec_comps(rhs))),
    _ => unimplemented!(),
  }
}

pub(crate) fn neq_impl(def_ix: usize, lhs: &Value, rhs: &Value) -> Result<Value, ErrorStack> {
  match def_ix {
    // int != int
    0 => {
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Bool(a != b))
    }
    // float != float
    1 => {
      let a = lhs.as_float().unwrap();
      let b = rhs.as_float().unwrap();
      Ok(Value::Bool(a != b))
    }
    // either one of a or b is nil
    2 | 3 => {
      let a_is_nil = lhs.is_nil();
      let b_is_nil = rhs.is_nil();

      Ok(Value::Bool(!(a_is_nil && b_is_nil)))
    }
    // a and b are both bools
    4 => {
      let a = lhs.as_bool().unwrap();
      let b = rhs.as_bool().unwrap();
      Ok(Value::Bool(a != b))
    }
    // a and b are both strings
    5 => {
      let a = lhs.as_str().unwrap();
      let b = rhs.as_str().unwrap();
      Ok(Value::Bool(a != b))
    }
    6..=8 => Ok(Value::Bool(as_vec_comps(lhs) != as_vec_comps(rhs))),
    _ => unimplemented!(),
  }
}

pub(crate) fn and_impl(def_ix: usize, lhs: &Value, rhs: &Value) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let a = lhs.as_bool().unwrap();
      let b = rhs.as_bool().unwrap();
      Ok(Value::Bool(a && b))
    }
    _ => unimplemented!(),
  }
}

pub(crate) fn or_impl(def_ix: usize, lhs: &Value, rhs: &Value) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let a = lhs.as_bool().unwrap();
      let b = rhs.as_bool().unwrap();
      Ok(Value::Bool(a || b))
    }
    _ => unimplemented!(),
  }
}

pub(crate) fn bit_and_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  lhs: &Value,
  rhs: &Value,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Int(a & b))
    }
    1 => eval_mesh_boolean(
      0,
      &[ArgRef::Positional(0), ArgRef::Positional(1)],
      &[lhs.clone(), rhs.clone()],
      EMPTY_KWARGS,
      ctx,
      MeshBooleanOp::Intersection,
      false,
      None,
    ),
    BIT_PATH_DEF_IX => {
      path_boolean::path_binop(ctx, lhs.clone(), rhs.clone(), BooleanOp::Intersect)
    }
    _ => Ok(Value::Sdf2d(Rc::new(
      lhs.as_sdf2d().unwrap().max(rhs.as_sdf2d().unwrap()),
    ))),
  }
}

/// The kwargs sit after the operands in both boolean signatures: `(a, b, split_seams, tag,
/// tag_cut)` and `(meshes, split_seams, tag, tag_cut)`.
fn mesh_boolean_builtin(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  ctx: &EvalCtx,
  op: MeshBooleanOp,
) -> Result<Value, ErrorStack> {
  let ix = if def_ix == 0 { 2 } else { 1 };
  let split = matches!(arg_refs[ix].resolve(args, kwargs), Value::Bool(true));
  let tag = arg_refs[ix + 1]
    .resolve(args, kwargs)
    .as_str()
    .map(vertex_attrs::custom_attr_name)
    .transpose()?;
  let weld = match arg_refs[ix + 2].resolve(args, kwargs).as_str().unwrap() {
    "blend" => Weld::Blend,
    "min" => Weld::Min,
    "max" => Weld::Max,
    other => {
      return Err(ErrorStack::new(format!(
        "Invalid `tag_cut`: `{other}`; expected \"blend\", \"min\", or \"max\""
      )))
    }
  };
  eval_mesh_boolean(
    def_ix,
    arg_refs,
    args,
    kwargs,
    ctx,
    op,
    split,
    tag.map(|t| (t, weld)),
  )
}

const BOOLEAN_SDF_DEF_IX: usize = 2;
const BOOLEAN_PATH_DEF_IX: usize = 3;
const BOOLEAN_PATH_SEQ_DEF_IX: usize = 4;

/// `union` / `intersect` / `difference` over meshes, paths or fields. The sequence forms pick the
/// kind from the items, since a signature cannot see inside a sequence.
fn boolean_builtin(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  ctx: &EvalCtx,
  op: MeshBooleanOp,
) -> Result<Value, ErrorStack> {
  let (name, path_impl): (&str, fn(_, _, &[ArgRef], &[Value], _) -> _) = match op {
    MeshBooleanOp::Union => ("union", path_boolean::path_union_impl),
    MeshBooleanOp::Intersection => ("intersect", path_boolean::path_intersect_impl),
    MeshBooleanOp::Difference => ("difference", path_boolean::path_difference_impl),
  };
  let sdf_op = |a: &crate::sdf2d::Sdf2d, b: &crate::sdf2d::Sdf2d| match op {
    MeshBooleanOp::Union => a.min(b),
    MeshBooleanOp::Intersection => a.max(b),
    MeshBooleanOp::Difference => a.max(&b.neg()),
  };
  match def_ix {
    0 => return mesh_boolean_builtin(def_ix, arg_refs, args, kwargs, ctx, op),
    BOOLEAN_SDF_DEF_IX => {
      let arg = |ix: usize| arg_refs[ix].resolve(args, kwargs);
      let (a, b) = (arg(0).as_sdf2d().unwrap(), arg(1).as_sdf2d().unwrap());
      let k = arg(2).as_float().unwrap();
      if k <= 0. {
        return Ok(Value::Sdf2d(Rc::new(sdf_op(a, b))));
      }
      let kind = crate::sdf2d::smooth::Blend::parse(arg(3).as_str().unwrap(), name)?;
      return Ok(Value::Sdf2d(Rc::new(match op {
        MeshBooleanOp::Union => a.smooth(b, k, kind, false),
        MeshBooleanOp::Intersection => a.smooth(b, k, kind, true),
        MeshBooleanOp::Difference => a.smooth(&b.neg(), k, kind, true),
      })));
    }
    BOOLEAN_PATH_DEF_IX => return path_impl(ctx, 0, arg_refs, args, kwargs),
    _ => (),
  }
  let items = arg_refs[0]
    .resolve(args, kwargs)
    .as_sequence()
    .unwrap()
    .consume(ctx)
    .collect::<Result<Vec<_>, _>>()?;
  let kind = |v: &Value| match v {
    Value::Path(_) => "path",
    Value::Sdf2d(_) => "sdf2d",
    _ => "mesh",
  };
  let first = items.first().map(kind).unwrap_or("mesh");
  if let Some(odd) = items.iter().find(|v| kind(v) != first) {
    return Err(ErrorStack::new(format!(
      "`{name}`: every item must be the same kind; the sequence starts with a {first} but also \
       holds {odd:?}"
    )));
  }
  let explicit = arg_refs[1..]
    .iter()
    .any(|r| !matches!(r, ArgRef::Default(_)));
  let (takes, options) = if def_ix == BOOLEAN_PATH_SEQ_DEF_IX {
    (
      "path",
      "`fill_rule`, `curve_angle_degrees`, `sample_count` and `engine`",
    )
  } else {
    ("mesh", "`split_seams`, `tag` and `tag_cut`")
  };
  if explicit && first != takes {
    return Err(ErrorStack::new(format!(
      "`{name}`: {options} only apply to {takes} inputs, but the sequence holds {first} values"
    )));
  }
  let seq = [Value::Sequence(Rc::new(EagerSeq::new(items.clone())))];
  let resolved = |refs: &[ArgRef]| {
    std::iter::once(ArgRef::Positional(0))
      .chain(
        refs
          .iter()
          .map(|r| ArgRef::Default(r.resolve(args, kwargs).clone())),
      )
      .collect::<Vec<_>>()
  };
  match first {
    "sdf2d" => {
      let mut fields = items.iter().map(|v| v.as_sdf2d().unwrap());
      let head = Rc::clone(fields.next().unwrap());
      Ok(Value::Sdf2d(
        fields.fold(head, |acc, f| Rc::new(sdf_op(&acc, f))),
      ))
    }
    "path" if def_ix == BOOLEAN_PATH_SEQ_DEF_IX => {
      path_impl(ctx, 1, &resolved(&arg_refs[1..]), &seq, EMPTY_KWARGS)
    }
    "path" => {
      let defaults = [Value::Nil, Value::Nil, Value::Int(64), Value::Nil].map(ArgRef::Default);
      let refs: Vec<_> = std::iter::once(ArgRef::Positional(0))
        .chain(defaults)
        .collect();
      path_impl(ctx, 1, &refs, &seq, EMPTY_KWARGS)
    }
    _ => mesh_boolean_builtin(1, &resolved(&arg_refs[1..]), &seq, EMPTY_KWARGS, ctx, op),
  }
}

pub(crate) fn bit_or_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  lhs: &Value,
  rhs: &Value,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let a = lhs.as_int().unwrap();
      let b = rhs.as_int().unwrap();
      Ok(Value::Int(a | b))
    }
    1 => eval_mesh_boolean(
      0,
      &[ArgRef::Positional(0), ArgRef::Positional(1)],
      &[lhs.clone(), rhs.clone()],
      EMPTY_KWARGS,
      ctx,
      MeshBooleanOp::Union,
      false,
      None,
    ),
    BIT_PATH_DEF_IX => path_boolean::path_binop(ctx, lhs.clone(), rhs.clone(), BooleanOp::Union),
    _ => Ok(Value::Sdf2d(Rc::new(
      lhs.as_sdf2d().unwrap().min(rhs.as_sdf2d().unwrap()),
    ))),
  }
}

pub(crate) fn map_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  fn_value: &Value,
  seq: &Value,
) -> Result<Value, ErrorStack> {
  match def_ix {
    // map(fn, seq)
    0 => {
      let fn_value = fn_value.as_callable().unwrap();
      let seq = seq.as_sequence().unwrap();

      Ok(Value::Sequence(Rc::new(MapSeq {
        cb: fn_value.clone(),
        inner: seq,
      })))
    }
    // map(fn, mesh), alias for warp
    1 => displace::warp_impl(
      ctx,
      &[
        ArgRef::Positional(0),
        ArgRef::Positional(1),
        ArgRef::Positional(2),
        ArgRef::Positional(2),
        ArgRef::Positional(2),
      ],
      &mut [fn_value.clone(), seq.clone(), Value::Nil],
      EMPTY_KWARGS,
    ),
    // map(fn, texture): per-pixel map
    2 => texture::map_texture_impl(
      ctx,
      fn_value.as_callable().unwrap(),
      seq.as_texture().unwrap(),
    ),
    _ => unimplemented!(),
  }
}

fn fold_while_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let init = arg_refs[0].resolve(args, kwargs);
      let cb = arg_refs[1].resolve(args, kwargs).as_callable().unwrap();
      let seq = arg_refs[2].resolve(args, kwargs).as_sequence().unwrap();

      let mut acc = init.clone();
      for (i, next) in seq.consume(ctx).enumerate() {
        let next = next.map_err(|err| {
          err.wrap("Error produced while consuming sequence passed to `fold_while`")
        })?;
        let out = ctx
          .invoke_callable(cb, &[acc.clone(), next, Value::Int(i as i64)], EMPTY_KWARGS)
          .map_err(|err| err.wrap("Error in user-provided callback to `fold_while`"))?;
        if out.is_nil() {
          return Ok(acc);
        } else {
          acc = out;
        }
      }

      Ok(acc)
    }
    _ => unimplemented!(),
  }
}

pub(crate) fn neg_impl(def_ix: usize, val: Value) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      // negate int
      let value = val.as_int().unwrap();
      Ok(Value::Int(-value))
    }
    1 => {
      // negate float
      let value = val.as_float().unwrap();
      Ok(Value::Float(-value))
    }
    2 => {
      // negate vec3
      let value = val.as_vec3().unwrap();
      Ok(Value::Vec3(-*value))
    }
    3 => {
      // negate bool
      let value = val.as_bool().unwrap();
      Ok(Value::Bool(!value))
    }
    4 => {
      // negate vec2
      let value = val.as_vec2().unwrap();
      Ok(Value::Vec2(-*value))
    }
    5 => {
      // negate vec4
      let value = val.as_vec4().unwrap();
      Ok(Value::Vec4(Rc::new(-*value)))
    }
    6 => texture::texture_map_unary_owned(val.into_texture().unwrap(), |x| -x),
    _ => sdf2d::neg(&val),
  }
}

pub(crate) fn pos_impl(def_ix: usize, val: &Value) -> Result<Value, ErrorStack> {
  match def_ix {
    // pass through numeric / vec3 / vec2 / vec4 unchanged
    0..=3 => Ok(val.clone()),
    _ => unimplemented!(),
  }
}

pub(crate) fn not_impl(def_ix: usize, val: &Value) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let value = val.as_bool().unwrap();
      Ok(Value::Bool(!value))
    }
    _ => unimplemented!(),
  }
}

fn map_obj_transform(obj: &Value, f: impl Fn(&Matrix4<f32>) -> Matrix4<f32>) -> Value {
  match obj {
    Value::Mesh(mesh) => {
      let mut mesh = (**mesh).clone(true, false, false);
      mesh.transform = f(&mesh.transform);
      Value::Mesh(Rc::new(mesh))
    }
    Value::Light(light) => {
      let mut light = (**light).clone();
      let transform = light.transform_mut();
      *transform = f(transform);
      Value::Light(Box::new(light))
    }
    Value::Mat4(m) => Value::Mat4(Rc::new(f(m))),
    Value::Texture(tex) => {
      let mut tex = (**tex).clone();
      tex.transform = f(&tex.transform);
      Value::Texture(Rc::new(tex))
    }
    // A bare point carries no frame, so `f` is evaluated against identity and applied directly.
    // Local vs global therefore coincide for points.
    Value::Vec3(p) => Value::Vec3((f(&Matrix4::identity()) * p.push(1.)).xyz()),
    _ => unreachable!(),
  }
}

/// Signature order that `fn_defs.rs` must uphold for every builtin using this: even def_ixs take a
/// Vec3, odd ones take x/y/z components.
fn resolve_vec3_and_subject<'a>(
  def_ix: usize,
  arg_refs: &'a [ArgRef],
  args: &'a [Value],
  kwargs: &'a FxHashMap<Sym, Value>,
) -> (Vec3, &'a Value) {
  if def_ix % 2 == 0 {
    let v = *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
    (v, arg_refs[1].resolve(args, kwargs))
  } else {
    let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
    let y = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
    let z = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
    (Vec3::new(x, y, z), arg_refs[3].resolve(args, kwargs))
  }
}

fn resolve_translation<'a>(
  def_ix: usize,
  arg_refs: &'a [ArgRef],
  args: &'a [Value],
  kwargs: &'a FxHashMap<Sym, Value>,
) -> (Vec3, &'a Value) {
  match def_ix {
    TRANSLATE_TEX_VEC2_DEF_IX => {
      let xy = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      (Vec3::new(xy.x, xy.y, 0.), arg_refs[1].resolve(args, kwargs))
    }
    TRANSLATE_TEX_XY_DEF_IX => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let y = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      (Vec3::new(x, y, 0.), arg_refs[2].resolve(args, kwargs))
    }
    _ => resolve_vec3_and_subject(def_ix, arg_refs, args, kwargs),
  }
}

pub(crate) fn translate_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  if def_ix >= TRANSLATE_PATH_DEF_IX {
    return path_trans_impl(def_ix - TRANSLATE_PATH_DEF_IX, arg_refs, args, kwargs);
  }
  let (translation, obj) = resolve_translation(def_ix, arg_refs, args, kwargs);

  // Right-multiply: M * T (translate in local space)
  let t = Matrix4::new_translation(&translation);
  Ok(map_obj_transform(obj, |m| m * t))
}

fn translate_global_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (translation, obj) = resolve_translation(def_ix, arg_refs, args, kwargs);

  // Left-multiply: T * M (translate in world space)
  let t = Matrix4::new_translation(&translation);
  Ok(map_obj_transform(obj, |m| t * m))
}

pub(crate) fn scale_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  // 0/2: x,y,z form, 1/3: single scale form (mesh vs mat4).
  if def_ix >= SCALE_PATH_DEF_IX {
    return path_scale_impl(def_ix - SCALE_PATH_DEF_IX, arg_refs, args, kwargs);
  }
  let (scale, obj) = match def_ix {
    0 | 2 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let y = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let z = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      (Vec3::new(x, y, z), arg_refs[3].resolve(args, kwargs))
    }
    1 | 3 => {
      let val = arg_refs[0].resolve(args, kwargs);
      let scale = match val {
        Value::Vec3(scale) => *scale,
        Value::Float(scale) => Vec3::new(*scale, *scale, *scale),
        Value::Int(scale) => {
          let scale = *scale as f32;
          Vec3::new(scale, scale, scale)
        }
        _ => {
          return Err(ErrorStack::new(format!(
            "Invalid argument for scale: expected Vec3 or Float, found {val:?}",
          )))
        }
      };

      (scale, arg_refs[1].resolve(args, kwargs))
    }
    // texture: vec2 or uniform scalar; z stays 1
    4 => {
      let val = arg_refs[0].resolve(args, kwargs);
      let scale = match val {
        Value::Vec2(s) => Vec3::new(s.x, s.y, 1.),
        _ => {
          let s = val.as_float().unwrap();
          Vec3::new(s, s, 1.)
        }
      };
      (scale, arg_refs[1].resolve(args, kwargs))
    }
    _ => unimplemented!(),
  };

  // Right-multiply: M * S (scale in local space)
  let s = Matrix4::new_nonuniform_scaling(&scale);
  Ok(map_obj_transform(obj, |m| m * s))
}

/// The first 16 args as a matrix; they're given in row-major order.
fn mat4_from_args(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Matrix4<f32> {
  Matrix4::from_row_iterator(
    arg_refs[..16]
      .iter()
      .map(|arg_ref| arg_ref.resolve(args, kwargs).as_float().unwrap()),
  )
}

fn mat4_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let mat = match def_ix {
    1 => Matrix4::identity(),
    _ => mat4_from_args(arg_refs, args, kwargs),
  };
  Ok(Value::Mat4(Rc::new(mat)))
}

fn rot_axis_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let axis = *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
  let angle = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
  let obj = arg_refs[2].resolve(args, kwargs);
  let axis = Unit::try_new(axis, 1e-9)
    .ok_or_else(|| ErrorStack::new("`rot_axis`: `axis` must be a non-zero vector"))?;
  let r = UnitQuaternion::from_axis_angle(&axis, angle).to_homogeneous();
  Ok(map_obj_transform(obj, |m| m * r))
}

/// Trailing signature of `rot`/`rot_global`, handled before `resolve_vec3_and_subject` since it
/// breaks that helper's even/odd arg-shape convention.
pub(crate) const ROT_VEC2_DEF_IX: usize = 8;

/// `rot`-only trailing signature: single-angle UV-plane rotation of a texture's placement.
const ROT_TEX_DEF_IX: usize = 9;

/// Trailing `translate` signatures for textures (vec2 / x,y forms); break the even/odd convention.
const TRANSLATE_TEX_VEC2_DEF_IX: usize = 6;
const TRANSLATE_TEX_XY_DEF_IX: usize = 7;
/// Path overloads sit after every mesh/texture signature: `translate` (vec2 / x,y), `rot`
/// (angle), `scale` (num|vec2 / x,y), `reflect` (axis / axis+offset), `reflect_x`/`reflect_y`
/// (bare / offset).
const TRANSLATE_PATH_DEF_IX: usize = 8;
const ROT_PATH_DEF_IX: usize = 10;
const SCALE_PATH_DEF_IX: usize = 5;
const REFLECT_PATH_DEF_IX: usize = 2;
const REFLECT_AXIS_PATH_DEF_IX: usize = 2;

/// Counter-clockwise, the opposite winding from the 3D Tait-Bryan `rot`.
fn rot_vec2(arg_refs: &[ArgRef], args: &[Value], kwargs: &FxHashMap<Sym, Value>) -> Value {
  let angle = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
  let p = arg_refs[1].resolve(args, kwargs).as_vec2().unwrap();
  let (sin, cos) = angle.sin_cos();
  Value::Vec2(Vec2::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos))
}

/// Rotation about +Z in UV space; same CCW convention as `rot_vec2`.
fn uv_rotation_mat4(angle: f32) -> Matrix4<f32> {
  let (sin, cos) = angle.sin_cos();
  let mut m = Matrix4::identity();
  m[(0, 0)] = cos;
  m[(0, 1)] = -sin;
  m[(1, 0)] = sin;
  m[(1, 1)] = cos;
  m
}

fn transform_point_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let m = arg_refs[0].resolve(args, kwargs).as_mat4().unwrap();
  let p = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
  Ok(Value::Vec3((m * p.push(1.)).xyz()))
}

fn transform_dir_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let m = arg_refs[0].resolve(args, kwargs).as_mat4().unwrap();
  let v = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
  Ok(Value::Vec3((m * v.push(0.)).xyz()))
}

fn transform_normal_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let m = arg_refs[0].resolve(args, kwargs).as_mat4().unwrap();
  let n = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
  let inv = m.try_inverse().ok_or_else(|| {
    ErrorStack::new("`transform_normal`: transform matrix is singular and can't be inverted")
  })?;
  let out = (inv.transpose() * n.push(0.)).xyz();
  let out = out.try_normalize(1e-12).ok_or_else(|| {
    ErrorStack::new("`transform_normal`: `normal` is degenerate (zero-length after transform)")
  })?;
  Ok(Value::Vec3(out))
}

fn compose_transforms_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  ctx: &EvalCtx,
) -> Result<Value, ErrorStack> {
  let seq = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
  let mut acc = Matrix4::identity();
  for val in seq.consume(ctx) {
    let val = val?;
    let m = val.as_mat4().ok_or_else(|| {
      ErrorStack::new(format!(
        "`compose_transforms`: expected a sequence of mat4, found: {val:?}"
      ))
    })?;
    acc *= m;
  }
  Ok(Value::Mat4(Rc::new(acc)))
}

fn inverse_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let m = arg_refs[0].resolve(args, kwargs).as_mat4().unwrap();
  let inv = m
    .try_inverse()
    .ok_or_else(|| ErrorStack::new("`inverse`: transform matrix is singular"))?;
  Ok(Value::Mat4(Rc::new(inv)))
}

fn transpose_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match arg_refs[0].resolve(args, kwargs) {
    Value::Mat4(m) => Ok(Value::Mat4(Rc::new(m.transpose()))),
    v => Ok(Value::Texture(Rc::new(
      v.as_texture().unwrap().transpose_view(),
    ))),
  }
}

fn apply_mat4_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (mat, mesh_ix) = match def_ix {
    1 => (*arg_refs[0].resolve(args, kwargs).as_mat4().unwrap(), 1),
    _ => (mat4_from_args(arg_refs, args, kwargs), 16),
  };
  let mesh = arg_refs[mesh_ix].resolve(args, kwargs).as_mesh().unwrap();
  let mut new_mesh = mesh.clone(true, false, false);
  new_mesh.transform = mat;
  Ok(Value::Mesh(Rc::new(new_mesh)))
}

fn ambient_light_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let color = arg_refs[0].resolve(args, kwargs); // vec3 or int
      let intensity = arg_refs[1].resolve(args, kwargs).as_float().unwrap();

      let light = AmbientLight::new(color, intensity)
        .map_err(|err| ErrorStack::new(format!("Error creating ambient light: {err}")))?;
      Ok(Value::Light(Box::new(Light::Ambient(light))))
    }
    _ => unimplemented!(),
  }
}

fn hemisphere_light_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let sky_color = arg_refs[0].resolve(args, kwargs);
      let ground_color = arg_refs[1].resolve(args, kwargs);
      let intensity = arg_refs[2].resolve(args, kwargs).as_float().unwrap();

      let light = HemisphereLight::new(sky_color, ground_color, intensity)
        .map_err(|err| ErrorStack::new(format!("Error creating hemisphere light: {err}")))?;
      Ok(Value::Light(Box::new(Light::Hemisphere(light))))
    }
    _ => unimplemented!(),
  }
}

fn rect_area_light_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let color = arg_refs[0].resolve(args, kwargs);
      let intensity = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let width = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      let height = arg_refs[3].resolve(args, kwargs).as_float().unwrap();

      let light = RectAreaLight::new(color, intensity, width, height)
        .map_err(|err| ErrorStack::new(format!("Error creating rect-area light: {err}")))?;
      Ok(Value::Light(Box::new(Light::RectArea(light))))
    }
    _ => unimplemented!(),
  }
}

fn dir_light_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let target = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let color = arg_refs[1].resolve(args, kwargs); // vec3 or int
      let intensity = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      let cast_shadow = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
      let shadow_map_size = arg_refs[4].resolve(args, kwargs); // map or int
      let shadow_map_radius = arg_refs[5].resolve(args, kwargs).as_float().unwrap();
      let shadow_map_blur_samples = arg_refs[6].resolve(args, kwargs).as_int().unwrap() as usize;
      let shadow_map_type = arg_refs[7].resolve(args, kwargs).as_str().unwrap();
      let shadow_map_bias = arg_refs[8].resolve(args, kwargs).as_float().unwrap();
      let shadow_camera = match arg_refs[9].resolve(args, kwargs) {
        Value::Map(map) => {
          ShadowCamera::from_map(map).map_err(|err| err.wrap("Invalid shadow camera parameters"))?
        }
        Value::Nil => ShadowCamera::auto(),
        Value::String(s) if s.as_str() == "auto" => ShadowCamera::auto(),
        other => {
          return Err(ErrorStack::new(format!(
            "`shadow_camera` must be a map, `nil`, or the string \"auto\"; found: {other:?}"
          )))
        }
      };
      let light = DirectionalLight::new(
        target,
        color,
        intensity,
        cast_shadow,
        shadow_map_size,
        shadow_map_radius,
        shadow_map_blur_samples,
        shadow_map_type,
        shadow_map_bias,
        shadow_camera,
      )
      .map_err(|err| ErrorStack::new(format!("Error creating directional light: {err}")))?;
      Ok(Value::Light(Box::new(Light::Directional(light))))
    }
    _ => unimplemented!(),
  }
}

fn set_material_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let material = arg_refs[0]
        .resolve(args, kwargs)
        .as_material(ctx)
        .unwrap()?;
      let mesh = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();

      let mut mesh_handle = mesh.clone(true, true, true);
      mesh_handle.material = Some(material.clone());

      Ok(Value::Mesh(Rc::new(mesh_handle)))
    }
    _ => unimplemented!(),
  }
}

fn set_default_material_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let material = arg_refs[0]
        .resolve(args, kwargs)
        .as_material(ctx)
        .unwrap()?;
      ctx.default_material.replace(Some(material.clone()));
      Ok(Value::Nil)
    }
    _ => unimplemented!(),
  }
}

fn set_rng_seed_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let seed = arg_refs[0].resolve(args, kwargs).as_int().unwrap();
      *ctx.rng() = Pcg32::from_seed(unsafe { std::mem::transmute((seed, seed)) });

      // pump the rng a few times because sometimes that seems to be necessary to get good results
      let _ = ctx.rng().next_u64();
      let _ = ctx.rng().next_u64();
      let _ = ctx.rng().next_u64();

      Ok(Value::Nil)
    }
    _ => unimplemented!(),
  }
}

pub(crate) fn rng_from_i64_seed(seed: i64) -> Pcg32 {
  let mut rng = Pcg32::from_seed(unsafe { std::mem::transmute((seed, seed)) });

  // Keep seeded builtins aligned with `set_rng_seed(seed); rand*()`.
  let _ = rng.next_u64();
  let _ = rng.next_u64();
  let _ = rng.next_u64();

  rng
}

/// The threshold setters are resolved as directives before anything is optimized, so a call that
/// actually runs slipped past that scan.
fn threshold_directive_impl(name: &str) -> Result<Value, ErrorStack> {
  Err(ErrorStack::new(format!(
    "`{name}` is a composition-wide directive and can only appear as a top-level statement in the \
     root node of the main tab"
  )))
}

fn mesh_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let verts = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
      let indices = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();

      let verts: Vec<Vec3> = verts
        .consume(ctx)
        .map(|v| -> Result<Vec3, ErrorStack> {
          let v = v?;
          v.as_vec3().copied().ok_or_else(|| {
            ErrorStack::new(format!(
              "`verts` sequence produced invalid value in call to `mesh`.  Expected Vec3, found: \
               {v:?}"
            ))
          })
        })
        .collect::<Result<_, _>>()?;
      let indices: Vec<u32> = indices
        .consume(ctx)
        .enumerate()
        .map(|(ix, v)| -> Result<u32, ErrorStack> {
          let v = v?;
          let i = v.as_int().ok_or_else(|| {
            ErrorStack::new(format!(
              "`indices` sequence produced invalid value in call to `mesh`.  Expected usize, \
               found: {v:?}"
            ))
          })?;
          if i < 0 {
            return Err(ErrorStack::new(format!(
              "Found negative vtx ix in element {ix} of `indices` sequence passed to `mesh`: {i}",
            )));
          } else if i >= verts.len() as i64 {
            return Err(ErrorStack::new(format!(
              "Found vtx ix {i} in element {ix} of `indices` sequence passed to `mesh`, but there \
               are only {} vertices in the `verts` sequence",
              verts.len()
            )));
          }

          Ok(i as u32)
        })
        .collect::<Result<_, _>>()?;

      if indices.len() % 3 != 0 {
        return Err(ErrorStack::new(format!(
          "Indices sequence passed to `mesh` must have a length that is a multiple of 3 as each \
           set of 3 indices defines a face; found: {}",
          indices.len()
        )));
      }

      let mesh = LinkedMesh::from_indexed_vertices(&verts, &indices, None, None);
      Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh)))))
    }
    1 => Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(
      LinkedMesh::default(),
    ))))),
    _ => unimplemented!(),
  }
}

fn call_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let callable = arg_refs[0].resolve(args, kwargs).as_callable().unwrap();
      ctx.invoke_callable(callable, &[], EMPTY_KWARGS)
    }
    1 => {
      let callable = arg_refs[0].resolve(args, kwargs).as_callable().unwrap();
      let call_args = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      let args = call_args.consume(ctx).collect::<Result<Vec<_>, _>>()?;
      ctx.invoke_callable(callable, &args, EMPTY_KWARGS)
    }
    _ => unimplemented!(),
  }
}

/// `tileable` arg → tiling period in `pos` units: `false` → None, `true` → 1.
pub(crate) fn resolve_tile_period(val: &Value) -> Result<Option<f32>, ErrorStack> {
  match val {
    Value::Bool(false) => Ok(None),
    Value::Bool(true) => Ok(Some(1.)),
    v => {
      let period = v.as_float().unwrap();
      if period <= 0. {
        return Err(ErrorStack::new(format!(
          "`tileable` period must be positive, found: {period}"
        )));
      }
      Ok(Some(period))
    }
  }
}

fn noise_seed(seed: &Value, fn_name: &str) -> Result<u32, ErrorStack> {
  let seed = seed.as_int().unwrap();
  u32::try_from(seed).map_err(|_| {
    ErrorStack::new(format!(
      "Seed for {fn_name} must be in range [0, {}], found: {seed}",
      u32::MAX
    ))
  })
}

/// (seed, octaves, frequency, persistence, lacunarity), in the order the noise kernels take them.
type FbmParams = (u32, usize, f32, f32, f32);

/// Noise params plus the index of the first arg after them.  Odd signatures spell out `seed,
/// octaves, frequency, lacunarity, persistence` ahead of the position; even ones take only the
/// position and use the defaults.
fn fbm_params(
  fn_name: &str,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<(FbmParams, usize), ErrorStack> {
  if def_ix % 2 == 0 {
    return Ok(((0, 4, 1., 0.5, 2.), 0));
  }
  let arg = |ix: usize| arg_refs[ix].resolve(args, kwargs);
  let seed = noise_seed(arg(0), fn_name)?;
  let octaves = arg(1).as_int().unwrap() as usize;
  let frequency = arg(2).as_float().unwrap();
  let lacunarity = arg(3).as_float().unwrap();
  let persistence = arg(4).as_float().unwrap();
  Ok(((seed, octaves, frequency, persistence, lacunarity), 5))
}

fn fbm_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let ((seed, octaves, freq, pers, lac), pos_ix) =
    fbm_params("fbm", def_ix, arg_refs, args, kwargs)?;
  let pos = arg_refs[pos_ix].resolve(args, kwargs);
  let out = match def_ix {
    0 | 1 => fbm_3d(seed, octaves, freq, pers, lac, *pos.as_vec3().unwrap()),
    2 | 3 => {
      let pos = *pos.as_vec2().unwrap();
      match resolve_tile_period(arg_refs[pos_ix + 1].resolve(args, kwargs))? {
        Some(period) => fbm_2d_tileable(seed, octaves, freq, pers, lac, period, pos),
        None => fbm_2d(seed, octaves, freq, pers, lac, pos),
      }
    }
    4 | 5 => fbm_1d(seed, octaves, freq, pers, lac, pos.as_float().unwrap()),
    _ => unimplemented!(),
  };
  Ok(Value::Float(out))
}

/// `fbm_grad` (`chans == 0`) or `fbm2` / `fbm3`; defs mirror `fbm`'s first four.
pub(crate) fn fbm_multi_impl(
  name: &str,
  chans: u32,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let ((seed, octaves, freq, pers, lac), pos_ix) =
    fbm_params(name, def_ix, arg_refs, args, kwargs)?;
  let pos = arg_refs[pos_ix].resolve(args, kwargs);
  if def_ix < 2 {
    let pos = *pos.as_vec3().unwrap();
    return Ok(match chans {
      0 => Value::Vec4(Rc::new(
        fbm_grad_3d(seed, octaves, freq, pers, lac, pos).into(),
      )),
      n => {
        let c = |k: u32| fbm_3d(seed.wrapping_add(k), octaves, freq, pers, lac, pos);
        match n {
          2 => Value::Vec2(Vec2::new(c(0), c(1))),
          _ => Value::Vec3(Vec3::new(c(0), c(1), c(2))),
        }
      }
    });
  }
  let pos = *pos.as_vec2().unwrap();
  let tile = resolve_tile_period(arg_refs[pos_ix + 1].resolve(args, kwargs))?;
  let c = |k: u32| {
    let seed = seed.wrapping_add(k);
    match tile {
      Some(period) => fbm_2d_tileable(seed, octaves, freq, pers, lac, period, pos),
      None => fbm_2d(seed, octaves, freq, pers, lac, pos),
    }
  };
  Ok(match chans {
    0 => Value::Vec3(fbm_grad_2d(seed, octaves, freq, pers, lac, tile, pos).into()),
    2 => Value::Vec2(Vec2::new(c(0), c(1))),
    _ => Value::Vec3(Vec3::new(c(0), c(1), c(2))),
  })
}

fn curl_noise_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let ((seed, octaves, freq, pers, lac), pos_ix) =
    fbm_params("curl_noise", def_ix, arg_refs, args, kwargs)?;
  let pos = arg_refs[pos_ix].resolve(args, kwargs);
  Ok(match def_ix {
    0 | 1 => Value::Vec3(curl_noise_3d(
      seed,
      octaves,
      freq,
      pers,
      lac,
      *pos.as_vec3().unwrap(),
    )),
    2 | 3 => Value::Vec2(curl_noise_2d(
      seed,
      octaves,
      freq,
      pers,
      lac,
      *pos.as_vec2().unwrap(),
    )),
    _ => unimplemented!(),
  })
}

fn ridged_multifractal_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let ((seed, octaves, freq, pers, lac), gain_ix) =
    fbm_params("ridged_multifractal", def_ix, arg_refs, args, kwargs)?;
  let (gain, pos_ix) = if gain_ix == 0 {
    (2., 0)
  } else {
    let gain = arg_refs[gain_ix].resolve(args, kwargs).as_float().unwrap();
    (gain, gain_ix + 1)
  };
  let pos = arg_refs[pos_ix].resolve(args, kwargs);
  let out = match def_ix {
    0 | 1 => ridged_3d(
      seed,
      octaves,
      freq,
      pers,
      lac,
      gain,
      *pos.as_vec3().unwrap(),
    ),
    2 | 3 => ridged_2d(
      seed,
      octaves,
      freq,
      pers,
      lac,
      gain,
      *pos.as_vec2().unwrap(),
    ),
    _ => unimplemented!(),
  };
  Ok(Value::Float(out))
}

/// `worley_noise`'s `range_fn` as a voronoi metric, plus whether the distance is squared.
pub(crate) fn worley_metric(range_fn: &str) -> Result<(&'static str, bool), ErrorStack> {
  Ok(match range_fn {
    "euclidean" => ("euclidean", false),
    "euclidean_squared" | "quadratic" => ("euclidean", true),
    "manhattan" => ("manhattan", false),
    "chebyshev" => ("chebyshev", false),
    _ => {
      return Err(ErrorStack::new(format!(
        "Invalid range function for worley_noise: {range_fn:?}"
      )))
    }
  })
}

pub(crate) fn worley_value(return_type: &str) -> Result<bool, ErrorStack> {
  match return_type {
    "distance" => Ok(false),
    "value" => Ok(true),
    _ => Err(ErrorStack::new(format!(
      "Invalid return type for worley_noise: {return_type:?}"
    ))),
  }
}

fn worley_noise_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let arg = |i: usize| arg_refs[i].resolve(args, kwargs);
  let seed = noise_seed(arg(1), "worley_noise")?;
  let (metric, square) = worley_metric(arg(2).as_str().unwrap())?;
  let value = worley_value(arg(3).as_str().unwrap())?;
  let v = crate::cell_noise::vor_params(
    2,
    &Value::Int(0),
    &Value::Int(seed as i64),
    &Value::Float(1.),
    &Value::String(metric.to_owned()),
  )?;
  let o = crate::cell_noise::voronoi_at(&v, &num_comps(arg(0)), 1 | 1 << 2);
  Ok(Value::Float(worley_out(o[0], o[2], square, value)))
}

#[inline(always)]
pub(crate) fn worley_out(f1: f32, id: f32, square: bool, value: bool) -> f32 {
  let x = if value {
    id
  } else if square {
    f1 * f1
  } else {
    f1
  };
  x * 2. - 1.
}

pub(crate) fn num_comps(v: &Value) -> arrayvec::ArrayVec<f32, 4> {
  match v {
    Value::Int(i) => [*i as f32].into_iter().collect(),
    Value::Float(f) => [*f].into_iter().collect(),
    Value::Vec2(v) => [v.x, v.y].into_iter().collect(),
    Value::Vec3(v) => [v.x, v.y, v.z].into_iter().collect(),
    Value::Vec4(v) => [v.x, v.y, v.z, v.w].into_iter().collect(),
    _ => unreachable!("numeric arg"),
  }
}

pub(crate) fn hash_impl(n_out: u32, x: &Value, seed: &Value) -> Value {
  let (comps, seed) = (num_comps(x), seed.as_int().unwrap() as u32);
  let h = |k| crate::cell_noise::hash(&comps, seed, k);
  match n_out {
    1 => Value::Float(h(0)),
    2 => Value::Vec2(Vec2::new(h(0), h(1))),
    _ => Value::Vec3(Vec3::new(h(0), h(1), h(2))),
  }
}

pub(crate) fn voronoi_impl(c: &BuiltinCall) -> Result<Value, ErrorStack> {
  let pos = num_comps(c.arg(0));
  let v = crate::cell_noise::vor_params(pos.len(), c.arg(1), c.arg(2), c.arg(3), c.arg(4))?;
  let mode = c.arg(5).as_str().unwrap();
  let (slots, live) = crate::cell_noise::return_slots(mode, pos.len()).ok_or_else(|| {
    ErrorStack::new(format!(
      "voronoi `return` must be \"distances\" or \"cell\"; found {mode:?}"
    ))
  })?;
  let o = crate::cell_noise::voronoi_at(&v, &pos, live);
  let [a, b, z, w] = slots.map(|s| o[s]);
  Ok(Value::Vec4(Rc::new(Vec4::new(a, b, z, w))))
}

pub(crate) fn white_noise_impl(c: &BuiltinCall) -> Result<Value, ErrorStack> {
  let (w, h) = (c.arg(0).as_int().unwrap(), c.arg(1).as_int().unwrap());
  if w < 1 || h < 1 || w > texture::MAX_TEXTURE_DIM || h > texture::MAX_TEXTURE_DIM {
    return Err(ErrorStack::new(format!(
      "Invalid texture dims {w}x{h}; expected 1..={} per side",
      texture::MAX_TEXTURE_DIM
    )));
  }
  let (w, h, seed) = (w as usize, h as usize, c.arg(2).as_int().unwrap() as u32);
  let mut px = crate::tex_mem::try_reserve(w * h)?;
  {
    let _sized = crate::par::sized((w * h) as f32 * 0.002);
    crate::par::par_rows_into(&mut px, w, h, |y, row| {
      for (x, o) in row.iter_mut().enumerate() {
        *o = crate::cell_noise::hash(&[x as f32, y as f32], seed, 0);
      }
    });
  }
  Ok(Value::Texture(Rc::new(crate::TextureHandle {
    storage: crate::TexStorage::from_plane_vecs(vec![px]),
    width: w,
    height: h,
    channels: 1,
    wrap: crate::TextureWrap::Repeat,
    min_filter: None,
    mag_filter: None,
    format: None,
    transform: Matrix4::identity(),
    mips: Default::default(),
  })))
}

pub(crate) fn randi_impl(
  rng: &mut Pcg32,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let min = arg_refs[0].resolve(args, kwargs).as_int().unwrap();
      let max = arg_refs[1].resolve(args, kwargs).as_int().unwrap();

      if max < min {
        return Err(ErrorStack::new(format!(
          "Invalid range for rand_int: min ({min}) must be less than or equal to max ({max})"
        )));
      } else if min == max {
        return Ok(Value::Int(min));
      }

      Ok(Value::Int(rng.random_range(min..max)))
    }
    1 => Ok(Value::Int(rng.random())),
    _ => unimplemented!(),
  }
}

pub(crate) fn randv_impl(
  rng: &mut Pcg32,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  fn invalid_bounds_err(min: impl Display, max: impl Display) -> ErrorStack {
    ErrorStack::new(format!(
      "Invalid range for rand_vec3: min ({min}) must be less than or equal to max ({max})"
    ))
  }

  match def_ix {
    0 => {
      let min = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let max = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      if min.x > max.x || min.y > max.y || min.z > max.z {
        return Err(invalid_bounds_err(min, max));
      }
      Ok(Value::Vec3(Vec3::new(
        rand_f32(rng, min.x, max.x),
        rand_f32(rng, min.y, max.y),
        rand_f32(rng, min.z, max.z),
      )))
    }
    1 => {
      let min = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let max = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      if min > max {
        return Err(invalid_bounds_err(min, max));
      } else if min == max {
        return Ok(Value::Vec3(Vec3::new(min, min, min)));
      }
      Ok(Value::Vec3(Vec3::new(
        rng.random_range(min..max),
        rng.random_range(min..max),
        rng.random_range(min..max),
      )))
    }
    2 => Ok(Value::Vec3(Vec3::new(
      rng.random(),
      rng.random(),
      rng.random(),
    ))),
    _ => unimplemented!(),
  }
}

/// `min..max`, collapsing an empty range to `min` instead of panicking.
fn rand_f32(rng: &mut Pcg32, min: f32, max: f32) -> f32 {
  if min < max {
    rng.random_range(min..max)
  } else {
    min
  }
}

fn invalid_randf_range(min: f32, max: f32) -> ErrorStack {
  ErrorStack::new(format!(
    "Invalid range for randf: min ({min}) must be less than or equal to max ({max})"
  ))
}

pub(crate) fn randf_impl(
  rng: &mut Pcg32,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let min = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let max = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      if min > max {
        return Err(invalid_randf_range(min, max));
      }
      Ok(Value::Float(rand_f32(rng, min, max)))
    }
    1 => Ok(Value::Float(rng.random())),
    _ => unimplemented!(),
  }
}

fn verts_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mesh = arg_refs[0]
        .resolve(args, kwargs)
        .as_mesh()
        .unwrap()
        .clone(false, false, true);
      let world_space = arg_refs[1].resolve(args, kwargs).as_bool().unwrap();

      let seq: Rc<dyn Sequence> = if world_space {
        Rc::new(MeshVertsSeq::<true> { mesh })
      } else {
        Rc::new(MeshVertsSeq::<false> { mesh })
      };
      Ok(Value::Sequence(seq))
    }
    _ => unimplemented!(),
  }
}

fn convex_hull_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let verts = consume_vec3s(
        ctx,
        arg_refs[0].resolve(args, kwargs),
        "sequence passed to `convex_hull`",
      )?;
      let out_mesh = convex_hull_from_verts(&verts)
        .map_err(|err| err.wrap("Error in `convex_hull` function"))?;
      Ok(Value::Mesh(Rc::new(out_mesh)))
    }
    1 => {
      let mesh = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      let verts = mesh
        .mesh
        .vertices
        .values()
        .map(|v| (mesh.transform * v.position.push(1.)).xyz())
        .collect::<Vec<_>>();
      let out_mesh = convex_hull_from_verts(&verts)
        .map_err(|err| err.wrap("Error in `convex_hull` function"))?;
      let mut out_mesh = crate::mesh_ops::mesh_ops::with_transferred_attrs(mesh, out_mesh)?;
      out_mesh.material = mesh.material.clone();
      Ok(Value::Mesh(Rc::new(out_mesh)))
    }
    _ => unimplemented!(),
  }
}

fn simplify_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 | 1 => {
      let (tolerance_ix, mesh_ix) = if def_ix == 0 { (0, 1) } else { (1, 0) };
      let tolerance = arg_refs[tolerance_ix]
        .resolve(args, kwargs)
        .as_float()
        .unwrap();
      let mesh = arg_refs[mesh_ix].resolve(args, kwargs).as_mesh().unwrap();
      let engine = arg_refs[2].resolve(args, kwargs);
      let engine = match engine.as_str().unwrap() {
        "meshopt" => crate::mesh_ops::mesh_ops::SimplifyEngine::Meshopt,
        "manifold" => crate::mesh_ops::mesh_ops::SimplifyEngine::Manifold,
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid `engine` for `simplify`: {other}; expected \"meshopt\" or \"manifold\""
          )))
        }
      };
      let attr_tolerance = arg_refs[3].resolve(args, kwargs).as_float();
      if attr_tolerance.is_some_and(|tol| !(tol > 0.)) {
        return Err(ErrorStack::new(
          "Invalid `attr_tolerance` for `simplify`; must be greater than zero, or nil to ignore \
           attributes",
        ));
      }
      let out_mesh_handle = simplify_mesh(
        mesh,
        tolerance,
        engine,
        ctx.read_sharp_angle_threshold_degrees(),
        attr_tolerance,
      )
      .map_err(|err| err.wrap("Error in `simplify` function"))?;
      Ok(Value::Mesh(Rc::new(out_mesh_handle)))
    }
    _ => unimplemented!(),
  }
}

fn sample_voxels_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let dims = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      if dims.x <= 0. || dims.y <= 0. || dims.z <= 0. {
        return Err(ErrorStack::new(format!(
          "All dimensions passed to `voxelize` must be positive, found: {dims:?}",
        )));
      }
      let cb = arg_refs[1].resolve(args, kwargs).as_callable().unwrap();
      let materials: Option<Vec<Rc<Material>>> = match arg_refs[2].resolve(args, kwargs) {
        Value::Sequence(seq) => Some(
          seq
            .consume(ctx)
            .map(|res| match res {
              Ok(val) => val.as_material(ctx).unwrap_or_else(|| {
                Err(ErrorStack::new(format!(
                  "Invalid entry in `materials` passed to `sample_voxels`; expected material, \
                   found: {val:?}"
                )))
              }),
              Err(err) => Err(err),
            })
            .collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Nil => None,
        _ => unreachable!(),
      };

      let cb = move |x: usize, y: usize, z: usize| -> Result<u8, ErrorStack> {
        let val = ctx.invoke_callable(
          &cb,
          &[
            Value::Int(x as i64),
            Value::Int(y as i64),
            Value::Int(z as i64),
          ],
          EMPTY_KWARGS,
        )?;
        match val {
          Value::Int(ix) => {
            if ix < 0 || ix > u8::MAX as i64 {
              Err(ErrorStack::new(format!(
                "cb passed to `voxelize` returned invalid material index: {ix}.  Must be in range \
                 [0, {}]",
                u8::MAX
              )))
            } else {
              Ok(ix as u8)
            }
          }
          Value::Nil => Ok(0),
          Value::Bool(b) => {
            if b {
              Ok(1)
            } else {
              Ok(0)
            }
          }
          _ => Err(ErrorStack::new(format!(
            "Voxel callback passed to `voxelize` must return an integer, boolean, or nil, found: \
             {val:?}",
          ))),
        }
      };

      let use_cgal_remeshing = match arg_refs[3].resolve(args, kwargs) {
        Value::Bool(b) => Some(*b),
        Value::Nil => None,
        _ => unreachable!(),
      };

      let fill_internal_voids = arg_refs[4].resolve(args, kwargs).as_bool().unwrap();

      let out_meshes = sample_voxels(
        [dims.x as usize, dims.y as usize, dims.z as usize],
        cb,
        fill_internal_voids,
        materials.unwrap_or_default(),
        use_cgal_remeshing,
      )?;

      if out_meshes.is_empty() {
        Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(
          LinkedMesh::default(),
        )))))
      } else if out_meshes.len() == 1 {
        Ok(Value::Mesh(Rc::new(out_meshes.into_iter().next().unwrap())))
      } else {
        let seq: Rc<dyn Sequence> = Rc::new(EagerSeq::new(
          out_meshes
            .into_iter()
            .map(|m| Value::Mesh(Rc::new(m)))
            .collect::<Vec<_>>(),
        ));
        Ok(Value::Sequence(seq))
      }
    }
    _ => unimplemented!(),
  }
}

fn fan_fill_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let path = consume_vec3s(
        ctx,
        arg_refs[0].resolve(args, kwargs),
        "sequence passed to `fan_fill`",
      )?;
      let closed = arg_refs[1].resolve(args, kwargs).as_bool().unwrap();
      let flipped = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
      let center = match arg_refs[3].resolve(args, kwargs) {
        Value::Vec3(v) => Some(*v),
        Value::Nil => None,
        _ => None,
      };

      let mesh =
        fan_fill(&path, closed, flipped, center).map_err(|err| err.wrap("Error in `fan_fill`"))?;
      Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh)))))
    }
    1 => {
      let path = arg_refs[0].resolve(args, kwargs).as_path().unwrap();
      let closed_override: Option<bool> = match arg_refs[1].resolve(args, kwargs) {
        Value::Bool(b) => Some(*b),
        _ => None,
      };
      let flipped = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
      let center: Option<Vec3> = match arg_refs[3].resolve(args, kwargs) {
        Value::Vec3(v) => Some(*v),
        Value::Vec2(v) => Some(Vec3::new(v.x, 0., v.y)),
        _ => None,
      };
      let curve_angle_degrees = ctx.resolve_curve_angle_degrees(arg_refs[4].resolve(args, kwargs));
      if curve_angle_degrees <= 0.0 {
        return Err(ErrorStack::new(format!(
          "Invalid curve_angle_degrees for `fan_fill`; expected > 0, found: {curve_angle_degrees}"
        )));
      }
      let curve_angle_radians = curve_angle_degrees.to_radians();
      let sample_count: Option<usize> = match arg_refs[5].resolve(args, kwargs) {
        Value::Nil => None,
        Value::Int(n) if *n >= 2 => Some(*n as usize),
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid sample_count for `fan_fill`; expected int >= 2 or nil, found: {other:?}"
          )))
        }
      };

      let raw = path.sample_subpaths_with_limit(curve_angle_radians, sample_count, ctx)?;

      let subpaths: Vec<(Vec<Vec3>, bool)> = raw
        .into_iter()
        .map(|(pts, is_closed)| {
          (
            pts.into_iter().map(|p| Vec3::new(p.x, 0., p.y)).collect(),
            closed_override.unwrap_or(is_closed),
          )
        })
        .collect();

      let mesh = fan_fill_subpaths(&subpaths, flipped, center)
        .map_err(|err| err.wrap("Error in `fan_fill`"))?;
      Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh)))))
    }
    _ => unimplemented!(),
  }
}

fn tessellate_path_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let path_val = arg_refs[0].resolve(args, kwargs);
      let flipped = arg_refs[1].resolve(args, kwargs).as_bool().unwrap();
      let curve_angle_degrees = ctx.resolve_curve_angle_degrees(arg_refs[2].resolve(args, kwargs));
      let sample_count_val = arg_refs[3].resolve(args, kwargs);
      let sample_count: Option<usize> = match sample_count_val {
        Value::Nil => None,
        Value::Int(n) => Some(*n as usize),
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid sample_count for `tessellate_path`; expected int or nil, found: {other:?}"
          )))
        }
      };
      let fill_rule_override_val = arg_refs[4].resolve(args, kwargs);
      let fill_rule_override: Option<trace_path::FillRule> = match fill_rule_override_val {
        Value::Nil => None,
        val => Some(trace_path::FillRule::parse(val, "tessellate_path")?),
      };

      #[derive(Clone, Copy, PartialEq, Eq)]
      enum TessEngine {
        Auto,
        Lyon,
        Cgal,
      }

      let engine_val = arg_refs[5].resolve(args, kwargs);
      let requested_engine = match engine_val {
        Value::Nil => TessEngine::Auto,
        Value::String(s) => match s.as_str() {
          "lyon" => TessEngine::Lyon,
          "cgal" => TessEngine::Cgal,
          other => {
            return Err(ErrorStack::new(format!(
              "Invalid engine argument for `tessellate_path`; expected \"lyon\", \"cgal\", or \
               nil, found: \"{other}\""
            )))
          }
        },
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid engine argument for `tessellate_path`; expected String or Nil, found: \
             {other:?}"
          )))
        }
      };

      let max_edge_len: Option<f32> = match arg_refs[6].resolve(args, kwargs) {
        Value::Nil => None,
        Value::Int(n) if *n > 0 => Some(*n as f32),
        Value::Float(f) if *f > 0.0 => Some(*f),
        Value::Int(_) | Value::Float(_) => {
          return Err(ErrorStack::new(
            "Invalid max_edge_len for `tessellate_path`; expected a positive number or nil",
          ))
        }
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid max_edge_len for `tessellate_path`; expected number or nil, found: {other:?}"
          )))
        }
      };

      // CGAL only guarantees Delaunay-refinement termination for aspect_bound <= 0.125, which
      // corresponds to min angle ≲ arcsin(sqrt(0.125)) ≈ 20.7°.  Higher values can loop
      // indefinitely, so we cap there.
      const MIN_ANGLE_DEGREES_CAP: f32 = 20.7;
      let min_angle_squared_sine: Option<f32> = match arg_refs[7].resolve(args, kwargs) {
        Value::Nil => None,
        Value::Int(n) => Some(*n as f32),
        Value::Float(f) => Some(*f),
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid min_angle_degrees for `tessellate_path`; expected number or nil, found: \
             {other:?}"
          )))
        }
      }
      .map(|deg| -> Result<f32, ErrorStack> {
        if deg < 0.0 || deg > MIN_ANGLE_DEGREES_CAP {
          return Err(ErrorStack::new(format!(
            "Invalid min_angle_degrees for `tessellate_path`: {deg} is out of range [0, \
             {MIN_ANGLE_DEGREES_CAP}].  CGAL's Delaunay refinement is only guaranteed to \
             terminate up to ~20.7°; pass 0 to disable the shape criterion entirely."
          )));
        }
        let sin = deg.to_radians().sin();
        Ok(sin * sin)
      })
      .transpose()?;

      let plane = match arg_refs[8].resolve(args, kwargs) {
        Value::Nil => crate::mesh_ops::tessellate_polygon::TessPlane::default(),
        Value::String(s) => crate::mesh_ops::tessellate_polygon::TessPlane::parse(s.as_str())
          .ok_or_else(|| {
            ErrorStack::new(format!(
              "Invalid plane for `tessellate_path`; expected a two-axis swizzle of distinct axes \
               (\"xz\", \"zx\", \"xy\", \"yx\", \"yz\", \"zy\"), found: \"{s}\""
            ))
          })?,
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid plane for `tessellate_path`; expected String or Nil, found: {other:?}"
          )))
        }
      };

      if (max_edge_len.is_some() || min_angle_squared_sine.is_some())
        && requested_engine == TessEngine::Lyon
      {
        return Err(ErrorStack::new(
          "`tessellate_path` refinement (`max_edge_len`, `min_angle_degrees`) is only supported \
           by the CGAL engine; omit `engine` or set engine=\"cgal\"",
        ));
      }

      if let Some(n) = sample_count {
        if n < 3 {
          return Err(ErrorStack::new(format!(
            "Invalid sample_count for `tessellate_path`; expected >= 3, found: {n}"
          )));
        }
      }

      let curve_angle_radians = if curve_angle_degrees <= 0.0 {
        0.0
      } else {
        curve_angle_degrees.to_radians()
      };

      // `lyon` can consume discrete path features directly.  Skip when refinement was requested,
      // since `max_edge_len` and `min_angle_degrees` are CGAL-only features.
      if requested_engine != TessEngine::Cgal
        && max_edge_len.is_none()
        && min_angle_squared_sine.is_none()
      {
        if let Some(sampler) = path_val.as_path() {
          {
            let sampler_fr = sampler.fill_rule;
            let sampler_lyon_fr = sampler_fr.and_then(|fr| fr.to_lyon_fill_rule().ok());

            // A fill rule only forces lyon when CGAL's nesting-based fill can't honor it:
            // winding-dependent rules over multiple subpaths (single-subpath fills collapse to
            // the same region).  Unknown subpath count is treated as multiple.
            let n_subpaths = sampler.subpath_topology().map(|t| t.len());
            let fr_needs_lyon = |fr: trace_path::FillRule| {
              fr != trace_path::FillRule::EvenOdd && n_subpaths.map(|n| n > 1).unwrap_or(true)
            };
            let should_use_lyon = requested_engine == TessEngine::Lyon
              || fill_rule_override.map(fr_needs_lyon).unwrap_or(false)
              || sampler_fr.map(fr_needs_lyon).unwrap_or(false);

            if should_use_lyon {
              if let Some(lyon_path) = sampler.to_lyon_path() {
                let fill_rule = fill_rule_override
                  .and_then(|fr| fr.to_lyon_fill_rule().ok())
                  .or(sampler_lyon_fr)
                  .unwrap_or(lyon_tessellation::FillRule::NonZero);
                let mesh = crate::mesh_ops::tessellate_polygon::tessellate_lyon_path(
                  &lyon_path, fill_rule, flipped, plane,
                )?;
                return Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh)))));
              }
            }
          }
        }
      }

      let mut paths: Vec<Vec<Vec2>> = Vec::new();
      let mut sampler_fill_rule: Option<trace_path::FillRule> = None;

      let mut push_clean_path = |points: Vec<Vec2>, label: &str| -> Result<(), ErrorStack> {
        if points.is_empty() {
          return Ok(());
        }

        let cleaned = dedup_loop_points(points);

        if cleaned.len() < 3 {
          return Err(ErrorStack::new(format!(
            "Cannot tessellate path with fewer than 3 points after cleanup in {label}; provided \
             path has {} points",
            cleaned.len()
          )));
        }

        paths.push(cleaned);
        Ok(())
      };

      if let Some(seq) = path_val.as_sequence() {
        for_each_vec2_loop(ctx, &*seq, "tessellate_path", &mut push_clean_path)?;
      } else if let Some(path) = path_val.as_path() {
        if fill_rule_override.is_none() {
          sampler_fill_rule = path.fill_rule;
        }
        for (ix, (points, _closed)) in path
          .sample_subpaths_with_limit(curve_angle_radians, sample_count, ctx)?
          .into_iter()
          .enumerate()
        {
          push_clean_path(points, &format!("subpath {ix}"))?;
        }
      } else {
        return Err(ErrorStack::new(format!(
          "Invalid path argument for `tessellate_path`; expected Sequence or Path, found: \
           {path_val:?}"
        )));
      }

      // CGAL implements nesting-based fill (equivalent to evenodd).  Any fill rule that depends
      // on winding direction can only be honored exactly by the lyon backend, but for a single
      // subpath all rules collapse to the same result, so we still allow them through CGAL.
      let fr_incompatible_with_cgal = |fr: trace_path::FillRule| -> bool {
        if paths.len() <= 1 {
          return false;
        }
        match fr {
          trace_path::FillRule::EvenOdd => false,
          trace_path::FillRule::NonZero
          | trace_path::FillRule::Positive
          | trace_path::FillRule::Negative => true,
        }
      };
      let cgal_incompatible_fr = fill_rule_override
        .filter(|fr| fr_incompatible_with_cgal(*fr))
        .or_else(|| sampler_fill_rule.filter(|fr| fr_incompatible_with_cgal(*fr)));

      if requested_engine == TessEngine::Cgal {
        if let Some(fr) = cgal_incompatible_fr {
          return Err(ErrorStack::new(format!(
            "`tessellate_path` with engine=\"cgal\" does not support the {fr:?} fill rule \
             combined with multiple subpaths (CGAL uses nesting-based fill, equivalent to \
             evenodd); use engine=\"lyon\" or change the fill_rule"
          )));
        }
      }

      // Route to lyon only when explicitly requested, or when CGAL can't honor the requested
      // fill rule.  Otherwise prefer CGAL (cleaner topology, no T-junctions, supports holes via
      // nesting, and is the only backend that can run mesh refinement).
      let use_lyon = requested_engine == TessEngine::Lyon || cgal_incompatible_fr.is_some();

      let mesh = if use_lyon {
        let lyon_fill_rule = fill_rule_override
          .and_then(|fr| fr.to_lyon_fill_rule().ok())
          .or_else(|| sampler_fill_rule.and_then(|fr| fr.to_lyon_fill_rule().ok()))
          .unwrap_or(lyon_tessellation::FillRule::NonZero);
        crate::mesh_ops::tessellate_polygon::tessellate_2d_paths_with_lyon(
          &paths,
          lyon_fill_rule,
          flipped,
          plane,
        )?
      } else {
        let options = crate::mesh_ops::tessellate_polygon::CgalCdtOptions {
          max_edge_len,
          min_angle_squared_sine,
        };
        crate::mesh_ops::tessellate_polygon::tessellate_2d_paths_multi(
          &paths, flipped, plane, options,
        )?
      };
      Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh)))))
    }
    _ => unimplemented!(),
  }
}

/// Drops consecutive coincident points and the closing duplicate of a loop.
fn dedup_loop_points(points: Vec<Vec2>) -> Vec<Vec2> {
  const EPS_SQ: f32 = 1e-5 * 1e-5;
  let mut cleaned: Vec<Vec2> = Vec::with_capacity(points.len());
  for point in points {
    if cleaned
      .last()
      .is_some_and(|last| (*last - point).norm_squared() <= EPS_SQ)
    {
      continue;
    }
    cleaned.push(point);
  }
  if cleaned.len() >= 2 && (cleaned[0] - *cleaned.last().unwrap()).norm_squared() <= EPS_SQ {
    cleaned.pop();
  }
  cleaned
}

/// Feeds `push` each loop of a `Seq<Vec2>` (a single loop) or `Seq<Seq<Vec2>>`, along with a
/// label naming it for error messages.
fn for_each_vec2_loop(
  ctx: &EvalCtx,
  seq: &dyn Sequence,
  fn_name: &str,
  mut push: impl FnMut(Vec<Vec2>, &str) -> Result<(), ErrorStack>,
) -> Result<(), ErrorStack> {
  let mut flat_points: Vec<Vec2> = Vec::new();
  let mut saw_nested = false;
  let mut saw_points = false;

  for (ix, res) in seq.consume(ctx).enumerate() {
    match res? {
      Value::Vec2(v) => {
        if saw_nested {
          return Err(ErrorStack::new(format!(
            "Invalid path sequence for `{fn_name}`; found mixed Vec2 and Sequence entries"
          )));
        }
        saw_points = true;
        flat_points.push(v);
      }
      Value::Sequence(inner) => {
        if saw_points {
          return Err(ErrorStack::new(format!(
            "Invalid path sequence for `{fn_name}`; found mixed Vec2 and Sequence entries"
          )));
        }
        saw_nested = true;
        let points = inner
          .consume(ctx)
          .enumerate()
          .map(|(inner_ix, res)| match res {
            Ok(Value::Vec2(v)) => Ok(v),
            Ok(other) => Err(ErrorStack::new(format!(
              "Expected Vec2 in nested path sequence for `{fn_name}` at [{ix}][{inner_ix}], \
               found: {other:?}"
            ))),
            Err(err) => Err(err),
          })
          .collect::<Result<Vec<_>, _>>()?;
        push(points, &format!("subpath {ix}"))?;
      }
      other => {
        return Err(ErrorStack::new(format!(
          "Invalid path sequence for `{fn_name}`; expected Vec2 or Sequence, found: {other:?}"
        )))
      }
    }
  }

  if saw_points {
    push(flat_points, "path sequence")?;
  }
  Ok(())
}

/// Discretizes a fillable path (Seq<Vec2>, Seq<Seq<Vec2>>, or a path callable) into cleaned,
/// closed 2D subpaths ready for constrained triangulation.  Mirrors `tessellate_path`'s cleanup
/// (dedup coincident points, drop the closing duplicate, require >= 3 points) and reuses
/// `sample_path_subpaths` for the callable case.
pub(crate) fn discretize_fillable_paths(
  ctx: &EvalCtx,
  path_val: &Value,
  curve_angle_radians: f32,
  sample_count: usize,
  fn_name: &str,
) -> Result<Vec<Vec<Vec2>>, ErrorStack> {
  let mut paths: Vec<Vec<Vec2>> = Vec::new();
  let mut push_clean = |points: Vec<Vec2>, label: &str| -> Result<(), ErrorStack> {
    let cleaned = dedup_loop_points(points);
    if cleaned.len() < 3 {
      return Err(ErrorStack::new(format!(
        "Cannot fill path with fewer than 3 points after cleanup in {label} for `{fn_name}`; got \
         {}",
        cleaned.len()
      )));
    }
    paths.push(cleaned);
    Ok(())
  };

  if let Some(seq) = path_val.as_sequence() {
    for_each_vec2_loop(ctx, &*seq, fn_name, &mut push_clean)?;
  } else if let Some(path) = path_val.as_path() {
    let subpaths = sample_path_subpaths(ctx, path, curve_angle_radians, sample_count, Some(true))?;
    for (ix, (points, _closed)) in subpaths.into_iter().enumerate() {
      push_clean(points, &format!("subpath {ix}"))?;
    }
  } else {
    return Err(ErrorStack::new(format!(
      "Invalid path argument for `{fn_name}`; expected Sequence or Path, found: {path_val:?}"
    )));
  }

  if paths.is_empty() {
    return Err(ErrorStack::new(format!(
      "`{fn_name}` produced no fillable subpaths from the given path"
    )));
  }
  Ok(paths)
}

/// A unit vector perpendicular to `n` (arbitrary in-plane direction), for degenerate-tangent
/// fallback.
fn any_perp(n: Vec3) -> Vec3 {
  let axis = if n.x.abs() < 0.9 {
    Vec3::x()
  } else {
    Vec3::y()
  };
  let t = axis - n * n.dot(&axis);
  if t.norm() > 1e-9 {
    t.normalize()
  } else {
    Vec3::x()
  }
}

/// Walks the border edges of a cap mesh (keyed `VertexKey::dense(i)`) into ordered loops, returning
/// per boundary vertex its cumulative 3D arc-length along the loop and its loop-tangent direction
/// (interior vertices stay `None`), plus, per loop, its closure at the seam vertex: `(last vertex,
/// perimeter)` keyed by the loop's start index (all other entries `None`).  Feeds `embed_path`'s
/// walls `rail_sweep`-style arc-length × thickness UVs, a boundary-following tangent, and the wrap
/// seam to split.
fn embed_boundary_arclen_tangents(
  cap: &LinkedMesh<()>,
  positions: &[Vec3],
) -> (
  Vec<Option<f32>>,
  Vec<Option<Vec3>>,
  Vec<Option<(usize, f32)>>,
) {
  let n = positions.len();
  let mut adj: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
  for edge in cap.edges.values() {
    if edge.faces.len() != 1 {
      continue;
    }
    let a = edge.vertices[0].ix() as usize;
    let b = edge.vertices[1].ix() as usize;
    adj.entry(a).or_default().push(b);
    adj.entry(b).or_default().push(a);
  }

  let mut arclen = vec![None; n];
  let mut btan = vec![None; n];
  let mut closure = vec![None; n];
  let mut visited = vec![false; n];
  for start in 0..n {
    if visited[start] || !adj.contains_key(&start) {
      continue;
    }
    // Assumes each border vertex has exactly 2 border neighbors; loops that touch at a vertex
    // would walk across each other and get bogus arc lengths.
    let mut order = Vec::new();
    let (mut cur, mut prev) = (start, usize::MAX);
    loop {
      visited[cur] = true;
      order.push(cur);
      let nbrs = &adj[&cur];
      let next = nbrs.iter().copied().find(|&x| x != prev).unwrap_or(nbrs[0]);
      if next == start || visited[next] {
        break;
      }
      prev = cur;
      cur = next;
    }
    let m = order.len();
    if m < 2 {
      continue;
    }
    let mut cum = 0.;
    for k in 0..m {
      arclen[order[k]] = Some(cum);
      cum += (positions[order[(k + 1) % m]] - positions[order[k]]).norm();
    }
    for k in 0..m {
      let t = positions[order[(k + 1) % m]] - positions[order[(k + m - 1) % m]];
      btan[order[k]] = Some(if t.norm() > 1e-9 {
        t.normalize()
      } else {
        Vec3::x()
      });
    }
    closure[order[0]] = Some((order[m - 1], cum));
  }
  (arclen, btan, closure)
}

/// Crease-identity tangency (design §12.2e): a true crease edge is tangent to the guard's zero
/// set, i.e. ∇g ⊥ ê at its endpoints.  An endpoint at a crease *intersection* (saddle of a
/// product guard, ∇g → 0) has a pure-noise gradient — its check is skipped rather than failed, so
/// the genuine crease spokes radiating from an X vertex still mark; a chord bridging two branches
/// has two *reliable*, non-perpendicular gradients and is still rejected.
pub(crate) fn crease_edge_tangent(ga: Vec2, gb: Vec2, e_hat: Vec2) -> bool {
  let (na, nb) = (ga.norm(), gb.norm());
  let a_reliable = na > 1e-12 && na > 0.05 * nb;
  let b_reliable = nb > 1e-12 && nb > 0.05 * na;
  (!a_reliable || (ga.dot(&e_hat) / na).abs() <= 0.45)
    && (!b_reliable || (gb.dot(&e_hat) / nb).abs() <= 0.45)
}

fn pos_key(p: Vec3) -> [u32; 3] {
  [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]
}

/// Which surface of an embedded solid the faces around a vertex belong to; `Mixed` when they
/// disagree.
#[derive(Clone, Copy, PartialEq)]
enum FanKind {
  PhiCap,
  OffsetCap,
  Wall,
  Mixed,
}

fn classify_fan(
  mesh: &LinkedMesh<()>,
  vk: VertexKey,
  face_kind: impl Fn(FaceKey) -> FanKind,
) -> FanKind {
  let mut kind = None;
  let mut seen: Vec<FaceKey> = Vec::new();
  for &ek in &mesh.vertices[vk].edges {
    for &fk in &mesh.edges[ek].faces {
      if seen.contains(&fk) {
        continue;
      }
      seen.push(fk);
      let face = face_kind(fk);
      if kind.is_some_and(|k| k != face) {
        return FanKind::Mixed;
      }
      kind = Some(face);
    }
  }
  kind.unwrap_or(FanKind::Mixed)
}

/// Splits a boundary loop's wall wrap-seam: the closure quad where U jumps perimeter→0 and
/// crushes the texture.  Clones the seam-side wall verts (at `seam_positions`) onto just the
/// closure faces (those touching `last_positions`) and gives the clones U=`perim`, à la
/// `rail_sweep::split_profile_seams`.  `split_off_faces` carries the shading normal + channel
/// slots to the clone, so the complete-normal set survives; a seam fan already isolated (a sharp
/// corner) has its U set in place instead (no orphan).
fn split_wall_wrap_seam(
  mesh: &mut LinkedMesh<()>,
  verts_by_pos: &FxHashMap<[u32; 3], Vec<VertexKey>>,
  classify: impl Fn(&LinkedMesh<()>, VertexKey) -> FanKind,
  seam_positions: &[Vec3],
  last_positions: &[Vec3],
  in_rail: impl Fn(FaceKey) -> bool,
  frame_normal: Vec3,
  perim: f32,
) {
  let vlast_keys: Vec<[u32; 3]> = last_positions.iter().map(|&p| pos_key(p)).collect();
  for &seam_pos in seam_positions {
    let Some(keys) = verts_by_pos.get(&pos_key(seam_pos)) else {
      continue;
    };
    for &vk in keys {
      let cn = mesh
        .shading_normals
        .get(vk)
        .copied()
        .unwrap_or(frame_normal);
      let is_wall = match classify(mesh, vk) {
        FanKind::Wall => true,
        FanKind::Mixed => frame_normal.dot(&cn).abs() <= 0.5,
        _ => false,
      };
      if !is_wall {
        continue;
      }
      let mut incident: Vec<FaceKey> = Vec::new();
      for &ek in &mesh.vertices[vk].edges {
        for &fk in &mesh.edges[ek].faces {
          if !incident.contains(&fk) {
            incident.push(fk);
          }
        }
      }
      let wrap: Vec<FaceKey> = incident
        .iter()
        .copied()
        .filter(|&fk| {
          in_rail(fk)
            && mesh.faces[fk]
              .vertices
              .iter()
              .any(|&fv| vlast_keys.contains(&pos_key(mesh.vertices[fv].position)))
        })
        .collect();
      if wrap.is_empty() {
        continue;
      }
      let target = if wrap.len() == incident.len() {
        vk
      } else {
        mesh.split_off_faces(vk, &wrap)
      };
      if let Some(uv_ch) = mesh.vertex_channels.get_mut("uv") {
        if let Some(mut uv) = uv_ch.get(vk) {
          uv[0] = perim;
          uv_ch.set(target, uv);
        }
      }
    }
  }
}

fn embed_path_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  use crate::mesh_ops::tessellate_polygon::{
    estimate_embed_frame, tessellate_2d_paths_embedded, tessellate_2d_paths_embedded_refined,
    AutodiffEmbedFrame, CgalCdtOptions, CreaseUvs, EmbedFrame, NormalMode, Prime, RefineStats,
  };
  use crate::mesh_ops::tessellate_regions::{Creases, Join, RegionSolid, Surf};
  use crate::tex_vectorize::{try_vectorized_floats, Floats};

  match def_ix {
    0 => {
      let embed_cb = arg_refs[0]
        .resolve(args, kwargs)
        .as_callable()
        .unwrap()
        .clone();
      let warn_at = |msg: &str| {
        if let Callable::Closure(c) = &*embed_cb {
          ctx.push_warning(crate::tex_vectorize::body_loc(c), msg)
        }
      };
      let thickness_val = arg_refs[1].resolve(args, kwargs).clone();
      let path_val = arg_refs[2].resolve(args, kwargs).clone();
      let flipped = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
      let tolerance: Option<f32> = match arg_refs[4].resolve(args, kwargs) {
        Value::Nil => None,
        Value::Int(n) if *n > 0 => Some(*n as f32),
        Value::Float(f) if *f > 0.0 => Some(*f),
        Value::Int(_) | Value::Float(_) => {
          return Err(ErrorStack::new(
            "Invalid tolerance for `embed_path`; expected a positive number or nil",
          ))
        }
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid tolerance for `embed_path`; expected number or nil, found: {other:?}"
          )))
        }
      };
      let normal_mode = match arg_refs[6].resolve(args, kwargs) {
        Value::Nil => NormalMode::Auto,
        v => match v.as_str() {
          Some(s) => NormalMode::parse(s).ok_or_else(|| {
            ErrorStack::new(format!(
              "Invalid normal_mode for `embed_path`: {s:?}; expected \"auto\", \"autodiff\", \
               \"finite_diff\", \"mesh\", or nil"
            ))
          })?,
          None => {
            return Err(ErrorStack::new(format!(
              "Invalid normal_mode for `embed_path`; expected string or nil, found: {v:?}"
            )))
          }
        },
      };
      let split_seams = arg_refs[7].resolve(args, kwargs).as_bool().unwrap();
      let join = match arg_refs[8].resolve(args, kwargs).as_str() {
        Some("miter") => Join::Miter,
        Some("bevel") => Join::Bevel,
        Some("round") => Join::Round,
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid join for `embed_path`: {other:?}; expected \"miter\", \"bevel\" or \"round\""
          )))
        }
      };
      let direction_val = arg_refs[9].resolve(args, kwargs).clone();
      if !matches!(
        direction_val,
        Value::Nil | Value::Vec3(_) | Value::Callable(_)
      ) {
        return Err(ErrorStack::new(format!(
          "Invalid direction for `embed_path`; expected vec3, callable or nil, found: \
           {direction_val:?}"
        )));
      }
      let directed = !matches!(direction_val, Value::Nil);
      if directed && (normal_mode == NormalMode::Mesh || tolerance.is_none()) {
        return Err(ErrorStack::new(
          "`embed_path` direction needs `tolerance` set and an analytic normal_mode",
        ));
      }
      if split_seams && normal_mode == NormalMode::Mesh {
        return Err(ErrorStack::new(
          "`embed_path` split_seams=true requires an analytic normal_mode (the authored \
           normals/UVs/tangents come from the surface frame); use normal_mode=nil, \"autodiff\", \
           or \"finite_diff\"",
        ));
      }
      if !matches!(
        thickness_val,
        Value::Int(_) | Value::Float(_) | Value::Callable(_)
      ) {
        return Err(ErrorStack::new(format!(
          "Invalid thickness for `embed_path`; expected number or callable, found: \
           {thickness_val:?}"
        )));
      }

      let curve_angle_radians = ctx
        .resolve_curve_angle_degrees(arg_refs[5].resolve(args, kwargs))
        .to_radians();
      let paths = discretize_fillable_paths(ctx, &path_val, curve_angle_radians, 64, "embed_path")?;

      // User-callback results evaluated a batch at a time, by argument bits.  Only `prime` fills
      // these, so a callback the vectorizer rejects (any impure one included) is never memoized.
      #[derive(Default)]
      struct Primed {
        embed: FxHashMap<[u32; 2], Vec3>,
        jac: FxHashMap<[u32; 2], (Vec3, Vec3)>,
        dist: FxHashMap<[u32; 5], f32>,
        dir: FxHashMap<[u32; 5], Vec3>,
        /// Raw embed guards then thickness guards, and how many of them are embed guards.
        guards: FxHashMap<[u32; 2], Rc<[f32]>>,
        n_embed_guards: usize,
        guards_off: bool,
        /// Points whose frame, thickness and direction inputs have all been offered.
        framed: FxHashSet<[u32; 2]>,
        /// Callbacks (embed, jacobian, thickness, direction) that didn't vectorize.
        off: [bool; 4],
        mismatch: Option<String>,
      }
      let primed: RefCell<Primed> = Default::default();
      let bits2 = |uv: Vec2| [uv.x.to_bits(), uv.y.to_bits()];
      let bits5 = |p: Vec3, uv: Vec2| {
        let [u, v] = bits2(uv);
        [p.x.to_bits(), p.y.to_bits(), p.z.to_bits(), u, v]
      };

      let scalar = [
        Some(&embed_cb),
        thickness_val.as_callable(),
        direction_val.as_callable(),
      ]
      .map(|cb| crate::tex_vectorize::ScalarTally::new(ctx, cb.map(|cb| &**cb)));
      let embed = |uv: Vec2| -> Result<Vec3, ErrorStack> {
        {
          let primed = primed.borrow();
          if let Some(why) = &primed.mismatch {
            return Err(ErrorStack::new(why.clone()));
          }
          if let Some(&pos) = primed.embed.get(&bits2(uv)) {
            return Ok(pos);
          }
        }
        let out = scalar[0]
          .tick(ctx.invoke_callable(&embed_cb, &[Value::Vec2(uv)], EMPTY_KWARGS))
          .map_err(|err| err.wrap("Error produced by `embed` callable in `embed_path`"))?;
        out.as_vec3().copied().ok_or_else(|| {
          ErrorStack::new(format!(
            "Expected Vec3 from `embed` callable in `embed_path`, found: {out:?}"
          ))
        })
      };

      // 1-arg thickness closures silently ignore the extra domain-coord arg.
      let distance = |pos: Vec3, uv: Vec2| -> Result<f32, ErrorStack> {
        match &thickness_val {
          Value::Callable(cb) => {
            if let Some(&d) = primed.borrow().dist.get(&bits5(pos, uv)) {
              return Ok(d);
            }
            let out = scalar[1]
              .tick(ctx.invoke_callable(cb, &[Value::Vec3(pos), Value::Vec2(uv)], EMPTY_KWARGS))
              .map_err(|err| err.wrap("Error produced by `thickness` callable in `embed_path`"))?;
            out.as_float().ok_or_else(|| {
              ErrorStack::new(format!(
                "Expected number from `thickness` callable in `embed_path`, found: {out:?}"
              ))
            })
          }
          _ => Ok(thickness_val.as_float().unwrap()),
        }
      };

      let autodiff_frame = matches!(normal_mode, NormalMode::Auto | NormalMode::Autodiff)
        .then(|| AutodiffEmbedFrame::try_build(ctx, &embed_cb))
        .flatten();
      if normal_mode == NormalMode::Autodiff && autodiff_frame.is_none() {
        return Err(ErrorStack::new(
          "`embed_path` normal_mode=\"autodiff\" requires an autodiff-differentiable `embed` \
           closure (single typed `vec2` param, only supported builtins/operators); pass nil for \
           automatic finite-difference fallback or use normal_mode=\"finite_diff\"",
        ));
      }

      // Finite-difference step scaled to the domain so it stays well above f32 ulp at large
      // path coords while remaining small relative to feature size.
      let fd_step = {
        let (mut lo, mut hi) = (Vec2::repeat(f32::INFINITY), Vec2::repeat(f32::NEG_INFINITY));
        for p in paths.iter().flatten() {
          lo = lo.inf(p);
          hi = hi.sup(p);
        }
        let max_abs = lo.abs().sup(&hi.abs()).max();
        ((hi - lo).norm() * 1e-3).max(max_abs * 1e-5)
      };
      let embed_frame = |uv: Vec2| match &autodiff_frame {
        Some(f) => match primed.borrow().jac.get(&bits2(uv)) {
          Some(&(du, dv)) => Ok(EmbedFrame::from_partials(embed(uv)?, du, dv)),
          None => f.frame(ctx, uv),
        },
        None => estimate_embed_frame(uv, fd_step, &embed),
      };

      // A variable thickness curves the offset cap even where φ is flat, so refinement must track
      // the combined surface Ψ = φ + s·t·N too.  The cap faces ∓(φ_u × φ_v) for flipped=false/true
      // (see the winding swap in the tessellators) and the offset follows the cap facing.
      let offset_sign: f32 = if flipped { 1. } else { -1. };
      // `direction` stands in for the normal the offset follows; the true frame still shades.
      let direct = |mut frame: EmbedFrame, uv: Vec2| -> Result<EmbedFrame, ErrorStack> {
        let dir = match &direction_val {
          Value::Nil => return Ok(frame),
          Value::Vec3(d) => *d,
          cb => match primed.borrow().dir.get(&bits5(frame.pos, uv)) {
            Some(&dir) => dir,
            None => {
              let out = scalar[2]
                .tick(ctx.invoke_callable(
                  cb.as_callable().unwrap(),
                  &[Value::Vec3(frame.pos), Value::Vec2(uv)],
                  EMPTY_KWARGS,
                ))
                .map_err(|err| {
                  err.wrap("Error produced by `direction` callable in `embed_path`")
                })?;
              *out.as_vec3().ok_or_else(|| {
                ErrorStack::new(format!(
                  "Expected Vec3 from `direction` callable in `embed_path`, found: {out:?}"
                ))
              })?
            }
          },
        };
        let unit = dir
          .try_normalize(1e-12)
          .ok_or_else(|| ErrorStack::new("`embed_path` direction must not be the zero vector"))?;
        frame.normal = unit * offset_sign;
        Ok(frame)
      };
      // `cb` over `n` points as one vectorized pass, `arg(i, j)` being param `i` at point `j`.
      let batch = |cb: &Rc<Callable>,
                   arities: &[u8],
                   n: usize,
                   arg: &dyn Fn(usize, usize) -> Vec3,
                   out: Option<usize>|
       -> Option<Vec<Rc<crate::Plane>>> {
        let Callable::Closure(closure) = &**cb else {
          return None;
        };
        let arities = &arities[..closure.params.len().min(arities.len())];
        let pack = || {
          let planes = arities.iter().enumerate().flat_map(|(i, &arity)| {
            (0..arity as usize)
              .map(move |c| Rc::new(crate::Plane::adopt((0..n).map(|j| arg(i, j)[c]).collect())))
          });
          Some(planes.collect())
        };
        let planes = match out {
          Some(out) => {
            let (planes, _) = crate::tex_vectorize::try_vectorized_vertex(
              ctx,
              cb,
              arities,
              arities.len(),
              &[],
              None,
              n,
              pack,
            )?
            .ok()?;
            (planes.len() == out).then_some(planes)?
          }
          None => try_vectorized_floats(ctx, cb, Floats::Scalars, arities, n, pack)?.ok()?,
        };
        if ctx.tex_vectorize.verify.get() {
          for j in 0..n {
            let args: Vec<Value> = (arities.iter().enumerate())
              .map(|(i, &arity)| match arity {
                2 => Value::Vec2(arg(i, j).xy()),
                _ => Value::Vec3(arg(i, j)),
              })
              .collect();
            let lanes: Vec<f32> = match ctx.invoke_callable(cb, &args, EMPTY_KWARGS) {
              Ok(Value::Float(x)) => vec![x],
              Ok(Value::Int(x)) => vec![x as f32],
              Ok(Value::Vec3(v)) => v.iter().copied().collect(),
              Ok(Value::Sequence(seq)) => {
                let els = seq.consume(ctx).map(|v| v.ok().and_then(|v| v.as_float()));
                els.collect::<Option<_>>().unwrap_or_default()
              }
              _ => continue,
            };
            let same = |(a, p): (&f32, &Rc<crate::Plane>)| {
              a.to_bits() == p[j].to_bits() || a.is_nan() && p[j].is_nan()
            };
            if lanes.len() != planes.len() || !lanes.iter().zip(&planes).all(same) {
              primed.borrow_mut().mismatch = Some(format!(
                "VECTORIZE_VERIFY: vectorized `embed_path` callback at {args:?} gave {:?}, scalar \
                 {lanes:?}",
                planes.iter().map(|p| p[j]).collect::<Vec<_>>()
              ));
            }
          }
        }
        Some(planes)
      };
      // Evaluates the callbacks at `uvs` ahead of the one-at-a-time calls that follow; `frames`
      // covers what `offset_frame` and `distance` read there too.
      let prime = |uvs: &[Vec2], frames: bool| {
        use crate::tex_vectorize::MIN_TEXELS;
        let fresh = |uvs: &mut dyn Iterator<Item = Vec2>, frames: bool| -> Vec<Vec2> {
          let mut seen = FxHashSet::default();
          let primed = primed.borrow();
          let known = |k: [u32; 2]| match frames {
            true => primed.framed.contains(&k),
            false => primed.embed.contains_key(&k),
          };
          uvs
            .filter(|&uv| !known(bits2(uv)) && seen.insert(bits2(uv)))
            .collect()
        };
        let todo = fresh(&mut uvs.iter().copied(), frames);
        let off = primed.borrow().off;
        if off[0] || todo.len() < MIN_TEXELS {
          return;
        }
        let v3 = |p: &[Rc<crate::Plane>], j: usize| Vec3::new(p[0][j], p[1][j], p[2][j]);
        fn at(pts: &[Vec2]) -> impl Fn(usize, usize) -> Vec3 + '_ {
          |_, j| Vec3::new(pts[j].x, pts[j].y, 0.)
        }

        let (dx, dy) = (Vec2::new(fd_step, 0.), Vec2::new(0., fd_step));
        let stencil = frames && autodiff_frame.is_none();
        let pts = fresh(
          &mut todo.iter().flat_map(|&uv| {
            let around = stencil.then_some([uv + dx, uv - dx, uv + dy, uv - dy]);
            std::iter::once(uv).chain(around.into_iter().flatten())
          }),
          false,
        );
        if pts.len() >= MIN_TEXELS {
          let Some(pos) = batch(&embed_cb, &[2], pts.len(), &at(&pts), Some(3)) else {
            primed.borrow_mut().off[0] = true;
            return;
          };
          let mut primed = primed.borrow_mut();
          primed
            .embed
            .extend((0..pts.len()).map(|j| (bits2(pts[j]), v3(&pos, j))));
        }
        if !frames {
          return;
        }

        let n = todo.len();
        if let (Some(ad), false) = (&autodiff_frame, off[1]) {
          let jac = |cb| batch(cb, &[2], n, &at(&todo), Some(3));
          match (jac(&ad.du), jac(&ad.dv)) {
            (Some(du), Some(dv)) => primed
              .borrow_mut()
              .jac
              .extend((0..n).map(|j| (bits2(todo[j]), (v3(&du, j), v3(&dv, j))))),
            _ => primed.borrow_mut().off[1] = true,
          }
        }
        let Ok(pos) = todo
          .iter()
          .map(|&uv| embed(uv))
          .collect::<Result<Vec<_>, _>>()
        else {
          return;
        };
        let at = |i: usize, j: usize| match i {
          0 => pos[j],
          _ => Vec3::new(todo[j].x, todo[j].y, 0.),
        };
        if let (Value::Callable(cb), false) = (&thickness_val, off[2]) {
          match batch(cb, &[3, 2], n, &at, Some(1)) {
            Some(d) => primed
              .borrow_mut()
              .dist
              .extend((0..n).map(|j| (bits5(pos[j], todo[j]), d[0][j]))),
            None => primed.borrow_mut().off[2] = true,
          }
        }
        if let (Value::Callable(cb), false) = (&direction_val, off[3]) {
          match batch(cb, &[3, 2], n, &at, Some(3)) {
            Some(d) => primed
              .borrow_mut()
              .dir
              .extend((0..n).map(|j| (bits5(pos[j], todo[j]), v3(&d, j)))),
            None => primed.borrow_mut().off[3] = true,
          }
        }
        primed
          .borrow_mut()
          .framed
          .extend(todo.iter().map(|&uv| bits2(uv)));
      };

      if directed {
        let grazing = paths.iter().flatten().any(|&uv| {
          let along = embed_frame(uv).and_then(|f| Ok(f.normal.dot(&direct(f, uv)?.normal)));
          along.is_ok_and(|a| a < 0.1)
        });
        if grazing {
          warn_at(
            "embed_path: `direction` runs along or into the surface somewhere on the path; the \
             solid is thin or inside out there (flip `direction` or set `flipped`)",
          );
        }
      }
      let offset_frame = |uv: Vec2| direct(embed_frame(uv)?, uv);
      let offset_surface = |uv: Vec2| -> Result<Vec3, ErrorStack> {
        let frame = offset_frame(uv)?;
        Ok(frame.pos + frame.normal * (offset_sign * distance(frame.pos, uv)?))
      };
      let offset_probe: Option<&dyn Fn(Vec2) -> Result<Vec3, ErrorStack>> = if normal_mode
        != NormalMode::Mesh
        && (directed || matches!(thickness_val, Value::Callable(_)))
      {
        Some(&offset_surface)
      } else {
        None
      };

      // Crease guards (§12): switching functions of φ and the thickness field whose zeros the
      // refiner pins Steiner points onto.  Extraction failing or absent just disables rung 1.
      let (embed_guards, thick_guards) = match tolerance {
        Some(_) => {
          let from = |cb: &Rc<Callable>| match &**cb {
            Callable::Closure(c) => {
              crate::guards::extract_guards(ctx, c).map(|g| Rc::new(Callable::Closure(g)))
            }
            _ => None,
          };
          let tg = match &thickness_val {
            Value::Callable(cb) => from(cb),
            _ => None,
          };
          (from(&embed_cb), tg)
        }
        None => (None, None),
      };
      // Masking drops non-scalar guards (extraction is untyped, so e.g. a vector `abs` lifts a
      // vector-valued guard); any error disables guards entirely — refinement then proceeds
      // unguarded, it never fails the mesh.  `n_embed_masked` records how many of the surviving
      // (masked) guards came from `embed` — those creases kink both caps, thickness guards only
      // the offset cap (consumed by the sharp-marking below).
      #[derive(Default)]
      struct GuardState {
        mask: Option<Vec<bool>>,
        disabled: bool,
        latch: bool,
        n_embed_masked: usize,
      }
      let guard_state: RefCell<GuardState> = RefCell::new(GuardState {
        latch: true,
        ..Default::default()
      });
      let eval_guards = |uv: Vec2| -> Option<Vec<f32>> {
        let mut state = guard_state.borrow_mut();
        if state.disabled {
          return None;
        }
        let raw = (|| -> Option<(Vec<Value>, usize)> {
          if let Some(g) = primed.borrow().guards.get(&bits2(uv)) {
            let raw = g.iter().map(|&x| Value::Float(x)).collect();
            return Some((raw, primed.borrow().n_embed_guards));
          }
          let mut raw = Vec::new();
          let run = |raw: &mut Vec<Value>, cb: &Rc<Callable>, args: &[Value]| -> Option<()> {
            let out = ctx.invoke_callable(cb, args, EMPTY_KWARGS).ok()?;
            let seq = out.as_sequence()?;
            for v in seq.consume(ctx) {
              raw.push(v.ok()?);
            }
            Some(())
          };
          if let Some(eg) = &embed_guards {
            run(&mut raw, eg, &[Value::Vec2(uv)])?;
          }
          let embed_raw_len = raw.len();
          if let Some(tg) = &thick_guards {
            let pos = embed(uv).ok()?;
            run(&mut raw, tg, &[Value::Vec3(pos), Value::Vec2(uv)])?;
          }
          Some((raw, embed_raw_len))
        })();
        let Some((raw, embed_raw_len)) = raw else {
          // Refinement latches guards off on the first error (its probes number in the tens of
          // thousands); the bounded sharp-marking probes instead skip just the failing edge —
          // their wing/gradient samples deliberately land outside the path domain, where a user
          // closure may legitimately error.
          if state.latch {
            state.disabled = true;
          }
          return None;
        };
        if state.mask.is_none() {
          // Cap combined kept guards (embed + thickness concatenated, each ≤16) at 16 so every
          // downstream u16 bitmask index stays exact.
          let mut kept = 0usize;
          let mask: Vec<bool> = raw
            .iter()
            .map(|v| {
              let keep = v.as_float().is_some() && kept < 16;
              kept += keep as usize;
              keep
            })
            .collect();
          state.n_embed_masked = mask[..embed_raw_len].iter().filter(|&&m| m).count();
          state.mask = Some(mask);
        }
        let mask = state.mask.as_ref().unwrap();
        if mask.len() != raw.len() || !mask.iter().any(|&m| m) {
          state.disabled = true;
          return None;
        }
        Some(
          raw
            .iter()
            .zip(mask.iter())
            .filter(|(_, &m)| m)
            .map(|(v, _)| v.as_float().unwrap_or(f32::NAN))
            .collect(),
        )
      };
      let guard_eval: Option<GuardEval> =
        (embed_guards.is_some() || thick_guards.is_some()).then_some(&eval_guards);

      let finish = |mesh: LinkedMesh<()>| Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh))));
      let warn_unconverged = |stats: &RefineStats| {
        if stats.converged {
          return;
        }
        let msg = format!(
          "embed_path: refinement stopped before reaching tolerance{}{}; output may be \
           under-refined near sharp features",
          if stats.stalled > 0 {
            format!(" ({} triangles left unresolved)", stats.stalled)
          } else {
            String::new()
          },
          if stats.budget_hit {
            " (point budget hit)"
          } else {
            ""
          },
        );
        warn_at(&msg);
      };
      // Vertex index -> bitmask of guards whose zero set the refiner pinned that vertex onto.
      let crease_bits_map = |uvs: &[Vec2], crease: &CreaseUvs| -> FxHashMap<usize, u16> {
        let ix_by_uv: FxHashMap<[u32; 2], usize> = uvs
          .iter()
          .enumerate()
          .map(|(i, uv)| ([uv.x.to_bits(), uv.y.to_bits()], i))
          .collect();
        crease
          .iter()
          .filter_map(|(uvbits, &bits)| ix_by_uv.get(uvbits).map(|&i| (i, bits)))
          .collect()
      };
      // A crease-vertex pair only makes a crease *edge* if the zero set actually runs along it.
      // Two tests, both required:
      // 1. Wing test — the guard vanishes at the edge midpoint relative to its magnitude a quarter
      //    edge-length off to either side (rejects chords between two parallel crease lines; short
      //    wings keep periodic lattice guards from aliasing onto neighboring zero lines when an
      //    aligned edge spans ~a full period).
      // 2. Gradient tangency ("crease identity") — the zero set's branch direction is ⊥ ∇g, so a
      //    true crease edge has ∇g ⊥ ê at both endpoints.  A chord bridging two *different branches
      //    of the same guard* (e.g. diagonally across an X-crossing of a product like cos·cos,
      //    where the wing test degenerates to second-order noise) fails: its endpoint gradients
      //    point along the two different branch normals.  The gradient *direction* stays robust
      //    near the saddle even as magnitudes shrink (∇(f·h) = h·∇f on the f-line).
      let crease_edge_bits = |ua: Vec2, ub: Vec2, common: u16| -> u16 {
        let mid = (ua + ub) * 0.5;
        let d = ub - ua;
        let perp = Vec2::new(-d.y, d.x) * 0.25;
        let (Some(gm), Some(gw1), Some(gw2)) = (
          eval_guards(mid),
          eval_guards(mid + perp),
          eval_guards(mid - perp),
        ) else {
          return 0;
        };
        let step = d.norm() * 0.05;
        let grad_at = |p: Vec2| -> Option<(Vec<f32>, Vec<f32>)> {
          let xp = eval_guards(p + Vec2::new(step, 0.))?;
          let xm = eval_guards(p - Vec2::new(step, 0.))?;
          let yp = eval_guards(p + Vec2::new(0., step))?;
          let ym = eval_guards(p - Vec2::new(0., step))?;
          let n = xp.len().min(xm.len()).min(yp.len()).min(ym.len());
          Some((
            (0..n).map(|k| xp[k] - xm[k]).collect(),
            (0..n).map(|k| yp[k] - ym[k]).collect(),
          ))
        };
        let (Some(gr_a), Some(gr_b)) = (grad_at(ua), grad_at(ub)) else {
          return 0;
        };
        let e_hat = d / d.norm().max(1e-12);
        let mut out = 0u16;
        for k in 0..gm.len().min(16) {
          if common & (1 << k) == 0 || gm[k].abs() >= 0.25 * gw1[k].abs().max(gw2[k].abs()) {
            continue;
          }
          let ga = Vec2::new(gr_a.0[k], gr_a.1[k]);
          let gb = Vec2::new(gr_b.0[k], gr_b.1[k]);
          if !crease_edge_tangent(ga, gb, e_hat) {
            continue;
          }
          out |= 1 << k;
        }
        out
      };

      // A crease-pinned vertex sits (within bisection residue) ON a switching zero, where
      // branch-select derivatives and jump fields evaluate on float noise.  `crease_dirs` gives
      // unit ∇g directions for each guard pinned at `uv`; consumers sample at `uv ± crease_step·d`
      // and average, replacing the arbitrary branch pick with the two-sided mean.  The step clears
      // the residue (f32-ulp scale) and finite-diff frame windows while staying under feature size.
      let crease_step = fd_step * 2.;
      let crease_dirs = |uv: Vec2, bits: u16| -> Vec<Vec2> {
        let g_at = |p: Vec2, k: usize| eval_guards(p).and_then(|v| v.get(k).copied());
        let mut dirs = Vec::new();
        for k in 0..16 {
          if bits & (1 << k) == 0 {
            continue;
          }
          let (Some(xp), Some(xm), Some(yp), Some(ym)) = (
            g_at(uv + Vec2::new(crease_step, 0.), k),
            g_at(uv - Vec2::new(crease_step, 0.), k),
            g_at(uv + Vec2::new(0., crease_step), k),
            g_at(uv - Vec2::new(0., crease_step), k),
          ) else {
            continue;
          };
          let g = Vec2::new(xp - xm, yp - ym);
          if g.norm() > 1e-9 {
            dirs.push(g / g.norm());
          }
        }
        dirs
      };
      // Ψ = φ + s·t·N jumps across φ-kink / thickness-jump zeros, so a crease-pinned offset
      // vertex's pointwise position is an arbitrary branch pick; it moves to the two-sided mean
      // (the chamfer midpoint).
      let crease_mean = |surf: Surf, uv: Vec2, bits: u16| -> Option<Vec3> {
        let (mut acc, mut cnt) = (Vec3::zeros(), 0);
        // Each side's limit at the crease, extrapolated from one and two steps out so a kink's
        // slopes cancel and the vertex stays on the crease line itself.
        let side = |d: Vec2| Some(surf(uv + d).ok()? * 2. - surf(uv + d * 2.).ok()?);
        for d in crease_dirs(uv, bits) {
          let (Some(p1), Some(p2)) = (side(d * crease_step), side(d * -crease_step)) else {
            continue;
          };
          acc += p1 + p2;
          cnt += 2;
        }
        (cnt != 0).then(|| acc / cnt as f32)
      };

      // Authored normals, UVs and tangents for `split_seams=true`: caps from the surface frames
      // (domain-coordinate UVs), walls from the rail they hang off (arc length along it × depth
      // below the top surface).
      let author = |solid: RegionSolid| -> Result<LinkedMesh<()>, ErrorStack> {
        let RegionSolid {
          mut mesh,
          top_faces,
          off_faces,
          wall_rail,
          caps,
          rails,
          rail_slot,
          psi,
          phi,
          stats: _,
        } = solid;
        if !split_seams {
          return Ok(mesh);
        }
        let embed_guard_mask: u16 =
          ((1u32 << guard_state.borrow().n_embed_masked.min(16)) - 1) as u16;

        struct RailAttrs {
          top: Vec<Vec3>,
          arclen: Vec<f32>,
          tangent: Vec<Vec3>,
          perim: f32,
        }
        let rail_attrs: Vec<RailAttrs> = rails
          .iter()
          .map(|rail| {
            let top: Vec<Vec3> = (rail.top.iter())
              .map(|&vk| mesh.vertices[vk].position)
              .collect();
            let m = top.len() as isize;
            let at = |k: isize| {
              top[if rail.closed {
                k.rem_euclid(m)
              } else {
                k.clamp(0, m - 1)
              } as usize]
            };
            let mut arclen = Vec::with_capacity(top.len());
            let mut cum = 0.;
            for k in 0..m {
              arclen.push(cum);
              cum += (at(k + 1) - at(k)).norm();
            }
            let tangent = (0..m)
              .map(|k| {
                let t = at(k + 1) - at(k - 1);
                if t.norm() > 1e-9 {
                  t.normalize()
                } else {
                  Vec3::x()
                }
              })
              .collect();
            RailAttrs {
              top,
              arclen,
              tangent,
              perim: cum,
            }
          })
          .collect();

        let mut frames: FxHashMap<VertexKey, EmbedFrame> = FxHashMap::default();
        let unframed = caps.iter().filter(|(vk, _)| !phi.contains_key(vk));
        prime(&unframed.map(|(_, cap)| cap.uv).collect::<Vec<_>>(), true);
        for (&vk, cap) in &caps {
          let frame = match phi.get(&vk) {
            Some(f) => *f,
            None => embed_frame(cap.uv)?,
          };
          if frame.normal.norm() >= 1e-9 {
            frames.insert(vk, frame);
          }
        }
        let mut seams: Vec<[Vec<Vec3>; 2]> = rails.iter().map(|_| Default::default()).collect();
        for (&(r, vk), &k) in &rail_slot {
          let p = mesh.vertices[vk].position;
          if k == 0 {
            seams[r][0].push(p);
          }
          if k + 1 == rails[r].top.len() {
            seams[r][1].push(p);
          }
        }

        mesh.mark_edge_sharpness(ctx.read_sharp_angle_threshold_degrees().to_radians());
        // Normal splitting duplicates vertices in place and keeps faces: a copy's original is the
        // vertex its face had at that corner.  (Position can't tell two caps that touch apart.)
        let corners: FxHashMap<FaceKey, [VertexKey; 3]> =
          mesh.faces.iter().map(|(fk, f)| (fk, f.vertices)).collect();
        mesh.separate_vertices_and_compute_normals();
        let mut origin: FxHashMap<VertexKey, VertexKey> = FxHashMap::default();
        for (fk, f) in mesh.faces.iter() {
          origin.extend(f.vertices.into_iter().zip(corners[&fk]));
        }

        let classify = |mesh: &LinkedMesh<()>, vk: VertexKey| {
          classify_fan(mesh, vk, |fk| {
            if top_faces.contains(&fk) {
              FanKind::PhiCap
            } else if off_faces.contains(&fk) {
              FanKind::OffsetCap
            } else {
              FanKind::Wall
            }
          })
        };
        let fan_rail = |mesh: &LinkedMesh<()>, vk: VertexKey| {
          (mesh.vertices[vk].edges.iter())
            .flat_map(|&ek| mesh.edges[ek].faces.iter())
            .find_map(|fk| wall_rail.get(fk).copied())
        };

        let mut uv_ch = uv_channel().with_capacity(mesh.vertex_slots());
        let mut tan_ch = tangent_channel().with_capacity(mesh.vertex_slots());
        for vk in mesh.vertices.keys().collect::<Vec<_>>() {
          let p = mesh.vertices[vk].position;
          let Some((vk0, frame)) = origin.get(&vk).and_then(|&o| Some((o, *frames.get(&o)?)))
          else {
            continue;
          };
          let cap = &caps[&vk0];
          let is_off = cap.region.is_some();
          let (a, du, dv) = (frame.normal, frame.du, frame.dv);
          let cn = mesh.shading_normals.get(vk).copied().unwrap_or(a);
          let is_cap = match classify(&mesh, vk) {
            FanKind::PhiCap | FanKind::OffsetCap => true,
            FanKind::Wall => false,
            FanKind::Mixed => a.dot(&cn).abs() > 0.5,
          };

          let (uv, t_raw, n_shade, b_target) = if is_cap {
            // Crease-split fans keep their per-side topological normals: the frame is the smooth
            // surface's.  The φ cap only kinks for embed-sourced guards, the offset cap for any.
            let keep_topo = if is_off {
              cap.crease != 0
            } else {
              cap.crease & embed_guard_mask != 0
            };
            if keep_topo {
              (cap.uv, du, cn, dv)
            } else {
              let (n_raw, t_psi, b_psi) = match psi.get(&vk0).filter(|f| f.normal.norm() > 1e-9) {
                Some(f) if is_off => (f.normal, f.du, f.dv),
                _ => (a, du, dv),
              };
              let nsign = if n_raw.dot(&cn) < 0. { -n_raw } else { n_raw };
              mesh.set_shading_normal(vk, Some(nsign));
              (cap.uv, t_psi, nsign, b_psi)
            }
          } else {
            let slot = fan_rail(&mesh, vk).and_then(|r| Some((r, *rail_slot.get(&(r, vk0))?)));
            let (u, v, tan) = match slot {
              Some((r, k)) => {
                let ra = &rail_attrs[r];
                (ra.arclen[k], (p - ra.top[k]).norm(), ra.tangent[k])
              }
              None => (0., 0., any_perp(cn)),
            };
            // The wall bitangent target is the thickening direction: the frame normal on the
            // offset side of φ.
            (Vec2::new(u, v), tan, cn, a * offset_sign)
          };

          let t = t_raw - n_shade * n_shade.dot(&t_raw);
          let t = if t.norm() > 1e-9 {
            t.normalize()
          } else {
            any_perp(n_shade)
          };
          let w = if n_shade.cross(&t).dot(&b_target) < 0. {
            -1.
          } else {
            1.
          };
          uv_ch.set(vk, [uv.x, uv.y, 0., 0.]);
          tan_ch.set(vk, [t.x, t.y, t.z, w]);
        }
        mesh.vertex_channels.insert(attrs::UV.to_owned(), uv_ch);
        mesh
          .vertex_channels
          .insert(attrs::TANGENT.to_owned(), tan_ch);

        // U runs 0 → perimeter around a closed rail; its closing wall faces get their own copy of
        // the first slot's vertices at U = perimeter.
        let mut verts_by_pos: FxHashMap<[u32; 3], Vec<VertexKey>> = FxHashMap::default();
        for vk in mesh.vertices.keys() {
          verts_by_pos
            .entry(pos_key(mesh.vertices[vk].position))
            .or_default()
            .push(vk);
        }
        for (r, rail) in rails.iter().enumerate() {
          if !rail.closed || rail.top.len() < 2 {
            continue;
          }
          let normal = frames.get(&rail.top[0]).map_or(Vec3::y(), |f| f.normal);
          split_wall_wrap_seam(
            &mut mesh,
            &verts_by_pos,
            &classify,
            &seams[r][0],
            &seams[r][1],
            |fk| wall_rail.get(&fk) == Some(&r),
            normal,
            rail_attrs[r].perim,
          );
        }
        mesh.flags |= mesh_flags::NO_WELD;
        Ok(mesh)
      };

      // Variable thickness on an analytic frame: each cap refines for its own surface over shared
      // boundaries (§12.2b), in regions cut along the thickness's jump curves when it has any.
      // `None` (touching loops) falls through to the shared-CDT path below.
      let analytic = normal_mode != NormalMode::Mesh;
      let varying = offset_probe.is_some();
      // Raw guard values at `uvs`, for `eval_guards` to read instead of calling the guards.
      let prime_guards = |uvs: &[Vec2]| {
        use crate::tex_vectorize::MIN_TEXELS;
        let todo: Vec<Vec2> = {
          let primed = primed.borrow();
          if primed.guards_off {
            return;
          }
          let mut seen = FxHashSet::default();
          let fresh = uvs
            .iter()
            .filter(|&&uv| !primed.guards.contains_key(&bits2(uv)) && seen.insert(bits2(uv)));
          fresh.copied().collect()
        };
        let n = todo.len();
        if n < MIN_TEXELS {
          return;
        }
        let uvs = |_: usize, j: usize| Vec3::new(todo[j].x, todo[j].y, 0.);
        let eg = match &embed_guards {
          Some(cb) => batch(cb, &[2], n, &uvs, None),
          None => Some(Vec::new()),
        };
        let tg = match &thick_guards {
          Some(cb) => {
            prime(&todo, false);
            let pos: Option<Vec<Vec3>> = todo.iter().map(|&uv| embed(uv).ok()).collect();
            pos.and_then(|pos| {
              let at = |i: usize, j: usize| match i {
                0 => pos[j],
                _ => Vec3::new(todo[j].x, todo[j].y, 0.),
              };
              batch(cb, &[3, 2], n, &at, None)
            })
          }
          None => Some(Vec::new()),
        };
        let mut primed = primed.borrow_mut();
        let (Some(eg), Some(tg)) = (eg, tg) else {
          primed.guards_off = true;
          return;
        };
        primed.n_embed_guards = eg.len();
        let planes: Vec<_> = eg.into_iter().chain(tg).collect();
        for (j, &uv) in todo.iter().enumerate() {
          let vals: Rc<[f32]> = planes.iter().map(|p| p[j]).collect();
          primed.guards.insert(bits2(uv), vals);
        }
      };
      let prime_probes = |uvs: &[Vec2], what: Prime| match what {
        Prime::Surface => prime(uvs, varying),
        Prime::Frames => prime(uvs, true),
        Prime::Guards if guard_eval.is_some() => prime_guards(uvs),
        Prime::Guards => {}
      };
      let _primer = crate::mesh_ops::tessellate_polygon::primer_scope(&prime_probes);
      if let (Some(tol), true) = (tolerance, analytic && (varying || embed_guards.is_some())) {
        let unlatch = || guard_state.borrow_mut().latch = false;
        let edge_bits = |ua, ub, common| {
          unlatch();
          crease_edge_bits(ua, ub, common)
        };
        let mean = |surf: Surf, uv, bits| {
          unlatch();
          crease_mean(surf, uv, bits)
        };
        let no_guards = |_: Vec2| Some(Vec::new());
        // The first evaluation fixes the guard mask.
        let n_embed =
          guard_eval.and_then(|g| g(paths[0][0]).map(|_| guard_state.borrow().n_embed_masked));
        let cr = Creases {
          guards: guard_eval
            .filter(|_| n_embed.is_some())
            .unwrap_or(&no_guards),
          n_embed: n_embed.unwrap_or(0),
          edge_bits: &edge_bits,
          mean: &mean,
        };
        let psi_step = split_seams.then_some(fd_step);
        let split = if n_embed.is_some() {
          embed_regions::try_region_split(
            ctx,
            &paths,
            &embed_cb,
            thickness_val.as_callable(),
            &embed,
            &distance,
            &offset_frame,
            &direct,
            fd_step,
            offset_sign,
            flipped,
            tol,
            &cr,
            psi_step,
            join,
          )
        } else if guard_eval.is_none() {
          Err(embed_regions::UNNEEDED[0])
        } else {
          Err("guards failed to evaluate")
        };
        // A constant thickness that doesn't split keeps the shared-CDT extrusion below.
        let solid = match split {
          Ok(solid) => Some(solid),
          Err(why) => {
            #[cfg(test)]
            embed_regions::LAST_SKIP.with(|c| c.set(Some(why)));
            if why != "disabled" && !embed_regions::UNNEEDED.contains(&why) {
              warn_at(&format!("embed_path: region split skipped: {why}"));
            }
            if varying {
              embed_regions::unsplit(&paths, flipped, tol, &embed, &offset_surface, &cr, psi_step)?
            } else {
              None
            }
          }
        };
        if let Some(solid) = solid {
          warn_unconverged(&solid.stats);
          unlatch();
          return Ok(finish(author(solid)?));
        }
      }

      let mut crease_uvs = CreaseUvs::default();
      let (mut mesh, domain_uvs) = match tolerance {
        Some(tol) => {
          let (mesh, domain_uvs, stats, crease) = tessellate_2d_paths_embedded_refined(
            &paths,
            flipped,
            tol,
            &embed,
            offset_probe,
            guard_eval,
          )?;
          warn_unconverged(&stats);
          crease_uvs = crease;
          (mesh, domain_uvs)
        }
        None => tessellate_2d_paths_embedded(&paths, flipped, CgalCdtOptions::default(), &embed)?,
      };

      guard_state.borrow_mut().latch = false;

      let n = domain_uvs.len();
      let cap_positions: Vec<Vec3> = (0..n)
        .map(|i| mesh.vertices[VertexKey::dense(i as u32)].position)
        .collect();

      // Offset with precomputed per-vertex thicknesses, resolved by vertex key so the lookup stays
      // exact under non-injective embeds (coincident cap positions) and the top-cap position
      // reconstruction in the seam-split pass matches bit-exactly even for an impure thickness
      // callable.
      if analytic || matches!(thickness_val, Value::Callable(_)) {
        prime(&domain_uvs, true);
      }
      let thick: Vec<f32> = (0..n)
        .map(|i| distance(cap_positions[i], domain_uvs[i]))
        .collect::<Result<_, _>>()?;
      let dist_by_key = |vk: VertexKey, _pos: Vec3| Ok(thick[vk.ix() as usize]);

      if normal_mode == NormalMode::Mesh {
        extrude_along_normals(&mut mesh, dist_by_key)?;
      } else {
        let seam_rings = split_seams.then(|| embed_boundary_arclen_tangents(&mesh, &cap_positions));

        let uv_by_key: FxHashMap<VertexKey, Vec2> = domain_uvs
          .iter()
          .enumerate()
          .map(|(i, &uv)| (VertexKey::dense(i as u32), uv))
          .collect();
        // Per cap vertex: analytic (offset-aligned) surface normal + the partials φ_u, φ_v.
        let frames = RefCell::new(vec![(Vec3::zeros(), Vec3::zeros(), Vec3::zeros()); n]);

        // §12.2a sharp-marking, phase 1 (pre-extrude).  Explicit flags are threshold-independent:
        // `mark_edge_sharpness` preserves them, and the welded route's render-side auto-smooth
        // reads them too — so the cap/wall junction splits even when the scene raises the sharp
        // angle to keep a curved embedding smooth (the "normal bleed onto the cap" failure), and
        // creases too shallow for the dihedral test still crease.
        let crease_bits_by_ix = crease_bits_map(&domain_uvs, &crease_uvs);
        let embed_guard_mask: u16 =
          ((1u32 << guard_state.borrow().n_embed_masked.min(16)) - 1) as u16;

        let cap_faces: FxHashSet<FaceKey> = mesh.faces.keys().collect();
        // Cap-vertex index pairs whose offset-side counterpart edge gets marked post-extrude, and
        // crease-crossing boundary vertices whose vertical wall edge kinks.
        let mut offset_sharp_pairs: Vec<(usize, usize)> = Vec::new();
        let mut vertical_sharp_ixs: Vec<usize> = Vec::new();
        for ek in mesh.edges.keys().collect::<Vec<_>>() {
          let [va, vb] = mesh.edges[ek].vertices;
          let (ia, ib) = (va.ix() as usize, vb.ix() as usize);
          let bits = |i: usize| crease_bits_by_ix.get(&i).copied().unwrap_or(0);
          if mesh.edges[ek].faces.len() == 1 {
            mesh.edges[ek].sharp = true;
            offset_sharp_pairs.push((ia, ib));
            for i in [ia, ib] {
              if bits(i) != 0 {
                vertical_sharp_ixs.push(i);
              }
            }
            continue;
          }
          let common = bits(ia) & bits(ib);
          if common == 0 {
            continue;
          }
          let on_crease = crease_edge_bits(domain_uvs[ia], domain_uvs[ib], common);
          if on_crease == 0 {
            continue;
          }
          // φ-sourced kinks show on the top cap; the offset cap kinks for either source.
          if on_crease & embed_guard_mask != 0 {
            mesh.edges[ek].sharp = true;
          }
          offset_sharp_pairs.push((ia, ib));
        }

        extrude_along_normals_with_normal_override(&mut mesh, dist_by_key, |vk, topo| {
          let Some(&uv) = uv_by_key.get(&vk) else {
            return Ok(None);
          };
          let ix = vk.ix() as usize;
          let mut frame = embed_frame(uv)?;
          let bits = crease_bits_by_ix.get(&ix).copied().unwrap_or(0);
          if bits != 0 {
            // N jumps across a φ-kink: replace the branch-picked frame with the two-sided
            // average (bisector offset direction); on sampling failure fall back to the
            // topological normal like a degenerate frame.
            let (mut n_acc, mut du_acc, mut dv_acc) = (Vec3::zeros(), Vec3::zeros(), Vec3::zeros());
            let mut cnt = 0;
            for d in crease_dirs(uv, bits) {
              let (Ok(f1), Ok(f2)) = (
                embed_frame(uv + d * crease_step),
                embed_frame(uv - d * crease_step),
              ) else {
                continue;
              };
              for f in [f1, f2] {
                if f.normal.norm() < 1e-9 {
                  continue;
                }
                n_acc += if f.normal.dot(&topo) < 0. {
                  -f.normal
                } else {
                  f.normal
                };
                du_acc += f.du;
                dv_acc += f.dv;
                cnt += 1;
              }
            }
            if cnt == 0 || n_acc.norm() < 1e-6 {
              return Ok(None);
            }
            frame.normal = n_acc.normalize();
            frame.du = du_acc / cnt as f32;
            frame.dv = dv_acc / cnt as f32;
          }
          if frame.normal.norm() < 1e-9 {
            return Ok(None);
          }
          let normal = if frame.normal.dot(&topo) < 0. {
            -frame.normal
          } else {
            frame.normal
          };
          frames.borrow_mut()[ix] = (normal, frame.du, frame.dv);
          Ok(Some(normal))
        })?;

        // Phase 2 (post-extrude): mark the offset-side counterparts (junction ring, offset-cap
        // crease edges) and the vertical wall edges where a crease crosses the boundary, matched
        // by position.
        {
          let frames_ref = frames.borrow();
          let offset_pos = |i: usize| -> Option<Vec3> {
            let (a, ..) = frames_ref[i];
            (a.norm() > 1e-9).then(|| cap_positions[i] + a * thick[i])
          };
          let vkey_by_pos: FxHashMap<[u32; 3], VertexKey> = mesh
            .vertices
            .keys()
            .map(|vk| (pos_key(mesh.vertices[vk].position), vk))
            .collect();
          let mark = |pa: Vec3, pb: Vec3, mesh: &mut LinkedMesh<()>| {
            let (Some(&va), Some(&vb)) =
              (vkey_by_pos.get(&pos_key(pa)), vkey_by_pos.get(&pos_key(pb)))
            else {
              return;
            };
            let found = mesh.vertices[va]
              .edges
              .iter()
              .copied()
              .find(|&ek| mesh.edges[ek].vertices.contains(&vb));
            if let Some(ek) = found {
              mesh.edges[ek].sharp = true;
            }
          };
          for &(ia, ib) in &offset_sharp_pairs {
            if let (Some(pa), Some(pb)) = (offset_pos(ia), offset_pos(ib)) {
              mark(pa, pb, &mut mesh);
            }
          }
          for &i in &vertical_sharp_ixs {
            if let Some(po) = offset_pos(i) {
              mark(cap_positions[i], po, &mut mesh);
            }
          }
        }

        let Some((arclen, btan, closure)) = seam_rings else {
          // Welded default: analytic thickening direction, but topology stays a watertight
          // 2-manifold; shading is left to the render path's auto-smooth (which honors the
          // explicit sharp flags above).
          return Ok(finish(mesh));
        };

        // Split the cap/wall seam via the standard auto-smooth pass (walls keep topological
        // normals, the junction stays a crisp crease), then author analytic attributes onto
        // each split vertex — matched by position, disambiguated cap-vs-wall by the fan's
        // topological normal:   caps  -> exact analytic normal, domain-coord UVs, tangent =
        // φ_u   walls -> arc-length × thickness UVs, tangent = boundary direction
        // The complete normal set + `NO_WELD` make the render path use these verbatim.  glTF `w`
        // handedness is derived analytically from the target bitangent (φ_v for caps, the thickness
        // direction for walls).
        let frames = frames.into_inner();
        mesh.mark_edge_sharpness(ctx.read_sharp_angle_threshold_degrees().to_radians());
        mesh.separate_vertices_and_compute_normals();

        let mut by_pos: FxHashMap<[u32; 3], (usize, bool)> = FxHashMap::default();
        for i in 0..n {
          let (a, ..) = frames[i];
          if a.norm() < 1e-9 {
            continue;
          }
          by_pos.insert(pos_key(cap_positions[i]), (i, false));
          by_pos.insert(pos_key(cap_positions[i] + a * thick[i]), (i, true));
        }

        // Fan classification by face provenance (pre-extrude faces = φ cap; all-offset-position
        // faces = offset cap; ring-mixing faces = wall).  `Mixed` only survives when a junction
        // fan failed to split and falls back to a normal-dot heuristic.
        let classify = |mesh: &LinkedMesh<()>, vk: VertexKey| {
          classify_fan(mesh, vk, |fk| {
            if cap_faces.contains(&fk) {
              FanKind::PhiCap
            } else if mesh.faces[fk].vertices.iter().all(|&fv| {
              by_pos
                .get(&pos_key(mesh.vertices[fv].position))
                .map(|&(_, top)| top)
                .unwrap_or(false)
            }) {
              FanKind::OffsetCap
            } else {
              FanKind::Wall
            }
          })
        };

        let mut uv_ch = uv_channel().with_capacity(mesh.vertex_slots());
        let mut tan_ch = tangent_channel().with_capacity(mesh.vertex_slots());
        for vk in mesh.vertices.keys().collect::<Vec<_>>() {
          let p = mesh.vertices[vk].position;
          let Some(&(i, is_top)) = by_pos.get(&pos_key(p)) else {
            continue;
          };
          let (a, du, dv) = frames[i];
          let cn = mesh.shading_normals.get(vk).copied().unwrap_or(a);
          let is_cap = match classify(&mesh, vk) {
            FanKind::PhiCap | FanKind::OffsetCap => true,
            FanKind::Wall => false,
            FanKind::Mixed => a.dot(&cn).abs() > 0.5,
          };

          let (uv, t_raw, n_shade, b_target) = if is_cap {
            // Creased cap fans keep their per-side auto-smooth normal — the analytic frame is the
            // *smooth* surface's normal and overwriting both sides with it would re-blur the
            // crease.  The offset cap kinks for any guard source; the φ cap only for
            // embed-sourced guards.
            let vbits = crease_bits_by_ix.get(&i).copied().unwrap_or(0);
            let keep_topo = if is_top {
              vbits != 0
            } else {
              vbits & embed_guard_mask != 0
            };
            if keep_topo {
              (domain_uvs[i], du, cn, dv)
            } else {
              // The offset cap is Ψ = φ + s·t·N̂, not φ: a variable thickness curves it even
              // where φ is flat, so its frame comes from finite-differencing the composed surface
              // (which rides whatever φ frame source is active).  Constant thickness is a
              // parallel surface — same normal as φ — so the analytic frame is exact there.
              let (n_raw, t_psi, b_psi) = if is_top && matches!(thickness_val, Value::Callable(_)) {
                let psi = estimate_embed_frame(domain_uvs[i], fd_step, &offset_surface)?;
                if psi.normal.norm() > 1e-9 {
                  (psi.normal, psi.du, psi.dv)
                } else {
                  (a, du, dv)
                }
              } else {
                (a, du, dv)
              };
              let nsign = if n_raw.dot(&cn) < 0. { -n_raw } else { n_raw };
              mesh.set_shading_normal(vk, Some(nsign));
              (domain_uvs[i], t_psi, nsign, b_psi)
            }
          } else {
            let v = if is_top { thick[i] } else { 0. };
            (
              Vec2::new(arclen[i].unwrap_or(0.), v),
              btan[i].unwrap_or_else(|| any_perp(cn)),
              cn,
              a,
            )
          };

          let t = t_raw - n_shade * n_shade.dot(&t_raw);
          let t = if t.norm() > 1e-9 {
            t.normalize()
          } else {
            any_perp(n_shade)
          };
          let w = if n_shade.cross(&t).dot(&b_target) < 0. {
            -1.
          } else {
            1.
          };
          uv_ch.set(vk, [uv.x, uv.y, 0., 0.]);
          tan_ch.set(vk, [t.x, t.y, t.z, w]);
        }
        mesh.vertex_channels.insert(attrs::UV.to_owned(), uv_ch);
        mesh
          .vertex_channels
          .insert(attrs::TANGENT.to_owned(), tan_ch);

        let mut verts_by_pos: FxHashMap<[u32; 3], Vec<VertexKey>> = FxHashMap::default();
        for vk in mesh.vertices.keys() {
          verts_by_pos
            .entry(pos_key(mesh.vertices[vk].position))
            .or_default()
            .push(vk);
        }
        for i in 0..n {
          let Some((v_last, perim)) = closure[i] else {
            continue;
          };
          let a_i = frames[i].0;
          split_wall_wrap_seam(
            &mut mesh,
            &verts_by_pos,
            &classify,
            &[cap_positions[i], cap_positions[i] + a_i * thick[i]],
            &[
              cap_positions[v_last],
              cap_positions[v_last] + frames[v_last].0 * thick[v_last],
            ],
            |_| true,
            a_i,
            perim,
          );
        }
        mesh.flags |= mesh_flags::NO_WELD;
      }

      Ok(finish(mesh))
    }
    _ => unimplemented!(),
  }
}

fn stitch_contours_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mut contours = arg_refs[0]
        .resolve(args, kwargs)
        .as_sequence()
        .unwrap()
        .consume(ctx)
        .enumerate()
        .map(|(contour_ix, res)| match res {
          Ok(Value::Sequence(seq)) => Ok(seq.consume(ctx)),
          Ok(val) => Err(ErrorStack::new(format!(
            "Expected sequence of sequences in `stitch_contours`, found: {val:?} at contour index \
             {contour_ix}",
          ))),
          Err(err) => Err(err.wrap(format!(
            "Error evaluating contour sequence at index {contour_ix} in `stitch_contours`",
          ))),
        })
        .collect::<Result<Vec<_>, _>>()?;
      let flipped = arg_refs[1].resolve(args, kwargs).as_bool().unwrap();
      let closed = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
      let cap_start = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
      let cap_end = arg_refs[4].resolve(args, kwargs).as_bool().unwrap();
      let cap_ends = arg_refs[5].resolve(args, kwargs).as_bool().unwrap();

      let cap_start = cap_ends || cap_start;
      let cap_end = cap_ends || cap_end;

      let mesh = stitch_contours(&mut contours, flipped, closed, cap_start, cap_end)
        .map_err(|err| err.wrap("Error in `stitch_contours`"))?;
      Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh)))))
    }
    _ => unimplemented!(),
  }
}

fn extrude_path_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let path_val = arg_refs[0].resolve(args, kwargs);
      let up = *arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      let flipped = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
      let curve_angle_degrees = ctx.resolve_curve_angle_degrees(arg_refs[3].resolve(args, kwargs));
      if curve_angle_degrees <= 0.0 {
        return Err(ErrorStack::new(format!(
          "Invalid curve_angle_degrees for `extrude_path`; expected > 0, found: \
           {curve_angle_degrees}"
        )));
      }
      let curve_angle_radians = curve_angle_degrees.to_radians();
      let sample_count: Option<usize> = match arg_refs[4].resolve(args, kwargs) {
        Value::Nil => None,
        Value::Int(n) if *n >= 2 => Some(*n as usize),
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid sample_count for `extrude_path`; expected int >= 2 or nil, found: {other:?}"
          )))
        }
      };

      let subpaths: Vec<(Vec<Vec3>, bool)> = if let Some(seq) = path_val.as_sequence() {
        let points: Vec<Vec3> = seq
          .consume(ctx)
          .enumerate()
          .map(|(ix, res)| match res {
            Ok(Value::Vec3(v)) => Ok(v),
            Ok(Value::Vec2(v)) => Ok(Vec3::new(v.x, 0., v.y)),
            Ok(other) => Err(ErrorStack::new(format!(
              "Invalid element at index {ix} in sequence passed to `extrude_path`; expected Vec2 \
               or Vec3, found: {other:?}"
            ))),
            Err(err) => Err(err),
          })
          .collect::<Result<_, _>>()?;
        if points.len() < 2 {
          return Err(ErrorStack::new(format!(
            "`extrude_path` requires a sequence of at least 2 points; got {}",
            points.len()
          )));
        }
        vec![(points, false)]
      } else if let Some(path) = path_val.as_path() {
        path
          .sample_subpaths_with_limit(curve_angle_radians, sample_count, ctx)?
          .into_iter()
          .map(|(pts, closed)| {
            (
              pts.into_iter().map(|p| Vec3::new(p.x, 0., p.y)).collect(),
              closed,
            )
          })
          .collect()
      } else {
        return Err(ErrorStack::new(format!(
          "Invalid path argument for `extrude_path`; expected Sequence or Path, found: \
           {path_val:?}"
        )));
      };

      Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(
        extrude_path(subpaths, up, flipped),
      )))))
    }
    _ => unimplemented!(),
  }
}

fn trace_geodesic_path_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  #[cfg(target_arch = "wasm32")]
  crate::or_async_dep_bit(crate::DEP_BIT_GEODESICS);
  if !get_geodesics_loaded() {
    return Err(ErrorStack::new_uninitialized_module("geodesics"));
  }

  match def_ix {
    0 => {
      let path = arg_refs[0]
        .resolve(args, kwargs)
        .as_sequence()
        .unwrap()
        .consume(ctx);
      let mesh = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();
      let world_space = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
      let full_path = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
      let start_pos_local_space = arg_refs[4].resolve(args, kwargs).as_vec3();
      let start_pos_local_space = start_pos_local_space
        .map(|v| v.as_slice())
        .unwrap_or_default();
      let up_dir_world_space = arg_refs[5].resolve(args, kwargs).as_vec3();
      let up_dir_world_space = up_dir_world_space.map(|v| v.as_slice()).unwrap_or_default();

      let path = path
        .map(|res| match res {
          Ok(Value::Vec2(v)) => Ok(v),
          Ok(val) => Err(ErrorStack::new(format!(
            "Expected Vec2 in sequence passed to `trace_geodesic_path`, found: {val:?}"
          ))),
          Err(err) => Err(err),
        })
        .collect::<Result<Vec<_>, _>>()?;
      let path_slice: &[f32] =
        unsafe { std::slice::from_raw_parts(path.as_ptr() as *const f32, path.len() * 2) };

      let OwnedIndexedMesh {
        vertices, indices, ..
      } = mesh.mesh.to_raw_indexed(false, false, true);
      let indices: Vec<u32> = indices.iter().map(|&ix| ix as u32).collect();
      let (vertices, indices) =
        crate::mesh_ops::slivers::weld_coincident_vertices(&vertices, &indices)
          .unwrap_or((vertices, indices));
      let (vertices, indices) =
        crate::mesh_ops::slivers::collapse_sliver_triangles(&vertices, &indices, 1e-5);
      let out_points = trace_geodesic_path(
        &vertices,
        &indices,
        path_slice,
        full_path,
        start_pos_local_space,
        up_dir_world_space,
      );

      if out_points.len() == 1 {
        let err = get_geodesic_error();
        return Err(ErrorStack::new(err).wrap("Error calling geodesic path tracing kernel"));
      }

      let out_points_v3: Vec<Vec3> = out_points
        .chunks_exact(3)
        .map(|c| {
          let v = Vec3::new(c[0], c[1], c[2]);
          if world_space {
            (mesh.transform * v.push(1.)).xyz()
          } else {
            v
          }
        })
        .collect();

      Ok(Value::Sequence(Rc::new(IteratorSeq {
        inner: out_points_v3.into_iter().map(|v| Ok(Value::Vec3(v))),
      })))
    }
    _ => unimplemented!(),
  }
}

fn opt_num_arg(val: &Value, arg_name: &str, fn_name: &str) -> Result<Option<f32>, ErrorStack> {
  match val {
    Value::Float(f) => Ok(Some(*f)),
    Value::Int(i) => Ok(Some(*i as f32)),
    Value::Nil => Ok(None),
    _ => Err(ErrorStack::new(format!(
      "Invalid {arg_name} argument for `{fn_name}`; expected Float, Int, or Nil, found: {val:?}"
    ))),
  }
}

/// The SVG path for the leading `text, font_family, font_size, font_weight, font_style,
/// letter_spacing` args that the text builtins share.
pub(crate) fn text_svg_path(
  fn_name: &str,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<String, ErrorStack> {
  let text = arg_refs[0].resolve(args, kwargs).as_str().unwrap();
  let font_family = arg_refs[1].resolve(args, kwargs).as_str().unwrap();
  let font_size = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
  let font_weight = match arg_refs[3].resolve(args, kwargs) {
    Value::Int(i) => {
      if *i < 100 || *i > 900 {
        return Err(ErrorStack::new(format!(
          "Invalid font_weight argument for `{fn_name}`; expected value in range [100, 900], \
           found: {i}"
        )));
      }
      i.to_string()
    }
    Value::String(s) => s.clone(),
    Value::Nil => String::new(),
    other => {
      return Err(ErrorStack::new(format!(
        "Invalid font_weight argument for `{fn_name}`; expected Int, String, or Nil, found: \
         {other:?}"
      )));
    }
  };
  let font_style = match arg_refs[4].resolve(args, kwargs) {
    Value::String(s) => s.clone(),
    Value::Nil => String::new(),
    other => {
      return Err(ErrorStack::new(format!(
        "Invalid font_style argument for `{fn_name}`; expected String or Nil, found: {other:?}"
      )));
    }
  };
  let letter_spacing =
    opt_num_arg(arg_refs[5].resolve(args, kwargs), "letter_spacing", fn_name)?.unwrap_or(0.);

  #[cfg(target_arch = "wasm32")]
  crate::or_async_dep_bit(crate::DEP_BIT_TEXT2PATH);
  let svg_path = get_cached_svg_path_str(
    text,
    font_family,
    font_size,
    &font_weight,
    &font_style,
    letter_spacing,
  )?;
  svg_path.ok_or_else(|| {
    let args = [
      text.to_owned(),
      font_family.to_owned(),
      font_size.to_string(),
      font_weight,
      font_style,
      letter_spacing.to_string(),
    ];
    ErrorStack::new_uninitialized_module_with_args("text_to_path", args.into_iter())
  })
}

fn text_to_mesh_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let dim =
    |ix: usize, name: &str| opt_num_arg(arg_refs[ix].resolve(args, kwargs), name, "text_to_mesh");
  let (width, height, depth) = (dim(6, "width")?, dim(7, "height")?, dim(8, "depth")?);
  let svg_path = text_svg_path("text_to_mesh", arg_refs, args, kwargs)?;

  let mut mesh =
    tessellate_svg_path_with_lyon(&svg_path, width.unwrap_or(0.), height.unwrap_or(0.))?;

  if let Some(depth) = depth.filter(|&d| d != 0.0) {
    crate::mesh_ops::extrude::extrude(&mut mesh, |_, _| Ok(Vec3::new(0., depth, 0.)))?;
  }

  Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh)))))
}

fn text_to_svg_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  text_svg_path("text_to_svg", arg_refs, args, kwargs).map(Value::String)
}

fn render_path_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let path = arg_refs[0].resolve(args, kwargs).as_path().unwrap();
      let resolution = arg_refs[1].resolve(args, kwargs).as_int().unwrap() as usize;
      push_rendered_path(ctx, path, resolution)?;
      Ok(Value::Nil)
    }
    _ => unimplemented!(),
  }
}

fn consume_vec3s(ctx: &EvalCtx, seq: &Value, what: &str) -> Result<Vec<Vec3>, ErrorStack> {
  seq
    .as_sequence()
    .unwrap()
    .consume(ctx)
    .map(|res| match res {
      Ok(Value::Vec3(v)) => Ok(v),
      Ok(val) => Err(ErrorStack::new(format!(
        "Expected Vec3 in {what}, found: {val:?}"
      ))),
      Err(err) => Err(err),
    })
    .collect()
}

fn alpha_wrap_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let alpha = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
  let offset = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
  let manifold = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
  let seeds = match arg_refs[4].resolve(args, kwargs) {
    Value::Nil => Vec::new(),
    seq => consume_vec3s(ctx, seq, "`seeds` passed to `alpha_wrap_3d`")?,
  };

  let out = match def_ix {
    0 => {
      let mesh = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      alpha_wrap_mesh(mesh, alpha, offset, manifold, &seeds)
    }
    1 => {
      let points = consume_vec3s(
        ctx,
        arg_refs[0].resolve(args, kwargs),
        "sequence passed to `alpha_wrap_3d`",
      )?;
      alpha_wrap_points(&points, alpha, offset, manifold, &seeds)
    }
    _ => unimplemented!(),
  }
  .map_err(|err| err.wrap("Error in `alpha_wrap_3d` function"))?;
  Ok(Value::Mesh(Rc::new(out)))
}

fn smooth_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mesh = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      let smooth_type = arg_refs[1].resolve(args, kwargs).as_str().unwrap();
      let iterations = arg_refs[2].resolve(args, kwargs).as_int().unwrap();
      let iterations = if iterations <= 0 {
        return Err(ErrorStack::new(format!(
          "Invalid iterations argument for `smooth`: {iterations}; must be > 0"
        )));
      } else {
        iterations as u32
      };

      let smooth_type = SmoothType::from_str(smooth_type)?;

      let out = smooth_mesh(mesh, smooth_type, iterations)
        .map_err(|err| err.wrap("Error in `smooth` function"))?;
      Ok(Value::Mesh(Rc::new(out)))
    }
    _ => unimplemented!(),
  }
}

fn compute_uvs_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  // sig 0: (mesh, type, scale, n_cones, island_rotation, options, name, label)
  // sig 1 (pipe-friendly): (type, mesh, scale, n_cones, options, name, label)
  let (mesh_ix, type_ix, options_ix, name_ix, label_ix) = match def_ix {
    0 => (0usize, 1usize, 5usize, 6usize, 7usize),
    1 => (1, 0, 4, 5, 6),
    _ => unimplemented!(),
  };
  let mesh_val = arg_refs[mesh_ix].resolve(args, kwargs);
  let mesh = mesh_val.as_mesh().unwrap();
  let ty = UvType::from_str(arg_refs[type_ix].resolve(args, kwargs).as_str().unwrap())?;
  let scale = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
  let n_cones = arg_refs[3].resolve(args, kwargs).as_int().unwrap();
  let options = match arg_refs[options_ix].resolve(args, kwargs) {
    Value::Map(m) => Some(Rc::clone(m)),
    _ => None,
  };

  let mut params = UvParams {
    ty,
    scale,
    n_cones,
    options,
  };
  if let Some(handle_id) = arg_refs[name_ix]
    .resolve(args, kwargs)
    .as_str()
    .map(str::to_owned)
  {
    let module = ctx.current_module.borrow().clone();
    let injected = injected_gizmo_value(ctx, &module, &handle_id);
    record_gizmo_read(ctx, &handle_id);
    // The stored value overrides the source args wholesale; a malformed one degrades to
    // the source defaults instead of erroring.
    let mut has_override = false;
    if let Some(Value::Map(m)) = &injected {
      if let Some(p) = UvParams::from_map(m) {
        params = p;
        has_override = true;
      }
    }
    let label = arg_refs[label_ix]
      .resolve(args, kwargs)
      .as_str()
      .map(str::to_owned);
    ctx.push_rendered_control(crate::RenderedControl {
      source_module: module,
      handle_id,
      kind: crate::ControlKind::UvParams,
      label,
      current_value: params.to_map_value(),
      min: None,
      max: None,
      step: None,
      style: None,
      options: Vec::new(),
      stats: None,
      has_override,
    });
  }

  if params.scale <= 0. || !params.scale.is_finite() {
    return Err(ErrorStack::new(format!(
      "Invalid `scale` for `compute_uvs`: {}; must be a positive, finite number",
      params.scale
    )));
  }

  let sharp_threshold_rad = ctx.read_sharp_angle_threshold_degrees().to_radians();
  // The control registration above is what makes this builtin side-effectful, and that blocks
  // const folding for the whole call — so the solve (seconds, for a big BFF unwrap) would
  // otherwise re-run on every rerun even when neither the mesh nor the params moved.
  ctx.memoize_control_builtin(
    "compute_uvs",
    mesh_val,
    |hasher| {
      sharp_threshold_rad.to_bits().hash(hasher);
      params.hash_into(hasher)
    },
    || {
      let out = compute_uvs(
        mesh,
        params.ty,
        params.scale,
        params.n_cones.max(0) as u32,
        sharp_threshold_rad,
        params.options.as_deref(),
      )
      .map_err(|err| err.wrap("Error in `compute_uvs`"))?;
      Ok(Value::Mesh(Rc::new(out)))
    },
  )
}

fn compute_normals_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let shell = MeshShell::of(arg_refs[0].resolve(args, kwargs).as_mesh().unwrap());
      let smooth_angle = arg_refs[1].resolve(args, kwargs);
      let smooth_angle_deg = match smooth_angle {
        _ if let Some(a) = smooth_angle.as_float() => a,
        Value::Nil => ctx.read_sharp_angle_threshold_degrees(),
        _ => {
          return Err(ErrorStack::new(format!(
            "Invalid `smooth_angle` for `compute_normals`; expected a number of degrees or nil, \
             found: {smooth_angle:?}"
          )))
        }
      };
      if !smooth_angle_deg.is_finite() || smooth_angle_deg < 0. {
        return Err(ErrorStack::new(format!(
          "Invalid `smooth_angle` for `compute_normals`: {smooth_angle_deg}; must be a \
           non-negative, finite number of degrees"
        )));
      }

      let mut out = take_mesh_data(&arg_refs[0], args, kwargs);
      out.recompute_shading_normals_preserving_seams(smooth_angle_deg.to_radians());
      out.flags |= mesh_flags::NO_WELD;
      Ok(shell.wrap(out))
    }
    _ => unimplemented!(),
  }
}

fn remesh_planar_patches_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mesh = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      let max_angle_deg = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let max_offset = arg_refs[2].resolve(args, kwargs);
      let max_offset = match max_offset {
        _ if let Some(n) = max_offset.as_float() => n,
        Value::Nil => {
          let bbox = mesh.get_or_compute_aabb();
          let diag = (bbox.maxs - bbox.mins).magnitude();
          diag * 0.01
        }
        _ => {
          return Err(ErrorStack::new(format!(
            "Invalid max_offset argument for `remesh_planar_patches`; expected Float or Nil, \
             found: {max_offset:?}"
          )))
        }
      };

      let least_squares = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
      let attr_tolerance = arg_refs[4].resolve(args, kwargs).as_float();
      if attr_tolerance.is_some_and(|tol| !(tol > 0.)) {
        return Err(ErrorStack::new(
          "Invalid `attr_tolerance` for `remesh_planar_patches`; must be greater than zero, or \
           nil to only preserve attribute seams",
        ));
      }
      let out = remesh_planar_patches(
        mesh,
        max_angle_deg,
        max_offset,
        least_squares,
        attr_tolerance,
        ctx.read_sharp_angle_threshold_degrees(),
      )
      .map_err(|err| err.wrap("Error in `remesh_planar_patches` function"))?;
      Ok(Value::Mesh(Rc::new(out)))
    }
    _ => unimplemented!(),
  }
}

fn isotropic_remesh_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let target_edge_length = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let mesh = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();
      let iterations = arg_refs[2].resolve(args, kwargs).as_int().unwrap();
      let iterations = if iterations <= 0 {
        return Err(ErrorStack::new(format!(
          "Invalid iterations argument for `isotropic_remesh`: {iterations}; must be > 0"
        )));
      } else {
        iterations as u32
      };
      let protect_borders = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
      let protect_sharp_edges = arg_refs[4].resolve(args, kwargs).as_bool().unwrap();
      let sharp_angle_threshold_degrees = arg_refs[5].resolve(args, kwargs).as_float().unwrap();

      let out = isotropic_remesh(
        mesh,
        target_edge_length,
        iterations,
        protect_borders,
        protect_sharp_edges,
        sharp_angle_threshold_degrees,
        ctx.read_sharp_angle_threshold_degrees(),
      )
      .map_err(|err| err.wrap("Error in `isotropic_remesh` function"))?;
      Ok(Value::Mesh(Rc::new(out)))
    }
    _ => unimplemented!(),
  }
}

fn self_union_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mesh = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      let nonzero = match arg_refs[1].resolve(args, kwargs).as_str().unwrap() {
        "positive" => false,
        "nonzero" => true,
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid `fill` for `self_union`: \"{other}\"; expected \"positive\" or \"nonzero\""
          )))
        }
      };
      let split_seams = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
      let out = self_union(
        mesh,
        nonzero,
        split_seams,
        ctx.read_sharp_angle_threshold_degrees(),
      )
      .map_err(|err| err.wrap("Error in `self_union` function"))?;
      Ok(Value::Mesh(Rc::new(out)))
    }
    _ => unimplemented!(),
  }
}

fn delaunay_remesh_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mesh = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      let facet_distance = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let target_edge_length = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      let protect_sharp_edges = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
      let sharp_angle_threshold_degrees = arg_refs[4].resolve(args, kwargs).as_float().unwrap();

      let out = delaunay_remesh(
        mesh,
        target_edge_length,
        facet_distance,
        protect_sharp_edges,
        sharp_angle_threshold_degrees,
        ctx.read_sharp_angle_threshold_degrees(),
      )
      .map_err(|err| err.wrap("Error in `delaunay_remesh` function"))?;
      Ok(Value::Mesh(Rc::new(out)))
    }
    _ => unimplemented!(),
  }
}

/// `cb` at every vertex the extrusion visits, replayed in its call order.
fn per_extruded_vertex(
  ctx: &EvalCtx,
  cb: &VertexCb,
  mesh: &LinkedMesh<()>,
  lanes: impl FnMut(Value) -> Result<[f32; 4], ErrorStack>,
  wrap_err: impl Fn(ErrorStack) -> ErrorStack,
) -> Result<impl Fn(VertexKey) -> [f32; 4], ErrorStack> {
  let keys = extruded_vertices(mesh);
  let pos = |_, j| mesh.vertices[keys[j]].position;
  let vals = cb.eval_all(ctx, mesh, &keys, true, &[3], pos, lanes, wrap_err)?;
  let next = Cell::new(0);
  Ok(move |k| {
    let i = next.replace(next.get() + 1);
    debug_assert_eq!(keys[i], k);
    vals[i]
  })
}

fn extrude_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let up = arg_refs[0].resolve(args, kwargs);
      let mesh = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();
      let mut out_mesh = (*mesh.mesh).clone();

      match up {
        Value::Vec3(up) => extrude(&mut out_mesh, |_, _| Ok(*up))?,
        Value::Callable(cb) => {
          let cb = VertexCb::new(ctx, "extrude", cb, &["pos"], &mesh.mesh)?;
          let ups = per_extruded_vertex(
            ctx,
            &cb,
            &mesh.mesh,
            |out| {
              let v = out.as_vec3().ok_or_else(|| {
                ErrorStack::new(format!(
                  "Expected Vec3 from user-provided cb passed to `up` arg in `extrude`, found: \
                   {out:?}"
                ))
              })?;
              Ok([v.x, v.y, v.z, 0.])
            },
            |err| err.wrap("Error calling user-provided cb passed to `up` arg in `extrude`"),
          )?;
          extrude(&mut out_mesh, |k, _| {
            let [x, y, z, _] = ups(k);
            Ok(Vec3::new(x, y, z))
          })?
        }
        _ => {
          return Err(ErrorStack::new(format!(
            "Invalid up argument for `extrude`; expected Vec3 or Callable, found: {up:?}"
          )))
        }
      }

      crate::mesh_ops::mesh_ops::refresh_stale_normals(
        crate::mesh_ops::mesh_ops::has_full_shading_normals(&mesh.mesh),
        &mut out_mesh,
        ctx,
      );
      Ok(Value::Mesh(Rc::new(MeshHandle::new_with(
        Rc::new(out_mesh),
        mesh.transform,
        mesh.material.clone(),
      ))))
    }
    _ => unimplemented!(),
  }
}

fn extrude_along_normals_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let distance = arg_refs[0].resolve(args, kwargs);
      let mesh = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();
      let mut out_mesh = (*mesh.mesh).clone();

      match distance {
        Value::Int(_) | Value::Float(_) => {
          let d = distance.as_float().unwrap();
          extrude_along_normals(&mut out_mesh, |_, _| Ok(d))?;
        }
        Value::Callable(cb) => {
          let cb = VertexCb::new(ctx, "extrude_along_normals", cb, &["pos"], &mesh.mesh)?;
          let ds = per_extruded_vertex(
            ctx,
            &cb,
            &mesh.mesh,
            |out| {
              let d = out.as_float().ok_or_else(|| {
                ErrorStack::new(format!(
                  "Expected number from user-provided cb passed to `distance` arg in \
                   `extrude_along_normals`, found: {out:?}"
                ))
              })?;
              Ok([d, 0., 0., 0.])
            },
            |err| {
              err.wrap(
                "Error calling user-provided cb passed to `distance` arg in \
                 `extrude_along_normals`",
              )
            },
          )?;
          extrude_along_normals(&mut out_mesh, |k, _| Ok(ds(k)[0]))?
        }
        _ => {
          return Err(ErrorStack::new(format!(
            "Invalid distance argument for `extrude_along_normals`; expected number or Callable, \
             found: {distance:?}"
          )))
        }
      }

      crate::mesh_ops::mesh_ops::refresh_stale_normals(
        crate::mesh_ops::mesh_ops::has_full_shading_normals(&mesh.mesh),
        &mut out_mesh,
        ctx,
      );
      Ok(Value::Mesh(Rc::new(MeshHandle::new_with(
        Rc::new(out_mesh),
        mesh.transform,
        mesh.material.clone(),
      ))))
    }
    _ => unimplemented!(),
  }
}

fn torus_knot_path_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let radius = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let tube_radius = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let p = arg_refs[2].resolve(args, kwargs).as_int().unwrap() as usize;
      let q = arg_refs[3].resolve(args, kwargs).as_int().unwrap() as usize;
      let count = arg_refs[4].resolve(args, kwargs).as_int().unwrap() as usize;

      Ok(Value::Sequence(Rc::new(IteratorSeq {
        inner: build_torus_knot_path(radius, tube_radius, p, q, count).map(|v| Ok(Value::Vec3(v))),
      })))
    }
    _ => unreachable!(),
  }
}

fn lissajous_knot_path_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let amp = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let freq = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      let phase = arg_refs[2].resolve(args, kwargs).as_vec3().unwrap();
      let count = arg_refs[3].resolve(args, kwargs).as_int().unwrap();
      if count < 1 {
        return Err(ErrorStack::new(format!(
          "Invalid count for lissajous knot path: {count}; must be >= 1"
        )));
      }

      Ok(Value::Sequence(Rc::new(IteratorSeq {
        inner: build_lissajous_knot_path(*amp, *freq, *phase, count as usize)
          .map(|v| Ok(Value::Vec3(v))),
      })))
    }
    _ => unreachable!(),
  }
}

fn extrude_pipe_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let radius = arg_refs[0].resolve(args, kwargs);
      let resolution = arg_refs[1].resolve(args, kwargs).as_int().unwrap() as usize;
      let path = arg_refs[2].resolve(args, kwargs).as_sequence().unwrap();
      let close_ends = arg_refs[3].resolve(args, kwargs).as_bool().unwrap();
      let connect_ends = arg_refs[4].resolve(args, kwargs).as_bool().unwrap();
      let adaptive_path_sampling_requested = arg_refs[6].resolve(args, kwargs).as_bool().unwrap();

      enum Twist<'a> {
        Const(f32),
        Dyn(&'a Rc<Callable>),
      }

      let twist = match arg_refs[5].resolve(args, kwargs) {
        Value::Float(f) => Twist::Const(*f),
        Value::Int(i) => Twist::Const(*i as f32),
        Value::Callable(cb) => Twist::Dyn(cb),
        _ => {
          return Err(ErrorStack::new(format!(
            "Invalid twist argument for `extrude_pipe`; expected Numeric or Callable, found: {:?}",
            arg_refs[5].resolve(args, kwargs)
          )))
        }
      };

      // Disable adaptive path sampling when dynamic twist is provided, as the twist
      // complicates the geometry in ways the adaptive sampler can't account for
      let adaptive_path_sampling = match twist {
        Twist::Const(_) => adaptive_path_sampling_requested,
        Twist::Dyn(_) => false,
      };

      fn build_twist_callable<'a>(
        ctx: &'a EvalCtx,
        get_twist: &'a Rc<Callable>,
      ) -> impl Fn(usize, Vec3) -> Result<f32, ErrorStack> + 'a {
        move |i, pos| {
          let out = ctx
            .invoke_callable(
              get_twist,
              &[Value::Int(i as i64), Value::Vec3(pos)],
              EMPTY_KWARGS,
            )
            .map_err(|err| {
              err.wrap("Error calling user-provided cb passed to `twist` arg in `extrude_pipe`")
            })?;
          out.as_float().ok_or_else(|| {
            ErrorStack::new(format!(
              "Expected Float from user-provided cb passed to `twist` arg in `extrude_pipe`, \
               found: {out:?}"
            ))
          })
        }
      }

      fn build_radius_callable<'a>(
        ctx: &'a EvalCtx,
        get_radius: &'a Rc<Callable>,
      ) -> impl Fn(usize, Vec3) -> Result<PipeRadius, ErrorStack> + 'a {
        move |i, pos| {
          let radius_for_ring = ctx
            .invoke_callable(
              get_radius,
              &[Value::Int(i as i64), Value::Vec3(pos)],
              EMPTY_KWARGS,
            )
            .map_err(|err| {
              err.wrap("Error calling user-provided cb passed to `radius` arg in `extrude_pipe`")
            })?;

          if let Some(radius) = radius_for_ring.as_float() {
            Ok(PipeRadius::constant(radius))
          } else if let Some(seq) = radius_for_ring.as_sequence() {
            let radii: Vec<f32> = seq
              .consume(ctx)
              .map(|res| match res {
                Ok(val) if let Some(f) = val.as_float() => Ok(f),
                Ok(val) => Err(ErrorStack::new(format!(
                  "Expected Int/Float in sequence returned from user-provided cb passed to \
                   `radius` arg in `extrude_pipe`, found: {val:?}"
                ))),
                Err(err) => Err(err),
              })
              .collect::<Result<_, _>>()?;
            Ok(PipeRadius::Explicit(radii))
          } else {
            Err(ErrorStack::new(format!(
              "Expected Num or Sequence from user-provided cb passed to `radius` arg in \
               `extrude_pipe`, found: {radius_for_ring:?}"
            )))
          }
        }
      }

      let path = path.consume(ctx).map(|res| match res {
        Ok(Value::Vec3(v)) => Ok(v),
        Ok(val) => Err(ErrorStack::new(format!(
          "Expected Vec3 in path seq passed to `extrude_pipe`, found: {val:?}"
        ))),
        Err(err) => Err(err),
      });

      let end_mode = if connect_ends {
        EndMode::Connect
      } else if close_ends {
        EndMode::Close
      } else {
        EndMode::Open
      };

      let mesh = match radius {
        _ if let Some(radius) = radius.as_float() => {
          let get_radius = |_, _| Ok(PipeRadius::Constant(radius));
          match twist {
            Twist::Const(twist) => extrude_pipe(
              get_radius,
              resolution,
              path,
              end_mode,
              |_, _| Ok(twist),
              adaptive_path_sampling,
            )?,
            Twist::Dyn(get_twist) => extrude_pipe(
              get_radius,
              resolution,
              path,
              end_mode,
              build_twist_callable(ctx, get_twist),
              adaptive_path_sampling,
            )?,
          }
        }
        _ if let Some(get_radius) = radius.as_callable() => {
          let get_radius = build_radius_callable(ctx, get_radius);
          match twist {
            Twist::Const(twist) => extrude_pipe(
              get_radius,
              resolution,
              path,
              end_mode,
              |_, _| Ok(twist),
              adaptive_path_sampling,
            )?,
            Twist::Dyn(get_twist) => extrude_pipe(
              get_radius,
              resolution,
              path,
              end_mode,
              build_twist_callable(ctx, get_twist),
              adaptive_path_sampling,
            )?,
          }
        }
        _ => {
          return Err(ErrorStack::new(format!(
            "Invalid radius argument for `extrude_pipe`; expected Float, Int, or Callable, found: \
             {radius:?}",
          )))
        }
      };
      Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh)))))
    }
    _ => unimplemented!(),
  }
}

fn bezier3d_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let p0 = *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let p1 = *arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      let p2 = *arg_refs[2].resolve(args, kwargs).as_vec3().unwrap();
      let p3 = *arg_refs[3].resolve(args, kwargs).as_vec3().unwrap();
      let count = arg_refs[4].resolve(args, kwargs).as_int().unwrap() as usize;

      let curve = cubic_bezier_3d_path(p0, p1, p2, p3, count).map(|v| Ok(Value::Vec3(v)));
      Ok(Value::Sequence(Rc::new(IteratorSeq { inner: curve })))
    }
    _ => unimplemented!(),
  }
}

fn superellipse_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let t = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let n = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let width = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      let height = arg_refs[3].resolve(args, kwargs).as_float().unwrap();
      let (x, y) = get_superellipse_point(t, width, height, n);
      Ok(Value::Vec2(Vec2::new(x, y)))
    }
    _ => unimplemented!(),
  }
}

fn superellipse_path_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let n = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let point_count = arg_refs[1].resolve(args, kwargs).as_int().unwrap() as usize;
      let width = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      let height = arg_refs[3].resolve(args, kwargs).as_float().unwrap();

      let curve = superellipse_path(width, height, n, point_count).map(|v| Ok(Value::Vec2(v)));
      Ok(Value::Sequence(Rc::new(IteratorSeq { inner: curve })))
    }
    _ => unimplemented!(),
  }
}

fn normalize_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let v = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      Ok(Value::Vec3(v.normalize()))
    }
    1 => {
      let v = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      Ok(Value::Vec2(v.normalize()))
    }
    2 => texture::texture_normalize_vec(arg_refs[0].resolve(args, kwargs).as_texture().unwrap()),
    3 => {
      let v = arg_refs[0].resolve(args, kwargs).as_vec4().unwrap();
      Ok(Value::Vec4(Rc::new(v.normalize())))
    }
    _ => unimplemented!(),
  }
}

fn distance_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let a = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let b = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      Ok(Value::Float((*a - *b).magnitude()))
    }
    1 => {
      let a = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      let b = arg_refs[1].resolve(args, kwargs).as_vec2().unwrap();
      Ok(Value::Float((*a - *b).magnitude()))
    }
    2 => texture::texture_distance(
      arg_refs[0].resolve(args, kwargs).as_texture().unwrap(),
      arg_refs[1].resolve(args, kwargs).as_texture().unwrap(),
    ),
    3 => {
      let a = arg_refs[0].resolve(args, kwargs).as_vec4().unwrap();
      let b = arg_refs[1].resolve(args, kwargs).as_vec4().unwrap();
      Ok(Value::Float((*a - *b).magnitude()))
    }
    4 => {
      let [a, b] = [0, 1].map(|i| arg_refs[i].resolve(args, kwargs).as_float().unwrap());
      Ok(Value::Float((a - b).abs()))
    }
    _ => unimplemented!(),
  }
}

fn dot_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let a = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let b = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      Ok(Value::Float(a.dot(b)))
    }
    1 => {
      let a = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      let b = arg_refs[1].resolve(args, kwargs).as_vec2().unwrap();
      Ok(Value::Float(a.dot(b)))
    }
    2 => texture::texture_dot(
      arg_refs[0].resolve(args, kwargs).as_texture().unwrap(),
      arg_refs[1].resolve(args, kwargs).as_texture().unwrap(),
    ),
    3 => {
      let a = arg_refs[0].resolve(args, kwargs).as_vec4().unwrap();
      let b = arg_refs[1].resolve(args, kwargs).as_vec4().unwrap();
      Ok(Value::Float(a.dot(b)))
    }
    _ => unimplemented!(),
  }
}

fn cross_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let a = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let b = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      Ok(Value::Vec3(a.cross(b)))
    }
    _ => unimplemented!(),
  }
}

fn len_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let v = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      Ok(Value::Float(v.magnitude()))
    }
    1 => {
      let v = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      Ok(Value::Float(v.magnitude()))
    }
    2 => {
      let v = arg_refs[0].resolve(args, kwargs).as_str().unwrap();
      Ok(Value::Int(v.chars().count() as i64))
    }
    3 => {
      let v = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
      if let Some(n) = v.exact_len() {
        return Ok(Value::Int(n as i64));
      }
      let mut len = 0;
      for res in v.consume(ctx) {
        match res {
          Ok(_) => len += 1,
          Err(err) => return Err(err.wrap("Error evaluating sequence in `len` function")),
        }
      }
      Ok(Value::Int(len as i64))
    }
    4 => {
      let m = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      Ok(Value::Int(m.mesh.vertices.len() as i64))
    }
    5 => texture::texture_len(arg_refs[0].resolve(args, kwargs).as_texture().unwrap()),
    6 => {
      let v = arg_refs[0].resolve(args, kwargs).as_vec4().unwrap();
      Ok(Value::Float(v.magnitude()))
    }
    7 => {
      let m = arg_refs[0].resolve(args, kwargs).as_map().unwrap();
      Ok(Value::Int(m.len() as i64))
    }
    8 => Ok(Value::Float(
      arg_refs[0]
        .resolve(args, kwargs)
        .as_path()
        .unwrap()
        .length(ctx)?,
    )),
    _ => unimplemented!(),
  }
}

fn chars_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let s = arg_refs[0]
        .resolve(args, kwargs)
        .as_str()
        .unwrap()
        .to_owned();

      #[derive(Clone)]
      struct OwnedChars {
        // struct fields are dropped in the order they're declared
        iter: std::str::Chars<'static>,
        #[allow(dead_code)]
        s: Rc<String>,
      }

      impl OwnedChars {
        fn new(s: String) -> Self {
          let s = Rc::new(s);
          // this is safe because the static reference is guaranteed to live as long as the `Rc`
          let iter = unsafe { std::mem::transmute::<&str, &'static str>(&*s) }.chars();
          OwnedChars { s, iter }
        }
      }

      impl Iterator for OwnedChars {
        type Item = char;

        fn next(&mut self) -> Option<Self::Item> {
          self.iter.next()
        }
      }

      let iter = OwnedChars::new(s);

      Ok(Value::Sequence(Rc::new(IteratorSeq {
        inner: iter.map(|c| Ok(Value::String(c.to_string()))),
      })))
    }
    _ => unimplemented!(),
  }
}

fn assert_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let condition = arg_refs[0].resolve(args, kwargs).as_bool().unwrap();
      let msg = arg_refs[1].resolve(args, kwargs).as_str().unwrap();

      if !condition {
        return Err(ErrorStack::new(msg.to_owned()));
      }

      Ok(Value::Nil)
    }
    _ => unimplemented!(),
  }
}

fn intersects_ray_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let ray_origin = *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let ray_direction = *arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      let mesh = arg_refs[2].resolve(args, kwargs).as_mesh().unwrap();
      let max_distance = arg_refs[3].resolve(args, kwargs).as_float();

      let max_t = max_distance.unwrap_or(f32::INFINITY);
      Ok(Value::Bool(mesh.get_or_create_bvh().any_hit(
        &ray_origin,
        &ray_direction,
        max_t,
      )))
    }
    _ => unimplemented!(),
  }
}

fn intersects_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let a = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      let b = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();

      if a.mesh.is_empty() || b.mesh.is_empty() {
        return Ok(Value::Bool(false));
      }

      let a_aabb = a.get_or_compute_aabb();
      let b_aabb = b.get_or_compute_aabb();

      if !a_aabb.intersects(&b_aabb) {
        return Ok(Value::Bool(false));
      }
      Ok(Value::Bool(
        a.get_or_create_bvh().intersects(&b.get_or_create_bvh()),
      ))
    }
    _ => unimplemented!(),
  }
}

fn aabb_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mesh = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      if mesh.mesh.is_empty() {
        return Err(ErrorStack::new(
          "`aabb`: cannot compute the AABB of an empty mesh",
        ));
      }
      let bbox = mesh.get_or_compute_aabb();
      Ok(Value::Sequence(Rc::new(EagerSeq::new(vec![
        Value::Vec3(bbox.mins),
        Value::Vec3(bbox.maxs),
      ]))))
    }
    _ => unimplemented!(),
  }
}

fn path_aabb_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let path = expect_path(arg_refs[0].resolve(args, kwargs), "path_aabb")?;
      let (mins, maxs) = path
        .aabb(ctx)?
        .ok_or_else(|| ErrorStack::new("`path_aabb`: path contains no contributing segments"))?;
      Ok(Value::Sequence(Rc::new(EagerSeq::new(vec![
        Value::Vec2(mins),
        Value::Vec2(maxs),
      ]))))
    }
    _ => unimplemented!(),
  }
}

fn is_self_intersecting_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mesh_handle = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();

      if mesh_handle.mesh.is_empty() {
        return Ok(Value::Nil);
      }

      let result = mesh_handle.mesh.find_first_self_intersection();

      match result {
        None => Ok(Value::Nil),
        Some(ixn) => {
          let mut map = ValueMap::default();

          // tri0: sequence of 3 Vec3 vertices
          map.insert(
            "tri0".to_owned(),
            Value::Sequence(Rc::new(EagerSeq::new(
              ixn
                .positions_a
                .iter()
                .map(|p| Value::Vec3(*p))
                .collect::<Vec<_>>(),
            ))),
          );

          // tri1: sequence of 3 Vec3 vertices
          map.insert(
            "tri1".to_owned(),
            Value::Sequence(Rc::new(EagerSeq::new(
              ixn
                .positions_b
                .iter()
                .map(|p| Value::Vec3(*p))
                .collect::<Vec<_>>(),
            ))),
          );

          // point: Vec3 on the intersection
          map.insert("point".to_owned(), Value::Vec3(ixn.point));

          // type: "segment" or "coplanar"
          let type_str = match ixn.intersection_type {
            TriTriIntersectionType::Segment => "segment",
            TriTriIntersectionType::Coplanar => "coplanar",
          };
          map.insert("type".to_owned(), Value::String(type_str.to_owned()));

          Ok(Value::Map(Rc::new(map)))
        }
      }
    }
    _ => unimplemented!(),
  }
}

fn connected_components_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mesh_handle = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
      let transform = mesh_handle.transform;
      let mesh = &mesh_handle.mesh;
      let mut components: Vec<Vec<FaceKey>> = mesh.connected_components();
      components.sort_unstable_by_key(|c| Reverse(c.len()));
      let material = mesh_handle.material.clone();

      let mut comp_of: FxHashMap<FaceKey, usize> = FxHashMap::default();
      for (i, comp) in components.iter().enumerate() {
        for &fk in comp {
          comp_of.insert(fk, i);
        }
      }
      let inner = mesh
        .extract_face_partitions(components.len(), |fk| comp_of[&fk])
        .into_iter()
        .map(|sub| {
          Value::Mesh(Rc::new(MeshHandle::new_with(
            Rc::new(sub),
            transform,
            material.clone(),
          )))
        })
        .collect::<Vec<_>>();
      Ok(Value::Sequence(Rc::new(EagerSeq::new(inner))))
    }
    _ => unimplemented!(),
  }
}

fn tessellate_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let target_edge_length = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      if target_edge_length <= 0. {
        return Err(ErrorStack::new("`target_edge_length` must be > 0"));
      }
      let mesh_handle = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();

      let shell = MeshShell::of(mesh_handle);
      let mut mesh = take_mesh_data(&arg_refs[1], args, kwargs);
      tessellation::tessellate_mesh(
        &mut mesh,
        target_edge_length,
        DisplacementNormalMethod::Interpolate,
      );
      Ok(shell.wrap(mesh))
    }
    _ => unimplemented!(),
  }
}

fn subdivide_by_plane_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  fn unhandled_transform_error() -> ErrorStack {
    ErrorStack::new(
      "subdivide_by_plane does not currently support meshes with transforms.  Either call this \
       function before transforming or use `apply_transforms` to bake the transforms into the \
       mesh vertex positions.",
    )
  }

  match def_ix {
    0 => {
      let plane_normal = *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let plane_offset = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let mesh_handle = arg_refs[2].resolve(args, kwargs).as_mesh().unwrap();

      // TODO: handle transform
      if mesh_handle.transform != Matrix4::identity() {
        return Err(unhandled_transform_error());
      }

      let shell = MeshShell::of(mesh_handle);
      let mut mesh = take_mesh_data(&arg_refs[2], args, kwargs);
      mesh.subdivide_by_plane(&Plane {
        normal: plane_normal.normalize(),
        w: plane_offset,
      });

      Ok(shell.wrap(mesh))
    }
    1 => {
      let mesh_handle = arg_refs[2].resolve(args, kwargs).as_mesh().unwrap();
      let plane_normals = consume_vec3s(
        ctx,
        arg_refs[0].resolve(args, kwargs),
        "sequence passed to `subdivide_by_plane`",
      )?;
      let plane_offsets = arg_refs[1]
        .resolve(args, kwargs)
        .as_sequence()
        .unwrap()
        .consume(ctx)
        .map(|res| match res {
          Ok(Value::Float(f)) => Ok(f),
          Ok(Value::Int(i)) => Ok(i as f32),
          Ok(val) => Err(ErrorStack::new(format!(
            "Expected Float in sequence passed to `subdivide_by_plane`, found: {val:?}"
          ))),
          Err(err) => Err(err),
        })
        .collect::<Result<Vec<_>, _>>()?;
      if plane_normals.len() != plane_offsets.len() {
        return Err(ErrorStack::new(format!(
          "Expected same number of normals and offsets in sequence passed to `subdivide_by_plane`,
           found {} normals and {} offsets",
          plane_normals.len(),
          plane_offsets.len()
        )));
      }

      // TODO: handle transform
      if mesh_handle.transform != Matrix4::identity() {
        return Err(unhandled_transform_error());
      }

      let shell = MeshShell::of(mesh_handle);
      let mut mesh = take_mesh_data(&arg_refs[2], args, kwargs);
      for (normal, offset) in plane_normals.iter().zip(plane_offsets.iter()) {
        mesh.subdivide_by_plane(&Plane {
          normal: normal.normalize(),
          w: *offset,
        });
      }
      Ok(shell.wrap(mesh))
    }
    _ => unimplemented!(),
  }
}

fn subdivide_by_line_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let line_origin = *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let line_dir = *arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      let mesh_handle = arg_refs[2].resolve(args, kwargs).as_mesh().unwrap();
      let eps = arg_refs[3].resolve(args, kwargs).as_float().unwrap();

      if mesh_handle.transform != Matrix4::identity() {
        return Err(ErrorStack::new(
          "subdivide_by_line does not currently support meshes with transforms.  Either call this \
           function before transforming or use `apply_transforms` to bake the transforms into the \
           mesh vertex positions.",
        ));
      }

      if line_dir.magnitude_squared() < 1e-12 {
        return Err(ErrorStack::new(
          "subdivide_by_line: line_dir must be non-zero",
        ));
      }
      if !eps.is_finite() || eps <= 0. {
        return Err(ErrorStack::new(
          "subdivide_by_line: eps must be a positive finite number",
        ));
      }

      let shell = MeshShell::of(mesh_handle);
      let mut mesh = take_mesh_data(&arg_refs[2], args, kwargs);
      mesh.subdivide_by_line(line_origin, line_dir, eps);

      Ok(shell.wrap(mesh))
    }
    _ => unimplemented!(),
  }
}

fn split_by_plane_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let plane_normal = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let plane_offset = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let mesh_handle = arg_refs[2].resolve(args, kwargs).as_mesh().unwrap();

      let (a, b) = split_mesh_by_plane(mesh_handle, *plane_normal, plane_offset)
        .map_err(|err| ErrorStack::new(format!("Error in `split_by_plane`: {err}")))?;

      Ok(Value::Sequence(Rc::new(EagerSeq::new(vec![
        Value::Mesh(Rc::new(a)),
        Value::Mesh(Rc::new(b)),
      ]))))
    }
    _ => unimplemented!(),
  }
}

fn compose_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      if !kwargs.is_empty() {
        return Err(ErrorStack::new(
          "compose function does not accept keyword arguments",
        ));
      }

      if args.is_empty() {
        return Err(ErrorStack::new(
          "compose function requires at least one argument",
        ));
      }

      let inner: Vec<Value> = if args.len() == 1 {
        if matches!(args[0], Value::Callable(_)) {
          return Ok(args[0].clone());
        } else if let Some(seq) = args[0].as_sequence() {
          // have to eagerly evaluate the sequence to get the inner callables
          seq.consume(ctx).collect::<Result<Vec<_>, _>>()?
        } else {
          return Err(ErrorStack::new(format!(
            "compose function requires a sequence or callable if a single arg is provided, found: \
             {:?}",
            args[0]
          )));
        }
      } else {
        args.to_owned()
      };

      let inner = inner
        .into_iter()
        .map(|val| {
          if let Value::Callable(callable) = val {
            Ok(callable)
          } else {
            Err(ErrorStack::new(format!(
              "Non-callable found in sequence passed to compose, found: {val:?}"
            )))
          }
        })
        .collect::<Result<Vec<_>, _>>()?;

      Ok(Value::Callable(Rc::new(Callable::ComposedFn(ComposedFn {
        inner,
      }))))
    }
    _ => unreachable!(),
  }
}

fn resolve_differentiable_closure<'a>(
  fn_name: &str,
  callable: &'a Value,
) -> Result<&'a Closure, ErrorStack> {
  let Some(callable) = callable.as_callable() else {
    return Err(ErrorStack::new(format!(
      "`{fn_name}` expects a callable as its first argument, found: {callable:?}"
    )));
  };
  match &**callable {
    Callable::Closure(closure) => Ok(closure),
    _ => Err(ErrorStack::new(format!(
      "`{fn_name}` can only differentiate a plain closure, not a builtin, partial application, or \
       composed function"
    ))),
  }
}

fn deriv_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let f = arg_refs[0].resolve(args, kwargs);
  let dir = arg_refs[1].resolve(args, kwargs).clone();
  let closure = resolve_differentiable_closure("deriv", f)?;
  let derivative = crate::autodiff::build_directional_derivative(ctx, closure, &dir)?;
  Ok(Value::Callable(Rc::new(Callable::Closure(derivative))))
}

fn grad_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let f = arg_refs[0].resolve(args, kwargs);
  let closure = resolve_differentiable_closure("grad", f)?;
  crate::autodiff::build_gradient(ctx, closure)
}

fn point_distribute_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let count = arg_refs[0].resolve(args, kwargs);
      let point_count = match count {
        _ if let Some(count) = count.as_int() => {
          if count < 0 {
            return Err(ErrorStack::new(
              "negative point count is not valid for point_distribute",
            ));
          }

          Some(count as usize)
        }
        _ if count.is_nil() => None,
        _ => unreachable!(),
      };
      let mesh = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();
      let seed = arg_refs[2]
        .resolve(args, kwargs)
        .as_int()
        .unwrap()
        .unsigned_abs();
      let cb = arg_refs[3].resolve(args, kwargs).as_callable().cloned();
      let world_space = arg_refs[4].resolve(args, kwargs).as_bool().unwrap();

      let sampler_seq = PointDistributeSeq {
        mesh: mesh.clone(false, false, true),
        point_count,
        seed,
        cb,
        world_space,
      };
      Ok(Value::Sequence(Rc::new(sampler_seq)))
    }
    _ => unimplemented!(),
  }
}

/// The handle's stable id: the first string arg if given (literal or runtime-computed),
/// else a per-module positional `@N` counted across all unnamed gizmo-family calls.
fn resolve_gizmo_handle_id(ctx: &EvalCtx, name_val: &Value) -> Result<String, ErrorStack> {
  if let Some(s) = name_val.as_str() {
    return Ok(s.to_owned());
  }
  // `@N` ids count calls in eval order, which the editor's lexical scan can't follow into closures.
  if ctx.call_depth.get() > 0 {
    return Err(ErrorStack::new(
      "Gizmos created inside a function must be named (pass a string as the first argument)",
    ));
  }
  let n = ctx.current_module_unnamed_gizmo_count.get();
  ctx.current_module_unnamed_gizmo_count.set(n + 1);
  Ok(format!("@{n}"))
}

fn record_gizmo_read(ctx: &EvalCtx, handle_id: &str) {
  if let Some(set) = ctx.current_module_gizmo_reads.borrow_mut().as_mut() {
    set.insert(handle_id.to_owned());
  }
}

fn injected_gizmo_value(ctx: &EvalCtx, module: &Option<String>, handle_id: &str) -> Option<Value> {
  let m = module.as_ref()?;
  ctx
    .gizmo_values
    .borrow()
    .get(m)
    .and_then(|h| h.get(handle_id))
    .cloned()
}

/// Parse an axis-letter string (`"x"`, `"xz"`, …) into a per-axis mask. Returns `None`
/// on any non-`xyz` char so the caller can fall back to its default.
fn parse_axis_mask(s: &str) -> Option<[bool; 3]> {
  let mut mask = [false; 3];
  for c in s.chars() {
    match c {
      'x' | 'X' => mask[0] = true,
      'y' | 'Y' => mask[1] = true,
      'z' | 'Z' => mask[2] = true,
      _ => return None,
    }
  }
  Some(mask)
}

/// Ascending indices of the active axes in a mask (e.g. `[t,f,t]` → `[0, 2]`).
fn axis_indices(mask: &[bool; 3]) -> Vec<usize> {
  (0..3).filter(|&i| mask[i]).collect()
}

/// `nil` ⇒ defer to the host's global ghost setting; otherwise an explicit override.
fn resolve_ghost_flag(v: &Value) -> Option<bool> {
  if v.is_nil() {
    None
  } else {
    v.as_bool()
  }
}

fn gizmo_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let name_val = arg_refs[0].resolve(args, kwargs);
  let origin = arg_refs[1]
    .resolve(args, kwargs)
    .as_vec3()
    .copied()
    .unwrap_or_else(Vec3::zeros);
  let absolute = arg_refs[2].resolve(args, kwargs).as_bool().unwrap_or(false);
  let default = arg_refs[3].resolve(args, kwargs).as_vec3().copied();
  let ghost = resolve_ghost_flag(arg_refs[4].resolve(args, kwargs));

  let handle_id = resolve_gizmo_handle_id(ctx, name_val)?;
  let module = ctx.current_module.borrow().clone();

  // delta (default) ⇒ stored offset, zero until dragged; absolute ⇒ the value itself.
  let value = match injected_gizmo_value(ctx, &module, &handle_id) {
    Some(Value::Vec3(v)) => v,
    _ => default.unwrap_or(if absolute { origin } else { Vec3::zeros() }),
  };

  record_gizmo_read(ctx, &handle_id);
  ctx.rendered_gizmos.push(crate::RenderedGizmo {
    source_module: module,
    handle_id,
    kind: crate::GizmoKind::Vec3,
    resolved_origin: origin,
    current_value: Value::Vec3(value),
    absolute,
    axes: [true, true, true],
    ghost,
  });
  Ok(Value::Vec3(value))
}

/// Shared body for `gizmo2d`/`gizmo1d`: stored internally as a `vec3` (reusing the full
/// gizmo machinery) but drag-restricted to `mask` and projected to the active axes on return.
fn gizmo_nd_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  mask: [bool; 3],
) -> Result<Vec3, ErrorStack> {
  let name_val = arg_refs[0].resolve(args, kwargs);
  let origin = arg_refs[1]
    .resolve(args, kwargs)
    .as_vec3()
    .copied()
    .unwrap_or_else(Vec3::zeros);
  let absolute = arg_refs[2].resolve(args, kwargs).as_bool().unwrap_or(false);
  let ghost = resolve_ghost_flag(arg_refs[5].resolve(args, kwargs));

  let handle_id = resolve_gizmo_handle_id(ctx, name_val)?;
  let module = ctx.current_module.borrow().clone();

  let value = match injected_gizmo_value(ctx, &module, &handle_id) {
    Some(Value::Vec3(v)) => v,
    _ => {
      let mut v = if absolute { origin } else { Vec3::zeros() };
      let default = arg_refs[3].resolve(args, kwargs);
      let axes = axis_indices(&mask);
      match default {
        Value::Vec2(d) => {
          v[axes[0]] = d.x;
          v[axes[1]] = d.y;
        }
        _ => {
          if let Some(d) = default.as_float() {
            v[axes[0]] = d;
          }
        }
      }
      v
    }
  };

  record_gizmo_read(ctx, &handle_id);
  ctx.rendered_gizmos.push(crate::RenderedGizmo {
    source_module: module,
    handle_id,
    kind: crate::GizmoKind::Vec3,
    resolved_origin: origin,
    current_value: Value::Vec3(value),
    absolute,
    axes: mask,
    ghost,
  });
  Ok(value)
}

fn gizmo2d_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let mask = arg_refs[4]
    .resolve(args, kwargs)
    .as_str()
    .and_then(parse_axis_mask)
    .filter(|m| m.iter().filter(|b| **b).count() == 2)
    .unwrap_or([true, false, true]);
  let a = axis_indices(&mask);
  let value = gizmo_nd_impl(ctx, arg_refs, args, kwargs, mask)?;
  Ok(Value::Vec2(Vec2::new(value[a[0]], value[a[1]])))
}

fn gizmo1d_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let mask = arg_refs[4]
    .resolve(args, kwargs)
    .as_str()
    .and_then(parse_axis_mask)
    .filter(|m| m.iter().filter(|b| **b).count() == 1)
    .unwrap_or([false, true, false]);
  let a = axis_indices(&mask);
  let value = gizmo_nd_impl(ctx, arg_refs, args, kwargs, mask)?;
  Ok(Value::Float(value[a[0]]))
}

fn gizmo_transform_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let name_val = arg_refs[0].resolve(args, kwargs);
  let default = arg_refs[1].resolve(args, kwargs).as_mat4().copied();
  let ghost = resolve_ghost_flag(arg_refs[2].resolve(args, kwargs));

  let handle_id = resolve_gizmo_handle_id(ctx, name_val)?;
  let module = ctx.current_module.borrow().clone();

  let mat = match injected_gizmo_value(ctx, &module, &handle_id) {
    Some(Value::Mat4(m)) => *m,
    _ => default.unwrap_or_else(|| crate::Mat4::identity()),
  };

  record_gizmo_read(ctx, &handle_id);
  let origin = Vec3::new(mat[(0, 3)], mat[(1, 3)], mat[(2, 3)]);
  let mat = Rc::new(mat);
  ctx.rendered_gizmos.push(crate::RenderedGizmo {
    source_module: module,
    handle_id,
    kind: crate::GizmoKind::Transform,
    resolved_origin: origin,
    current_value: Value::Mat4(Rc::clone(&mat)),
    absolute: true,
    axes: [true, true, true],
    ghost,
  });
  Ok(Value::Mat4(mat))
}

/// Shared head for every `input_*` builtin: the required string `name`, the module
/// scope, the optional display `label`, and the host-injected value. Reuses the gizmo
/// value store + read-tracking so control changes invalidate only the owning module.
struct InputCommon {
  handle_id: String,
  module: Option<String>,
  label: Option<String>,
  injected: Option<Value>,
}

fn input_common(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  label_ix: usize,
) -> Result<InputCommon, ErrorStack> {
  let handle_id = arg_refs[0]
    .resolve(args, kwargs)
    .as_str()
    .ok_or_else(|| ErrorStack::new("`input_*` requires a string `name`"))?
    .to_owned();
  let module = ctx.current_module.borrow().clone();
  let label = arg_refs[label_ix]
    .resolve(args, kwargs)
    .as_str()
    .map(str::to_owned);
  let injected = injected_gizmo_value(ctx, &module, &handle_id);
  record_gizmo_read(ctx, &handle_id);
  Ok(InputCommon {
    handle_id,
    module,
    label,
    injected,
  })
}

fn input_numeric_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  is_int: bool,
) -> Result<Value, ErrorStack> {
  let c = input_common(ctx, arg_refs, args, kwargs, 5)?;
  let has_override = c.injected.is_some();
  let min = arg_refs[1]
    .resolve(args, kwargs)
    .as_float()
    .map(|f| f as f64);
  let max = arg_refs[2]
    .resolve(args, kwargs)
    .as_float()
    .map(|f| f as f64);
  let step = arg_refs[3]
    .resolve(args, kwargs)
    .as_float()
    .map(|f| f as f64);
  let default = arg_refs[4].resolve(args, kwargs).as_float();
  let style = arg_refs[6]
    .resolve(args, kwargs)
    .as_str()
    .map(str::to_owned);

  let mut f = c
    .injected
    .as_ref()
    .and_then(|v| v.as_float())
    .or(default)
    .unwrap_or(0.);
  if let Some(m) = min {
    f = f.max(m as f32);
  }
  if let Some(m) = max {
    f = f.min(m as f32);
  }

  let (value, kind) = if is_int {
    (Value::Int(f.round() as i64), crate::ControlKind::Int)
  } else {
    (Value::Float(f), crate::ControlKind::Float)
  };
  ctx.push_rendered_control(crate::RenderedControl {
    source_module: c.module,
    handle_id: c.handle_id,
    kind,
    label: c.label,
    current_value: value.clone(),
    min,
    max,
    step,
    style,
    options: Vec::new(),
    stats: None,
    has_override,
  });
  Ok(value)
}

fn input_bool_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let c = input_common(ctx, arg_refs, args, kwargs, 2)?;
  let has_override = c.injected.is_some();
  let default = arg_refs[1].resolve(args, kwargs).as_bool();
  let b = c
    .injected
    .as_ref()
    .and_then(|v| v.as_bool())
    .or(default)
    .unwrap_or(false);
  let value = Value::Bool(b);
  ctx.push_rendered_control(crate::RenderedControl {
    source_module: c.module,
    handle_id: c.handle_id,
    kind: crate::ControlKind::Bool,
    label: c.label,
    current_value: value.clone(),
    min: None,
    max: None,
    step: None,
    style: None,
    options: Vec::new(),
    stats: None,
    has_override,
  });
  Ok(value)
}

fn input_color_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let c = input_common(ctx, arg_refs, args, kwargs, 2)?;
  let has_override = c.injected.is_some();
  let default = arg_refs[1].resolve(args, kwargs).as_vec3().copied();
  let v = match &c.injected {
    Some(Value::Vec3(v)) => *v,
    _ => default.unwrap_or_else(Vec3::zeros),
  };
  let value = Value::Vec3(v);
  ctx.push_rendered_control(crate::RenderedControl {
    source_module: c.module,
    handle_id: c.handle_id,
    kind: crate::ControlKind::Color,
    label: c.label,
    current_value: value.clone(),
    min: None,
    max: None,
    step: None,
    style: None,
    options: Vec::new(),
    stats: None,
    has_override,
  });
  Ok(value)
}

fn input_spline_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let c = input_common(ctx, arg_refs, args, kwargs, 2)?;
  let has_override = c.injected.is_some();
  let source = match &c.injected {
    Some(Value::Sequence(seq)) => Some(Rc::clone(seq)),
    _ => arg_refs[1].resolve(args, kwargs).as_sequence(),
  };
  let points = match source {
    Some(seq) => seq.consume(ctx).collect::<Result<Vec<_>, _>>()?,
    None => Vec::new(),
  };
  if points.iter().any(|p| p.as_vec3().is_none()) {
    return Err(ErrorStack::new("`input_spline` points must all be vec3"));
  }
  let value = crate::eager_seq_value(points);
  ctx.push_rendered_control(crate::RenderedControl {
    source_module: c.module,
    handle_id: c.handle_id,
    kind: crate::ControlKind::Spline,
    label: c.label,
    current_value: value.clone(),
    min: None,
    max: None,
    step: None,
    style: None,
    options: Vec::new(),
    stats: None,
    has_override,
  });
  Ok(value)
}

fn input_select_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let c = input_common(ctx, arg_refs, args, kwargs, 3)?;
  let has_override = c.injected.is_some();
  let options: Vec<String> = match arg_refs[1].resolve(args, kwargs).as_sequence() {
    Some(seq) => seq
      .consume(ctx)
      .filter_map(|r| r.ok().and_then(|v| v.as_str().map(str::to_owned)))
      .collect(),
    None => Vec::new(),
  };
  let default = arg_refs[2]
    .resolve(args, kwargs)
    .as_str()
    .map(str::to_owned);
  let injected = c
    .injected
    .as_ref()
    .and_then(|v| v.as_str())
    .map(str::to_owned);
  let in_opts = |s: &String| options.iter().any(|o| o == s);
  let chosen = injected
    .filter(&in_opts)
    .or_else(|| default.filter(&in_opts))
    .or_else(|| options.first().cloned())
    .unwrap_or_default();
  let value = Value::String(chosen);
  ctx.push_rendered_control(crate::RenderedControl {
    source_module: c.module,
    handle_id: c.handle_id,
    kind: crate::ControlKind::Select,
    label: c.label,
    current_value: value.clone(),
    min: None,
    max: None,
    step: None,
    style: None,
    options,
    stats: None,
    has_override,
  });
  Ok(value)
}

fn render_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  // Tag each rendered mesh with the module that fired the call so JS-side can
  // compose ancestor tree-transforms at scene-populate time.
  let export_attrs: Rc<[String]> = match def_ix {
    0 | 2 => match arg_refs[1].resolve(args, kwargs) {
      Value::Nil => Rc::from(Vec::new()),
      Value::Sequence(seq) => seq
        .consume(ctx)
        .map(|v| {
          let v = v?;
          v.as_str().map(str::to_owned).ok_or_else(|| {
            ErrorStack::new(format!(
              "`render(attrs=)` entries must be attribute name strings; got {v:?}"
            ))
          })
        })
        .collect::<Result<Vec<_>, _>>()?
        .into(),
      _ => unreachable!(),
    },
    _ => Rc::from(Vec::new()),
  };
  let push_mesh = |mesh: Rc<crate::MeshHandle>| -> Result<(), ErrorStack> {
    if let Some(missing) = export_attrs
      .iter()
      .find(|n| !mesh.mesh.vertex_channels.contains_key(*n))
    {
      return Err(ErrorStack::new(format!(
        "`render(attrs=)` names attribute `{missing}` but the mesh has no such attribute"
      )));
    }
    ctx.rendered_meshes.push(crate::RenderedMesh {
      mesh,
      source_module: ctx.current_module.borrow().clone(),
      mesh_id: ctx.next_render_id(),
      export_attrs: Rc::clone(&export_attrs),
      default_material: ctx.default_material.borrow().clone(),
    });
    Ok(())
  };
  let push_light = |light: Light| {
    ctx.rendered_lights.push(crate::RenderedLight {
      light,
      source_module: ctx.current_module.borrow().clone(),
      light_id: ctx.next_render_id(),
    });
  };

  match def_ix {
    0 => {
      let Value::Mesh(mesh) = arg_refs[0].resolve(args, kwargs) else {
        unreachable!()
      };
      push_mesh(Rc::clone(mesh))?;
      Ok(Value::Nil)
    }
    1 => {
      let light = arg_refs[0].resolve(args, kwargs).as_light().unwrap();
      push_light(light.clone());
      Ok(Value::Nil)
    }
    2 => {
      // This is expected to be a `seq<Vec3> | seq<Mesh | seq<Vec3>>`
      let sequence = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();

      fn render_path(
        ctx: &EvalCtx,
        iter: impl Iterator<Item = Result<Value, ErrorStack>>,
      ) -> Result<(), ErrorStack> {
        let path = iter
          .map(|res| -> Result<Vec3, ErrorStack> {
            match res {
              Ok(Value::Vec3(v)) => Ok(v),
              Ok(Value::Vec2(v)) => Ok(Vec3::new(v.x, 0., v.y)),
              Ok(other) => Err(ErrorStack::new(format!(
                "Inner sequence yielded a value of {other:?}; expected a sequence of `Vec3` or \
                 `Vec2`",
              ))),
              Err(err) => Err(err.wrap("Error evaluating inner sequence in render")),
            }
          })
          .collect::<Result<Vec<_>, _>>()?;
        if path.is_empty() {
          return Ok(());
        }

        ctx.rendered_paths.push(crate::RenderedPath {
          points: path,
          source_module: ctx.current_module.borrow().clone(),
          path_id: ctx.next_render_id(),
        });
        Ok(())
      }

      let render_single = |res: Result<Value, ErrorStack>| -> Result<(), ErrorStack> {
        match res {
          Ok(Value::Mesh(mesh)) => {
            push_mesh(mesh)?;
          }
          Ok(Value::Light(light)) => {
            push_light(*light);
          }
          Ok(Value::Sequence(inner_seq)) => {
            let iter = inner_seq.consume(ctx);
            render_path(ctx, iter)?;
          }
          Ok(Value::Path(path)) => push_rendered_path(ctx, &path, RENDER_LAZY_SAMPLES)?,
          Ok(other) => {
            return Err(ErrorStack::new(format!(
              "Invalid type yielded from sequence passed to `render`; expected seq<Mesh | Light | \
               Path> or seq<seq<Vec3>> representing a path, found: {other:?}",
            )))
          }
          Err(err) => {
            return Err(err.wrap("Error evaluating inner sequence in `render`"));
          }
        }
        Ok(())
      };

      let mut iter = sequence.consume(ctx).peekable();
      match iter.peek() {
        // rendering a sequence of meshes, lights, and/or paths
        Some(Ok(Value::Mesh(_) | Value::Light(_) | Value::Sequence(_) | Value::Path(_)))
        | Some(Err(_)) => (),
        // rendering a single top-level path (Vec3 or Vec2 projected to the XZ plane)
        Some(Ok(Value::Vec3(_) | Value::Vec2(_))) => {
          render_path(ctx, iter)?;
          return Ok(Value::Nil);
        }
        Some(Ok(other)) => {
          return Err(ErrorStack::new(format!(
            "Invalid type yielded from sequence passed to `render`; expected sequence of meshes \
             and/or paths (`seq<Mesh | seq<Vec3 | Vec2>>`), found: {other:?}",
          )));
        }
        None => {
          return Err(ErrorStack::new("Empty sequence passed to render function"));
        }
      }

      for res in iter {
        render_single(res)?;
      }
      Ok(Value::Nil)
    }
    3 => {
      let path = arg_refs[0].resolve(args, kwargs).as_path().unwrap();
      push_rendered_path(ctx, path, RENDER_LAZY_SAMPLES)?;
      Ok(Value::Nil)
    }
    _ => unimplemented!(),
  }
}

fn print_impl(
  ctx: &EvalCtx,
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let formatted_pos_ags = args
    .iter()
    .map(|v| format!("{v:?}"))
    .collect::<Vec<_>>()
    .join(", ");
  let formatted_kwargs = kwargs
    .iter()
    .map(|(k, v)| ctx.with_resolved_sym(*k, |k| format!("{k}={v:?}")))
    .collect::<Vec<_>>()
    .join(", ");

  let msg = match (formatted_pos_ags.is_empty(), formatted_kwargs.is_empty()) {
    (false, false) => format!("{formatted_pos_ags}, {formatted_kwargs}"),
    (false, true) => formatted_pos_ags,
    (true, false) => formatted_kwargs,
    (true, true) => String::new(),
  };
  ctx.push_print(msg);
  Ok(Value::Nil)
}

fn lerp_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let t = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let a = arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      let b = arg_refs[2].resolve(args, kwargs).as_vec3().unwrap();
      Ok(Value::Vec3(a.lerp(b, t)))
    }
    1 => {
      let t = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let a = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let b = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Float(a + (b - a) * t))
    }
    2 => {
      let t = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let a = arg_refs[1].resolve(args, kwargs).as_vec2().unwrap();
      let b = arg_refs[2].resolve(args, kwargs).as_vec2().unwrap();
      Ok(Value::Vec2(a.lerp(b, t)))
    }
    3 => {
      let t = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let a = arg_refs[1].resolve(args, kwargs).as_vec4().unwrap();
      let b = arg_refs[2].resolve(args, kwargs).as_vec4().unwrap();
      Ok(Value::Vec4(Rc::new(a.lerp(b, t))))
    }
    4..=6 => texture::texture_lerp(
      arg_refs[0].resolve(args, kwargs),
      arg_refs[1].resolve(args, kwargs),
      arg_refs[2].resolve(args, kwargs),
    ),
    8..=10 => Ok(zip_comps(
      [0, 1, 2].map(|i| arg_refs[i].resolve(args, kwargs)),
      |[t, a, b]| lerp_axpy(a, b, t),
    )),
    _ => unimplemented!(),
  }
}

fn smoothstep_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let edge0 = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let edge1 = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let x = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      let t = ((x - edge0) / (edge1 - edge0)).clamp(0., 1.);
      Ok(Value::Float(t * t * (3. - 2. * t)))
    }
    1 => {
      let edge0 = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let edge1 = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let t = arg_refs[2].resolve(args, kwargs).as_texture().unwrap();
      texture::texture_map_unary(t, |x| {
        let t = ((x - edge0) / (edge1 - edge0)).clamp(0., 1.);
        t * t * (3. - 2. * t)
      })
    }
    2..=4 => Ok(zip_comps(
      [0, 1, 2].map(|i| arg_refs[i].resolve(args, kwargs)),
      |[e0, e1, x]| {
        let t = ((x - e0) / (e1 - e0)).clamp(0., 1.);
        t * t * (3. - 2. * t)
      },
    )),
    _ => unimplemented!(),
  }
}

fn linearstep_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let edge0 = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let edge1 = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let x = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      let t = ((x - edge0) / (edge1 - edge0)).clamp(0., 1.);
      Ok(Value::Float(t))
    }
    _ => unimplemented!(),
  }
}

fn deg2rad_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let value = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Float(value.to_radians()))
    }
    _ => unimplemented!(),
  }
}

fn rad2deg_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let value = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Float(value.to_degrees()))
    }
    _ => unimplemented!(),
  }
}

fn atan2_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let y = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let x = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Float(dmath::atan2(y, x)))
    }
    1 => {
      let v = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      Ok(Value::Float(dmath::atan2(v.y, v.x)))
    }
    2 => texture::texture_zip(
      arg_refs[0].resolve(args, kwargs).as_texture().unwrap(),
      arg_refs[1].resolve(args, kwargs).as_texture().unwrap(),
      "atan2",
      |y, x| dmath::atan2(y, x),
    ),
    3 => {
      let y = arg_refs[0].resolve(args, kwargs).as_texture().unwrap();
      let x = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      texture::texture_map_unary(y, move |v| dmath::atan2(v, x))
    }
    4 => {
      let y = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let x = arg_refs[1].resolve(args, kwargs).as_texture().unwrap();
      texture::texture_map_unary(x, move |v| dmath::atan2(y, v))
    }
    _ => unimplemented!(),
  }
}

fn box_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  {
    let (width, height, depth) = match def_ix {
      0 => {
        let w = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
        let h = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
        let d = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
        (w, h, d)
      }
      1 => {
        let val = arg_refs[0].resolve(args, kwargs);
        match val {
          Value::Vec3(v3) => (v3.x, v3.y, v3.z),
          Value::Float(size) => (*size, *size, *size),
          Value::Int(size) => {
            let size = *size as f32;
            (size, size, size)
          }
          _ => {
            return Err(ErrorStack::new(format!(
              "Invalid argument for box size: expected Vec3, Int, or Float; found: {val:?}",
            )))
          }
        }
      }
      _ => unimplemented!(),
    };
    let uvs = arg_refs[if def_ix == 0 { 3 } else { 1 }].resolve(args, kwargs);
    Ok(with_uvs(
      LinkedMesh::new_box(width, height, depth),
      uvs,
      primitive_uvs::facet_uvs,
    ))
  }
}

fn icosphere_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let radius = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let resolution = arg_refs[1].resolve(args, kwargs).as_int().unwrap();
      if resolution < 0 {
        return Err(ErrorStack::new("Resolution must be a non-negative integer"));
      }

      Ok(with_uvs(
        LinkedMesh::new_icosphere(radius, resolution as u32),
        arg_refs[2].resolve(args, kwargs),
        |m| primitive_uvs::sphere_uvs(m, radius),
      ))
    }
    _ => unimplemented!(),
  }
}

fn platonic_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  build: fn(f32) -> LinkedMesh<()>,
) -> Result<Value, ErrorStack> {
  let radius = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
  Ok(with_uvs(
    build(radius),
    arg_refs[1].resolve(args, kwargs),
    primitive_uvs::facet_uvs,
  ))
}

fn with_uvs(
  mesh: LinkedMesh<()>,
  uvs: &Value,
  f: impl FnOnce(&LinkedMesh<()>) -> LinkedMesh<()>,
) -> Value {
  let mesh = if uvs.as_bool().unwrap() {
    f(&mesh)
  } else {
    mesh
  };
  Value::Mesh(Rc::new(MeshHandle::new(Rc::new(mesh))))
}

fn bipyramid_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let n = arg_refs[0].resolve(args, kwargs).as_int().unwrap();
  if n < 3 {
    return Err(ErrorStack::new("`bipyramid`: `n` must be >= 3"));
  }
  let radius = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
  let height = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
  Ok(with_uvs(
    LinkedMesh::new_bipyramid(n as usize, radius, height),
    arg_refs[3].resolve(args, kwargs),
    primitive_uvs::facet_uvs,
  ))
}

fn cylinder_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let radius = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let height = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let radial_segments = arg_refs[2].resolve(args, kwargs).as_int().unwrap();
      let height_segments = arg_refs[3].resolve(args, kwargs).as_int().unwrap();

      if radial_segments < 3 {
        return Err(ErrorStack::new("`radial_segments` must be >= 3"));
      } else if height_segments < 1 {
        return Err(ErrorStack::new("`height_segments` must be >= 1"));
      }

      Ok(with_uvs(
        LinkedMesh::new_cylinder(
          radius,
          height,
          radial_segments as usize,
          height_segments as usize,
        ),
        arg_refs[4].resolve(args, kwargs),
        |m| primitive_uvs::revolved_uvs(m, radius, true, |p| p.y),
      ))
    }
    _ => unimplemented!(),
  }
}

fn capsule_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let radius = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let height = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let cap_segments = arg_refs[2].resolve(args, kwargs).as_int().unwrap();
      let radial_segments = arg_refs[3].resolve(args, kwargs).as_int().unwrap();
      let height_segments = arg_refs[4].resolve(args, kwargs).as_int().unwrap();

      if cap_segments < 1 {
        return Err(ErrorStack::new("`cap_segments` must be >= 1"));
      } else if radial_segments < 3 {
        return Err(ErrorStack::new("`radial_segments` must be >= 3"));
      } else if height_segments < 1 {
        return Err(ErrorStack::new("`height_segments` must be >= 1"));
      }

      Ok(with_uvs(
        LinkedMesh::new_capsule(
          radius,
          height,
          cap_segments as usize,
          radial_segments as usize,
          height_segments as usize,
        ),
        arg_refs[5].resolve(args, kwargs),
        |m| primitive_uvs::capsule_uvs(m, radius, height / 2.),
      ))
    }
    _ => unimplemented!(),
  }
}

fn cone_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let radius = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let height = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let radial_segments = arg_refs[2].resolve(args, kwargs).as_int().unwrap();
      let height_segments = arg_refs[3].resolve(args, kwargs).as_int().unwrap();

      if radial_segments < 3 {
        return Err(ErrorStack::new("`radial_segments` must be >= 3"));
      } else if height_segments < 1 {
        return Err(ErrorStack::new("`height_segments` must be >= 1"));
      }

      Ok(with_uvs(
        LinkedMesh::new_cone(
          radius,
          height,
          radial_segments as usize,
          height_segments as usize,
        ),
        arg_refs[4].resolve(args, kwargs),
        |m| primitive_uvs::cone_uvs(m, radius, height),
      ))
    }
    _ => unimplemented!(),
  }
}

fn grid_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let size = match arg_refs[0].resolve(args, kwargs) {
        _ if let Some(v) = arg_refs[0].resolve(args, kwargs).as_vec2() => *v,
        _ if let Some(f) = arg_refs[0].resolve(args, kwargs).as_float() => Vec2::new(f, f),
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid type for grid size: expected Vec2 or Float, found {other:?}",
          )))
        }
      };
      let divisions = match arg_refs[1].resolve(args, kwargs) {
        _ if let Some(v) = arg_refs[1].resolve(args, kwargs).as_vec2() => {
          if v.x < 1. || v.y < 1. {
            return Err(ErrorStack::new("Grid divisions must be >= 1"));
          }
          (v.x as usize, v.y as usize)
        }
        _ if let Some(i) = arg_refs[1].resolve(args, kwargs).as_int() => {
          if i < 1 {
            return Err(ErrorStack::new("Grid divisions must be >= 1"));
          }
          (i as usize, i as usize)
        }
        other => {
          return Err(ErrorStack::new(format!(
            "Invalid type for grid divisions: expected Vec2 or Int, found {other:?}",
          )))
        }
      };
      let flipped = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();

      let mesh = LinkedMesh::new_grid(size.x, size.y, divisions.0, divisions.1, flipped);
      Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(
        primitive_uvs::facet_uvs(&mesh),
      )))))
    }
    _ => unimplemented!(),
  }
}

fn utah_teapot_impl(def_ix: usize) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(
      baked_model_mesh("utah_teapot")?,
    ))))),
    _ => unimplemented!(),
  }
}

fn stanford_bunny_impl(def_ix: usize) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(
      baked_model_mesh("stanford_bunny")?,
    ))))),
    _ => unimplemented!(),
  }
}

fn rot_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  if def_ix == ROT_PATH_DEF_IX {
    return path_rot_impl(arg_refs, args, kwargs);
  }
  if def_ix == ROT_VEC2_DEF_IX {
    return Ok(rot_vec2(arg_refs, args, kwargs));
  }
  if def_ix == ROT_TEX_DEF_IX {
    let angle = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
    let r = uv_rotation_mat4(angle);
    let obj = arg_refs[1].resolve(args, kwargs);
    return Ok(map_obj_transform(obj, |m| m * r));
  }
  let (angles, obj) = resolve_vec3_and_subject(def_ix, arg_refs, args, kwargs);

  // Right-multiply: M * R (rotate in local space)
  let r = UnitQuaternion::from_euler_angles(angles.x, angles.y, angles.z).to_homogeneous();
  Ok(map_obj_transform(obj, |m| m * r))
}

fn rot_global_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  if def_ix == ROT_VEC2_DEF_IX {
    return Ok(rot_vec2(arg_refs, args, kwargs));
  }
  if def_ix == ROT_TEX_DEF_IX {
    let angle = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
    let r = uv_rotation_mat4(angle);
    let obj = arg_refs[1].resolve(args, kwargs);
    return Ok(map_obj_transform(obj, |m| r * m));
  }
  let (angles, obj) = resolve_vec3_and_subject(def_ix, arg_refs, args, kwargs);

  // Left-multiply: R * M (rotate in world space, around world origin)
  let r = UnitQuaternion::from_euler_angles(angles.x, angles.y, angles.z).to_homogeneous();
  Ok(map_obj_transform(obj, |m| r * m))
}

/// Rotates a mesh around its current position (the translation component of its
/// transform). This preserves the object's world-space position while changing
/// its orientation.
fn rot_around_center_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (angles, obj) = resolve_vec3_and_subject(def_ix, arg_refs, args, kwargs);
  let rotation = UnitQuaternion::from_euler_angles(angles.x, angles.y, angles.z);

  Ok(map_obj_transform(obj, |transform| {
    let pos = transform.column(3).xyz();
    let back = Matrix4::new_translation(&pos);
    let to_origin = Matrix4::new_translation(&-pos);
    back * rotation.to_homogeneous() * to_origin * transform
  }))
}

/// Right-handed orientation whose local -Z (forward) points along `dir`, with local +Y aligned
/// as closely as possible to `up`.  Columns are the local X/Y/Z axes in world space.  Matches the
/// camera/light forward convention (`-Z` emission).  Falls back to an alternate up if `up` is
/// parallel to `dir`.
fn look_at_rotation(dir: Vec3, up: Vec3) -> Matrix3<f32> {
  let f = dir.normalize();
  let mut up = up.normalize();
  if f.cross(&up).norm() < 1e-6 {
    up = if f.x.abs() < 0.9 {
      Vec3::x()
    } else {
      Vec3::y()
    };
  }
  let s = f.cross(&up).normalize();
  let u = s.cross(&f);
  Matrix3::from_columns(&[s, u, -f])
}

/// Replace the rotational part of `transform` with `rot`, preserving translation and per-axis
/// scale.
fn replace_orientation(transform: &Matrix4<f32>, rot: &Matrix3<f32>) -> Matrix4<f32> {
  let basis = transform.fixed_view::<3, 3>(0, 0);
  let rs = Matrix3::from_columns(&[
    rot.column(0) * basis.column(0).norm(),
    rot.column(1) * basis.column(1).norm(),
    rot.column(2) * basis.column(2).norm(),
  ]);
  let mut out = *transform;
  out.fixed_view_mut::<3, 3>(0, 0).copy_from(&rs);
  out
}

fn look_at_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let pos = *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let target = *arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      let up = *arg_refs[2].resolve(args, kwargs).as_vec3().unwrap();

      let r = look_at_rotation(target - pos, up);
      let (x, y, z) = Rotation3::from_matrix_unchecked(r).euler_angles();
      Ok(Value::Vec3(Vec3::new(x, y, z)))
    }
    // 1: mesh, 2: light, 3: mat4 — orient so local -Z faces the target, replacing rotation while
    // preserving translation and per-axis scale.
    1 | 2 | 3 => {
      let obj = arg_refs[0].resolve(args, kwargs);
      let target = *arg_refs[1].resolve(args, kwargs).as_vec3().unwrap();
      let up = *arg_refs[2].resolve(args, kwargs).as_vec3().unwrap();

      Ok(map_obj_transform(obj, |transform| {
        let pos = transform.column(3).xyz();
        replace_orientation(transform, &look_at_rotation(target - pos, up))
      }))
    }
    _ => unimplemented!(),
  }
}

fn min_rotation(from: Vec3, to: Vec3) -> Matrix3<f32> {
  Rotation3::rotation_between(&from, &to)
    .map(|r| *r.matrix())
    .unwrap_or_else(Matrix3::identity)
}

/// Rotation mapping the orthonormal frame built from (`from`, `up_from`) onto the one built from
/// (`to`, `up_to`): `from`→`to` exactly, and `up_from`'s component perpendicular to `from` onto
/// `up_to`'s perpendicular component.  Falls back to the minimal `from`→`to` rotation if either
/// secondary axis is degenerate (zero, or parallel to its primary).
fn orient_two(from: Vec3, to: Vec3, up_from: Vec3, up_to: Vec3) -> Matrix3<f32> {
  let frame = |primary: Vec3, secondary: Vec3| -> Option<Matrix3<f32>> {
    let x = primary.try_normalize(1e-6)?;
    let y = (secondary - x * secondary.dot(&x)).try_normalize(1e-6)?;
    Some(Matrix3::from_columns(&[x, y, x.cross(&y)]))
  };
  match (frame(from, up_from), frame(to, up_to)) {
    (Some(a), Some(b)) => b * a.transpose(),
    _ => min_rotation(from, to),
  }
}

/// Rotates so the local-space axis `from` points along world-space direction `to` (both
/// auto-normalized), set as an absolute orientation that replaces the object's current rotation
/// while preserving position and scale.  An optional `up_from`/`up_to` pair adds roll control.
fn align_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let to = *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
  let obj = arg_refs[1].resolve(args, kwargs);
  let from = *arg_refs[2].resolve(args, kwargs).as_vec3().unwrap();
  let up_from = arg_refs[3].resolve(args, kwargs);
  let up_to = arg_refs[4].resolve(args, kwargs);

  let rot = match (up_from, up_to) {
    (Value::Nil, Value::Nil) => min_rotation(from, to),
    (Value::Vec3(up_from), Value::Vec3(up_to)) => orient_two(from, to, *up_from, *up_to),
    _ => {
      return Err(ErrorStack::new(
        "`align`: `up_from` and `up_to` must be provided together",
      ))
    }
  };

  Ok(map_obj_transform(obj, |transform| {
    replace_orientation(transform, &rot)
  }))
}

fn origin_to_geometry_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let shell = MeshShell::of(arg_refs[0].resolve(args, kwargs).as_mesh().unwrap());
      let mut new_mesh = take_mesh_data(&arg_refs[0], args, kwargs);
      new_mesh.origin_to_geometry();
      Ok(shell.wrap(new_mesh))
    }
    1 => {
      let path = expect_path(arg_refs[0].resolve(args, kwargs), "origin_to_geometry")?;
      Ok(Value::Path(Rc::new(path.origin_to_geometry(ctx)?)))
    }
    _ => unimplemented!(),
  }
}

fn apply_transforms_impl(
  _ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let val = arg_refs[0].resolve(args, kwargs);
      let mesh = val.as_mesh().unwrap();
      // No-op if the transform is already identity
      if mesh.transform == Matrix4::identity() {
        return Ok(val.clone());
      }
      let mut shell = MeshShell::of(mesh);
      let mut new_mesh = take_mesh_data(&arg_refs[0], args, kwargs);
      new_mesh.bake_transform(shell.transform);
      shell.transform = Matrix4::identity();
      Ok(shell.wrap(new_mesh))
    }
    1 => {
      let path_val = arg_refs[0].resolve(args, kwargs);
      let path = expect_path(path_val, "apply_transforms")?;
      if let Some(lazy) = path.first_lazy_name() {
        return Err(ErrorStack::new(format!(
          "apply_transforms: cannot bake transforms into a lazy path (contains `{lazy}`); use \
           `discretize_path` first"
        )));
      }
      Ok(path_val.clone())
    }
    2 => {
      let sequence = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
      Ok(Value::Sequence(Rc::new(ApplyTransformsSeq {
        inner: sequence,
      })))
    }
    _ => unimplemented!(),
  }
}

pub(crate) fn apply_path_transform(path: &Path, m: nalgebra::Matrix3<f32>) -> Value {
  Value::Path(Rc::new(path.transformed(&m)))
}

fn path_trans_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (offset, path_arg) = match def_ix {
    0 => {
      let offset = *arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      (offset, &arg_refs[1])
    }
    1 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let y = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      (Vec2::new(x, y), &arg_refs[2])
    }
    _ => unimplemented!(),
  };

  let path = path_arg.resolve(args, kwargs).as_path().unwrap();
  let t = nalgebra::Matrix3::new(1.0, 0.0, offset.x, 0.0, 1.0, offset.y, 0.0, 0.0, 1.0);
  Ok(apply_path_transform(path, t))
}

fn path_rot_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let angle = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
  let path = arg_refs[1].resolve(args, kwargs).as_path().unwrap();
  let cos = angle.cos();
  let sin = angle.sin();
  let r = nalgebra::Matrix3::new(cos, -sin, 0.0, sin, cos, 0.0, 0.0, 0.0, 1.0);
  Ok(apply_path_transform(path, r))
}

fn path_scale_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (sx, sy, path_arg) = match def_ix {
    0 => {
      let scale_val = arg_refs[0].resolve(args, kwargs);
      let (sx, sy) = if let Some(v) = scale_val.as_vec2() {
        (v.x, v.y)
      } else if let Some(f) = scale_val.as_float() {
        (f, f)
      } else {
        return Err(ErrorStack::new(format!(
          "path_scale: expected Vec2 or number for scale, found: {scale_val:?}"
        )));
      };
      (sx, sy, &arg_refs[1])
    }
    1 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let y = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      (x, y, &arg_refs[2])
    }
    _ => unimplemented!(),
  };

  let path = path_arg.resolve(args, kwargs).as_path().unwrap();
  let s = nalgebra::Matrix3::new(sx, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 1.0);
  Ok(apply_path_transform(path, s))
}

/// Reflection across the line `n·p = c`, where `n` is a unit normal.
fn reflect_matrix(n: Vec2, c: f32) -> nalgebra::Matrix3<f32> {
  let (nx, ny) = (n.x, n.y);
  nalgebra::Matrix3::new(
    1.0 - 2.0 * nx * nx,
    -2.0 * nx * ny,
    2.0 * c * nx,
    -2.0 * nx * ny,
    1.0 - 2.0 * ny * ny,
    2.0 * c * ny,
    0.0,
    0.0,
    1.0,
  )
}

fn path_reflect_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (axis, offset, path_arg) = match def_ix {
    0 | 2 => (
      *arg_refs[0].resolve(args, kwargs).as_vec2().unwrap(),
      0.0,
      &arg_refs[1],
    ),
    1 | 3 => (
      *arg_refs[0].resolve(args, kwargs).as_vec2().unwrap(),
      arg_refs[1].resolve(args, kwargs).as_float().unwrap(),
      &arg_refs[2],
    ),
    _ => unimplemented!(),
  };

  let len = axis.magnitude();
  if len < 1e-9 {
    return Err(ErrorStack::new(
      "path_reflect: `axis` direction must be non-zero",
    ));
  }
  let d = axis / len;
  let n = Vec2::new(-d.y, d.x);

  let m = reflect_matrix(n, offset);
  match path_arg.resolve(args, kwargs) {
    Value::Sdf2d(f) => Ok(Value::Sdf2d(Rc::new(f.transformed(&m, "reflect")?))),
    v => Ok(apply_path_transform(v.as_path().unwrap(), m)),
  }
}

fn path_reflect_axis_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  n: Vec2,
  name: &str,
) -> Result<Value, ErrorStack> {
  let (offset, path_arg) = match def_ix {
    0 => (0.0, &arg_refs[0]),
    1 => (
      arg_refs[0].resolve(args, kwargs).as_float().unwrap(),
      &arg_refs[1],
    ),
    _ => unimplemented!(),
  };

  let _ = name;
  let path = path_arg.resolve(args, kwargs).as_path().unwrap();
  Ok(apply_path_transform(path, reflect_matrix(n, offset)))
}

const RENDER_LAZY_SAMPLES: usize = 1000;

/// One rendered polyline per subpath, sampled at the ambient curve tolerance; closed subpaths
/// get their start point appended.
fn push_rendered_path(ctx: &EvalCtx, path: &Path, lazy_samples: usize) -> Result<(), ErrorStack> {
  let angle = ctx.resolve_curve_angle_degrees(&Value::Nil).to_radians();
  for (points, is_closed) in path.sample_subpaths(angle, lazy_samples, ctx)? {
    if points.is_empty() {
      continue;
    }
    let mut path3d: Vec<Vec3> = points.iter().map(|p| Vec3::new(p.x, 0., p.y)).collect();
    if is_closed {
      path3d.push(path3d[0]);
    }
    ctx.rendered_paths.push(crate::RenderedPath {
      points: path3d,
      source_module: ctx.current_module.borrow().clone(),
      path_id: ctx.next_render_id(),
    });
  }
  Ok(())
}

fn path_items(ctx: &EvalCtx, val: &Value, out: &mut Vec<Rc<Path>>) -> Result<(), ErrorStack> {
  match val {
    Value::Path(p) => out.push(Rc::clone(p)),
    Value::Nil => {}
    Value::Sequence(seq) => {
      for item in seq.consume(ctx) {
        path_items(ctx, &item?, out)?;
      }
    }
    other => {
      return Err(ErrorStack::new(format!(
        "`path`: expected a sequence of paths, found {other:?}. Pen ops chain with `|` (e.g. \
         `path() | move(0, 0) | line(1, 1)`); wrap a `|t|: vec2` closure with `path(f)`"
      )))
    }
  }
  Ok(())
}

fn path_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let path = match def_ix {
    0 => {
      let mut items = Vec::new();
      path_items(ctx, arg_refs[0].resolve(args, kwargs), &mut items)?;
      let fill_rule = match arg_refs[1].resolve(args, kwargs) {
        Value::Nil => None,
        val => Some(trace_path::FillRule::parse(val, "path")?),
      };
      Path::group_items(items, fill_rule, ctx)?
    }
    1 => {
      let f = Rc::clone(arg_refs[0].resolve(args, kwargs).as_callable().unwrap());
      let closed = arg_refs[1].resolve(args, kwargs).as_bool();
      Path::lazy(Rc::new(ClosurePath { f, closed }))
    }
    _ => unimplemented!(),
  };
  Ok(Value::Path(Rc::new(path)))
}

fn num_arg(arg_refs: &[ArgRef], args: &[Value], kwargs: &FxHashMap<Sym, Value>, ix: usize) -> f32 {
  arg_refs[ix].resolve(args, kwargs).as_float().unwrap()
}

fn vec2_arg(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  ix: usize,
) -> Vec2 {
  *arg_refs[ix].resolve(args, kwargs).as_vec2().unwrap()
}

fn xy_arg(arg_refs: &[ArgRef], args: &[Value], kwargs: &FxHashMap<Sym, Value>, ix: usize) -> Vec2 {
  Vec2::new(
    num_arg(arg_refs, args, kwargs, ix),
    num_arg(arg_refs, args, kwargs, ix + 1),
  )
}

fn pen(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  path_ix: usize,
  op: &str,
  cmd: DrawCommand,
) -> Result<Value, ErrorStack> {
  let path = arg_refs[path_ix].resolve(args, kwargs).as_path().unwrap();
  Ok(Value::Path(Rc::new(path.pen(cmd, op)?)))
}

fn move_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (to, path_ix) = match def_ix {
    0 => (xy_arg(arg_refs, args, kwargs, 0), 2),
    _ => (vec2_arg(arg_refs, args, kwargs, 0), 1),
  };
  pen(
    arg_refs,
    args,
    kwargs,
    path_ix,
    "move",
    DrawCommand::MoveTo(to),
  )
}

fn line_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (to, path_ix) = match def_ix {
    0 => (xy_arg(arg_refs, args, kwargs, 0), 2),
    _ => (vec2_arg(arg_refs, args, kwargs, 0), 1),
  };
  pen(
    arg_refs,
    args,
    kwargs,
    path_ix,
    "line",
    DrawCommand::LineTo(to),
  )
}

fn quadratic_bezier_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (ctrl, to, path_ix) = match def_ix {
    0 => (
      vec2_arg(arg_refs, args, kwargs, 0),
      vec2_arg(arg_refs, args, kwargs, 1),
      2,
    ),
    _ => (
      xy_arg(arg_refs, args, kwargs, 0),
      xy_arg(arg_refs, args, kwargs, 2),
      4,
    ),
  };
  let cmd = DrawCommand::QuadraticBezier { ctrl, to };
  pen(arg_refs, args, kwargs, path_ix, "quadratic_bezier", cmd)
}

fn smooth_quadratic_bezier_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (to, path_ix) = match def_ix {
    0 => (vec2_arg(arg_refs, args, kwargs, 0), 1),
    _ => (xy_arg(arg_refs, args, kwargs, 0), 2),
  };
  let cmd = DrawCommand::SmoothQuadraticBezier { to };
  pen(
    arg_refs,
    args,
    kwargs,
    path_ix,
    "smooth_quadratic_bezier",
    cmd,
  )
}

fn cubic_bezier_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (ctrl1, ctrl2, to, path_ix) = match def_ix {
    0 => (
      vec2_arg(arg_refs, args, kwargs, 0),
      vec2_arg(arg_refs, args, kwargs, 1),
      vec2_arg(arg_refs, args, kwargs, 2),
      3,
    ),
    _ => (
      xy_arg(arg_refs, args, kwargs, 0),
      xy_arg(arg_refs, args, kwargs, 2),
      xy_arg(arg_refs, args, kwargs, 4),
      6,
    ),
  };
  let cmd = DrawCommand::CubicBezier { ctrl1, ctrl2, to };
  pen(arg_refs, args, kwargs, path_ix, "cubic_bezier", cmd)
}

fn smooth_cubic_bezier_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (ctrl2, to, path_ix) = match def_ix {
    0 => (
      vec2_arg(arg_refs, args, kwargs, 0),
      vec2_arg(arg_refs, args, kwargs, 1),
      2,
    ),
    _ => (
      xy_arg(arg_refs, args, kwargs, 0),
      xy_arg(arg_refs, args, kwargs, 2),
      4,
    ),
  };
  let cmd = DrawCommand::SmoothCubicBezier { ctrl2, to };
  pen(arg_refs, args, kwargs, path_ix, "smooth_cubic_bezier", cmd)
}

fn arc_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let rx = num_arg(arg_refs, args, kwargs, 0);
  let ry = num_arg(arg_refs, args, kwargs, 1);
  let x_axis_rotation = num_arg(arg_refs, args, kwargs, 2);
  let flag = |ix: usize| arg_refs[ix].resolve(args, kwargs).as_bool().unwrap();
  let (large_arc, sweep, to, path_ix) = match def_ix {
    0 => (flag(3), flag(4), vec2_arg(arg_refs, args, kwargs, 5), 6),
    1 => (flag(3), flag(4), xy_arg(arg_refs, args, kwargs, 5), 7),
    2 => (false, true, vec2_arg(arg_refs, args, kwargs, 3), 4),
    _ => (false, true, xy_arg(arg_refs, args, kwargs, 3), 5),
  };
  let cmd = DrawCommand::Arc {
    rx,
    ry,
    x_axis_rotation,
    large_arc,
    sweep,
    to,
  };
  pen(arg_refs, args, kwargs, path_ix, "arc", cmd)
}

fn circle_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (center, radius) = match def_ix {
    0 => (
      vec2_arg(arg_refs, args, kwargs, 0),
      num_arg(arg_refs, args, kwargs, 1),
    ),
    _ => (
      xy_arg(arg_refs, args, kwargs, 0),
      num_arg(arg_refs, args, kwargs, 2),
    ),
  };
  Ok(Value::Path(Rc::new(Path::leaf(circle_subpath(
    center, radius, false,
  )))))
}

fn rect_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let (center, size) = match def_ix {
    0 => {
      let size_val = arg_refs[1].resolve(args, kwargs);
      let size = match size_val.as_vec2() {
        Some(v) => *v,
        None => {
          let s = size_val.as_float().unwrap();
          Vec2::new(s, s)
        }
      };
      (vec2_arg(arg_refs, args, kwargs, 0), size)
    }
    _ => (
      xy_arg(arg_refs, args, kwargs, 0),
      xy_arg(arg_refs, args, kwargs, 2),
    ),
  };
  Ok(Value::Path(Rc::new(Path::leaf(rect_subpath(
    center, size.x, size.y, false,
  )))))
}

fn consume_vec2_points(ctx: &EvalCtx, val: &Value, fn_name: &str) -> Result<Vec<Vec2>, ErrorStack> {
  val
    .as_sequence()
    .unwrap()
    .consume(ctx)
    .map(|res| match res? {
      Value::Vec2(v) => Ok(v),
      other => Err(ErrorStack::new(format!(
        "`{fn_name}`: expected a sequence of vec2, found: {other:?}"
      ))),
    })
    .collect()
}

fn polygon_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let points = consume_vec2_points(ctx, arg_refs[0].resolve(args, kwargs), "polygon")?;
  Ok(Value::Path(Rc::new(Path::leaf(polygon_subpath(&points)?))))
}

fn polyline_impl(
  ctx: &EvalCtx,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let points = consume_vec2_points(ctx, arg_refs[0].resolve(args, kwargs), "polyline")?;
  Ok(Value::Path(Rc::new(Path::leaf(polyline_subpath(&points)?))))
}

fn fill_rule_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let rule = trace_path::FillRule::parse(arg_refs[0].resolve(args, kwargs), "fill_rule")?;
  let path = arg_refs[1].resolve(args, kwargs).as_path().unwrap();
  Ok(Value::Path(Rc::new(path.with_fill_rule(Some(rule)))))
}

fn path_segments_impl(
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let path = expect_path(arg_refs[0].resolve(args, kwargs), "path_segments")?;
  Ok(Value::Sequence(Rc::new(PathSegmentsSeq::new(
    path,
    "path_segments",
  )?)))
}

/// Half-window used by `path_frame`'s central finite difference. Large enough that endpoint
/// cusps don't dominate, small enough that tight curvature is still tracked.
const FRAME_FINITE_DIFF_DT: f32 = 1e-3;

const FRAME_TANGENT_MIN_NORM: f32 = 1e-12;

/// Tolerance used by the polyline-based fallback for non-tracer samplers.
const INWARD_FLIP_FALLBACK_TOLERANCE_DEG: f32 = 5.0;

/// Whether the subpath containing `t` is a closed CW polygon (so the tangent's
/// left-perpendicular points outward and must be flipped inward). `None` for degenerate paths.
fn closed_subpath_inward_flip(
  path: &Path,
  t: f32,
  ctx: &EvalCtx,
) -> Result<Option<bool>, ErrorStack> {
  if path.is_concrete() {
    let Some(ix) = path.leaf_index_at(t) else {
      return Ok(None);
    };
    return Ok(Some(path.leaves()[ix].inward_flip()));
  }
  let polylines = path.sample_subpaths(INWARD_FLIP_FALLBACK_TOLERANCE_DEG.to_radians(), 64, ctx)?;
  Ok(inward_flip_from_polylines(&polylines, t))
}

fn inward_flip_from_polylines(polylines: &[(Vec<Vec2>, bool)], t: f32) -> Option<bool> {
  if polylines.is_empty() {
    return None;
  }
  let mut subpath_lengths = Vec::with_capacity(polylines.len());
  let mut total_length = 0.0f32;
  for (points, _) in polylines {
    let len: f32 = points.windows(2).map(|w| (w[1] - w[0]).norm()).sum();
    subpath_lengths.push(len);
    total_length += len;
  }
  if total_length <= 1e-5 {
    return None;
  }
  let target = t.clamp(0.0, 1.0) * total_length;
  let mut acc = 0.0f32;
  let mut hit_ix = polylines.len() - 1;
  for (ix, &len) in subpath_lengths.iter().enumerate() {
    if target <= acc + len {
      hit_ix = ix;
      break;
    }
    acc += len;
  }
  let (points, is_closed) = &polylines[hit_ix];
  if !*is_closed || points.len() < 3 {
    return Some(false);
  }
  let n = points.len();
  let mut signed_area = 0.0f32;
  for i in 0..n {
    let p = points[i];
    let q = points[(i + 1) % n];
    signed_area += p.x * q.y - q.x * p.y;
  }
  Some(signed_area < 0.0)
}

fn path_frame_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let t_in = arg_refs[0]
    .resolve(args, kwargs)
    .as_float()
    .unwrap()
    .clamp(0.0, 1.0);
  let path = expect_path(arg_refs[1].resolve(args, kwargs), "path_frame")?;
  let inward_normal = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();

  let (lo, hi) = path.diff_window(t_in, FRAME_FINITE_DIFF_DT);
  let sample = |t: f32| -> Result<Vec2, ErrorStack> {
    path
      .eval_at(t, ctx)
      .map_err(|e| e.wrap("path_frame: error sampling path"))
  };

  let pos = sample(t_in)?;
  let p_lo = sample(lo)?;
  let p_hi = sample(hi)?;
  let raw = p_hi - p_lo;
  let raw_norm = raw.norm();
  let tangent = if raw_norm > FRAME_TANGENT_MIN_NORM {
    raw / raw_norm
  } else {
    Vec2::new(1., 0.)
  };
  let mut normal = Vec2::new(-tangent.y, tangent.x);

  if inward_normal {
    if let Some(true) = closed_subpath_inward_flip(path, t_in, ctx)? {
      normal = -normal;
    }
  }

  let mut map: ValueMap = ValueMap::default();
  map.insert("pos".to_owned(), Value::Vec2(pos));
  map.insert(attrs::TANGENT.to_owned(), Value::Vec2(tangent));
  map.insert("normal".to_owned(), Value::Vec2(normal));
  Ok(Value::Map(Rc::new(map)))
}

#[derive(Clone, Copy)]
enum TrimUnit {
  T,
  Distance,
}

/// Resolves a trim bound against the total span. `None` -> path start (0) or end (`total`);
/// negative values count back from the end (`total + v`); clamped to `[0, total]`.
fn resolve_trim_bound(v: Option<f32>, total: f32, is_end: bool) -> f32 {
  match v {
    None => {
      if is_end {
        total
      } else {
        0.0
      }
    }
    Some(v) => {
      let p = if v < 0.0 { total + v } else { v };
      p.clamp(0.0, total)
    }
  }
}

fn trim_path_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let path = expect_path(arg_refs[0].resolve(args, kwargs), "trim_path")?;

  let start = arg_refs[1].resolve(args, kwargs).as_float();
  let end = arg_refs[2].resolve(args, kwargs).as_float();
  let unit = match arg_refs[3].resolve(args, kwargs) {
    Value::Nil => TrimUnit::T,
    v => {
      let s = v.as_str().ok_or_else(|| {
        ErrorStack::new(format!("trim_path: `unit` must be a string, found: {v:?}"))
      })?;
      match s.to_ascii_lowercase().as_str() {
        "t" | "normalized" | "norm" => TrimUnit::T,
        "distance" | "dist" | "length" | "len" | "arc_length" => TrimUnit::Distance,
        _ => {
          return Err(ErrorStack::new(format!(
            "trim_path: invalid `unit` \"{s}\"; expected \"t\" or \"distance\""
          )))
        }
      }
    }
  };

  let total = match unit {
    TrimUnit::T => 1.0,
    TrimUnit::Distance => path.length(ctx)?,
  };
  if total <= 1e-5 {
    return Err(ErrorStack::new("trim_path: path has zero length"));
  }
  let start_t = resolve_trim_bound(start, total, false) / total;
  let end_t = resolve_trim_bound(end, total, true) / total;
  if end_t - start_t <= 1e-6 {
    return Err(ErrorStack::new(format!(
      "trim_path: empty range after resolving bounds (start_t={start_t}, end_t={end_t}); `start` \
       must come before `end`"
    )));
  }

  Ok(Value::Path(Rc::new(path.trimmed(start_t, end_t))))
}

fn flip_normals_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mut shell = MeshShell::of(arg_refs[0].resolve(args, kwargs).as_mesh().unwrap());
      let mut new_mesh = take_mesh_data(&arg_refs[0], args, kwargs);
      new_mesh.flip_normals();
      shell.bvh = None;
      Ok(shell.wrap_same_surface(new_mesh))
    }
    _ => unimplemented!(),
  }
}

fn reflected_mesh(
  mesh_arg: &ArgRef,
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
  normal: Vec3,
  offset: f32,
) -> Value {
  let shell = MeshShell::of(mesh_arg.resolve(args, kwargs).as_mesh().unwrap());
  let mut new_mesh = take_mesh_data(mesh_arg, args, kwargs);
  new_mesh.reflect(normal, offset);
  shell.wrap(new_mesh)
}

fn reflect_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  if def_ix >= REFLECT_PATH_DEF_IX {
    return path_reflect_impl(def_ix - REFLECT_PATH_DEF_IX, arg_refs, args, kwargs);
  }
  let (normal, offset, mesh_arg) = match def_ix {
    0 => (
      *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap(),
      0.,
      &arg_refs[1],
    ),
    1 => (
      *arg_refs[0].resolve(args, kwargs).as_vec3().unwrap(),
      arg_refs[1].resolve(args, kwargs).as_float().unwrap(),
      &arg_refs[2],
    ),
    _ => unimplemented!(),
  };

  let len = normal.magnitude();
  if len < 1e-9 {
    return Err(ErrorStack::new("reflect: `normal` must be non-zero"));
  }
  Ok(reflected_mesh(mesh_arg, args, kwargs, normal / len, offset))
}

fn reflect_axis_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
  normal: Vec3,
) -> Result<Value, ErrorStack> {
  if def_ix >= REFLECT_AXIS_PATH_DEF_IX {
    // `reflect_x` mirrors a path across the x axis (normal +y), the opposite of the mesh
    // convention where it negates x.
    let line_normal = Vec2::new(normal.y, normal.x);
    return path_reflect_axis_impl(
      def_ix - REFLECT_AXIS_PATH_DEF_IX,
      arg_refs,
      args,
      kwargs,
      line_normal,
      "reflect",
    );
  }
  let (offset, mesh_arg) = match def_ix {
    0 => (0., &arg_refs[0]),
    1 => (
      arg_refs[0].resolve(args, kwargs).as_float().unwrap(),
      &arg_refs[1],
    ),
    _ => unimplemented!(),
  };
  Ok(reflected_mesh(mesh_arg, args, kwargs, normal, offset))
}

fn partition_faces_impl(
  ctx: &EvalCtx,
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let pred = arg_refs[0].resolve(args, kwargs);
  let cb = pred
    .as_callable()
    .ok_or_else(|| ErrorStack::new("partition_faces: `predicate` must be a callable"))?;
  let mesh = arg_refs[1].resolve(args, kwargs).as_mesh().unwrap();
  let transformed = arg_refs[2].resolve(args, kwargs).as_bool().unwrap();
  let transform = mesh.transform;
  let material = mesh.material.clone();

  let to_world = |v: Vec3| (transform * v.push(1.)).xyz();
  let submeshes = mesh.mesh.partition_faces(2, |[v0, v1, v2]| {
    let (v0, v1, v2) = if transformed {
      (to_world(v0), to_world(v1), to_world(v2))
    } else {
      (v0, v1, v2)
    };
    let out = ctx
      .invoke_callable(
        cb,
        &[Value::Vec3(v0), Value::Vec3(v1), Value::Vec3(v2)],
        EMPTY_KWARGS,
      )
      .map_err(|err| err.wrap("Error calling `predicate` in `partition_faces`"))?;
    let idx = match out {
      Value::Bool(true) => 1,
      Value::Bool(false) => 0,
      Value::Int(i) => i.clamp(0, 100_000) as usize,
      _ => {
        return Err(ErrorStack::new(format!(
          "`predicate` in `partition_faces` must return a bool or int, found: {out:?}"
        )))
      }
    };
    Ok(idx)
  })?;

  let inner = submeshes
    .into_iter()
    .map(|sub| {
      Value::Mesh(Rc::new(MeshHandle::new_with(
        Rc::new(sub),
        transform,
        material.clone(),
      )))
    })
    .collect::<Vec<_>>();
  Ok(Value::Sequence(Rc::new(EagerSeq::new(inner))))
}

fn is_manifold_impl(
  _def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let mesh = arg_refs[0].resolve(args, kwargs).as_mesh().unwrap();
  let two_manifold = arg_refs[1].resolve(args, kwargs).as_bool().unwrap_or(true);
  let result = mesh.mesh.check_is_manifold_dynamic(two_manifold).is_ok();
  Ok(Value::Bool(result))
}

fn vec2_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let y = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Vec2(Vec2::new(x, y)))
    }
    1 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Vec2(Vec2::new(x, x)))
    }
    2 => texture::texture_construct(
      "vec2",
      &[
        arg_refs[0].resolve(args, kwargs),
        arg_refs[1].resolve(args, kwargs),
      ],
    ),
    3 => texture::texture_splat(
      "vec2",
      arg_refs[0].resolve(args, kwargs).as_texture().unwrap(),
      2,
    ),
    _ => unimplemented!(),
  }
}

fn vec3_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let y = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let z = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Vec3(Vec3::new(x, y, z)))
    }
    1 => {
      let xy = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      let z = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Vec3(Vec3::new(xy.x, xy.y, z)))
    }
    2 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let yz = arg_refs[1].resolve(args, kwargs).as_vec2().unwrap();
      Ok(Value::Vec3(Vec3::new(x, yz.x, yz.y)))
    }
    3 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Vec3(Vec3::new(x, x, x)))
    }
    4 => texture::texture_construct(
      "vec3",
      &[
        arg_refs[0].resolve(args, kwargs),
        arg_refs[1].resolve(args, kwargs),
        arg_refs[2].resolve(args, kwargs),
      ],
    ),
    5 => texture::texture_splat(
      "vec3",
      arg_refs[0].resolve(args, kwargs).as_texture().unwrap(),
      3,
    ),
    _ => unimplemented!(),
  }
}

fn vec4_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  let v = match def_ix {
    0 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      let y = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      let z = arg_refs[2].resolve(args, kwargs).as_float().unwrap();
      let w = arg_refs[3].resolve(args, kwargs).as_float().unwrap();
      Vec4::new(x, y, z, w)
    }
    1 => {
      let xyz = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      let w = arg_refs[1].resolve(args, kwargs).as_float().unwrap();
      Vec4::new(xyz.x, xyz.y, xyz.z, w)
    }
    2 => {
      let xy = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      let zw = arg_refs[1].resolve(args, kwargs).as_vec2().unwrap();
      Vec4::new(xy.x, xy.y, zw.x, zw.y)
    }
    3 => {
      let x = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      Vec4::new(x, x, x, x)
    }
    4 => {
      return texture::texture_construct(
        "vec4",
        &[
          arg_refs[0].resolve(args, kwargs),
          arg_refs[1].resolve(args, kwargs),
          arg_refs[2].resolve(args, kwargs),
          arg_refs[3].resolve(args, kwargs),
        ],
      )
    }
    5 => {
      return texture::texture_splat(
        "vec4",
        arg_refs[0].resolve(args, kwargs).as_texture().unwrap(),
        4,
      )
    }
    6..=9 => {
      let c: arrayvec::ArrayVec<f32, 4> = (arg_refs.iter())
        .flat_map(|r| num_comps(r.resolve(args, kwargs)))
        .collect();
      Vec4::new(c[0], c[1], c[2], c[3])
    }
    _ => unimplemented!(),
  };
  Ok(Value::Vec4(Rc::new(v)))
}

fn join_meshes(
  iter: &mut impl Iterator<Item = Result<Value, ErrorStack>>,
) -> Result<Value, ErrorStack> {
  let Some(first) = iter.next() else {
    return Ok(Value::Mesh(Rc::new(MeshHandle::new(Rc::new(
      LinkedMesh::new(0, 0, None),
    )))));
  };
  let base = match first? {
    Value::Mesh(m) => m,
    other => {
      return Err(ErrorStack::new(format!(
        "Non-mesh value produced in sequence passed to join: {other:?}"
      )))
    }
  };

  let material = base.material.clone();
  let (mut combined, out_transform, out_transform_inv) =
    crate::mesh_ops::mesh_ops::mesh_append_base(base);

  for val in iter {
    let rhs = match val? {
      Value::Mesh(m) => m,
      other => {
        return Err(ErrorStack::new(format!(
          "Non-mesh value produced in sequence passed to join: {other:?}"
        )))
      }
    };

    combined.append(&rhs.mesh, &(out_transform_inv * rhs.transform));
  }

  Ok(Value::Mesh(Rc::new(MeshHandle::new_with(
    Rc::new(combined),
    out_transform,
    material,
  ))))
}

fn join_strings(
  iter: &mut impl Iterator<Item = Result<Value, ErrorStack>>,
  separator: &str,
) -> Result<Value, ErrorStack> {
  let mut out = String::new();
  let mut is_first = true;
  for res in iter.by_ref() {
    match res {
      Ok(Value::String(s)) => {
        if !is_first {
          out.push_str(separator);
        }
        out.push_str(&s);
        is_first = false;
      }
      Ok(other) => {
        return Err(ErrorStack::new(format!(
          "Non-string value produced in sequence passed to join: {other:?}"
        )))
      }
      Err(e) => return Err(e.wrap("Error in sequence passed to join")),
    }
  }
  Ok(Value::String(out))
}

fn join_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let mut iter = arg_refs[0]
        .resolve(args, kwargs)
        .as_sequence()
        .unwrap()
        .consume(ctx)
        .peekable();

      if !matches!(iter.peek(), Some(Ok(Value::Path(_)))) {
        return join_meshes(&mut iter);
      }
      let mut items = Vec::new();
      for val in iter {
        match val? {
          Value::Path(p) => items.push(p),
          other => {
            return Err(ErrorStack::new(format!(
              "Non-path value produced in sequence of paths passed to join: {other:?}"
            )))
          }
        }
      }
      Ok(Value::Path(Rc::new(Path::group_items(items, None, ctx)?)))
    }
    1 => {
      let separator = arg_refs[0].resolve(args, kwargs).as_str().unwrap();
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      let mut iter = sequence.consume(ctx).peekable();

      join_strings(&mut iter, separator)
    }
    _ => unimplemented!(),
  }
}

fn filter_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let fn_value = arg_refs[0].resolve(args, kwargs).as_callable().unwrap();
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();

      Ok(Value::Sequence(Rc::new(FilterSeq {
        cb: Rc::clone(fn_value),
        inner: sequence,
      })))
    }
    _ => unimplemented!(),
  }
}

fn scan_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let init = arg_refs[0].resolve(args, kwargs);
      let fn_value = arg_refs[1].resolve(args, kwargs).as_callable().unwrap();
      let sequence = arg_refs[2].resolve(args, kwargs).as_sequence().unwrap();
      Ok(Value::Sequence(Rc::new(ScanSeq {
        acc: init.clone(),
        cb: fn_value.clone(),
        inner: sequence,
      })))
    }
    _ => unimplemented!(),
  }
}

fn take_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let count = arg_refs[0].resolve(args, kwargs).as_int().unwrap();
      let count = if count < 0 { 0 } else { count as usize };
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      Ok(Value::Sequence(Rc::new(TakeSeq {
        count,
        inner: sequence,
      })))
    }
    _ => unimplemented!(),
  }
}

fn skip_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let count = arg_refs[0].resolve(args, kwargs).as_int().unwrap();
      let count = if count < 0 { 0 } else { count as usize };
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      Ok(Value::Sequence(Rc::new(SkipSeq {
        count,
        inner: sequence,
      })))
    }
    _ => unimplemented!(),
  }
}

fn take_while_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let fn_value = arg_refs[0].resolve(args, kwargs).as_callable().unwrap();
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      Ok(Value::Sequence(Rc::new(TakeWhileSeq {
        cb: fn_value.clone(),
        inner: sequence,
      })))
    }
    _ => unimplemented!(),
  }
}

fn skip_while_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let fn_value = arg_refs[0].resolve(args, kwargs).as_callable().unwrap();
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      Ok(Value::Sequence(Rc::new(SkipWhileSeq {
        cb: fn_value.clone(),
        inner: sequence,
      })))
    }
    _ => unimplemented!(),
  }
}

fn chain_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let seqs = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
      Ok(Value::Sequence(Rc::new(ChainSeq::new(ctx, seqs)?)))
    }
    _ => unimplemented!(),
  }
}

fn first_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let sequence = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
      let mut iter = sequence.consume(ctx);
      match iter.next() {
        Some(res) => res,
        None => Ok(Value::Nil),
      }
    }
    _ => unimplemented!(),
  }
}

fn last_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let seq = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
      if let Some(eager) = seq_as_eager(&*seq) {
        return Ok(eager.inner.last().cloned().unwrap_or(Value::Nil));
      }

      let iter = seq.consume(ctx);
      match iter.last() {
        Some(res) => res,
        None => Ok(Value::Nil),
      }
    }
    _ => unimplemented!(),
  }
}

fn append_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let val = arg_refs[0].resolve(args, kwargs);
      let seq = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();

      let mut inner: crate::seq::SeqBuf = match seq_as_eager(&*seq) {
        Some(eager) => eager.inner.clone(),
        None => seq
          .consume(ctx)
          .collect::<Result<Vec<_>, _>>()
          .map_err(|err| err.wrap("error produced during `collect`"))?
          .into(),
      };
      inner.push(val.clone());
      Ok(Value::Sequence(Rc::new(EagerSeq::from_buf(inner))))
    }
    _ => unimplemented!(),
  }
}

fn reverse_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let sequence = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
      let mut vals: Vec<Value> = sequence.consume(ctx).collect::<Result<Vec<_>, _>>()?;
      vals.reverse();
      Ok(Value::Sequence(Rc::new(EagerSeq::new(vals))))
    }
    1 => Ok(Value::Path(Rc::new(
      arg_refs[0]
        .resolve(args, kwargs)
        .as_path()
        .unwrap()
        .reversed(),
    ))),
    _ => unimplemented!(),
  }
}

fn collect_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let val = arg_refs[0].resolve(args, kwargs);
      let seq = val.as_sequence().unwrap();
      match seq_as_eager(&*seq) {
        Some(_) => Ok(val.clone()),
        None => {
          let iter = seq.consume(ctx);
          let collected = iter
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| err.wrap("error produced during `collect`"))?;
          Ok(Value::Sequence(Rc::new(EagerSeq::new(collected))))
        }
      }
    }
    _ => unimplemented!(),
  }
}

fn any_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let cb = arg_refs[0].resolve(args, kwargs).as_callable().unwrap();
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      let iter = sequence.consume(ctx);
      for (i, res) in iter.enumerate() {
        let val = res?;
        let val = ctx
          .invoke_callable(cb, &[val], EMPTY_KWARGS)
          .map_err(|err| err.wrap("error calling user-provided callback passed to `any`"))?;
        match val {
          Value::Bool(b) => {
            if b {
              return Ok(Value::Bool(true));
            }
          }
          other => {
            return Err(ErrorStack::new(format!(
              "Non-bool value produced at index {i} by cb passed to `any`: {other:?}"
            )));
          }
        }
      }
      Ok(Value::Bool(false))
    }
    _ => unimplemented!(),
  }
}

fn all_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let cb = arg_refs[0].resolve(args, kwargs).as_callable().unwrap();
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      let iter = sequence.consume(ctx);
      for (i, res) in iter.enumerate() {
        let val = res?;
        let val = ctx
          .invoke_callable(cb, &[val], EMPTY_KWARGS)
          .map_err(|err| err.wrap("error calling user-provided callback passed to `all`"))?;
        match val {
          Value::Bool(b) => {
            if !b {
              return Ok(Value::Bool(false));
            }
          }
          other => {
            return Err(ErrorStack::new(format!(
              "Non-bool value produced at index {i} by cb passed to `all`: {other:?}"
            )));
          }
        }
      }
      Ok(Value::Bool(true))
    }
    _ => unimplemented!(),
  }
}

fn for_each_impl(
  ctx: &EvalCtx,
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let cb = arg_refs[0].resolve(args, kwargs).as_callable().unwrap();
      let sequence = arg_refs[1].resolve(args, kwargs).as_sequence().unwrap();
      let iter = sequence.consume(ctx);
      for res in iter {
        let val = res?;
        ctx
          .invoke_callable(cb, &[val], EMPTY_KWARGS)
          .map_err(|err| err.wrap("error calling user-provided callback passed to `for_each`"))?;
      }
      Ok(Value::Nil)
    }
    _ => unimplemented!(),
  }
}

fn flatten_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let seq = arg_refs[0].resolve(args, kwargs).as_sequence().unwrap();
      Ok(Value::Sequence(Rc::new(FlattenSeq { inner: seq })))
    }
    _ => unimplemented!(),
  }
}

fn abs_impl(
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  Ok(match arg_refs[0].resolve(args, kwargs) {
    Value::Int(i) => Value::Int(i.abs()),
    Value::Float(f) => Value::Float(f.abs()),
    Value::Vec2(v) => Value::Vec2(v.abs()),
    Value::Vec3(v) => Value::Vec3(v.abs()),
    Value::Vec4(v) => Value::Vec4(Rc::new(v.abs())),
    Value::Texture(t) => texture::texture_map_unary(t, |x| x.abs())?,
    Value::Sdf2d(f) => Value::Sdf2d(Rc::new(f.abs())),
    other => {
      return Err(ErrorStack::new(format!(
        "`abs` expects a number, vector, or texture; found: {:?}",
        other.get_type()
      )))
    }
  })
}

fn signum_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let value = arg_refs[0].resolve(args, kwargs).as_float().unwrap();
      Ok(Value::Float(value.signum()))
    }
    1 => {
      let value = arg_refs[0].resolve(args, kwargs).as_int().unwrap();
      Ok(Value::Int(value.signum()))
    }
    2 => {
      let value = arg_refs[0].resolve(args, kwargs).as_vec2().unwrap();
      Ok(Value::Vec2(Vec2::new(value.x.signum(), value.y.signum())))
    }
    3 => {
      let value = arg_refs[0].resolve(args, kwargs).as_vec3().unwrap();
      Ok(Value::Vec3(Vec3::new(
        value.x.signum(),
        value.y.signum(),
        value.z.signum(),
      )))
    }
    _ => unimplemented!(),
  }
}

fn float_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let val = arg_refs[0].resolve(args, kwargs);
      let val = match val {
        _ if let Some(float) = val.as_float() => float,
        _ if let Some(int) = val.as_int() => int as f32,
        Value::Bool(b) => *b as u8 as f32,
        Value::String(s) => s
          .parse::<f32>()
          .map_err(|_| ErrorStack::new(format!("Failed to parse string as float: {s}")))?,
        _ => unreachable!(),
      };
      Ok(Value::Float(val))
    }
    _ => unimplemented!(),
  }
}

fn int_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let val = arg_refs[0].resolve(args, kwargs);
      let val = match val {
        _ if let Some(int) = val.as_int() => int,
        _ if let Some(float) = val.as_float() => float as i64,
        Value::String(s) => s
          .parse::<i64>()
          .map_err(|_| ErrorStack::new(format!("Failed to parse string as int: {s}")))?,
        _ => unreachable!(),
      };
      Ok(Value::Int(val))
    }
    _ => unimplemented!(),
  }
}

fn str_impl(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<Value, ErrorStack> {
  match def_ix {
    0 => {
      let val = arg_refs[0].resolve(args, kwargs);
      let s = match val {
        Value::Int(i) => format!("{i}"),
        Value::Float(f) => format!("{f}"),
        Value::Vec2(v) => format!("vec2({}, {})", v.x, v.y),
        Value::Vec3(v) => format!("vec3({}, {}, {})", v.x, v.y, v.z),
        Value::Vec4(v) => format!("vec4({}, {}, {}, {})", v.x, v.y, v.z, v.w),
        Value::Mesh(mesh_handle) => format!("{:?}", mesh_handle.mesh),
        Value::Light(light) => format!("{light:?}"),
        Value::Callable(callable) => format!("{callable:?}"),
        Value::Sequence(sequence) => format!("{sequence:?}"),
        Value::Map(hash_map) => format!("{hash_map:?}"),
        Value::Bool(b) => format!("{b}"),
        Value::String(s) => s.clone(),
        Value::Material(material) => format!("{material:?}"),
        Value::Sampler(sampler) => format!("{sampler:?}"),
        Value::Sdf2d(sdf) => format!("{sdf:?}"),
        Value::Mat4(m) => format!("{m:?}"),
        Value::Texture(tex) => format!("{tex:?}"),
        Value::Path(p) => format!("{p:?}"),
        Value::Nil => String::from("nil"),
      };
      Ok(Value::String(s))
    }
    _ => unimplemented!(),
  }
}

fn subpaths_impl(args: &[Value]) -> Result<Value, ErrorStack> {
  let path = expect_path(&args[0], "subpaths")?;
  Ok(Value::Sequence(Rc::new(EagerSeq::new(
    path.subpaths().into_iter().map(Value::Path).collect(),
  ))))
}

/// What a builtin is invoked with once its arguments are bound.
pub(crate) struct BuiltinCall<'a> {
  pub def_ix: usize,
  pub arg_refs: &'a [ArgRef],
  pub args: &'a mut [Value],
  pub kwargs: &'a FxHashMap<Sym, Value>,
  pub ctx: &'a EvalCtx,
}

impl BuiltinCall<'_> {
  pub fn arg(&self, ix: usize) -> &Value {
    self.arg_refs[ix].resolve(self.args, self.kwargs)
  }

  pub fn take(&mut self, ix: usize) -> Value {
    self.arg_refs[ix].take(self.args, self.kwargs)
  }
}

#[inline(always)]
pub(crate) fn run_builtin<'a>(
  call: BuiltinCall<'a>,
  imp: impl FnOnce(BuiltinCall<'a>) -> Result<Value, ErrorStack>,
) -> Result<Value, ErrorStack> {
  imp(call)
}

/// A builtin's implementation as a function named after it, so it shows up by name in
/// profiles.  `$impl` is a closure over the [`BuiltinCall`].
macro_rules! builtin_fn {
  ($name:ident, $impl:expr) => {
    paste! {{
      fn [<builtin_ $name _impl>](
        def_ix: usize,
        arg_refs: &[ArgRef],
        args: &mut [Value],
        kwargs: &FxHashMap<Sym, Value>,
        ctx: &EvalCtx,
      ) -> Result<Value, ErrorStack> {
        let call = BuiltinCall { def_ix, arg_refs, args, kwargs, ctx };
        run_builtin(call, $impl)
      }

      [<builtin_ $name _impl>]
    }}
  };
}
pub(crate) use builtin_fn;

/// A math builtin that applies `$f` to every component of its only argument.
macro_rules! componentwise {
  ($name:ident, $f:expr) => {
    builtin_fn!($name, |mut c| map_components(c.def_ix, &mut c, 0, $f))
  };
}
pub(crate) use componentwise;

/// The usual implementation: `$f` called with the named subset of what a builtin is invoked
/// with, in the order it takes them.
macro_rules! imp {
  (@shim $name:ident, $f:path, $def_ix:ident, $arg_refs:ident, $args:ident, $kwargs:ident, $ctx:ident, $($arg:ident),+) => {
    paste! {{
      fn [<builtin_ $name>](
        $def_ix: usize,
        $arg_refs: &[ArgRef],
        $args: &mut [Value],
        $kwargs: &FxHashMap<Sym, Value>,
        $ctx: &EvalCtx,
      ) -> Result<Value, ErrorStack> {
        $f($($arg),+)
      }

      [<builtin_ $name>]
    }}
  };
  (@named $name:ident, $f:path, (def_ix, arg_refs, args, kwargs)) => {
    imp!(@shim $name, $f, def_ix, arg_refs, args, kwargs, _ctx, def_ix, arg_refs, args, kwargs)
  };
  (@named $name:ident, $f:path, (ctx, def_ix, arg_refs, args, kwargs)) => {
    imp!(@shim $name, $f, def_ix, arg_refs, args, kwargs, ctx, ctx, def_ix, arg_refs, args, kwargs)
  };
  (@named $name:ident, $f:path, (ctx, arg_refs, args, kwargs)) => {
    imp!(@shim $name, $f, _def_ix, arg_refs, args, kwargs, ctx, ctx, arg_refs, args, kwargs)
  };
  (@named $name:ident, $f:path, (arg_refs, args, kwargs)) => {
    imp!(@shim $name, $f, _def_ix, arg_refs, args, kwargs, _ctx, arg_refs, args, kwargs)
  };
  ($module:ident :: $f:ident $passed:tt) => {
    imp!(@named $f, $module::$f, $passed)
  };
  ($f:ident $passed:tt) => {
    imp!(@named $f, $f, $passed)
  };
}
pub(crate) use imp;

pub(crate) fn resolve_builtin_impl(name: &str) -> BuiltinFnImpl {
  let name = FUNCTION_ALIASES.get(name).copied().unwrap_or(name);
  let def = fn_sigs().get(name);
  def
    .unwrap_or_else(|| panic!("No builtin function named `{name}` found"))
    .imp
}

#[cfg(test)]
mod vec4_math_tests {
  use crate::{dmath, parse_and_eval_program, Vec4};

  #[test]
  fn vec4_overloads_match_component_formulas() {
    let src = r#"
v = vec4(0.5, -1.5, 2., 0.25)
u = vec4(0.5, -0.5, 0.125, 0.25)
p = vec4(0.5, 1.5, 2., 0.25)
w = vec4(1., 2., -3., 0.5)
r_sin = sin(v)
r_cos = cos(v)
r_tan = tan(v)
r_asin = asin(u)
r_acos = acos(u)
r_atan = atan(v)
r_sqrt = sqrt(p)
r_exp = exp(v)
r_log2 = log2(p)
r_floor = floor(v)
r_ceil = ceil(v)
r_round = round(v)
r_fract = fract(v)
r_trunc = trunc(v)
r_sigmoid = sigmoid(v)
r_abs = abs(v)
r_pow = pow(p, 2.5)
r_min = min(v, w)
r_max = max(v, w)
r_clamp = clamp(0., 1., v)
r_normalize = normalize(v)
r_len = len(v)
r_dot = dot(v, w)
r_distance = distance(v, w)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let vec = |name: &str| *ctx.get_global(name).unwrap().as_vec4().unwrap();
    let f = |name: &str| ctx.get_global(name).unwrap().as_float().unwrap();

    let v = Vec4::new(0.5, -1.5, 2., 0.25);
    let u = Vec4::new(0.5, -0.5, 0.125, 0.25);
    let p = Vec4::new(0.5, 1.5, 2., 0.25);
    let w = Vec4::new(1., 2., -3., 0.5);
    assert_eq!(vec("r_sin"), v.map(dmath::sin));
    assert_eq!(vec("r_cos"), v.map(dmath::cos));
    assert_eq!(vec("r_tan"), v.map(dmath::tan));
    assert_eq!(vec("r_asin"), u.map(dmath::asin));
    assert_eq!(vec("r_acos"), u.map(dmath::acos));
    assert_eq!(vec("r_atan"), v.map(dmath::atan));
    assert_eq!(vec("r_sqrt"), p.map(f32::sqrt));
    assert_eq!(vec("r_exp"), v.map(dmath::exp));
    assert_eq!(vec("r_log2"), p.map(dmath::log2));
    assert_eq!(vec("r_floor"), Vec4::new(0., -2., 2., 0.));
    assert_eq!(vec("r_ceil"), Vec4::new(1., -1., 2., 1.));
    assert_eq!(vec("r_round"), Vec4::new(1., -2., 2., 0.));
    assert_eq!(vec("r_fract"), Vec4::new(0.5, -0.5, 0., 0.25));
    assert_eq!(vec("r_trunc"), Vec4::new(0., -1., 2., 0.));
    assert_eq!(vec("r_sigmoid"), v.map(dmath::sigmoid));
    assert_eq!(vec("r_abs"), Vec4::new(0.5, 1.5, 2., 0.25));
    assert_eq!(vec("r_pow"), p.map(|x| dmath::powf(x, 2.5)));
    assert_eq!(vec("r_min"), Vec4::new(0.5, -1.5, -3., 0.25));
    assert_eq!(vec("r_max"), Vec4::new(1., 2., 2., 0.5));
    assert_eq!(vec("r_clamp"), Vec4::new(0.5, 0., 1., 0.25));
    assert_eq!(vec("r_normalize"), v.normalize());
    assert_eq!(f("r_len"), v.magnitude());
    assert_eq!(f("r_dot"), v.dot(&w));
    assert_eq!(f("r_distance"), (v - w).magnitude());
  }

  #[test]
  fn glsl_style_helpers() {
    let ctx = parse_and_eval_program(
      r#"
a = [gfract(-0.25), gmod(-1, 3), gmod(1., -3.), -1. % 3., distance(2, -1.5), float(1 > 2), float(true)]
b = [step(0.5, 0.5), step(0.5, 0.4), step(1, 2)]
c = gfract(vec4(-1.75, 1.25, -0.000000001, 3))
d = gmod(vec4(-1, 5, -7, 7.5), vec4(3, -3, 2, 2))
e = vec4(-7, 7, -7.5, 7.5) % 2
f = step(vec4(0, 1, 2, 3), vec4(1.5)) + smoothstep(0, vec4(1, 2, 4, 8), vec4(1))
g = lerp(vec4(0, 1, 0.25, 1), vec4(1, 2, 0, 100000), vec4(3, 4, 4, 5))
eqs = [v3(1, 2, 3) == v3(1, 2, 3), v3(1, 2, 3) == v3(1, 2, 4), v2(1, 2) != v2(1, 2), v4(0) != v4(0, 0, 0, 1), v3(0) == v3(-0.)]
"#,
    )
    .unwrap();
    let floats = |name: &str| -> Vec<f32> {
      let seq = ctx.get_global(name).unwrap();
      let seq = seq.as_sequence().unwrap();
      seq
        .consume(&ctx)
        .map(|v| v.unwrap().as_float().unwrap())
        .collect()
    };
    let vec = |name: &str| *ctx.get_global(name).unwrap().as_vec4().unwrap();
    assert_eq!(floats("a"), [0.75, 2., -2., -1., 3.5, 0., 1.]);
    assert_eq!(floats("b"), [1., 0., 1.]);
    assert_eq!(vec("c"), Vec4::new(0.25, 0.25, 1., 0.));
    assert_eq!(vec("d"), Vec4::new(2., -1., 1., 1.5));
    assert_eq!(vec("e"), Vec4::new(-1., 1., -1.5, 1.5));
    assert_eq!(
      vec("f"),
      Vec4::new(1., 1., 0., 0.) + Vec4::new(1., 0.5, 0.15625, 0.04296875)
    );
    assert_eq!(vec("g"), Vec4::new(1., 4., 1., 5.));
    let eqs = ctx.get_global("eqs").unwrap();
    let eqs: Vec<bool> = (eqs.as_sequence().unwrap().consume(&ctx))
      .map(|v| v.unwrap().as_bool().unwrap())
      .collect();
    assert_eq!(eqs, [true, false, false, true, true]);
  }
}

#[cfg(test)]
mod reflect_partition_tests {
  use crate::parse_and_eval_program;

  #[test]
  fn test_reflect_e2e() {
    let src = r#"
b = box(vec3(2, 4, 6))
rx = reflect_x(b)
rz_off = reflect_z(3, b)
diag = reflect(vec3(1, 0, 0), 3, b)
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    // 6x the signed volume; stays positive iff the mesh is outward-oriented (winding intact).
    let signed_volume = |m: &crate::MeshHandle| -> f32 {
      m.mesh
        .faces
        .values()
        .map(|f| {
          let [a, b, c] = f.vertices.map(|vk| m.mesh.vertices[vk].position);
          a.dot(&b.cross(&c))
        })
        .sum()
    };

    // Reflection reverses winding, so the result must stay a valid, outward-oriented 2-manifold
    // (a positions-only reflection would leave the box inside-out / negative volume).
    let rx = ctx.get_global("rx").unwrap();
    let rx = rx.as_mesh().unwrap();
    rx.mesh
      .check_is_manifold::<true>()
      .expect("reflect_x result is not a valid 2-manifold");
    assert!(signed_volume(rx) > 0., "reflect_x left the mesh inside-out");

    // `reflect_z(3)` mirrors z across the plane z = 3: z in [-3, 3] -> [3, 9]; x/y unchanged.
    let rz = ctx.get_global("rz_off").unwrap();
    let rz = rz.as_mesh().unwrap();
    rz.mesh
      .check_is_manifold::<true>()
      .expect("reflect_z result is not a valid 2-manifold");
    let (mut zmin, mut zmax, mut xmin, mut xmax) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for v in rz.mesh.vertices.values() {
      zmin = zmin.min(v.position.z);
      zmax = zmax.max(v.position.z);
      xmin = xmin.min(v.position.x);
      xmax = xmax.max(v.position.x);
    }
    assert!(
      (zmin - 3.).abs() < 1e-4 && (zmax - 9.).abs() < 1e-4,
      "z not mirrored: {zmin}..{zmax}"
    );
    assert!(
      (xmin + 1.).abs() < 1e-4 && (xmax - 1.).abs() < 1e-4,
      "x should be untouched"
    );

    // `reflect(vec3(1,0,0), 3)` mirrors x across x = 3, matching `reflect_x(3)`.
    let diag = ctx.get_global("diag").unwrap();
    let diag = diag.as_mesh().unwrap();
    let (mut dxmin, mut dxmax) = (f32::MAX, f32::MIN);
    for v in diag.mesh.vertices.values() {
      dxmin = dxmin.min(v.position.x);
      dxmax = dxmax.max(v.position.x);
    }
    assert!(
      (dxmin - 5.).abs() < 1e-4 && (dxmax - 7.).abs() < 1e-4,
      "x not mirrored: {dxmin}..{dxmax}"
    );
  }

  #[test]
  fn test_partition_faces_e2e() {
    let src = r#"
b = box(vec3(2, 2, 2))
moved = b | translate(vec3(10, 0, 0))
parts = b | partition_faces(|v0, v1, v2| ((v0.x + v1.x + v2.x) / 3) > 0)
empty = b | partition_mesh(|v0, v1, v2| v0.y > 100)
ints = partition_faces(|v0, v1, v2| if v0.x > 0 { 2 } else { 0 }, b)
local = moved | partition_faces(|v0, v1, v2| v0.x > 5)
world = moved | partition_faces(|v0, v1, v2| v0.x > 5, transformed=true)
nparts = len(parts)
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    assert_eq!(ctx.get_global("nparts").unwrap().as_int().unwrap(), 2);

    let face_counts = |name: &str| -> Vec<usize> {
      let seq = ctx.get_global(name).unwrap().as_sequence().unwrap();
      seq
        .consume(&ctx)
        .map(|m| m.unwrap().as_mesh().unwrap().mesh.faces.len())
        .collect()
    };

    // Bool predicate -> exactly two meshes that together hold every original face (a cube is 12
    // tris).
    let parts = face_counts("parts");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts.iter().sum::<usize>(), 12);

    // Always at least two meshes, even when one partition is empty.
    let empty = face_counts("empty");
    assert_eq!(empty, vec![12, 0]);

    // Int predicate routes faces by index, leaving the gap partition (1) empty.
    let ints = face_counts("ints");
    assert_eq!(ints.len(), 3);
    assert_eq!(ints[1], 0);
    assert_eq!(ints.iter().sum::<usize>(), 12);

    // `transformed`: with the +10 x-translation baked in, every centroid x ≈ 10 > 5 (all faces in
    // partition 1); in local space x ∈ [-1, 1] < 5 (all in partition 0).
    assert_eq!(face_counts("world"), vec![0, 12]);
    assert_eq!(face_counts("local"), vec![12, 0]);
  }
}

#[cfg(test)]
mod combine_flag_tests {
  use std::rc::Rc;

  use mesh::{
    linked_mesh::{mesh_flags, Vec3},
    LinkedMesh,
  };

  use crate::{builtins::add_impl, MeshHandle, Value};

  fn mesh_value(flags: u32) -> Value {
    let mut m = LinkedMesh::from_indexed_vertices(
      &[
        Vec3::new(0., 0., 0.),
        Vec3::new(1., 0., 0.),
        Vec3::new(0., 1., 0.),
      ],
      &[0, 1, 2],
      None,
      None,
    );
    m.flags |= flags;
    Value::Mesh(Rc::new(MeshHandle::new(Rc::new(m))))
  }

  #[test]
  fn combine_ors_no_weld_from_either_operand() {
    let plain = mesh_value(0);
    let seamed = mesh_value(mesh_flags::NO_WELD);
    // A seamed operand's NO_WELD must survive the combine regardless of side (def_ix 4 = mesh +
    // mesh).
    for (lhs, rhs) in [(&plain, &seamed), (&seamed, &plain)] {
      let out = add_impl(4, lhs.clone(), rhs.clone()).unwrap();
      assert!(out.as_mesh().unwrap().mesh.has_flag(mesh_flags::NO_WELD));
    }
    // Two plain operands stay weldable.
    let out = add_impl(4, plain.clone(), plain.clone()).unwrap();
    assert!(!out.as_mesh().unwrap().mesh.has_flag(mesh_flags::NO_WELD));
  }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod embed_path_tests {
  use mesh::linked_mesh::{mesh_flags, ChannelStore};

  use crate::{parse_and_eval_program, Vec2};

  fn eval_mesh(src: &str, split: bool) -> std::rc::Rc<mesh::LinkedMesh<()>> {
    super::embed_regions::DISABLED.with(|d| d.set(!split));
    let ctx = parse_and_eval_program(src);
    super::embed_regions::DISABLED.with(|d| d.set(false));
    let handle = ctx.unwrap().get_global("mesh").unwrap();
    std::rc::Rc::clone(&handle.as_mesh().unwrap().mesh)
  }

  // `normal_mode="mesh"` keeps the classic welded output: a flat embedding + uniform thickness on
  // the native (single-subpath fan-fill) backend welds into a closed 2-manifold box with no
  // authored shading normals.
  #[test]
  fn embed_path_mesh_mode_is_welded_closed_solid() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=0.5,
  normal_mode="mesh"
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let handle = handle.as_mesh().unwrap();
    handle
      .mesh
      .check_is_manifold::<true>()
      .expect("mesh-mode solid should be a closed 2-manifold");
    // 4 cap verts duplicated by the thickening pass.
    assert_eq!(handle.mesh.vertices.len(), 8);
    assert!(
      handle.mesh.shading_normals.is_empty(),
      "mesh mode authors no normals"
    );
    assert!(!handle.mesh.has_flag(mesh_flags::NO_WELD));
  }

  // `split_seams=true` needs a surface frame to author attributes from, so combining it with
  // topological normals must error rather than silently returning a welded mesh.
  #[test]
  fn embed_path_rejects_mesh_mode_with_split_seams() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=0.5,
  normal_mode="mesh",
  split_seams=true
)
"#;
    let err = parse_and_eval_program(src).unwrap_err();
    assert!(
      format!("{err:?}").contains("split_seams"),
      "expected a split_seams/normal_mode error, got: {err:?}"
    );
  }

  // A per-vertex `thickness` callable is honored and still produces a watertight solid (mesh mode).
  #[test]
  fn embed_path_callable_thickness_is_watertight() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos| 0.25 + 0.1 * pos.x,
  normal_mode="mesh"
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    ctx
      .get_global("mesh")
      .unwrap()
      .as_mesh()
      .unwrap()
      .mesh
      .check_is_manifold::<true>()
      .expect("callable-thickness solid should be a closed 2-manifold");
  }

  // Default output (`split_seams=false`) is a welded closed 2-manifold with no authored
  // attributes, even though the analytic (finite-diff here) normal drives the thickening
  // direction — mirrors `rail_sweep`.
  #[test]
  fn embed_path_default_is_welded_2manifold() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=0.5
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    m.check_is_manifold::<true>()
      .expect("default embed_path output should be a closed 2-manifold");
    assert_eq!(m.vertices.len(), 8);
    assert!(!m.has_flag(mesh_flags::NO_WELD));
    assert!(m.shading_normals.is_empty());
    assert!(!m.vertex_channels.contains_key("uv"));
    for v in m.vertices.values() {
      assert!(
        v.position.y >= -1e-6 && v.position.y <= 0.5 + 1e-6,
        "expected y in [0, 0.5], got {}",
        v.position.y
      );
    }
  }

  // `split_seams=true` authors a complete set of analytic cap shading normals (falling back to
  // finite differences for this un-annotated embed) and marks the mesh NO_WELD.  For the flat plate
  // the caps must carry the exact vertical plane normal while the walls stay horizontal — i.e.
  // every shading normal is cleanly axis-separated, proving the caps got the analytic normal rather
  // than a topological average, and the cap/wall crease survives.
  #[test]
  fn embed_path_split_seams_authors_analytic_cap_normals() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=0.5,
  split_seams=true
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    assert!(
      m.has_flag(mesh_flags::NO_WELD),
      "analytic mode should be NO_WELD"
    );
    assert_eq!(
      m.shading_normals.len(),
      m.vertices.len(),
      "analytic mode must author a complete normal set so the render path keeps it"
    );
    // Default orientation matches `tessellate_path`: the flat plate's thickness grows +Y.
    for v in m.vertices.values() {
      assert!(
        v.position.y >= -1e-6 && v.position.y <= 0.5 + 1e-6,
        "expected y in [0, 0.5], got {}",
        v.position.y
      );
    }
    let (mut caps, mut walls) = (0, 0);
    for n in m.shading_normals.values() {
      assert!((n.norm() - 1.).abs() < 1e-4, "normals must be unit length");
      if n.y.abs() > 0.99 {
        caps += 1;
      } else if n.y.abs() < 0.01 {
        walls += 1;
      } else {
        panic!("normal neither cap-vertical nor wall-horizontal: {n:?}");
      }
    }
    assert!(
      caps > 0 && walls > 0,
      "expected both cap and wall normals: caps={caps} walls={walls}"
    );

    // UV + tangent channels are authored, complete, and well-formed: caps carry the domain corner
    // coords; walls span V=0 (bottom) to thickness (top); every tangent is unit with w=±1.
    let ChannelStore::Vec2(uvs) = &m.vertex_channels["uv"].store else {
      panic!("uv channel missing / wrong arity");
    };
    let ChannelStore::Vec4(tans) = &m.vertex_channels["tangent"].store else {
      panic!("tangent channel missing / wrong arity");
    };
    assert_eq!(uvs.len(), m.vertices.len());
    assert_eq!(tans.len(), m.vertices.len());

    let corners = [(0., 0.), (2., 0.), (2., 2.), (0., 2.)];
    let (mut top_wall, mut bot_wall) = (false, false);
    let mut max_wall_u = 0f32;
    for vk in m.vertices.keys() {
      let t = tans[vk];
      let tlen = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
      assert!((tlen - 1.).abs() < 1e-4, "tangent not unit: {t:?}");
      assert!(t[3] == 1. || t[3] == -1., "tangent w not ±1: {}", t[3]);

      let uv = uvs[vk];
      if m.shading_normals[vk].y.abs() > 0.99 {
        assert!(
          corners
            .iter()
            .any(|&(u, v)| (uv[0] - u).abs() < 1e-4 && (uv[1] - v).abs() < 1e-4),
          "cap UV not a domain corner: {uv:?}"
        );
      } else {
        top_wall |= (uv[1] - 0.5).abs() < 1e-4;
        bot_wall |= uv[1].abs() < 1e-4;
        max_wall_u = max_wall_u.max(uv[0]);
      }
    }
    assert!(top_wall && bot_wall, "walls should span V=0..thickness");
    // The wrap seam was split: a seam-clone carries U = perimeter (8 for the 2×2 boundary), which
    // no plain boundary vertex (arc-lengths 0/2/4/6) reaches.
    assert!(
      (max_wall_u - 8.).abs() < 1e-3,
      "wall seam clone should reach perimeter=8, got {max_wall_u}"
    );
  }

  // A runtime `set_sharp_angle_threshold` preceding a const-arg `embed_path` call must be honored;
  // the call would otherwise const-fold with the optimize-time default baked in (the setter is
  // side-effectful and never runs at fold time).
  #[test]
  fn embed_path_honors_runtime_sharp_angle_threshold() {
    let base = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=0.5,
  split_seams=true
)
"#;
    let vert_count = |src: &str| {
      let ctx = parse_and_eval_program(src).unwrap();
      let handle = ctx.get_global("mesh").unwrap();
      handle.as_mesh().unwrap().mesh.vertices.len()
    };
    let creased = vert_count(base);
    let smooth = vert_count(&format!("set_sharp_angle_threshold(179)\n{base}"));
    assert!(
      smooth < creased,
      "179° threshold should suppress crease splits: smooth={smooth} vs creased={creased}"
    );
  }

  // `normal_mode="autodiff"` on a differentiable curved embed runs the exact-derivative branch and
  // still authors a complete NO_WELD normal set; on a non-differentiable embed it errors rather
  // than silently falling back (the explicit-mode contract).
  #[test]
  fn embed_path_autodiff_mode_authors_and_validates() {
    let ok = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p: vec2|: vec3 { vec3(p.x, exp(-(p.x*p.x + p.y*p.y)), p.y) },
  thickness=0.3,
  normal_mode="autodiff",
  split_seams=true
)
"#;
    let ctx = parse_and_eval_program(ok).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    assert!(m.has_flag(mesh_flags::NO_WELD));
    assert_eq!(m.shading_normals.len(), m.vertices.len());
    // Autodiff path authors complete uv + tangent channels too.
    let ChannelStore::Vec2(uvs) = &m.vertex_channels["uv"].store else {
      panic!("uv channel missing / wrong arity");
    };
    let ChannelStore::Vec4(tans) = &m.vertex_channels["tangent"].store else {
      panic!("tangent channel missing / wrong arity");
    };
    assert_eq!(uvs.len(), m.vertices.len());
    assert_eq!(tans.len(), m.vertices.len());

    let bad = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p: vec2|: vec3 { vec3(p.x, worley_noise(vec3(p.x, p.y, 0)), p.y) },
  thickness=0.3,
  normal_mode="autodiff"
)
"#;
    assert!(
      parse_and_eval_program(bad).is_err(),
      "autodiff mode must reject a non-differentiable embed"
    );
  }

  // Regression: `tolerance=`-refined `embed_path` must not leave sliver triangles where the
  // embedded surface is flat along one axis (here z = sin(v.x) is constant in y, so a tall base
  // once filled with needle triangles the deviation-only refiner never split).  Runs natively via
  // the `spade` test backend; production tessellates this path with CGAL/wasm.
  #[test]
  fn embed_path_refined_has_no_slivers_on_flat_axis() {
    let src = r#"
mesh = embed_path(
  path=[vec2(-4, -6), vec2(4, -6), vec2(4, 0), vec2(-4, 0)],
  embed=|v: vec2|: vec3 { v3(v.x, v.y, sin(v.x * 0.5) * 2) },
  thickness=1,
  tolerance=0.05
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    let mut worst_edge_ratio = 0f32;
    for (_fk, f) in m.iter_faces() {
      let [a, b, c] = f.vertex_positions(&m.vertices);
      let e = [(b - a).norm(), (c - b).norm(), (a - c).norm()];
      let lo = e[0].min(e[1]).min(e[2]);
      let hi = e[0].max(e[1]).max(e[2]);
      if lo > 1e-6 {
        worst_edge_ratio = worst_edge_ratio.max(hi / lo);
      }
    }
    assert!(
      worst_edge_ratio < 30.,
      "refined embed_path cap has sliver triangles: worst edge-length ratio {worst_edge_ratio:.0}"
    );
  }

  // The 2-arg `thickness` form receives the pre-embed domain coord: with the embed translated +10
  // in x, a `uv.x`-keyed thickness must still use the path's native coords (max 0.45, not 1.45).
  #[test]
  fn embed_path_thickness_receives_domain_uv() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x + 10, 0, p.y),
  thickness=|pos, uv| 0.25 + 0.1 * uv.x,
  normal_mode="mesh"
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    m.check_is_manifold::<true>()
      .expect("should stay watertight");
    let max_y = m
      .vertices
      .values()
      .map(|v| v.position.y)
      .fold(f32::NEG_INFINITY, f32::max);
    assert!(
      (max_y - 0.45).abs() < 1e-4,
      "thickness should be keyed to domain uv.x (expected max y 0.45), got {max_y}"
    );
  }

  // §11.2: an affine embed has zero top-cap deviation, so refinement must be driven entirely by the
  // offset cap `φ ∓ t·N` — a Gaussian-bump thickness densifies the interior where constant
  // thickness stays at the coarse 8 vertices, and the solid stays watertight.
  #[test]
  fn embed_path_refines_for_thickness_curvature() {
    let with_thickness = |thickness: &str| {
      let src = format!(
        r#"
mesh = embed_path(
  path=[vec2(-3, -3), vec2(3, -3), vec2(3, 3), vec2(-3, 3)],
  embed=|p| v3(p.x, 0, p.y),
  thickness={thickness},
  tolerance=0.05
)
"#
      );
      let ctx = parse_and_eval_program(&src).unwrap();
      let handle = ctx.get_global("mesh").unwrap();
      let m = std::rc::Rc::clone(&handle.as_mesh().unwrap().mesh);
      m.check_is_manifold::<true>()
        .expect("should stay watertight");
      m
    };

    // Winding regression guards (check_is_manifold doesn't validate orientation): every interior
    // edge must be traversed oppositely by its two faces, and the two-cap assembly must enclose
    // volume with the same global orientation as the extrude-built (constant-thickness) solid.
    let consistent_winding = |m: &mesh::LinkedMesh<()>| {
      m.edges.values().all(|edge| {
        if edge.faces.len() != 2 {
          return true;
        }
        let dir = |fk: mesh::linked_mesh::FaceKey| {
          let vs = m.faces[fk].vertices;
          (0..3).find_map(|i| {
            if vs[i] == edge.vertices[0] && vs[(i + 1) % 3] == edge.vertices[1] {
              Some(true)
            } else if vs[i] == edge.vertices[1] && vs[(i + 1) % 3] == edge.vertices[0] {
              Some(false)
            } else {
              None
            }
          })
        };
        dir(edge.faces[0]) != dir(edge.faces[1])
      })
    };
    let signed_volume = |m: &mesh::LinkedMesh<()>| -> f32 {
      m.faces
        .values()
        .map(|f| {
          let [a, b, c] = f.vertices.map(|vk| m.vertices[vk].position);
          a.dot(&b.cross(&c)) / 6.
        })
        .sum()
    };

    let flat = with_thickness("0.2");
    assert_eq!(
      flat.vertices.len(),
      8,
      "flat embed + constant thickness must stay coarse"
    );
    let bump = with_thickness("|pos, uv| 0.2 + 2 * exp(-(uv.x*uv.x + uv.y*uv.y))");
    let bump_verts = bump.vertices.len();
    assert!(
      bump_verts > 100,
      "variable thickness must drive interior refinement, got {bump_verts} verts"
    );
    assert!(
      consistent_winding(&bump),
      "two-cap solid has inconsistently wound faces"
    );
    let (v_flat, v_bump) = (signed_volume(&flat), signed_volume(&bump));
    assert!(
      v_flat * v_bump > 0. && v_bump.abs() > 1.,
      "two-cap solid orientation must match the extrude-built solid: flat={v_flat} bump={v_bump}"
    );
    // §12.2b: the refinement lands on the domed offset cap; the flat φ cap stays coarse instead
    // of mirroring it.
    let top = bump
      .vertices
      .values()
      .filter(|v| v.position.y.abs() < 1e-4)
      .count();
    let off = bump_verts - top;
    assert!(
      top * 3 < off,
      "per-cap tessellation should keep the flat top cap coarse: top={top} off={off}"
    );
  }

  // §12 rungs 0+1, guarded path: an `abs`-creased thickness (pillow lattice) refines to
  // convergence with Steiner points placed *on* the crease lines instead of exploding into
  // tolerance-width bands around them.  Flat embed ⇒ top-cap (x, z) = domain (u, v), so crease
  // membership is checkable analytically.
  #[test]
  fn embed_path_guard_aligned_crease_refinement() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(4, 0), vec2(4, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| 0.1 + abs(cos(uv.x*2) * cos(uv.y*2)),
  tolerance=0.02
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    m.check_is_manifold::<true>()
      .expect("should stay watertight");

    let n_verts = m.vertices.len();
    assert!(
      n_verts > 100 && n_verts < 4000,
      "expected bounded crease-aligned refinement, got {n_verts} verts"
    );
    // Top-cap vertices sitting exactly on the crease lattice |cos(2u)·cos(2v)| = 0.
    let on_crease = m
      .vertices
      .values()
      .filter(|v| {
        v.position.y.abs() < 1e-4
          && ((v.position.x * 2.).cos() * (v.position.z * 2.).cos()).abs() < 1e-3
      })
      .count();
    assert!(
      on_crease > 5,
      "expected crease-aligned vertices, found {on_crease}"
    );
  }

  // §12 lattice guards: the canonical triangle-wave tiling `abs(fract(u) − 0.5)` is continuous
  // but kinked at every half-integer; the fract-guard (sin(π·u)) covers the integers and the
  // abs-guard the half-integers, so refinement converges with crease-aligned vertices on the
  // whole lattice instead of stalling.
  #[test]
  fn embed_path_lattice_guard_tiling_converges() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(3, 0), vec2(3, 1), vec2(0, 1)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| 0.1 + 0.4 * abs(fract(uv.x) - 0.5),
  tolerance=0.02
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    m.check_is_manifold::<true>()
      .expect("should stay watertight");
    assert!(
      ctx.prints.borrow().is_empty(),
      "continuous tiling should converge without warnings: {:?}",
      ctx.prints.borrow()
    );
    // Kink lines at u = 0.5, 1, 1.5, 2, 2.5 must all carry aligned vertices (flat embed ⇒ x = u).
    for target in [0.5f32, 1., 1.5, 2., 2.5] {
      let count = m
        .vertices
        .values()
        .filter(|v| v.position.y.abs() < 1e-4 && (v.position.x - target).abs() < 1e-3)
        .count();
      assert!(
        count > 0,
        "no crease-aligned vertices on the u={target} kink line"
      );
    }
  }

  // A kink in φ makes N jump: the fold along u=0 (flat sheet N=(0,1,0) meets slope-−2 sheet
  // N=(2,1,0)/√5) is a border, each side offsets along its own normal right up to it, and the gap
  // on the convex side closes on the line where the two offset planes meet — in both frame modes.
  #[test]
  fn embed_path_phi_kink_offsets_each_side_and_miters() {
    for mode in ["autodiff", "finite_diff"] {
      let src = format!(
        r#"
mesh = embed_path(
  path=[vec2(-2, -2), vec2(2, -2), vec2(2, 2), vec2(-2, 2)],
  embed=|p: vec2|: vec3 {{ v3(p.x, max(p.x, 0) * -2, p.y) }},
  thickness=0.5,
  tolerance=0.01,
  normal_mode="{mode}"
)
"#
      );
      let ctx = parse_and_eval_program(&src).unwrap();
      let handle = ctx.get_global("mesh").unwrap();
      let m = &handle.as_mesh().unwrap().mesh;
      m.check_is_manifold::<true>()
        .expect("should stay watertight");
      assert!(consistent_winding(m));
      let near = |x: f32, y: f32| {
        (m.vertices.values())
          .filter(|v| (v.position.x - x).abs() < 1e-3 && (v.position.y - y).abs() < 1e-3)
          .count()
      };
      // Flat rim, sloped rim, and the miter apex at t·(N₁ + N₂)/(1 + N₁·N₂).
      for (x, y) in [(0., 0.5), (0.4472, 0.2236), (0.3090, 0.5)] {
        assert_eq!(
          near(x, y),
          2,
          "[{mode}] expected a rim vertex pair at ({x}, {y})"
        );
      }
      assert_eq!(
        m.vertices.len(),
        16,
        "[{mode}] planar sheets need no interior vertices"
      );
    }
  }

  // A thickness *jump* tears Ψ even over a flat φ.  Unsplit (two-cap path), crease-pinned offset
  // verts must land on the two-sided mean (mid-jump) instead of coin-flipping between t=1 and
  // t=3; thin strip, since the unresolvable jump band refines to the min-split-edge floor.  The
  // region split instead turns the jump into a vertical wall with no mid-jump verts at all.
  #[test]
  fn embed_path_thickness_jump_offset_is_branch_consistent() {
    let src = r#"
mesh = embed_path(
  path=[vec2(-4, -0.25), vec2(4, -0.25), vec2(4, 0.25), vec2(-4, 0.25)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| if uv.x > 0 { 1.0 } else { 3.0 },
  tolerance=0.05
)
"#;
    for split in [false, true] {
      let m = eval_mesh(src, split);
      m.check_is_manifold::<true>()
        .expect("should stay watertight");
      let mid: Vec<_> = m
        .vertices
        .values()
        .map(|v| v.position)
        .filter(|p| p.y > 1.3 && p.y < 2.7)
        .collect();
      if split {
        assert!(mid.is_empty(), "split jump left mid-jump verts: {mid:?}");
        assert!(m.vertices.len() < 40, "got {} verts", m.vertices.len());
        continue;
      }
      assert!(mid.len() >= 2, "no mid-jump ring verts found");
      for p in &mid {
        assert!(
          p.x.abs() < 0.02 && (p.y - 2.).abs() < 0.02,
          "crease offset vert not on the two-sided mean: {p:?}"
        );
      }
    }
  }

  // §12.2a sharp-marking, welded default: the cap/wall junction rings (both sides + wall
  // verticals at crease crossings) and the offset-cap crease edges get explicit sharp flags; the
  // φ cap stays smooth for thickness-sourced creases — under §12.2b per-cap tessellation it
  // doesn't even receive their interior crease vertices, staying much coarser than the offset cap.
  #[test]
  fn embed_path_sharp_marks_junction_and_crease_edges() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 1), vec2(0, 1)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| 0.1 + 0.5 * abs(cos(uv.x*2)),
  tolerance=0.02
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    m.check_is_manifold::<true>()
      .expect("sharp flags must not break the welded solid");

    let crease_x = std::f32::consts::FRAC_PI_4;
    let (mut junction, mut offset_crease, mut wall_vertical) = (0usize, 0usize, 0usize);
    for edge in m.edges.values() {
      let [a, b] = [
        m.vertices[edge.vertices[0]].position,
        m.vertices[edge.vertices[1]].position,
      ];
      let both_top_ring = a.y.abs() < 1e-4 && b.y.abs() < 1e-4;
      let on_crease = (a.x - crease_x).abs() < 1e-3 && (b.x - crease_x).abs() < 1e-3;
      if edge.sharp {
        if both_top_ring {
          junction += 1;
        } else if on_crease && a.y > 0.05 && b.y > 0.05 {
          offset_crease += 1;
        } else if on_crease && (a.y - b.y).abs() > 0.05 && a.z.abs() < 1e-3 && b.z.abs() < 1e-3 {
          wall_vertical += 1;
        }
      }
      // interior φ-cap crease edges must NOT be sharp (top cap is smooth for thickness creases)
      if edge.sharp
        && on_crease
        && both_top_ring
        && a.z > 0.1
        && a.z < 0.9
        && b.z > 0.1
        && b.z < 0.9
      {
        panic!("interior top-cap crease edge wrongly marked sharp");
      }
    }
    assert!(
      junction >= 4,
      "junction ring edges should be sharp, found {junction}"
    );
    assert!(offset_crease > 0, "offset-cap crease edges should be sharp");
    assert!(
      wall_vertical > 0,
      "wall vertical at the crease/boundary crossing should be sharp"
    );

    // §12.2b: the flat φ cap's interior must stay far coarser than the crease-refined offset cap.
    let strict_interior =
      |p: &mesh::linked_mesh::Vec3| p.x > 1e-3 && p.x < 2. - 1e-3 && p.z > 1e-3 && p.z < 1. - 1e-3;
    let top_interior = m
      .vertices
      .values()
      .filter(|v| v.position.y.abs() < 1e-4 && strict_interior(&v.position))
      .count();
    let off_interior = m
      .vertices
      .values()
      .filter(|v| v.position.y > 0.05 && strict_interior(&v.position))
      .count();
    assert!(
      top_interior * 3 < off_interior,
      "per-cap tessellation should keep the flat top cap coarse: top={top_interior} \
       off={off_interior}"
    );
  }

  // §12.2a bleed fix: with the scene sharp-angle threshold raised to keep curved embeds smooth,
  // the junction dihedral test never fires — explicit marks must still split the cap/wall seam so
  // no vertex carries a blended normal (the "wall rainbow bleeding onto the cap + wall UVs on cap
  // faces" artifact), and cap fans keep exact domain UVs.
  #[test]
  fn embed_path_split_seams_junction_survives_high_threshold() {
    let src = r#"
set_sharp_angle_threshold(179)
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 1), vec2(0, 1)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=0.5,
  split_seams=true
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    let ChannelStore::Vec2(uvs) = &m.vertex_channels["uv"].store else {
      panic!("uv channel missing");
    };
    for vk in m.vertices.keys() {
      let n = m.shading_normals[vk];
      let ny = n.y.abs();
      assert!(
        ny > 0.99 || ny < 0.01,
        "blended normal across the junction seam: {n:?} at {:?}",
        m.vertices[vk].position
      );
      if ny > 0.99 {
        let (p, uv) = (m.vertices[vk].position, uvs[vk]);
        assert!(
          (uv[0] - p.x).abs() < 1e-4 && (uv[1] - p.z).abs() < 1e-4,
          "cap fan should carry domain UVs, got {uv:?} at {p:?}"
        );
      }
    }
  }

  // §12.2a crease shading in split_seams mode: crease-split offset-cap fans must keep their
  // per-side auto-smooth normals (the analytic overwrite would re-blur the crease) — so crease
  // positions carry >= 2 clearly distinct normals.
  #[test]
  fn embed_path_split_seams_keeps_per_side_crease_normals() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 1), vec2(0, 1)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| 0.1 + 0.5 * abs(cos(uv.x*2)),
  tolerance=0.02,
  split_seams=true
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;

    let crease_x = std::f32::consts::FRAC_PI_4;
    let mut by_pos: fxhash::FxHashMap<[u32; 3], Vec<mesh::linked_mesh::Vec3>> =
      fxhash::FxHashMap::default();
    for vk in m.vertices.keys() {
      let p = m.vertices[vk].position;
      if (p.x - crease_x).abs() < 1e-3 && p.y > 0.05 && p.z > 0.1 && p.z < 0.9 {
        let key = [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()];
        by_pos.entry(key).or_default().push(m.shading_normals[vk]);
      }
    }
    // The thickness slope is ±1 on either side of the crease, so per-side normals differ by ~90°.
    let split_positions = by_pos
      .values()
      .filter(|ns| ns.len() >= 2 && ns.iter().any(|a| ns.iter().any(|b| a.dot(b) < 0.9)))
      .count();
    assert!(
      split_positions > 0,
      "expected crease positions with distinct per-side normals on the offset cap"
    );
  }

  // Offset-cap authored normals must follow the *composed* surface Ψ = φ + s·t·N̂, not φ: for a
  // flat embed with a smooth varying thickness, interior offset-cap normals must match the
  // analytic (−t_u, 1, −t_v)/|·| while the φ cap stays exactly ±Y.
  #[test]
  fn embed_path_offset_cap_normals_follow_thickness() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(3, 0), vec2(3, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| 0.3 + 0.1 * sin(uv.x) * sin(uv.y),
  tolerance=0.01,
  split_seams=true
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;

    let (mut checked, mut tilted) = (0usize, 0usize);
    for vk in m.vertices.keys() {
      let p = m.vertices[vk].position;
      let interior = p.x > 0.4 && p.x < 2.6 && p.z > 0.4 && p.z < 1.6;
      if !interior {
        continue;
      }
      let n = m.shading_normals[vk];
      if p.y.abs() < 1e-4 {
        assert!(n.y.abs() > 0.9999, "φ cap should stay flat, got {n:?}");
      } else {
        let (tu, tv) = (0.1 * p.x.cos() * p.z.sin(), 0.1 * p.x.sin() * p.z.cos());
        let expected = mesh::linked_mesh::Vec3::new(-tu, 1., -tv).normalize();
        assert!(
          n.dot(&expected) > 0.995,
          "offset-cap normal should follow Ψ: got {n:?}, expected {expected:?} at {p:?}"
        );
        checked += 1;
        if n.y < 0.9999 {
          tilted += 1;
        }
      }
    }
    assert!(
      checked >= 5 && tilted > 0,
      "expected tilted offset-cap normals: {checked}/{tilted}"
    );
  }

  // §12.2d alignment post-pass: a crease whose kink is *sub-tolerance* (shallow double-valley)
  // attracts no deviation-driven roots and used to render as a soft diamond at X-crossings.  The
  // single-round edge-split pass must still align + sharp-mark the crease along (most of) the
  // zero line, X-crossing valleys included.
  #[test]
  fn embed_path_valley_creases_aligned_and_sharp() {
    let src = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| 0.1 + 0.15 * abs(cos(uv.x*2) * cos(uv.y*2)),
  tolerance=0.02
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    m.check_is_manifold::<true>().unwrap();

    // The quality property is edge *alignment*, not vertex density: sharp offset-cap edges lying
    // on the u=π/4 line must jointly cover most of its length (small gaps at the X-crossing and
    // boundaries are fine).  A coarse mesh may legitimately align the whole line with one edge.
    let crease = std::f32::consts::FRAC_PI_4;
    let covered: f32 = m
      .edges
      .values()
      .filter_map(|e| {
        let [a, b] = [
          m.vertices[e.vertices[0]].position,
          m.vertices[e.vertices[1]].position,
        ];
        (e.sharp
          && a.y > 0.02
          && b.y > 0.02
          && (a.x - crease).abs() < 1e-3
          && (b.x - crease).abs() < 1e-3)
          .then(|| (a.z - b.z).abs())
      })
      .sum();
    assert!(
      covered > 1.2,
      "sharp offset-cap crease edges should cover most of the u=π/4 line, covered {covered:.2}/2"
    );

    // Crease identity: no sharp edge may bridge the two crease lines (the "stamped diamond" —
    // both endpoints are on-crease, but on *different branches* of the product guard's zero set).
    let on_u =
      |p: mesh::linked_mesh::Vec3| (p.x - crease).abs() < 1e-3 && (p.z - crease).abs() > 0.02;
    let on_v =
      |p: mesh::linked_mesh::Vec3| (p.z - crease).abs() < 1e-3 && (p.x - crease).abs() > 0.02;
    let stamped = m
      .edges
      .values()
      .filter(|e| {
        e.sharp && {
          let [a, b] = [
            m.vertices[e.vertices[0]].position,
            m.vertices[e.vertices[1]].position,
          ];
          a.y > 0.02 && b.y > 0.02 && ((on_u(a) && on_v(b)) || (on_v(a) && on_u(b)))
        }
      })
      .count();
    assert_eq!(
      stamped, 0,
      "sharp edges must not bridge different crease branches"
    );
  }

  // Crease-identity tangency cases: an along-branch edge passes; a chord bridging two branches
  // (both gradients reliable, neither ⊥ edge) fails; a spoke from an X vertex (saddle ⇒ one
  // endpoint's gradient is degenerate noise) must still pass via the reliability skip.
  #[test]
  fn crease_tangency_handles_saddle_endpoints() {
    use crate::{builtins::crease_edge_tangent, Vec2};
    let e = Vec2::new(0., 1.); // edge running along a v-direction crease line
    let along = Vec2::new(1., 0.); // gradient ⊥ the line (branch normal)
    let noise = Vec2::new(3e-8, -4e-8); // saddle endpoint: second-order residue

    assert!(
      crease_edge_tangent(along, along, e),
      "along-branch edge must pass"
    );
    assert!(
      crease_edge_tangent(along, noise, e) && crease_edge_tangent(noise, along, e),
      "X-vertex spoke (one degenerate endpoint) must pass"
    );
    // (An edge between two saddle points — both gradients noise — has no reliable signal either
    // way; it direction-tests on noise, which is conservative and vanishingly rare.)

    // Diamond chord at 45° between the u-line and v-line: gradients along the two different
    // branch normals, both reliable.
    let chord = Vec2::new(1., 1.).normalize();
    let (gu, gv) = (Vec2::new(1., 0.), Vec2::new(0., 1.));
    assert!(
      !crease_edge_tangent(gu, gv, chord),
      "branch-bridging chord must fail"
    );
  }

  // §12 rung 0: a guard-invisible value jump (hidden behind a captured helper closure so no guard
  // can be extracted) can never converge — the floor + dedup must stop refinement at a bounded
  // point count and surface a warning instead of hanging or exploding.
  #[test]
  fn embed_path_stall_guard_bounds_unresolvable_refinement() {
    let src = r#"
h = |x: num| if x > 1 { 0.3 } else { 0.1 }
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 1), vec2(0, 1)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| h(uv.x),
  tolerance=0.02
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    m.check_is_manifold::<true>()
      .expect("should stay watertight");
    assert!(
      m.vertices.len() < 20_000,
      "stall guard should bound refinement, got {} verts",
      m.vertices.len()
    );
    assert!(
      ctx
        .prints
        .borrow()
        .iter()
        .any(|msg| msg.contains("refinement stopped before reaching tolerance")),
      "expected an under-refinement warning, prints: {:?}",
      ctx.prints.borrow()
    );
  }

  fn consistent_winding(m: &mesh::LinkedMesh<()>) -> bool {
    m.edges.values().all(|edge| {
      let dir = |fk: mesh::linked_mesh::FaceKey| {
        let vs = m.faces[fk].vertices;
        (0..3).any(|i| vs[i] == edge.vertices[0] && vs[(i + 1) % 3] == edge.vertices[1])
      };
      edge.faces.len() != 2 || dir(edge.faces[0]) != dir(edge.faces[1])
    })
  }

  fn signed_volume(m: &mesh::LinkedMesh<()>) -> f32 {
    m.faces
      .values()
      .map(|f| {
        let [a, b, c] = f.vertices.map(|vk| m.vertices[vk].position);
        a.dot(&b.cross(&c)) / 6.
      })
      .sum()
  }

  /// Every vertex at one of `levels` (heights off a flat `embed`), every face flat or vertical;
  /// returns the offset direction's sign.
  fn assert_levels(m: &mesh::LinkedMesh<()>, levels: &[f32]) -> f32 {
    let s = flat_or_vertical(m);
    for v in m.vertices.values() {
      let y = v.position.y;
      assert!(
        levels.iter().any(|h| (y - s * h).abs() < 1e-5),
        "height {y} is not a level"
      );
    }
    s
  }

  fn flat_or_vertical(m: &mesh::LinkedMesh<()>) -> f32 {
    let s = m
      .vertices
      .values()
      .map(|v| v.position.y)
      .fold(0f32, |a, y| if y.abs() > a.abs() { y } else { a })
      .signum();
    for f in m.faces.values() {
      let [a, b, c] = f.vertices.map(|vk| m.vertices[vk].position);
      let n = (b - a).cross(&(c - a));
      let flat = a.y == b.y && b.y == c.y;
      assert!(
        flat || n.y.abs() <= 1e-5 * n.norm(),
        "slanted face {a:?} {b:?} {c:?}"
      );
    }
    s
  }

  fn fingerprint(m: &mesh::LinkedMesh<()>) -> (Vec<[u32; 3]>, Vec<[u32; 3]>, Vec<bool>) {
    let pos = m
      .vertices
      .values()
      .map(|v| v.position.map(f32::to_bits).into())
      .collect();
    let faces = m
      .faces
      .values()
      .map(|f| f.vertices.map(|v| v.ix()))
      .collect();
    (pos, faces, m.edges.values().map(|e| e.sharp).collect())
  }

  // Prod comp 158: a thickness that jumps 1 → 2 inside a sinusoidal ridge band.  Unsplit it
  // can't converge (a height field has no cliff) and burns the 50k point budget at any
  // tolerance; split along the traced band edges it is a flat stepped solid with exact heights,
  // vertical walls, and rims on the analytic curves.  The `abs` centreline is flat across, so
  // it is no border.
  #[test]
  fn embed_path_region_split_turns_value_jump_into_wall() {
    let m = eval_mesh(
      r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(30, 0), vec2(30, 30), vec2(0, 30)],
  embed=|uv| uv.x0y,
  thickness=|p, uv| {
    b = 1
    d = abs(uv.x - 15 - sin(uv.y * 0.2) * 2)
    b = b + if d < 2. { 1. } else { 0. }
    b
  },
  tolerance=0.3
)
"#,
      true,
    );
    m.check_is_manifold::<true>().expect("watertight");
    assert!(consistent_winding(&m));
    assert!(m.vertices.len() < 100, "got {} verts", m.vertices.len());
    // band area is exactly 4·30 for any sideways shift, so V = 900·1 + 120·1
    let v = signed_volume(&m).abs();
    assert!((v - 1020.).abs() < 5., "volume {v}");
    let s = assert_levels(&m, &[0., 1., 2.]);

    // Rim = footprints carrying both offset levels.
    let at = |h: f32| -> Vec<[u32; 2]> {
      m.vertices
        .values()
        .filter(|v| (v.position.y - s * h).abs() < 1e-5)
        .map(|v| [v.position.x.to_bits(), v.position.z.to_bits()])
        .collect()
    };
    let deep = at(2.);
    let rim: Vec<[u32; 2]> = at(1.).into_iter().filter(|k| deep.contains(k)).collect();
    let g = |k: &[u32; 2]| {
      let (x, z) = (f32::from_bits(k[0]), f32::from_bits(k[1]));
      (x - 15. - (z * 0.2).sin() * 2.).abs() - 2.
    };
    assert!(rim.len() >= 8);
    assert!(
      rim.iter().all(|k| g(k).abs() < 0.3),
      "rim off the band edge"
    );
    let exact = rim.iter().filter(|k| g(k).abs() < 1e-4).count();
    assert!(
      exact * 2 > rim.len(),
      "{exact} of {} rim verts on the curve",
      rim.len()
    );
  }

  const SQUARE: &str = "path=[vec2(-15, -15), vec2(15, -15), vec2(15, 15), vec2(-15, 15)]";

  // Crossed ridge bands: the `abs` centrelines and the `min` switch cross but are flat across, so
  // only the four L-shaped band outlines are borders, and each L's corner (on the `min` switch,
  // where `d` is rebound) is an exact vertex.
  #[test]
  fn embed_path_region_split_crossed_ridges() {
    let m = eval_mesh(
      &format!(
        r#"
mesh = embed_path({SQUARE}, embed=|uv| uv.x0y,
  thickness=|p, uv| {{
    b = 1
    d = abs(uv.x - sin(uv.y * 0.2) * 2)
    d = d | min(abs(uv.y - sin(uv.x * 0.2) * 2))
    b = b + if d < 2. {{ 1. }} else {{ 0. }}
    b
  }}, tolerance=0.1)
"#
      ),
      true,
    );
    m.check_is_manifold::<true>().expect("watertight");
    assert!(consistent_winding(&m));
    assert!(m.vertices.len() < 250, "got {} verts", m.vertices.len());
    assert_levels(&m, &[0., 1., 2.]);
    let on = |a: f32, b: f32| ((a - (b * 0.2).sin() * 2.).abs() - 2.).abs() < 1e-4;
    let corners: fxhash::FxHashSet<[u32; 2]> = m
      .vertices
      .values()
      .map(|v| v.position)
      .filter(|p| on(p.x, p.z) && on(p.z, p.x))
      .map(|p| [p.x.to_bits(), p.z.to_bits()])
      .collect();
    assert_eq!(corners.len(), 4);
  }

  // A kinked `embed` (roof y = −0.2|x|) under the ridge band: the ridge is a border too, sharp
  // along the roof, and every offset vertex off the join sits exactly on its level's offset plane.
  #[test]
  fn embed_path_region_split_kinked_embed() {
    let m = eval_mesh(
      &format!(
        r#"
mesh = embed_path({SQUARE}, embed=|uv| uv.x0y + v3(0, -0.2 * abs(uv.x), 0),
  thickness=|p, uv| {{
    b = 1
    d = abs(uv.x - sin(uv.y * 0.2) * 2)
    b = b + if d < 2. {{ 1. }} else {{ 0. }}
    b
  }}, tolerance=0.1)
"#
      ),
      true,
    );
    m.check_is_manifold::<true>().expect("watertight");
    assert!(consistent_winding(&m));
    let level = |p: mesh::linked_mesh::Vec3| (p.y + 0.2 * p.x.abs()) / 1.04f32.sqrt();
    let roof = |p: mesh::linked_mesh::Vec3| p.x.abs() < 1e-4 && level(p).abs() < 1e-4;
    let pos = |vk| m.vertices[vk].position;
    let roof_sharp = m
      .edges
      .values()
      .filter(|e| e.sharp && e.vertices.iter().all(|&v| roof(pos(v))))
      .count();
    assert!(roof_sharp >= 3, "{roof_sharp} sharp roof edges");
    for v in m.vertices.values() {
      let (p, l) = (v.position, level(v.position));
      assert!(
        p.x.abs() < 0.5 || [0., 1., 2.].iter().any(|h| (l - h).abs() < 1e-4),
        "{p:?} off its level"
      );
    }
  }

  // Else-if chains and conditions with no single switching function (one holding `==`) pin to the
  // arm they take inside a region; pure helper closures are left as they are.
  #[test]
  fn embed_path_region_split_chains_and_helpers() {
    for (pre, t, levels) in [
      (
        "",
        "|pos, uv| if uv.x < 0.6 { 0.3 } else if uv.x < 1.3 { 0.6 } else { 0.45 }",
        &[0., 0.3, 0.45, 0.6][..],
      ),
      (
        "",
        "|pos, uv| if uv.x > 1 || uv.y == 0.1 { 0.6 } else { 0.3 }",
        &[0., 0.3, 0.6],
      ),
      (
        "edge = |y| 1 + 0.1 * sin(y * 5)\nhigh = |x| 0.6 + 0 * x\n",
        "|pos, uv| if uv.x > edge(uv.y) { high(uv.x) } else { 0.3 }",
        &[0., 0.3, 0.6],
      ),
    ] {
      super::embed_regions::LAST_SKIP.with(|c| c.set(None));
      let m = eval_mesh(
        &format!(
          "{pre}mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 0.5), vec2(0, 0.5)], \
           embed=|p| v3(p.x, 0, p.y), thickness={t}, tolerance=0.02)"
        ),
        true,
      );
      let skip = super::embed_regions::LAST_SKIP.with(|c| c.get());
      assert!(skip.is_none(), "{t}: skipped because {skip:?}");
      m.check_is_manifold::<true>().expect("watertight");
      assert!(consistent_winding(&m));
      assert!(m.vertices.len() < 400, "{t}: {} verts", m.vertices.len());
      assert_levels(&m, levels);
    }
  }

  // Embed kinks as borders: ridge, valley, a pyramid's four creases meeting at its apex, and a
  // ridge crossed by a thickness step.  Constant or callable thickness, typed or untyped embed.
  #[test]
  fn embed_path_region_split_embed_kinks() {
    for (embed, t, verts) in [
      ("|p: vec2| v3(p.x, -0.3 * abs(p.x - 1), p.y)", "0.3", 16),
      ("|p: vec2| v3(p.x, 0.3 * abs(p.x - 1), p.y)", "0.3", 200),
      (
        "|p: vec2| v3(p.x, -0.3 * abs(p.x - 1), p.y)",
        "0.3, join=\"bevel\"",
        14,
      ),
      (
        "|p| v3(p.x, -0.3 * abs(p.x - 1), p.y)",
        "|pos, uv| 0.3 + 0 * uv.y",
        16,
      ),
      (
        "|p: vec2| v3(p.x, -0.3 * max(abs(p.x - 0.9), abs(p.y - 1.13)), p.y)",
        "0.3",
        200,
      ),
      (
        "|p: vec2| v3(p.x, -0.3 * abs(p.x - 1), p.y)",
        "|pos, uv| if uv.y > 1.1 { 0.5 } else { 0.3 }",
        29,
      ),
    ] {
      let src = format!(
        "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)], embed={embed}, \
         thickness={t}, tolerance=0.01)"
      );
      super::embed_regions::LAST_SKIP.with(|c| c.set(None));
      let m = eval_mesh(&src, true);
      let skip = super::embed_regions::LAST_SKIP.with(|c| c.get());
      assert!(skip.is_none(), "{embed}: skipped because {skip:?}");
      m.check_is_manifold::<true>().expect("watertight");
      assert!(consistent_winding(&m));
      assert!(
        m.vertices.len() <= verts,
        "{embed}: {} verts",
        m.vertices.len()
      );
    }
  }

  // Two embed creases crossing, with and without a thickness jump through the crossing: each run
  // of regions at one depth closes onto the point where its planes meet, on the junction's axis.
  #[test]
  fn embed_path_region_split_crossing_kinks_meet_on_axis() {
    let jump = "|p: v3, uv: v2| { 2 + (if uv.x > sin(uv.y * 0.5) * 2 { 1 } else { 0 }) }";
    let sq = "[vec2(-15,-15), vec2(15,-15), vec2(15,15), vec2(-15,15)]";
    for (path, t, join, peaks) in [
      (sq, "2", "miter", &[2.4495][..]),
      (sq, jump, "miter", &[2.4495, 3.6742]),
      ("rect(v2(0), v2(30))", jump, "miter", &[2.4495, 3.6742]),
      (sq, "2", "bevel", &[]),
      (sq, jump, "bevel", &[]),
    ] {
      let src = format!(
        "mesh = embed_path(path={path}, embed=|uv: v2| uv.x0y + v3(0, -abs(uv.x * 0.5) - abs(uv.y \
         * 0.5), 0), thickness={t}, tolerance=0.01, join='{join}')"
      );
      super::embed_regions::LAST_SKIP.with(|c| c.set(None));
      let m = eval_mesh(&src, true);
      let skip = super::embed_regions::LAST_SKIP.with(|c| c.get());
      assert!(skip.is_none(), "{path} {join}: skipped because {skip:?}");
      m.check_is_manifold::<true>().expect("watertight");
      assert!(consistent_winding(&m));
      let mut axis: Vec<f32> = (m.vertices.values().map(|v| v.position))
        .filter(|p| p.x.abs() < 1e-3 && p.z.abs() < 1e-3 && p.y > 1e-3)
        .map(|p| p.y)
        .collect();
      axis.sort_by(f32::total_cmp);
      assert!(
        axis.len() == peaks.len() && axis.iter().zip(peaks).all(|(a, b)| (a - b).abs() < 1e-3),
        "{path} {join}: on the axis {axis:?}"
      );
    }
  }

  // A jump in `embed` tears the surface: the solid is cut there, each side closing with its own
  // wall.  A plain step comes out as two boxes; a thickness jump crossing the tear, or touching it
  // from one side, still closes.
  #[test]
  fn embed_path_region_split_cuts_torn_embeds() {
    let square = "[vec2(-15, -15), vec2(15, -15), vec2(15, 15), vec2(-15, 15)]";
    let step = "|uv: vec2| uv.x0y + (if uv.x < 2 { v3(0) } else { v3(0, 5, 0) })";
    let slanted = "|uv: vec2| uv.x0y + (if uv.x < 2 { v3(0) } else { v3(0, -abs(uv.x * 0.5) - \
                   abs(uv.y * 0.5), 0) })";
    let touching = "|p, uv| 2 + (if uv.x > sin(uv.y * 0.5) * 2 { 1 } else { 0 })";
    let crossing = "|p, uv| 2 + (if uv.y > uv.x * 0.5 { 1 } else { 0 })";
    for (embed, t, verts) in [
      (step, "2", 16),
      (step, crossing, 28),
      (step, touching, 1200),
      (slanted, touching, 1400),
    ] {
      for seams in [false, true] {
        let ctx = parse_and_eval_program(&format!(
          "mesh = embed_path(path={square}, embed={embed}, thickness={t}, tolerance=0.01, \
           split_seams={seams})"
        ))
        .unwrap();
        assert!(ctx.prints.borrow().is_empty(), "{:?}", ctx.prints.borrow());
        let handle = ctx.get_global("mesh").unwrap();
        let m = &handle.as_mesh().unwrap().mesh;
        assert!(consistent_winding(m));
        if seams {
          for (vk, n) in m.shading_normals.iter() {
            assert!(
              n.iter().all(|x| x.is_finite()),
              "{:?}",
              m.vertices[vk].position
            );
          }
          continue;
        }
        m.check_is_manifold::<true>().expect("watertight");
        assert!(m.vertices.len() <= verts, "{t}: {} verts", m.vertices.len());
        if t == "2" && embed == step {
          for v in m.vertices.values() {
            let p = v.position;
            let levels: &[f32] = match p.x {
              x if x < 2. - 1e-3 => &[0., 2.],
              x if x > 2. + 1e-3 => &[5., 7.],
              _ => &[0., 2., 5., 7.],
            };
            assert!(levels.iter().any(|l| (p.y - l).abs() < 1e-4), "{p:?}");
          }
        }
      }
    }
  }

  // The concave side of a kink: the two sides' offsets stop where they cross instead of running
  // through each other, so no offset vertex is closer than the thickness to any face of the top.
  #[test]
  fn embed_path_region_split_concave_kinks_dont_overlap() {
    type Planes = fn(f32, f32) -> Vec<f32>;
    let valley: Planes = |x, _| vec![0.3 * (x - 1.), -0.3 * (x - 1.)];
    let bowl: Planes = |x, z| {
      vec![
        0.3 * (x - 0.9),
        -0.3 * (x - 0.9),
        0.3 * (z - 1.13),
        -0.3 * (z - 1.13),
      ]
    };
    for (embed, planes, verts) in [
      ("|p: vec2| v3(p.x, 0.3 * abs(p.x - 1), p.y)", valley, 200),
      (
        "|p: vec2| v3(p.x, 0.3 * max(abs(p.x - 0.9), abs(p.y - 1.13)), p.y)",
        bowl,
        800,
      ),
    ] {
      let ctx = parse_and_eval_program(&format!(
        "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)], embed={embed}, \
         thickness=0.3, tolerance=0.01)"
      ))
      .unwrap();
      assert!(ctx.prints.borrow().is_empty(), "{:?}", ctx.prints.borrow());
      let handle = ctx.get_global("mesh").unwrap();
      let m = &handle.as_mesh().unwrap().mesh;
      m.check_is_manifold::<true>().expect("watertight");
      assert!(consistent_winding(m));
      assert!(m.vertices.len() <= verts, "{} verts", m.vertices.len());
      for v in m.vertices.values() {
        let p = v.position;
        let above = (planes(p.x, p.z).into_iter())
          .map(|h| (p.y - h) / 1.09f32.sqrt())
          .fold(f32::INFINITY, f32::min);
        assert!(
          above.abs() < 1e-3 || above > 0.3 - 2e-3,
          "{p:?} is {above} above the top"
        );
      }
      let flat = (m.faces.values())
        .filter(|f| {
          let [a, b, c] = f.vertices.map(|v| m.vertices[v].position);
          (b - a).cross(&(c - a)).norm() < 1e-9
        })
        .count();
      assert_eq!(flat, 0, "collapsed faces");
    }
  }

  // A round join keeps the offset side exactly one thickness from the crease: every vertex that
  // isn't on the top or on a flat offset sits on the arc about the ridge line, or the sphere about
  // a corner where creases cross.
  #[test]
  fn embed_path_region_split_round_join() {
    for (embed, corner) in [
      ("|p: vec2| v3(p.x, -0.3 * abs(p.x - 1), p.y)", false),
      (
        "|p: vec2| v3(p.x, -0.3 * abs(p.x - 0.9) - 0.3 * abs(p.y - 1.13), p.y)",
        true,
      ),
    ] {
      let ctx = parse_and_eval_program(&format!(
        "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)], embed={embed}, \
         thickness=0.3, tolerance=0.01, join=\"round\")"
      ))
      .unwrap();
      assert!(ctx.prints.borrow().is_empty(), "{:?}", ctx.prints.borrow());
      let handle = ctx.get_global("mesh").unwrap();
      let m = &handle.as_mesh().unwrap().mesh;
      m.check_is_manifold::<true>().expect("watertight");
      assert!(consistent_winding(m));
      let mut on_arc = 0;
      for v in m.vertices.values() {
        let p = v.position;
        let (cx, cz) = if corner { (0.9, 1.13) } else { (1., p.z) };
        let top = -0.3 * (p.x - cx).abs() - if corner { 0.3 * (p.z - cz).abs() } else { 0. };
        if (p.y - top).abs() < 1e-4 {
          continue;
        }
        // Distance to the nearest crease line (or the corner where they cross).
        let to_x = ((p.x - cx).powi(2) + (p.y + 0.3 * (p.z - cz).abs()).powi(2)).sqrt();
        let to_z = ((p.z - cz).powi(2) + (p.y + 0.3 * (p.x - cx).abs()).powi(2)).sqrt();
        let near = if corner { to_x.min(to_z) } else { to_x };
        assert!(near > 0.3 - 3e-3, "{p:?} is {near} from a crease");
        on_arc += ((near - 0.3).abs() < 3e-3) as usize;
      }
      assert!(on_arc >= 4, "{on_arc} arc vertices");
    }
  }

  // One guard whose zero set crosses itself (the diagonals of a centred pyramid, the lines of a
  // checkerboard) still splits into a region per sector, also when the branches leave through the
  // path's corners.
  #[test]
  fn embed_path_region_split_self_crossing_guards() {
    let pyramid = "|p: vec2| v3(p.x, -0.3 * max(abs(p.x - 1), abs(p.y - 1)), p.y)";
    let flat = "|p: vec2| v3(p.x, 0, p.y)";
    let checker = "|p, uv| if sin(uv.x * 3) * sin(uv.y * 3) > 0 { 0.3 } else { 0.2 }";
    for (path, embed, t, tol, verts) in [
      (
        "vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)",
        pyramid,
        "0.3",
        "0.01",
        60,
      ),
      (
        "vec2(0, 0), vec2(3, 0), vec2(3, 2), vec2(0, 2)",
        pyramid,
        "0.3",
        "0.0005",
        500,
      ),
      (
        "vec2(0.2, 0.3), vec2(3, 0.3), vec2(3, 2), vec2(0.2, 2)",
        flat,
        checker,
        "0.001",
        40,
      ),
    ] {
      let ctx = parse_and_eval_program(&format!(
        "mesh = embed_path(path=[{path}], embed={embed}, thickness={t}, tolerance={tol})"
      ))
      .unwrap();
      assert!(ctx.prints.borrow().is_empty(), "{:?}", ctx.prints.borrow());
      let handle = ctx.get_global("mesh").unwrap();
      let m = &handle.as_mesh().unwrap().mesh;
      m.check_is_manifold::<true>().expect("watertight");
      assert!(consistent_winding(m));
      assert!(
        m.vertices.len() <= verts,
        "{embed} {t}: {} verts",
        m.vertices.len()
      );
    }
  }

  // Jump curves that end on a finely sampled hole land within a hair of one of its vertices;
  // they snap onto it and the split goes through.
  #[test]
  fn embed_path_region_split_curves_ending_on_a_hole() {
    let ctx = parse_and_eval_program(
      "mesh = embed_path(path=path([rect(v2(0), v2(30)), circle(v2(0), 1.847) | reverse]), \
       embed=|uv: v2| uv.x0y + v3(0, -0.2 * pow(uv.x * 0.4, 2), 0), thickness=|p, uv| 1.2 + (if \
       uv.x > sin(uv.y * 0.5) * 2 { 1. } else { 0. }) + (if uv.y > cos(uv.x * 0.8) * 2 { 0.5 } \
       else { 0. }), tolerance=0.05)",
    )
    .unwrap();
    assert!(ctx.prints.borrow().is_empty(), "{:?}", ctx.prints.borrow());
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    m.check_is_manifold::<true>().expect("watertight");
    assert!(m.vertices.len() < 6000, "{} verts", m.vertices.len());
  }

  // With `split_seams`, a top-cap vertex and another region's offset vertex at the same point
  // (a tear as tall as the thickness) each keep their own surface's normal.
  #[test]
  fn embed_path_split_seams_tells_touching_caps_apart() {
    let ctx = parse_and_eval_program(
      "mesh = embed_path(path=[vec2(-9, -9), vec2(9, -9), vec2(9, 9), vec2(-9, 9)], embed=|uv: \
       vec2| uv.x0y + (if len(uv) < 6 { v3(0, 3 + 0.2 * uv.x, 0) } else { v3(0) }), thickness=3, \
       tolerance=0.01, split_seams=true)",
    )
    .unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    for f in m.faces.values() {
      let [a, b, c] = f.vertices.map(|v| m.vertices[v].position);
      let n = (b - a).cross(&(c - a));
      for v in f.vertices.into_iter().filter(|_| n.norm() > 1e-9) {
        if let Some(sn) = m.shading_normals.get(v) {
          assert!(
            sn.dot(&n.normalize()) > 0.995,
            "{:?}: {sn:?}",
            m.vertices[v].position
          );
        }
      }
    }
  }

  // `direction` replaces the normal the offset follows: a constant one makes the offset side a
  // translated copy of the top, so a ridge opens no gap, and one pointing into the surface warns.
  #[test]
  fn embed_path_direction_translates_the_offset() {
    let src = |dir: &str| {
      format!(
        "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)], embed=|p| \
         v3(p.x, -0.3 * abs(p.x - 1), p.y), thickness=0.3, tolerance=0.01, direction={dir})"
      )
    };
    for dir in ["v3(0, 2, 0)", "|pos, uv| v3(0, 1, 0)"] {
      let ctx = parse_and_eval_program(&src(dir)).unwrap();
      assert!(ctx.prints.borrow().is_empty(), "{:?}", ctx.prints.borrow());
      let handle = ctx.get_global("mesh").unwrap();
      let m = &handle.as_mesh().unwrap().mesh;
      m.check_is_manifold::<true>().expect("watertight");
      assert!(consistent_winding(m));
      assert_eq!(m.vertices.len(), 12, "{dir}");
      for v in m.vertices.values() {
        let lift = v.position.y + 0.3 * (v.position.x - 1.).abs();
        assert!(
          lift.abs() < 1e-5 || (lift - 0.3).abs() < 1e-5,
          "{:?}",
          v.position
        );
      }
    }
    let ctx = parse_and_eval_program(&src("v3(0, -1, 0)")).unwrap();
    assert!(ctx.prints.borrow().iter().any(|m| m.contains("inside out")));
  }

  // A lone unannotated `embed` parameter can only be a `vec2`, so autodiff frames engage for it.
  #[test]
  fn embed_path_autodiff_takes_untyped_embed() {
    parse_and_eval_program(
      "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)], embed=|p| v3(p.x, \
       0.2 * sin(p.x * 2), p.y), thickness=|pos, uv| 0.3 + 0.1 * uv.y, tolerance=0.05, \
       normal_mode=\"autodiff\")",
    )
    .unwrap();
  }

  // `&&` folds into one switching function, traced as one L-shaped curve and pinned by its sign;
  // a guard over a name rebound later reads the value its construct saw.
  #[test]
  fn embed_path_region_split_compound_and_rebound_conditions() {
    for t in [
      "|pos, uv| if uv.x > 1 && !(uv.y < 0.3) { 0.6 } else { 0.3 }",
      "|pos, uv| { d = uv.x - 1 - 0.1 * sin(uv.y * 3)\n t = if d > 0 { 0.6 } else { 0.3 }\n d = \
       uv.y - 0.5\n t }",
    ] {
      let m = eval_mesh(
        &format!(
          "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 1), vec2(0, 1)], embed=|p| \
           v3(p.x, 0, p.y), thickness={t}, tolerance=0.02)"
        ),
        true,
      );
      m.check_is_manifold::<true>().expect("watertight");
      assert!(consistent_winding(&m));
      assert!(m.vertices.len() < 200, "{t}: {} verts", m.vertices.len());
      assert_levels(&m, &[0., 0.3, 0.6]);
    }
  }

  // Kinks aren't borders: kink-only thickness fields skip the split and reproduce the unsplit
  // output bit for bit.
  #[test]
  fn embed_path_region_split_leaves_kinks_alone() {
    for t in [
      "|pos, uv| 0.5 + 0.4 * abs(uv.x - 1 - 0.15 * sin(uv.y * 4))",
      "|pos, uv| 0.3 + 0.4 * abs(uv.x - 1) + 0.4 * abs(uv.y - 0.75)",
      "|pos, uv| 0.3 + 0.2 * abs(fract(uv.x * 2) - 0.5)",
    ] {
      let src = format!(
        "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 1.5), vec2(0, 1.5)], embed=|p| \
         v3(p.x, 0, p.y), thickness={t}, tolerance=0.01)"
      );
      assert!(
        fingerprint(&eval_mesh(&src, true)) == fingerprint(&eval_mesh(&src, false)),
        "{t}: split engaged or output changed"
      );
    }
  }

  // Jumps the split can't take fall back to the unsplit path unchanged.  The jumps sit between
  // `tolerance` and twice it, so the split wants them but the unsplit path still converges cheaply.
  #[test]
  fn embed_path_region_split_fallbacks() {
    for (t, why) in [
      (
        "|pos, uv| 0.3 + 0.01 * floor(uv.x * 60)",
        "a step lattice has too many lines",
      ),
      (
        "|pos, uv| if uv.x > 1 { 0.38 } else { 0.3 + randf() * 0.001 }",
        "random",
      ),
    ] {
      let src = format!(
        "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 0.25), vec2(0, 0.25)], embed=|p| \
         v3(p.x, 0, p.y), thickness={t}, tolerance=0.05)"
      );
      super::embed_regions::LAST_SKIP.with(|c| c.set(None));
      let split = eval_mesh(&src, true);
      let skip = super::embed_regions::LAST_SKIP
        .with(|c| c.get())
        .unwrap_or_default();
      assert!(skip.contains(why), "{t}: skipped because {skip:?}");
      // RNG draws make even two unsplit runs differ.
      assert!(
        why == "random" || fingerprint(&split) == fingerprint(&eval_mesh(&src, false)),
        "{t}: output changed"
      );
    }
  }

  // A split that was wanted but couldn't be done is a warning located at the embed closure,
  // whether or not the fallback then converges.
  #[test]
  fn embed_path_region_split_skip_reason_is_reported() {
    let ctx = parse_and_eval_program(
      "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 0.25), vec2(0, 0.25)], embed=|p| \
       v3(p.x, 0, p.y), thickness=|pos, uv| if uv.x + uv.y > 2.2 { 0.6 } else { 0.3 + randf() * \
       0.001 }, tolerance=0.05)",
    )
    .unwrap();
    let prints = ctx.prints.borrow();
    let warnings: Vec<_> = prints
      .iter()
      .filter_map(|p| crate::parse_warning(p))
      .filter(|w| !w.3.starts_with("Not vectorized"))
      .collect();
    assert_eq!(warnings.len(), 2, "{prints:?}");
    assert!(warnings.iter().all(|w| (w.1, w.2) == (1, 90)), "{prints:?}");
    assert!(warnings[0].3.contains("region split skipped") && warnings[0].3.contains("random"));
    assert!(warnings[1]
      .3
      .contains("refinement stopped before reaching tolerance"));
  }

  #[test]
  fn embed_path_without_guards_has_nothing_to_warn_about() {
    let ctx = parse_and_eval_program(
      "mesh = embed_path(path=[vec2(0, -20), vec2(1, -20), vec2(1, 20), vec2(0, 20)], embed=|uv| \
       { t = (uv.y + 20) / 40 * 4 * tau; r = 0.3 + t * 0.6; v3(cos(t) * r, sin(t) * r, uv.x * 2) \
       }, thickness=|uv| 0.2, tolerance=0.1)",
    )
    .unwrap();
    assert!(ctx.prints.borrow().is_empty(), "{:?}", ctx.prints.borrow());
  }

  // `split_seams=true` over regions: caps carry their surface's normal and domain UVs; walls,
  // risers included, carry (arc length along their rail, depth below the top surface).
  #[test]
  fn embed_path_region_split_authors_attributes() {
    let ctx = parse_and_eval_program(
      "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)], embed=|p| v3(p.x, \
       0, p.y), thickness=|pos, uv| if uv.x > 1 { 0.6 } else { 0.3 }, tolerance=0.05, \
       split_seams=true)",
    )
    .unwrap();
    let handle = ctx.get_global("mesh").unwrap();
    let m = &handle.as_mesh().unwrap().mesh;
    assert!(m.has_flag(mesh_flags::NO_WELD));
    assert_eq!(m.shading_normals.len(), m.vertices.len());
    let ChannelStore::Vec2(uvs) = &m.vertex_channels["uv"].store else {
      panic!("uv channel missing");
    };
    let ChannelStore::Vec4(tans) = &m.vertex_channels["tangent"].store else {
      panic!("tangent channel missing");
    };
    assert_eq!(uvs.len(), m.vertices.len());
    let (mut riser_u, mut outer_u) = (0f32, 0f32);
    for (vk, v) in m.vertices.iter() {
      let (n, uv, t, p) = (m.shading_normals[vk], uvs[vk], tans[vk], v.position);
      assert!(
        ((t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt() - 1.).abs() < 1e-4 && t[3].abs() == 1.
      );
      if n.y.abs() > 0.99 {
        assert!(
          (uv[0] - p.x).abs() < 1e-4 && (uv[1] - p.z).abs() < 1e-4,
          "cap uv {uv:?} at {p:?}"
        );
        continue;
      }
      assert!(n.y.abs() < 0.01, "normal neither cap nor wall: {n:?}");
      assert!((uv[1] - p.y.abs()).abs() < 1e-4, "wall v {uv:?} at {p:?}");
      if n.x.abs() > 0.99 && (p.x - 1.).abs() < 1e-4 {
        riser_u = riser_u.max(uv[0]);
        assert!(
          (uv[0] - p.z).abs() < 1e-3 || (uv[0] - (2. - p.z)).abs() < 1e-3,
          "riser u {uv:?} at {p:?}"
        );
      } else {
        outer_u = outer_u.max(uv[0]);
      }
    }
    assert!((riser_u - 2.).abs() < 1e-3, "riser u reaches {riser_u}");
    assert!((outer_u - 8.).abs() < 1e-3, "outer u reaches {outer_u}");
  }

  /// Watertight, consistently wound, every face flat or vertical, and every offset vertex at the
  /// height `t` takes at its footprint or near it (riser chords stray up to `tol` off the curve).
  fn assert_terraced(m: &mesh::LinkedMesh<()>, tol: f32, t: impl Fn(f32, f32) -> f32) {
    m.check_is_manifold::<true>().expect("watertight");
    assert!(consistent_winding(m));
    let s = flat_or_vertical(m);
    for v in m.vertices.values() {
      let p = v.position;
      if p.y == 0. {
        continue;
      }
      assert!(
        (0..=16).any(|i| {
          // Off the axes and diagonals, which the test fields' own borders run along.
          let a = 0.2 + i as f32 * std::f32::consts::FRAC_PI_8;
          let r = if i == 16 { 0. } else { 1.5 * tol };
          (s * p.y - t(p.x + r * a.cos(), p.z + r * a.sin())).abs() < 1e-5
        }),
        "{p:?} is not at its tread's level"
      );
    }
  }

  // Step lattices: each tread pinned to its constant, risers vertical.  Rings well inside the
  // square are closed loops nested in each other; the outer ones are cut by the boundary.
  #[test]
  fn embed_path_region_split_step_terraces() {
    for (t, f, max_verts) in [
      (
        "2.5 + 0.3 * floor(uv.x * 0.5 + 0.25)",
        &(|x: f32, _: f32| 2.5 + 0.3 * (x * 0.5 + 0.25).floor()) as &dyn Fn(f32, f32) -> f32,
        800,
      ),
      (
        "1 + 0.3 * floor(len(uv - v2(1.3, -0.7)) * 0.4)",
        &|x: f32, z: f32| 1. + 0.3 * (Vec2::new(x - 1.3, z + 0.7).norm() * 0.4).floor(),
        1000,
      ),
    ] {
      let m = eval_mesh(
        &format!(
          "mesh = embed_path({SQUARE}, embed=|uv| uv.x0y, thickness=|p, uv| {t}, tolerance=0.1)"
        ),
        true,
      );
      assert!(
        m.vertices.len() < max_verts,
        "{t}: {} verts",
        m.vertices.len()
      );
      assert_terraced(&m, 0.1, f);
    }
  }

  // Closed jump curves: islands become columns, also inside a path with a hole, and a band
  // crossing the hole splits into pieces running path to hole.  A feature narrower than the
  // tolerance is still split as long as the scan sees it.
  #[test]
  fn embed_path_region_split_islands() {
    let disc = |x: f32, z: f32, cx: f32, cz: f32, r: f32| {
      (Vec2::new(x - cx, z - cz).norm() < r) as u8 as f32
    };
    let holed = "path=[rect(v2(0), v2(30)), circle(v2(5, 4), 3)] | join";
    let cases: [(&str, &str, &dyn Fn(f32, f32) -> f32); 4] = [
      (
        SQUARE,
        "1 + if len(uv - v2(3, 2)) < 3 { 1 } else { 0 }",
        &|x, z| 1. + disc(x, z, 3., 2., 3.),
      ),
      (
        SQUARE,
        "1 + if len(uv - v2(3, 2)) < 3 || len(uv - v2(-6, -5)) < 4 { 1 } else { 0 }",
        &|x, z| 1. + disc(x, z, 3., 2., 3.).max(disc(x, z, -6., -5., 4.)),
      ),
      (
        holed,
        "1 + if len(uv - v2(-6, -5)) < 4 { 1 } else { 0 }",
        &|x, z| 1. + disc(x, z, -6., -5., 4.),
      ),
      (
        holed,
        "1 + if abs(uv.y - 4) < 1.5 { 1 } else { 0 }",
        &|_, z| 1. + ((z - 4.).abs() < 1.5) as u8 as f32,
      ),
    ];
    for (path, t, f) in cases {
      let src = format!(
        "mesh = embed_path({path}, embed=|uv| uv.x0y, thickness=|p, uv| {t}, tolerance=0.1)"
      );
      super::embed_regions::LAST_SKIP.with(|c| c.set(None));
      let m = eval_mesh(&src, true);
      let skip = super::embed_regions::LAST_SKIP.with(|c| c.get());
      assert!(skip.is_none(), "{t}: skipped because {skip:?}");
      assert!(m.vertices.len() < 2000, "{t}: {} verts", m.vertices.len());
      assert_terraced(&m, 0.1, f);
    }

    let m = eval_mesh(
      "mesh = embed_path(path=[vec2(0, 0), vec2(2, 0), vec2(2, 0.25), vec2(0, 0.25)], embed=|p| \
       v3(p.x, 0, p.y), thickness=|pos, uv| if len(uv - v2(1, 0.125)) < 0.03 { 0.38 } else { 0.3 \
       }, tolerance=0.05)",
      true,
    );
    assert!(m.vertices.len() < 100, "{} verts", m.vertices.len());
    m.check_is_manifold::<true>().expect("watertight");
    assert!(consistent_winding(&m));
    assert_levels(&m, &[0., 0.3, 0.38]);
  }

  // Crossing jump curves: the junction is one top vertex with a column per region, and each
  // wall's end is split by the columns between its two.
  #[test]
  fn embed_path_region_split_crossing_jumps() {
    let step = |v: f32, at: f32| (v > at) as u8 as f32;
    let holed = "path=[rect(v2(0), v2(30)), circle(v2(5, 4), 3)] | join";
    let disc = |x: f32, z: f32, cx: f32, r: f32| (Vec2::new(x - cx, z).norm() < r) as u8 as f32;
    let cases: [(&str, &str, f32, &dyn Fn(f32, f32) -> f32); 12] = [
      // three curves through one point
      (
        SQUARE,
        "1 + (if uv.x > 0 { 1 } else { 0 }) + (if uv.y > 0 { 0.5 } else { 0 }) + (if uv.y > uv.x \
         { 0.25 } else { 0 })",
        0.1,
        &|x, z| 1. + step(x, 0.) + 0.5 * step(z, 0.) + 0.25 * step(z, x),
      ),
      // closed curves crossing each other
      (
        SQUARE,
        "1 + (if len(uv - v2(-3, 0)) < 6 { 1 } else { 0 }) + (if len(uv - v2(3, 0)) < 6 { 0.5 } \
         else { 0 })",
        0.1,
        &|x, z| 1. + disc(x, z, -3., 6.) + 0.5 * disc(x, z, 3., 6.),
      ),
      // a crossing whose arms end on a hole
      (
        holed,
        "1 + (if uv.x > 5 { 1 } else { 0 }) + (if uv.y > 4 { 0.5 } else { 0 })",
        0.1,
        &|x, z| 1. + step(x, 5.) + 0.5 * step(z, 4.),
      ),
      // one curve switching two constructs, open and closed
      (
        SQUARE,
        "1 + (if uv.x > 2 { 1 } else { 0 }) + (if uv.x > 2 { 0.5 } else { 0 })",
        0.1,
        &|x, _| 1. + 1.5 * step(x, 2.),
      ),
      (
        SQUARE,
        "1 + (if len(uv) < 6 { 1 } else { 0 }) + (if len(uv) < 6 { 0.5 } else { 0 })",
        0.1,
        &|x, z| 1. + 1.5 * disc(x, z, 0., 6.),
      ),
      // a condition over `fract` flips sign at the wrap without a zero, on the lattice's own line
      (
        SQUARE,
        "1 + (if fract(uv.x * 0.1 + 0.2) > 0.5 { 1 } else { 0 }) + (if uv.y > 1 { 0.5 } else { 0 \
         })",
        0.1,
        &|x, z| 1. + step((x * 0.1 + 0.2).fract(), 0.5) + 0.5 * step(z, 1.),
      ),
      // one guard whose zero set crosses itself: only two levels meet at each corner
      (
        SQUARE,
        "1 + if cos(uv.x * 0.3) * cos(uv.y * 0.3) > 0 { 1 } else { 0 }",
        0.1,
        &|x, z| 1. + step((x * 0.3).cos() * (z * 0.3).cos(), 0.),
      ),
      (
        SQUARE,
        "1 + (if uv.x > 2 { 1 } else { 0 }) + (if uv.y > -3 { 0.5 } else { 0 })",
        0.1,
        &|x, z| 1. + step(x, 2.) + 0.5 * step(z, -3.),
      ),
      (
        SQUARE,
        "1 + (if uv.x > sin(uv.y * 0.2) * 2 { 1 } else { 0 }) + (if uv.y > sin(uv.x * 0.2) * 2 { \
         0.5 } else { 0 })",
        0.1,
        &|x, z| 1. + step(x, (z * 0.2).sin() * 2.) + 0.5 * step(z, (x * 0.2).sin() * 2.),
      ),
      (
        SQUARE,
        "3 + 0.3 * floor(uv.x * 0.2 + 0.4) + 0.2 * floor(uv.y * 0.2 + 0.1)",
        0.1,
        &|x, z| 3. + 0.3 * (x * 0.2 + 0.4).floor() + 0.2 * (z * 0.2 + 0.1).floor(),
      ),
      (
        SQUARE,
        "1 + (if uv.x > 2 { 1 } else { 0 }) + (if uv.y > -3 { 1 } else { 0 })",
        0.1,
        &|x, z| 1. + step(x, 2.) + step(z, -3.),
      ),
      (
        "path=[vec2(0, 0), vec2(2, 0), vec2(2, 0.25), vec2(0, 0.25)]",
        "0.3 + (if uv.x > 1 + 0.4 * (uv.y - 0.125) { 0.08 } else { 0. }) + (if uv.x > 1 - 0.4 * \
         (uv.y - 0.125) { 0.08 } else { 0. })",
        0.05,
        &|x, z| 0.3 + 0.08 * (step(x, 1. + 0.4 * (z - 0.125)) + step(x, 1. - 0.4 * (z - 0.125))),
      ),
    ];
    for (path, t, tol, f) in cases {
      let src = format!(
        "mesh = embed_path({path}, embed=|uv| uv.x0y, thickness=|p, uv| {t}, tolerance={tol})"
      );
      super::embed_regions::LAST_SKIP.with(|c| c.set(None));
      let m = eval_mesh(&src, true);
      let skip = super::embed_regions::LAST_SKIP.with(|c| c.get());
      assert!(skip.is_none(), "{t}: skipped because {skip:?}");
      assert!(m.vertices.len() < 2000, "{t}: {} verts", m.vertices.len());
      assert_terraced(&m, tol, f);
    }
  }

  // A circle tangent to another jump curve: four regions meet at the touching point, the two
  // wedges either side of it at one level.  No edge may carry more than two walls.
  #[test]
  fn embed_path_region_split_tangent_curves_stay_manifold() {
    let src = format!(
      "mesh = embed_path({SQUARE},
  embed=|uv: vec2| uv.x0y + v3(0, -pow(uv.x * 0.2, 2) + -pow(uv.y * 0.2, 2), 0),
  thickness=|p: vec3, uv: vec2| {{ 2 + (if uv.x > sin(uv.y * 0.2) * 2 {{ 1 }} else {{ 0 }})
    + (if uv.y > cos(uv.x * 0.8) * 2 {{ 0.5 }} else {{ 0 }}) + cos(uv.x * 0.5) * cos(uv.y * 0.5)
    + if distance(uv, v2(0)) < 2 {{ 1 }} else {{ 0 }} }},
  tolerance=0.01)"
    );
    super::embed_regions::LAST_SKIP.with(|c| c.set(None));
    let m = eval_mesh(&src, true);
    let skip = super::embed_regions::LAST_SKIP.with(|c| c.get());
    assert!(skip.is_none(), "skipped because {skip:?}");
    m.check_is_manifold::<true>().expect("watertight");
    assert!(consistent_winding(&m));
  }

  // A pinned `sqrt` branch probed in the sliver between chord and curve goes NaN; the unpinned
  // value takes over there.
  #[test]
  fn synthesized_closures_report_their_role() {
    let ctx = parse_and_eval_program(
      "hs = collect(0..17 -> |i| min(i * 0.5, 1.))\nmesh = embed_path(path=[vec2(0, 0), vec2(2, \
       0), vec2(2, 1), vec2(0, 1)], embed=|p| { h = hs[int(p.x)]; v3(p.x, if p.y > 0.5 { h } else \
       { 0. }, p.y) }, thickness=0.2, tolerance=0.05)",
    )
    .unwrap();
    let reasons: Vec<String> = (ctx.tex_vectorize.reports.borrow().values())
      .filter_map(|r| r.reason.clone())
      .collect();
    let role = "crease guards derived from this closure: ";
    assert!(reasons.iter().any(|r| r.starts_with(role)), "{reasons:?}");
    assert!(reasons.iter().any(|r| !r.contains(role)), "{reasons:?}");
  }

  #[test]
  fn embed_path_region_split_nan_branch_falls_back() {
    let m = eval_mesh(
      r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 1), vec2(0, 1)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=|pos, uv| { d = uv.x - 1 - 0.2 * sin(uv.y * 3)
    if d > 0 { 0.3 + sqrt(d) } else { 0.3 } },
  tolerance=0.02
)
"#,
      true,
    );
    m.check_is_manifold::<true>().expect("watertight");
    assert!(m
      .vertices
      .values()
      .all(|v| v.position.iter().all(|c| c.is_finite())));
  }
}

#[cfg(test)]
mod map_ops_tests {
  use crate::{parse_and_eval_program, seq_as_eager, Value};

  fn int_global(ctx: &crate::EvalCtx, name: &str) -> i64 {
    ctx.get_global(name).unwrap().as_int().unwrap()
  }

  fn eager_global(ctx: &crate::EvalCtx, name: &str) -> Vec<Value> {
    let seq = ctx.get_global(name).unwrap().as_sequence().unwrap();
    seq_as_eager(&*seq).unwrap().inner.to_vec()
  }

  #[test]
  fn keys_values_entries_len_has() {
    let src = r#"
m = { a: 1, b: 2, c: 3 }
ks = keys(m) | collect
vs = values(m) | collect
es = (entries(m) -> |[k, v]| v * 10) | collect
n = len(m)
has_a = has("a", m)
has_z = has("z", m)
has_stored_nil = has("x", { x: nil })
lazy_first = keys(m) | take(1) | collect | len
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    let mut ks: Vec<String> = eager_global(&ctx, "ks")
      .iter()
      .map(|v| v.as_str().unwrap().to_owned())
      .collect();
    ks.sort();
    assert_eq!(ks, ["a", "b", "c"]);

    let mut vs: Vec<i64> = eager_global(&ctx, "vs")
      .iter()
      .map(|v| v.as_int().unwrap())
      .collect();
    vs.sort();
    assert_eq!(vs, [1, 2, 3]);

    let mut es: Vec<i64> = eager_global(&ctx, "es")
      .iter()
      .map(|v| v.as_int().unwrap())
      .collect();
    es.sort();
    assert_eq!(es, [10, 20, 30]);

    assert_eq!(int_global(&ctx, "n"), 3);
    assert!(ctx.get_global("has_a").unwrap().as_bool().unwrap());
    assert!(!ctx.get_global("has_z").unwrap().as_bool().unwrap());
    assert!(ctx.get_global("has_stored_nil").unwrap().as_bool().unwrap());
    assert_eq!(int_global(&ctx, "lazy_first"), 1);
  }

  #[test]
  fn from_entries_roundtrip() {
    let src = r#"
m = from_entries([["a", 1], [2, 20], ["a", 3]])
a = m.a
b = m[2]
rt = { x: 1, y: 2 } | entries | from_entries
rx = rt.x
ry = rt.y
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    assert_eq!(int_global(&ctx, "a"), 3);
    assert_eq!(int_global(&ctx, "b"), 20);
    assert_eq!(int_global(&ctx, "rx"), 1);
    assert_eq!(int_global(&ctx, "ry"), 2);
  }

  #[test]
  fn group_by_basic() {
    let src = r#"
g = 0..10 | group_by(|x| if x % 2 == 0 { "even" } else { "odd" })
evens = g.even | collect
odds = g.odd | collect
n = len(g)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let evens: Vec<i64> = eager_global(&ctx, "evens")
      .iter()
      .map(|v| v.as_int().unwrap())
      .collect();
    let odds: Vec<i64> = eager_global(&ctx, "odds")
      .iter()
      .map(|v| v.as_int().unwrap())
      .collect();
    assert_eq!(evens, [0, 2, 4, 6, 8]);
    assert_eq!(odds, [1, 3, 5, 7, 9]);
    assert_eq!(int_global(&ctx, "n"), 2);
  }

  #[test]
  fn group_by_int_keys() {
    let src = r#"
g = 0..6 | group_by(|x| int(x / 2))
zeros = g[0] | collect
n = len(g)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let zeros: Vec<i64> = eager_global(&ctx, "zeros")
      .iter()
      .map(|v| v.as_int().unwrap())
      .collect();
    assert_eq!(zeros, [0, 1]);
    assert_eq!(int_global(&ctx, "n"), 3);
  }

  #[test]
  fn get_set_update_in() {
    let src = r#"
state = { customers: { alice: { balance: 5 } } }

bal = get_in(["customers", "alice", "balance"], state)
missing = get_in(["customers", "bob", "balance"], state)
defaulted = get_in(["customers", "bob", "balance"], state, 0)
through_non_map = get_in(["customers", "alice", "balance", "deeper"], state, -1)

updated = set_in(["customers", "alice", "balance"], 10, state)
new_bal = get_in(["customers", "alice", "balance"], updated)
old_bal = get_in(["customers", "alice", "balance"], state)

created = set_in(["customers", "bob", "balance"], 7, state)
bob_bal = get_in(["customers", "bob", "balance"], created)
alice_intact = get_in(["customers", "alice", "balance"], created)

incremented = state | update_in(["customers", "alice", "balance"], |b| b + 1)
inc_bal = get_in(["customers", "alice", "balance"], incremented)

with_default = state | update_in(["customers", "bob", "visits"], |v| v + 1, default=0)
visits = get_in(["customers", "bob", "visits"], with_default)
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    assert_eq!(int_global(&ctx, "bal"), 5);
    assert!(ctx.get_global("missing").unwrap().is_nil());
    assert_eq!(int_global(&ctx, "defaulted"), 0);
    assert_eq!(int_global(&ctx, "through_non_map"), -1);
    assert_eq!(int_global(&ctx, "new_bal"), 10);
    assert_eq!(int_global(&ctx, "old_bal"), 5);
    assert_eq!(int_global(&ctx, "bob_bal"), 7);
    assert_eq!(int_global(&ctx, "alice_intact"), 5);
    assert_eq!(int_global(&ctx, "inc_bal"), 6);
    assert_eq!(int_global(&ctx, "visits"), 1);
  }

  #[test]
  fn set_in_through_non_map_errors() {
    assert!(parse_and_eval_program(r#"set_in(["a", "b"], 1, { a: 5 })"#).is_err());
  }

  #[test]
  fn entry_api_accumulation_pattern() {
    let src = r#"
levels = [3, 1, 3, 2, 1, 3]
  | fold({}, |acc, x| acc | update_in([x], |vals| append(x * 10, vals), default=[]))
threes = levels[3] | collect | len
ones = levels[1] | collect | len
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    assert_eq!(int_global(&ctx, "threes"), 3);
    assert_eq!(int_global(&ctx, "ones"), 2);
  }
}

#[cfg(test)]
mod mat4_tests {
  use crate::{parse_and_eval_program, EvalCtx, Vec3};

  fn vec3_global(ctx: &EvalCtx, name: &str) -> Vec3 {
    *ctx
      .get_global(name)
      .unwrap_or_else(|| panic!("no global `{name}`"))
      .as_vec3()
      .unwrap_or_else(|| panic!("global `{name}` is not a vec3"))
  }

  fn assert_vec3(ctx: &EvalCtx, name: &str, expected: [f32; 3]) {
    let actual = vec3_global(ctx, name);
    let expected = Vec3::new(expected[0], expected[1], expected[2]);
    assert!(
      (actual - expected).norm() < 1e-4,
      "`{name}`: expected {expected:?}, got {actual:?}"
    );
  }

  #[test]
  fn test_mat4_compose_and_transform_point() {
    // `t` moves +10 along x; `r` is a quarter turn about y, which maps (1,0,0) -> (0,0,-1).
    let src = r#"
t = mat4() | trans(v3(10, 0, 0))
r = mat4() | rot(v3(0, pi/2, 0))

// `a * b` applies `b` first, so `t * r` rotates then translates.
rotate_then_move = (t * r) * v3(1, 0, 0)
move_then_rotate = (r * t) * v3(1, 0, 0)
composed = compose_transforms([t, r]) * v3(1, 0, 0)
empty_compose = compose_transforms([]) * v3(3, 4, 5)

identity = mat4() * v3(3, 4, 5)
point = transform_point(t, v3(1, 0, 0))
dir = transform_dir(t, v3(1, 0, 0))
roundtrip = inverse(t) * (t * v3(2, 3, 4))

explicit = mat4(1, 0, 0, 7, 0, 1, 0, 8, 0, 0, 1, 9, 0, 0, 0, 1) * v3(0, 0, 0)
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    assert_vec3(&ctx, "rotate_then_move", [10., 0., -1.]);
    assert_vec3(&ctx, "move_then_rotate", [0., 0., -11.]);
    assert_vec3(&ctx, "composed", [10., 0., -1.]);
    assert_vec3(&ctx, "empty_compose", [3., 4., 5.]);
    assert_vec3(&ctx, "identity", [3., 4., 5.]);
    assert_vec3(&ctx, "point", [11., 0., 0.]);
    // `transform_dir` uses w=0, so the translation drops out.
    assert_vec3(&ctx, "dir", [1., 0., 0.]);
    assert_vec3(&ctx, "roundtrip", [2., 3., 4.]);
    // Row-major, so the translation column is the 4th element of each of the first three rows.
    assert_vec3(&ctx, "explicit", [7., 8., 9.]);
  }

  /// `*` is not uniformly associative once mat4 is involved: `mat4 * vec3` is an affine point
  /// transform, so `(M * v) * 2` != `M * (v * 2)` whenever `M` translates.  The optimizer's
  /// associative-literal-chain fold hoists literals across a non-literal operand and would happily
  /// make that rewrite without a type check on the operand it reassociates across.
  #[test]
  fn test_assoc_fold_does_not_reassociate_across_mat4() {
    let src = r#"
scale_after = |m: mat4| (m * v3(1, 0, 0)) * 2
scale_before = |m: mat4| m * (v3(1, 0, 0) * 2)
// Same thing with no type annotation, so inference reports the operand as unknown rather than mat4.
scale_after_untyped = |m| (m * v3(1, 0, 0)) * 2

t = mat4() | trans(v3(10, 0, 0))
after = scale_after(t)
before = scale_before(t)
after_untyped = scale_after_untyped(t)
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    // (10+1, 0, 0) * 2
    assert_vec3(&ctx, "after", [22., 0., 0.]);
    // 10 + (1*2)
    assert_vec3(&ctx, "before", [12., 0., 0.]);
    assert_vec3(&ctx, "after_untyped", [22., 0., 0.]);
  }

  #[test]
  fn test_transform_normal_under_nonuniform_scale() {
    // Inverse-transpose of diag(2,1,1) is diag(0.5,1,1), so the normal tilts toward +y.
    let src = r#"
s = mat4() | scale(v3(2, 1, 1))
n = transform_normal(s, normalize(v3(1, 1, 0)))
// A plain direction transform would tilt it the other way.
d = normalize(transform_dir(s, normalize(v3(1, 1, 0))))
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    assert_vec3(&ctx, "n", [0.44721, 0.89443, 0.]);
    assert_vec3(&ctx, "d", [0.89443, 0.44721, 0.]);
  }

  /// Builds a torus by revolving a translated circle with transform matrices, and checks it against
  /// the closed-form parameterization.  Note the negated `sin(theta)` on z: `rot` uses nalgebra's
  /// Tait-Bryan convention, where a +y rotation maps (1,0,0) to (cos, 0, -sin).
  #[test]
  fn test_torus_via_transforms_matches_closed_form() {
    let src = r#"
major_r = 2
minor_r = 0.5

theta = 0.7
phi = 1.3

ring_pt = v3(cos(phi) * minor_r, sin(phi) * minor_r, 0)
via_transform = (mat4() | trans(v3(major_r, 0, 0)) | rot_global(v3(0, theta, 0))) * ring_pt

r = major_r + minor_r * cos(phi)
closed_form = v3(r * cos(theta), minor_r * sin(phi), -r * sin(theta))

torus = parametric_surface(
  u_res=24, v_res=12, u_closed=true, v_closed=true, flip_normals=true,
  generator=|u, v| {
    ring = v3(cos(v * tau) * minor_r, sin(v * tau) * minor_r, 0)
    (mat4() | trans(v3(major_r, 0, 0)) | rot_global(v3(0, u * tau, 0))) * ring
  }
)
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    let via_transform = vec3_global(&ctx, "via_transform");
    let closed_form = vec3_global(&ctx, "closed_form");
    assert!(
      (via_transform - closed_form).norm() < 1e-5,
      "transform torus {via_transform:?} != closed form {closed_form:?}"
    );

    let torus = ctx.get_global("torus").unwrap();
    let torus = torus.as_mesh().unwrap();
    torus
      .mesh
      .check_is_manifold::<true>()
      .expect("torus is not a valid 2-manifold");

    let (mut r_max, mut y_max) = (0f32, 0f32);
    for v in torus.mesh.vertices.values() {
      let p = v.position;
      r_max = r_max.max((p.x * p.x + p.z * p.z).sqrt());
      y_max = y_max.max(p.y.abs());
    }
    assert!(
      (r_max - 2.5).abs() < 1e-3,
      "expected outer radius 2.5, got {r_max}"
    );
    assert!(
      (y_max - 0.5).abs() < 1e-3,
      "expected half-height 0.5, got {y_max}"
    );
  }

  #[test]
  fn test_rot_axis() {
    let src = r#"
// A quarter turn about +y maps (1,0,0) -> (0,0,-1) under nalgebra's Tait-Bryan convention, so
// `rot_axis` about +y must agree with `rot`.  The axis is auto-normalized.
axis_y = rot_axis(v3(0, 5, 0), pi/2, v3(1, 0, 0))
via_rot = rot(v3(0, pi/2, 0), v3(1, 0, 0))
via_mat = (mat4() | rot_axis(v3(0, 1, 0), pi/2)) * v3(1, 0, 0)

// Rotating about the axis you're already on is a no-op.
axis_self = rot_axis(v3(1, 1, 1), 1.234, normalize(v3(1, 1, 1)))
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    assert_vec3(&ctx, "axis_y", [0., 0., -1.]);
    assert_vec3(&ctx, "via_rot", [0., 0., -1.]);
    assert_vec3(&ctx, "via_mat", [0., 0., -1.]);

    let axis_self = vec3_global(&ctx, "axis_self");
    let expected = Vec3::new(1., 1., 1.).normalize();
    assert!(
      (axis_self - expected).norm() < 1e-5,
      "rotating about its own axis moved the point: {axis_self:?}"
    );

    let err = parse_and_eval_program("out = rot_axis(v3(0, 0, 0), 1, v3(1, 0, 0))").unwrap_err();
    assert!(
      format!("{err}").contains("non-zero"),
      "expected a zero-axis error, got: {err}"
    );
  }

  #[test]
  fn test_rot_on_2d_points() {
    let src = r#"
// One rotation axis in 2D, so a single angle in radians.  CCW.
quarter = rot(pi/2, v2(1, 0))
// A bare point has no frame, so the global variant agrees.
global = rot_global(pi/2, v2(1, 0))
half = rot(pi, v2(1, 0))
// Matches the `v2(cos a, sin a)` angle convention.
from_angle = rot(0.7, v2(1, 0))
expected = v2(cos(0.7), sin(0.7))
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    let vec2_global = |name: &str| *ctx.get_global(name).unwrap().as_vec2().unwrap();
    for name in ["quarter", "global"] {
      let p = vec2_global(name);
      assert!(
        p.x.abs() < 1e-5 && (p.y - 1.).abs() < 1e-5,
        "`{name}` should map (1,0) to (0,1), got {p:?}"
      );
    }
    let half = vec2_global("half");
    assert!(
      (half.x + 1.).abs() < 1e-5 && half.y.abs() < 1e-5,
      "half turn should map (1,0) to (-1,0), got {half:?}"
    );
    assert!((vec2_global("from_angle") - vec2_global("expected")).norm() < 1e-6);
  }

  #[test]
  fn test_rot_local_alias_and_sin_vec2() {
    let src = r#"
spun = box(1, 1, 1) | trans(v3(0, 0, -2)) | rot_local(v3(pi/2, 0, 0))
s = sin(v2(0, pi/2))
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    // `rot_around_center` keeps the world-space position.
    let spun = ctx.get_global("spun").unwrap();
    let pos = spun.as_mesh().unwrap().transform.column(3).xyz();
    assert!(
      (pos - Vec3::new(0., 0., -2.)).norm() < 1e-5,
      "rot_local should spin in place, got position {pos:?}"
    );

    let s = ctx.get_global("s").unwrap();
    let s = s.as_vec2().unwrap();
    assert!(
      s.x.abs() < 1e-6 && (s.y - 1.).abs() < 1e-6,
      "sin(vec2): {s:?}"
    );
  }

  #[test]
  fn test_mat4_rejects_malformed_arg_counts() {
    // The zero-arg identity signature must not swallow calls that under-fill the
    // 16-element form; those curry into partial applications like any other builtin.
    for src in [
      "out = mat4(1, 2, 3)",
      "out = mat4(1)",
      "out = mat4(1, 0, 0, 7, 0, 1, 0, 8, 0, 0, 1, 9, 0, 0, 0)",
    ] {
      let ctx = parse_and_eval_program(src).unwrap();
      let out = ctx.get_global("out").unwrap();
      assert!(
        matches!(out, crate::Value::Callable(_)),
        "`{src}` should partially apply, got: {out:?}"
      );
    }

    // The valid forms still resolve.
    let ctx = parse_and_eval_program(
      "ident = mat4() * v3(3, 4, 5)\nfull = mat4(1, 0, 0, 7, 0, 1, 0, 8, 0, 0, 1, 9, 0, 0, 0, 1) \
       * v3(0, 0, 0)",
    )
    .unwrap();
    assert_vec3(&ctx, "ident", [3., 4., 5.]);
    assert_vec3(&ctx, "full", [7., 8., 9.]);
  }

  #[test]
  fn test_rot_accepts_bare_points() {
    let src = r#"
euler = rot(v3(0, pi/2, 0), v3(1, 0, 0))
comps = rot(0, pi/2, 0, v3(1, 0, 0))
// A bare point has no frame of its own, so the global variant matches.
global = rot_global(v3(0, pi/2, 0), v3(1, 0, 0))
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    for name in ["euler", "comps", "global"] {
      assert_vec3(&ctx, name, [0., 0., -1.]);
    }
  }

  #[test]
  fn test_transform_normal_rejects_degenerate_normal() {
    let err = parse_and_eval_program("out = transform_normal(mat4(), v3(0, 0, 0))").unwrap_err();
    assert!(
      format!("{err}").contains("degenerate"),
      "expected a degenerate-normal error, got: {err}"
    );
  }

  #[test]
  fn test_transform_builtins_agree_between_mesh_and_mat4() {
    // The same chain applied to a mesh and to a bare mat4 must produce the same matrix.
    let src = r#"
// `look_at` and `align` take their subject first, so they're called positionally rather than piped.
chain = |x| align(v3(0, 1, 0), look_at(x | trans(v3(1, 2, 3)) | rot(v3(0.3, 0.4, 0.5)) | scale(v3(2, 1, 0.5)) | trans_global(v3(-1, 0, 4)) | rot_around_center(v3(0, 0.2, 0)), v3(5, 5, 5)))

m = chain(mat4())
mesh = chain(box(1, 1, 1))
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    let m = ctx.get_global("m").unwrap();
    let m = m.as_mat4().unwrap();
    let mesh = ctx.get_global("mesh").unwrap();
    let mesh_transform = mesh.as_mesh().unwrap().transform;
    assert!(
      (m - mesh_transform).norm() < 1e-5,
      "mat4 chain {m:?} != mesh transform {mesh_transform:?}"
    );
  }
}
