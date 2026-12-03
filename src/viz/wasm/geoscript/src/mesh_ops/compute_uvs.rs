use crate::ValueMap;
use std::{
  cell::RefCell,
  f32::consts::TAU,
  hash::{Hash, Hasher},
  rc::Rc,
  str::FromStr,
};

use fxhash::FxHashMap;
use mesh::{
  attrs::{self, tangent_channel, uv_channel},
  csg::Plane,
  linked_mesh::{mesh_flags, Vec3},
  slotmap_utils::vkey,
  LinkedMesh, OwnedIndexedMesh,
};
use nalgebra::Matrix3;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

use crate::{ErrorStack, ManifoldHandle, MeshHandle, Value};

pub(crate) fn orthonormal_basis(normal: Vec3) -> (Vec3, Vec3) {
  Plane { normal, w: 0. }.compute_basis()
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(module = "src/geoscript/uvUnwrap")]
extern "C" {
  fn unwrap_uvs(
    verts: &[f32],
    indices: &[u32],
    n_cones: u32,
    flatten_to_disk: bool,
    map_to_sphere: bool,
    align_up: &str,
    align_fallback: &str,
    align_axis: &str,
  ) -> String;
  fn uv_unwrap_get_verts() -> Vec<f32>;
  fn uv_unwrap_get_indices() -> Vec<u32>;
  fn uv_unwrap_get_uvs() -> Vec<f32>;
  fn uv_unwrap_get_tangents() -> Vec<f32>;
  fn uv_unwrap_get_src() -> Vec<u32>;
  pub fn get_uv_unwrap_loaded() -> bool;
}

#[cfg(not(target_arch = "wasm32"))]
pub fn get_uv_unwrap_loaded() -> bool {
  false
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(module = "src/geoscript/uvSolvers")]
extern "C" {
  fn uv_solvers_tube(
    verts: &[f32],
    indices: &[u32],
    scale: f32,
    sharp_threshold_rad: f32,
    caps: bool,
    cap_angle_rad: f32,
    cap_max_span: f64,
    cap_alignment: f64,
    normalize_v: bool,
    seam_straightness: f64,
    detwist: bool,
  ) -> String;
  fn uv_solvers_strip(
    verts: &[f32],
    indices: &[u32],
    scale: f32,
    sharp_threshold_rad: f32,
    strip_angle_rad: f32,
    layout: u8,
    u_mode: u8,
    planar_fallback: bool,
  ) -> String;
  fn uv_solvers_get_verts() -> Vec<f32>;
  fn uv_solvers_get_indices() -> Vec<u32>;
  fn uv_solvers_get_uvs() -> Vec<f32>;
  fn uv_solvers_get_tangents() -> Vec<f32>;
  fn uv_solvers_get_src() -> Vec<u32>;
  pub fn uv_solvers_get_is_loaded() -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UvType {
  Auto,
  Unwrap,
  Disk,
  Sphere,
  Planar,
  Cylindrical,
  Tube,
  Strip,
  Toroidal,
}

impl UvType {
  pub fn canonical_name(&self) -> &'static str {
    match self {
      UvType::Auto => "auto",
      UvType::Unwrap => "unwrap",
      UvType::Disk => "disk",
      UvType::Sphere => "sphere",
      UvType::Planar => "planar",
      UvType::Cylindrical => "cylindrical",
      UvType::Tube => "tube",
      UvType::Strip => "strip",
      UvType::Toroidal => "toroidal",
    }
  }
}

impl FromStr for UvType {
  type Err = ErrorStack;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s.to_lowercase().as_str() {
      "auto" => Ok(UvType::Auto),
      "unwrap" | "conformal" | "atlas" => Ok(UvType::Unwrap),
      "disk" => Ok(UvType::Disk),
      "sphere" | "spherical" => Ok(UvType::Sphere),
      "planar" | "plane" => Ok(UvType::Planar),
      "cylindrical" | "cylinder" => Ok(UvType::Cylindrical),
      "tube" | "pipe" => Ok(UvType::Tube),
      "strip" | "trim" => Ok(UvType::Strip),
      "toroidal" | "torus" => Ok(UvType::Toroidal),
      _ => Err(ErrorStack::new(format!(
        "Invalid `type` for `compute_uvs`: {s:?}.  Expected one of: auto, unwrap, disk, sphere, \
         planar, cylindrical, tube, strip, toroidal"
      ))),
    }
  }
}

pub fn compute_uvs(
  mesh: &MeshHandle,
  uv_type: UvType,
  scale: f32,
  n_cones: u32,
  sharp_threshold_rad: f32,
  options: Option<&ValueMap>,
) -> Result<MeshHandle, ErrorStack> {
  match uv_type {
    UvType::Planar => planar_uvs(mesh, scale),
    UvType::Cylindrical => cylindrical_uvs(mesh, scale, sharp_threshold_rad, options),
    UvType::Tube => tube_uvs(mesh, scale, sharp_threshold_rad, options),
    UvType::Strip => strip_uvs(mesh, scale, sharp_threshold_rad, options),
    UvType::Toroidal => Err(ErrorStack::new(
      "`compute_uvs(type='toroidal')` (closed genus-1) is not yet implemented; for a capped \
       tube-like mesh use type='tube'",
    )),
    UvType::Auto | UvType::Unwrap | UvType::Disk | UvType::Sphere => {
      bff_uvs(mesh, uv_type, scale, n_cones, sharp_threshold_rad, options)
    }
  }
}

/// Effective `compute_uvs` params as carried by a `UvParams` control
/// (`compute_uvs(name=...)`).  The control value is a nested map mirroring the builtin's
/// own args: `{ type, scale, n_cones, options }`.
pub struct UvParams {
  pub ty: UvType,
  pub scale: f32,
  pub n_cones: i64,
  pub options: Option<Rc<ValueMap>>,
}

impl UvParams {
  pub fn to_map_value(&self) -> Value {
    let mut map = ValueMap::default();
    map.insert(
      "type".to_owned(),
      Value::String(self.ty.canonical_name().to_owned()),
    );
    map.insert("scale".to_owned(), Value::Float(self.scale));
    map.insert("n_cones".to_owned(), Value::Int(self.n_cones));
    if let Some(options) = &self.options {
      map.insert("options".to_owned(), Value::Map(Rc::clone(options)));
    }
    Value::Map(Rc::new(map))
  }

  /// Content hash for the solve memo.  `None` for an option value this doesn't know how to
  /// hash, which skips memoization rather than risking a key collision between distinct params.
  pub fn hash_into(&self, hasher: &mut impl Hasher) -> Option<()> {
    self.ty.canonical_name().hash(hasher);
    self.scale.to_bits().hash(hasher);
    self.n_cones.hash(hasher);
    let Some(options) = self.options.as_ref() else {
      return Some(());
    };
    // `FxHashMap` iteration order isn't a function of contents alone
    let mut keys: Vec<&str> = options.keys().map(String::as_str).collect();
    keys.sort_unstable();
    for key in keys {
      key.hash(hasher);
      match &options[key] {
        Value::Nil => 0u8.hash(hasher),
        Value::Bool(v) => (1u8, v).hash(hasher),
        Value::Int(v) => (2u8, v).hash(hasher),
        Value::Float(v) => (3u8, v.to_bits()).hash(hasher),
        Value::String(v) => (4u8, v).hash(hasher),
        _ => return None,
      }
    }
    Some(())
  }

  /// Strict parse of an injected control value; `None` on any malformed/missing field so
  /// stale stored values degrade to the source defaults instead of erroring.
  pub fn from_map(map: &ValueMap) -> Option<Self> {
    let ty = UvType::from_str(map.get("type")?.as_str()?).ok()?;
    let scale = map.get("scale")?.as_float()?;
    let n_cones = map.get("n_cones").and_then(|v| v.as_int()).unwrap_or(0);
    let options = match map.get("options") {
      Some(Value::Map(m)) => Some(Rc::clone(m)),
      Some(Value::Nil) | None => None,
      Some(_) => return None,
    };
    Some(UvParams {
      ty,
      scale,
      n_cones,
      options,
    })
  }
}

/// Option keys each `type` family's parser accepts; used to drop stale cross-type options
/// when a control value crosses the wire.
fn family_option_keys(ty: UvType) -> &'static [&'static str] {
  match ty {
    UvType::Auto | UvType::Unwrap | UvType::Disk | UvType::Sphere => {
      &["up", "fallback", "axis", "pre_split"]
    }
    UvType::Planar | UvType::Toroidal => &[],
    UvType::Cylindrical => &["normalize_v"],
    UvType::Tube => &[
      "caps",
      "cap_angle",
      "cap_max_span",
      "cap_alignment",
      "normalize_v",
      "seam_straightness",
      "detwist",
    ],
    UvType::Strip => &["strip_angle", "layout", "u_mode", "fallback"],
  }
}

/// Flat wire form of a `UvParams` control value; travels as `str_value` JSON on
/// `GizmoValueWire` since the float lane can't carry strings or nested maps.
#[derive(nanoserde::DeJson, nanoserde::SerJson, Default)]
pub struct UvParamsWire {
  #[nserde(rename = "type")]
  pub ty: String,
  pub scale: f32,
  pub n_cones: i64,
  pub up: Option<String>,
  pub fallback: Option<String>,
  pub axis: Option<String>,
  pub pre_split: Option<bool>,
  pub normalize_v: Option<bool>,
  pub caps: Option<String>,
  pub cap_angle: Option<f32>,
  pub cap_max_span: Option<f32>,
  pub cap_alignment: Option<f32>,
  pub seam_straightness: Option<f32>,
  pub detwist: Option<bool>,
  pub strip_angle: Option<f32>,
  pub layout: Option<String>,
  pub u_mode: Option<String>,
}

pub fn uv_params_value_from_wire_json(json: &str) -> Result<Value, ErrorStack> {
  use nanoserde::DeJson;
  let wire = UvParamsWire::deserialize_json(json)
    .map_err(|err| ErrorStack::new(format!("invalid uv_params control JSON: {err}")))?;
  let ty = UvType::from_str(&wire.ty)?;
  let mut options = ValueMap::default();
  for key in family_option_keys(ty) {
    let val = match *key {
      "up" => wire.up.clone().map(Value::String),
      "fallback" => wire.fallback.clone().map(Value::String),
      "axis" => wire.axis.clone().map(Value::String),
      "pre_split" => wire.pre_split.map(Value::Bool),
      "normalize_v" => wire.normalize_v.map(Value::Bool),
      "caps" => wire.caps.clone().map(Value::String),
      "cap_angle" => wire.cap_angle.map(Value::Float),
      "cap_max_span" => wire.cap_max_span.map(Value::Float),
      "cap_alignment" => wire.cap_alignment.map(Value::Float),
      "seam_straightness" => wire.seam_straightness.map(Value::Float),
      "detwist" => wire.detwist.map(Value::Bool),
      "strip_angle" => wire.strip_angle.map(Value::Float),
      "layout" => wire.layout.clone().map(Value::String),
      "u_mode" => wire.u_mode.clone().map(Value::String),
      _ => unreachable!(),
    };
    if let Some(val) = val {
      options.insert((*key).to_owned(), val);
    }
  }
  Ok(
    UvParams {
      ty,
      scale: wire.scale,
      n_cones: wire.n_cones,
      options: if options.is_empty() {
        None
      } else {
        Some(Rc::new(options))
      },
    }
    .to_map_value(),
  )
}

/// Wire JSON for a `UvParams` control's `current_value`, for the host's control editor.
pub fn uv_params_control_value_json(v: &Value) -> Option<String> {
  use nanoserde::SerJson;
  let map = v.as_map()?;
  let params = UvParams::from_map(map)?;
  let mut wire = UvParamsWire {
    ty: params.ty.canonical_name().to_owned(),
    scale: params.scale,
    n_cones: params.n_cones,
    ..Default::default()
  };
  if let Some(options) = &params.options {
    for key in family_option_keys(params.ty) {
      let Some(val) = options.get(*key) else {
        continue;
      };
      match *key {
        "up" => wire.up = val.as_str().map(str::to_owned),
        "fallback" => wire.fallback = val.as_str().map(str::to_owned),
        "axis" => wire.axis = val.as_str().map(str::to_owned),
        "pre_split" => wire.pre_split = val.as_bool(),
        "normalize_v" => wire.normalize_v = val.as_bool(),
        // source form allows bool caps; normalize to the string form
        "caps" => {
          wire.caps = val.as_str().map(str::to_owned).or_else(|| {
            val
              .as_bool()
              .map(|b| if b { "auto" } else { "none" }.to_owned())
          })
        }
        "cap_angle" => wire.cap_angle = val.as_float(),
        "cap_max_span" => wire.cap_max_span = val.as_float(),
        "cap_alignment" => wire.cap_alignment = val.as_float(),
        "seam_straightness" => wire.seam_straightness = val.as_float(),
        "detwist" => wire.detwist = val.as_bool(),
        "strip_angle" => wire.strip_angle = val.as_float(),
        "layout" => wire.layout = val.as_str().map(str::to_owned),
        "u_mode" => wire.u_mode = val.as_str().map(str::to_owned),
        _ => unreachable!(),
      }
    }
  }
  Some(wire.serialize_json())
}

struct UvAlign {
  #[allow(dead_code)]
  up: String,
  #[allow(dead_code)]
  fallback: String,
  #[allow(dead_code)]
  axis: String,
}

const ALIGN_AXES: &[&str] = &["+x", "-x", "+y", "-y", "+z", "-z"];
const ALIGN_UV_AXES: &[&str] = &["+v", "+u", "-v", "-u"];

fn parse_align_options(options: Option<&ValueMap>) -> Result<Option<UvAlign>, ErrorStack> {
  let Some(map) = options else { return Ok(None) };
  let mut up = None;
  let mut fallback = "-z".to_owned();
  let mut axis = "+v".to_owned();
  for (key, val) in map {
    let parse = |allowed: &[&str]| -> Result<String, ErrorStack> {
      val
        .as_str()
        .map(|s| s.to_lowercase())
        .filter(|s| allowed.contains(&s.as_str()))
        .ok_or_else(|| {
          ErrorStack::new(format!(
            "`compute_uvs` option `{key}` must be one of {allowed:?}"
          ))
        })
    };
    match key.as_str() {
      "up" => up = Some(parse(ALIGN_AXES)?),
      "fallback" => fallback = parse(ALIGN_AXES)?,
      "axis" => axis = parse(ALIGN_UV_AXES)?,
      // read by `bff_uvs`
      "pre_split" => (),
      _ => {
        return Err(ErrorStack::new(format!(
          "Unknown option {key:?} for `compute_uvs` BFF types; supported options: `up`, \
           `fallback`, `axis`, `pre_split`"
        )))
      }
    }
  }
  let Some(up) = up else { return Ok(None) };
  if up[1..] == fallback[1..] {
    return Err(ErrorStack::new(
      "`compute_uvs` options `up` and `fallback` must not be parallel",
    ));
  }
  Ok(Some(UvAlign { up, fallback, axis }))
}

#[cfg(target_arch = "wasm32")]
fn verify_uv_unwrap_loaded() -> Result<(), ErrorStack> {
  crate::or_async_dep_bit(crate::DEP_BIT_UV_UNWRAP);
  if get_uv_unwrap_loaded() {
    Ok(())
  } else {
    Err(ErrorStack::new_uninitialized_module("uv_unwrap"))
  }
}

#[cfg(target_arch = "wasm32")]
fn verify_uv_solvers_loaded() -> Result<(), ErrorStack> {
  crate::or_async_dep_bit(crate::DEP_BIT_UV_SOLVERS);
  if uv_solvers_get_is_loaded() {
    Ok(())
  } else {
    Err(ErrorStack::new_uninitialized_module("uv_solvers"))
  }
}

#[cfg(target_arch = "wasm32")]
fn bff_uvs(
  mesh: &MeshHandle,
  uv_type: UvType,
  scale: f32,
  n_cones: u32,
  sharp_threshold_rad: f32,
  options: Option<&ValueMap>,
) -> Result<MeshHandle, ErrorStack> {
  verify_uv_unwrap_loaded()?;
  let align = parse_align_options(options)?;
  let (align_up, align_fallback, align_axis) = align.as_ref().map_or(("", "", ""), |a| {
    (a.up.as_str(), a.fallback.as_str(), a.axis.as_str())
  });

  let (flatten_to_disk, map_to_sphere) = match uv_type {
    UvType::Disk => (true, false),
    UvType::Sphere => (false, true),
    _ => (false, false),
  };

  let pre_split = match options.and_then(|m| m.get("pre_split")) {
    None => true,
    Some(v) => v
      .as_bool()
      .ok_or_else(|| ErrorStack::new("`compute_uvs` option `pre_split` must be a bool"))?,
  };

  // Drop degenerate faces: BFF's cotangent-Laplacian divides by triangle area, so a zero-area
  // sliver (common out of CSG) would inject NaN into the conformal solve.
  //
  // `pre_split` mirrors the render pipeline's export sequence exactly (weld, mark sharp,
  // split): creases become mesh boundaries the conformal solve can cut islands along, and
  // coincident-but-unwelded verts (CSG seams, `join`ed parts) fuse before those cuts.
  // The consuming finalize skips the edge-topology rebuild — the clone is thrown away.
  let raw = if pre_split {
    let mut split = (*mesh.mesh).clone();
    if !split.has_flag(mesh_flags::NO_WELD) {
      split.merge_vertices_by_distance(0.0001);
    }
    split.mark_edge_sharpness(sharp_threshold_rad);
    split.separate_normals_and_finalize(false, false, false)
  } else {
    mesh.mesh.to_raw_indexed(false, false, false)
  };
  let err = unwrap_uvs(
    &raw.vertices,
    &indices_u32(&raw),
    n_cones,
    flatten_to_disk,
    map_to_sphere,
    align_up,
    align_fallback,
    align_axis,
  );
  if !err.is_empty() {
    return Err(ErrorStack::new(format!(
      "`compute_uvs` BFF unwrap failed: {err}"
    )));
  }

  let solved = Solved {
    verts: uv_unwrap_get_verts(),
    indices: uv_unwrap_get_indices(),
    uvs: uv_unwrap_get_uvs(),
    tangents: uv_unwrap_get_tangents(),
    src: uv_unwrap_get_src(),
  };
  Ok(rebuild_split_mesh(
    mesh,
    &raw,
    &solved,
    scale,
    sharp_threshold_rad,
  ))
}

fn indices_u32(raw: &OwnedIndexedMesh) -> Vec<u32> {
  raw.indices.iter().map(|&i| i as u32).collect()
}

/// A solver's flat output.  Solvers only ever cut and duplicate, so `src` names the vertex of the
/// solver's input that each output vertex is a copy of.
struct Solved {
  verts: Vec<f32>,
  indices: Vec<u32>,
  uvs: Vec<f32>,
  tangents: Vec<f32>,
  src: Vec<u32>,
}

#[cfg(target_arch = "wasm32")]
fn uv_solvers_output() -> Solved {
  Solved {
    verts: uv_solvers_get_verts(),
    indices: uv_solvers_get_indices(),
    uvs: uv_solvers_get_uvs(),
    tangents: uv_solvers_get_tangents(),
    src: uv_solvers_get_src(),
  }
}

#[cfg(not(target_arch = "wasm32"))]
impl From<uv_solvers::FlatUvMesh> for Solved {
  fn from(flat: uv_solvers::FlatUvMesh) -> Self {
    Solved {
      verts: flat.verts,
      indices: flat.indices,
      uvs: flat.uvs,
      tangents: flat.tangents,
      src: flat.src,
    }
  }
}

/// Rebuilds a solver's flat output into a `MeshHandle`: recomputes shading normals with sharp-edge
/// splitting (same as the render pipeline's finalize) but WITHOUT the merge-by-distance that would
/// weld the solver's coincident UV-seam duplicates.  `raw` is what the solver was given; its other
/// attributes are copied across through `Solved::src`, and
/// `separate_vertices_and_compute_normals` then clones every channel onto split verts.
fn rebuild_split_mesh(
  src: &MeshHandle,
  raw: &OwnedIndexedMesh,
  solved: &Solved,
  uv_scale: f32,
  sharp_threshold_rad: f32,
) -> MeshHandle {
  let mut out = LinkedMesh::from_raw_indexed(&solved.verts, &solved.indices, None, None);
  for attr in &raw.attrs {
    if attr.name == attrs::UV || attr.name == attrs::TANGENT {
      continue;
    }
    let mut ch = src.mesh.vertex_channels[&attr.name].empty_like();
    for (i, &from) in solved.src.iter().enumerate() {
      let mut v = [0.; 4];
      v[..attr.arity].copy_from_slice(&attr.data[from as usize * attr.arity..][..attr.arity]);
      ch.set(vkey(i as u32 + 1, 1), v);
    }
    out.vertex_channels.insert(attr.name.clone(), ch);
  }
  attach_uv_tangent(&mut out, &solved.uvs, Some(&solved.tangents), uv_scale);
  super::sharp_edges::carry_sharp_chains(&src.mesh, &mut out);
  out.mark_edge_sharpness(sharp_threshold_rad);
  out.separate_vertices_and_compute_normals();
  out.flags |= mesh_flags::NO_WELD;

  MeshHandle {
    mesh: Rc::new(out),
    transform: src.transform,
    manifold_handle: Rc::new(ManifoldHandle::new(0)),
    aabb: RefCell::new(None),
    bvh: RefCell::new(None),
    material: src.material.clone(),
  }
}

struct TubeOptions {
  caps: bool,
  cap_angle_rad: Option<f32>,
  cap_max_span: f64,
  cap_alignment: f64,
  normalize_v: bool,
  seam_straightness: f64,
  detwist: bool,
}

fn parse_tube_options(options: Option<&ValueMap>) -> Result<TubeOptions, ErrorStack> {
  let mut out = TubeOptions {
    caps: true,
    cap_angle_rad: None,
    cap_max_span: 0.15,
    cap_alignment: 0.6,
    normalize_v: false,
    seam_straightness: 8.,
    detwist: true,
  };
  let Some(map) = options else { return Ok(out) };
  for (key, val) in map {
    match key.as_str() {
      "caps" => {
        out.caps = match (val.as_str(), val.as_bool()) {
          (Some("auto"), _) => true,
          (Some("none"), _) => false,
          (None, Some(b)) => b,
          _ => {
            return Err(ErrorStack::new(
              "`compute_uvs` option `caps` must be 'auto', 'none', or a boolean",
            ))
          }
        }
      }
      "cap_angle" => {
        let deg = val.as_float().ok_or_else(|| {
          ErrorStack::new("`compute_uvs` option `cap_angle` must be a number (degrees)")
        })?;
        out.cap_angle_rad = Some(deg.to_radians());
      }
      "cap_max_span" => {
        out.cap_max_span = val
          .as_float()
          .ok_or_else(|| ErrorStack::new("`compute_uvs` option `cap_max_span` must be a number"))?
          as f64;
      }
      "cap_alignment" => {
        out.cap_alignment = val
          .as_float()
          .ok_or_else(|| ErrorStack::new("`compute_uvs` option `cap_alignment` must be a number"))?
          as f64;
      }
      "normalize_v" => {
        out.normalize_v = val
          .as_bool()
          .ok_or_else(|| ErrorStack::new("`compute_uvs` option `normalize_v` must be a boolean"))?;
      }
      "seam_straightness" => {
        out.seam_straightness = val.as_float().ok_or_else(|| {
          ErrorStack::new("`compute_uvs` option `seam_straightness` must be a number")
        })? as f64;
      }
      "detwist" => {
        out.detwist = val
          .as_bool()
          .ok_or_else(|| ErrorStack::new("`compute_uvs` option `detwist` must be a boolean"))?;
      }
      _ => {
        return Err(ErrorStack::new(format!(
          "Unknown option {key:?} for `compute_uvs(type='tube')`; supported options: `caps`, \
           `cap_angle`, `cap_max_span`, `cap_alignment`, `normalize_v`, `seam_straightness`, \
           `detwist`"
        )))
      }
    }
  }
  Ok(out)
}

/// Layout/u_mode use the same u8 encoding as `uv_solvers::{Layout, UMode}::from_u8`.
struct StripOptions {
  strip_angle_rad: Option<f32>,
  layout: u8,
  u_mode: u8,
  planar_fallback: bool,
}

fn parse_strip_options(options: Option<&ValueMap>) -> Result<StripOptions, ErrorStack> {
  let mut out = StripOptions {
    strip_angle_rad: None,
    layout: 0,
    u_mode: 0,
    planar_fallback: true,
  };
  let Some(map) = options else { return Ok(out) };
  for (key, val) in map {
    match key.as_str() {
      "strip_angle" => {
        let deg = val.as_float().ok_or_else(|| {
          ErrorStack::new("`compute_uvs` option `strip_angle` must be a number (degrees)")
        })?;
        out.strip_angle_rad = Some(deg.to_radians());
      }
      "layout" => {
        out.layout = match val.as_str() {
          Some("stack") => 0,
          Some("overlap") => 1,
          Some("fill") => 2,
          _ => {
            return Err(ErrorStack::new(
              "`compute_uvs` option `layout` must be 'stack', 'overlap', or 'fill'",
            ))
          }
        };
      }
      "u_mode" => {
        out.u_mode = match val.as_str() {
          Some("uniform") => 0,
          Some("rail") => 1,
          _ => {
            return Err(ErrorStack::new(
              "`compute_uvs` option `u_mode` must be 'uniform' or 'rail'",
            ))
          }
        };
      }
      "fallback" => {
        out.planar_fallback = match val.as_str() {
          Some("planar") => true,
          Some("error") => false,
          _ => {
            return Err(ErrorStack::new(
              "`compute_uvs` option `fallback` must be 'planar' or 'error'",
            ))
          }
        };
      }
      _ => {
        return Err(ErrorStack::new(format!(
          "Unknown option {key:?} for `compute_uvs(type='strip')`; supported options: \
           `strip_angle`, `layout`, `u_mode`, `fallback`"
        )))
      }
    }
  }
  Ok(out)
}

fn tube_uvs(
  mesh: &MeshHandle,
  scale: f32,
  sharp_threshold_rad: f32,
  options: Option<&ValueMap>,
) -> Result<MeshHandle, ErrorStack> {
  let opts = parse_tube_options(options)?;
  let raw = mesh.mesh.to_raw_indexed(false, false, false);
  let in_indices = indices_u32(&raw);

  #[cfg(target_arch = "wasm32")]
  let solved = {
    verify_uv_solvers_loaded()?;
    let err = uv_solvers_tube(
      &raw.vertices,
      &in_indices,
      scale,
      sharp_threshold_rad,
      opts.caps,
      opts.cap_angle_rad.unwrap_or(f32::NAN),
      opts.cap_max_span,
      opts.cap_alignment,
      opts.normalize_v,
      opts.seam_straightness,
      opts.detwist,
    );
    if !err.is_empty() {
      return Err(ErrorStack::new(err));
    }
    uv_solvers_output()
  };
  #[cfg(not(target_arch = "wasm32"))]
  let solved: Solved = uv_solvers::tube_uvs(
    LinkedMesh::from_raw_indexed(&raw.vertices, &in_indices, None, None),
    scale,
    sharp_threshold_rad,
    &uv_solvers::TubeOptions {
      caps: opts.caps,
      cap_angle_rad: opts.cap_angle_rad,
      cap_max_span: opts.cap_max_span,
      cap_alignment: opts.cap_alignment,
      normalize_v: opts.normalize_v,
      seam_straightness: opts.seam_straightness,
      detwist: opts.detwist,
    },
  )
  .map_err(ErrorStack::new)?
  .into();

  Ok(rebuild_split_mesh(
    mesh,
    &raw,
    &solved,
    1.,
    sharp_threshold_rad,
  ))
}

fn strip_uvs(
  mesh: &MeshHandle,
  scale: f32,
  sharp_threshold_rad: f32,
  options: Option<&ValueMap>,
) -> Result<MeshHandle, ErrorStack> {
  let opts = parse_strip_options(options)?;
  let split_angle = opts.strip_angle_rad.unwrap_or(sharp_threshold_rad);
  let raw = mesh.mesh.to_raw_indexed(false, false, false);
  let in_indices = indices_u32(&raw);

  #[cfg(target_arch = "wasm32")]
  let solved = {
    verify_uv_solvers_loaded()?;
    let err = uv_solvers_strip(
      &raw.vertices,
      &in_indices,
      scale,
      sharp_threshold_rad,
      opts.strip_angle_rad.unwrap_or(f32::NAN),
      opts.layout,
      opts.u_mode,
      opts.planar_fallback,
    );
    if !err.is_empty() {
      return Err(ErrorStack::new(err));
    }
    uv_solvers_output()
  };
  #[cfg(not(target_arch = "wasm32"))]
  let solved: Solved = uv_solvers::strip_uvs(
    LinkedMesh::from_raw_indexed(&raw.vertices, &in_indices, None, None),
    scale,
    sharp_threshold_rad,
    &uv_solvers::StripOptions {
      strip_angle_rad: opts.strip_angle_rad,
      layout: uv_solvers::Layout::from_u8(opts.layout),
      u_mode: uv_solvers::UMode::from_u8(opts.u_mode),
      planar_fallback: opts.planar_fallback,
    },
  )
  .map_err(ErrorStack::new)?
  .into();

  Ok(rebuild_split_mesh(mesh, &raw, &solved, 1., split_angle))
}

#[cfg(not(target_arch = "wasm32"))]
fn bff_uvs(
  _mesh: &MeshHandle,
  _uv_type: UvType,
  _scale: f32,
  _n_cones: u32,
  _sharp_threshold_rad: f32,
  options: Option<&ValueMap>,
) -> Result<MeshHandle, ErrorStack> {
  parse_align_options(options)?;
  Err(ErrorStack::new(
    "`compute_uvs` with type=auto/unwrap/disk/sphere is only supported in wasm (backed by the BFF \
     unwrap module)",
  ))
}

/// Native planar projection onto the plane orthogonal to the mesh's average face normal.  No seam,
/// so shading normals are left for the render pipeline to compute.
fn planar_uvs(mesh: &MeshHandle, scale: f32) -> Result<MeshHandle, ErrorStack> {
  let mut out = (*mesh.mesh).clone();
  if out.vertices.is_empty() {
    return Err(ErrorStack::new("`compute_uvs`: mesh has no vertices"));
  }

  let (u_axis, v_axis) = orthonormal_basis(average_face_normal(&out));
  let centroid = out
    .iter_vertices()
    .fold(Vec3::zeros(), |acc, (_, v)| acc + v.position)
    / out.vertices.len() as f32;

  let mut uv_ch = uv_channel();
  let mut tan_ch = tangent_channel();
  for (key, v) in out.iter_vertices() {
    let d = v.position - centroid;
    uv_ch.set(
      key,
      [d.dot(&u_axis) * scale, d.dot(&v_axis) * scale, 0., 0.],
    );
    tan_ch.set(key, [u_axis.x, u_axis.y, u_axis.z, 1.]);
  }
  out.vertex_channels.insert(attrs::UV.to_owned(), uv_ch);
  out
    .vertex_channels
    .insert(attrs::TANGENT.to_owned(), tan_ch);

  Ok(MeshHandle {
    mesh: Rc::new(out),
    transform: mesh.transform,
    manifold_handle: Rc::new(ManifoldHandle::new(0)),
    aabb: RefCell::new(None),
    bvh: RefCell::new(None),
    material: mesh.material.clone(),
  })
}

pub(super) fn attach_uv_tangent(
  mesh: &mut LinkedMesh<()>,
  uvs: &[f32],
  tangents: Option<&[f32]>,
  scale: f32,
) {
  let vtx_count = uvs.len() / 2;
  let mut uv_ch = uv_channel();
  for i in 0..vtx_count {
    uv_ch.set(
      vkey(i as u32 + 1, 1),
      [uvs[i * 2] * scale, uvs[i * 2 + 1] * scale, 0., 0.],
    );
  }
  mesh.vertex_channels.insert(attrs::UV.to_owned(), uv_ch);

  if let Some(t) = tangents.filter(|t| t.len() == vtx_count * 4) {
    let mut tan_ch = tangent_channel();
    for i in 0..vtx_count {
      tan_ch.set(
        vkey(i as u32 + 1, 1),
        [t[i * 4], t[i * 4 + 1], t[i * 4 + 2], t[i * 4 + 3]],
      );
    }
    mesh
      .vertex_channels
      .insert(attrs::TANGENT.to_owned(), tan_ch);
  }
}

fn average_face_normal(mesh: &LinkedMesh<()>) -> Vec3 {
  let mut acc = Vec3::zeros();
  for (_, face) in mesh.iter_faces() {
    let [a, b, c] = face.vertices;
    let pa = mesh.vertices[a].position;
    let pb = mesh.vertices[b].position;
    let pc = mesh.vertices[c].position;
    acc += (pb - pa).cross(&(pc - pa));
  }
  if acc.norm_squared() > 1e-20 {
    acc.normalize()
  } else {
    Vec3::new(0., 1., 0.)
  }
}

/// Axis of a roughly-cylindrical mesh: the direction of least face-normal variance (a cylinder's
/// normals are radial, spanning the plane orthogonal to the axis). Area-weighted so tessellation
/// density doesn't bias it.
fn cylinder_axis(mesh: &LinkedMesh<()>) -> Result<Vec3, ErrorStack> {
  let mut cov = Matrix3::zeros();
  let mut total = 0f32;
  for (_, face) in mesh.iter_faces() {
    let [a, b, c] = face.vertices;
    let n = (mesh.vertices[b].position - mesh.vertices[a].position)
      .cross(&(mesh.vertices[c].position - mesh.vertices[a].position));
    let area2 = n.norm();
    if area2 < 1e-12 {
      continue;
    }
    let nn = n / area2;
    cov += nn * nn.transpose() * area2;
    total += area2;
  }
  if total < 1e-12 {
    return Err(ErrorStack::new(
      "`compute_uvs(type='cylindrical')`: mesh has no non-degenerate faces",
    ));
  }
  let eig = cov.symmetric_eigen();
  let min_i = (0..3)
    .min_by(|&i, &j| eig.eigenvalues[i].total_cmp(&eig.eigenvalues[j]))
    .unwrap();
  let axis = Vec3::new(
    eig.eigenvectors[(0, min_i)],
    eig.eigenvectors[(1, min_i)],
    eig.eigenvectors[(2, min_i)],
  );
  Ok(axis.normalize())
}

struct CylindricalOptions {
  /// Stretch V to span 0..1 across the axial extent instead of the isotropic
  /// (circumference-scaled) default.  Useful for mapping a texture exactly once along the length
  /// of the tube.
  normalize_v: bool,
}

fn parse_cylindrical_options(options: Option<&ValueMap>) -> Result<CylindricalOptions, ErrorStack> {
  let mut out = CylindricalOptions { normalize_v: false };
  let Some(map) = options else { return Ok(out) };
  for key in map.keys() {
    if key != "normalize_v" {
      return Err(ErrorStack::new(format!(
        "Unknown option {key:?} for `compute_uvs(type='cylindrical')`; supported options: \
         `normalize_v`"
      )));
    }
  }
  if let Some(v) = map.get("normalize_v") {
    out.normalize_v = v
      .as_bool()
      .ok_or_else(|| ErrorStack::new("`compute_uvs` option `normalize_v` must be a boolean"))?;
  }
  Ok(out)
}

/// Native cylindrical projection.  U wraps the auto-detected axis exactly once (seamless 0/1,
/// meridian seam split).  V is scaled by the tube circumference so texels stay square (isotropic)
/// by default; the `normalize_v` option instead stretches V to span 0..1 across the axial extent.
/// Cap faces (normal ≈ ±axis) are split off and given a planar disk projection at the tube's texel
/// density, mirroring `rail_sweep`'s cap handling.  `scale` multiplies the whole map uniformly
/// (integer values preserve the seam).
fn cylindrical_uvs(
  mesh: &MeshHandle,
  scale: f32,
  sharp_threshold_rad: f32,
  options: Option<&ValueMap>,
) -> Result<MeshHandle, ErrorStack> {
  let opts = parse_cylindrical_options(options)?;
  let axis = cylinder_axis(&mesh.mesh)?;
  let (u_ref, v_ref) = orthonormal_basis(axis);

  let raw = mesh.mesh.to_raw_indexed(false, false, false);
  let n_verts = raw.vertices.len() / 3;
  if n_verts == 0 {
    return Err(ErrorStack::new("`compute_uvs`: mesh has no vertices"));
  }
  let pos = |i: usize| {
    Vec3::new(
      raw.vertices[3 * i],
      raw.vertices[3 * i + 1],
      raw.vertices[3 * i + 2],
    )
  };
  let center = (0..n_verts).fold(Vec3::zeros(), |acc, i| acc + pos(i)) / n_verts as f32;

  // Per-vertex tube coordinates + a robust tube radius (on-axis verts excluded) whose circumference
  // sets both the isotropic V scale and the cap texel density.
  let mut turns = Vec::with_capacity(n_verts);
  let mut axials = Vec::with_capacity(n_verts);
  let mut radial_dirs: Vec<Vec3> = Vec::with_capacity(n_verts);
  let (mut radius_sum, mut radius_count) = (0f32, 0usize);
  let (mut axial_min, mut axial_max) = (f32::MAX, f32::MIN);
  for i in 0..n_verts {
    let d = pos(i) - center;
    let ax = d.dot(&axis);
    let radial = d - ax * axis;
    let r = radial.norm();
    if r > 1e-4 {
      radius_sum += r;
      radius_count += 1;
    }
    turns.push(d.dot(&v_ref).atan2(d.dot(&u_ref)) / TAU + 0.5);
    axials.push(ax);
    radial_dirs.push(if r > 1e-6 { radial / r } else { u_ref });
    axial_min = axial_min.min(ax);
    axial_max = axial_max.max(ax);
  }
  let radius = if radius_count > 0 {
    radius_sum / radius_count as f32
  } else {
    1.
  };
  let circumference = (TAU * radius).max(1e-6);
  let axial_span = (axial_max - axial_min).max(1e-6);

  // Unscaled tube UVs: U = turns (one wrap), V isotropic (÷circumference) or normalized (0..1). The
  // tangent points along +U (azimuthal).  `scale` is applied later, uniformly.
  let mut us = turns;
  let mut vs: Vec<f32> = (0..n_verts)
    .map(|i| {
      if opts.normalize_v {
        (axials[i] - axial_min) / axial_span
      } else {
        axials[i] / circumference
      }
    })
    .collect();
  let mut tangents: Vec<[f32; 4]> = (0..n_verts)
    .map(|i| {
      let t = axis.cross(&radial_dirs[i]).normalize();
      [t.x, t.y, t.z, 1.]
    })
    .collect();

  // Classify each face as a cap (normal ≈ ±axis) or tube, then note which verts any tube face uses.
  let is_cap: Vec<bool> = raw
    .indices
    .chunks(3)
    .map(|tri| {
      let n = (pos(tri[1] as usize) - pos(tri[0] as usize))
        .cross(&(pos(tri[2] as usize) - pos(tri[0] as usize)));
      n.norm() > 1e-12 && n.normalize().dot(&axis).abs() > 0.5
    })
    .collect();
  let mut used_by_tube = vec![false; n_verts];
  for (t, tri) in raw.indices.chunks(3).enumerate() {
    if !is_cap[t] {
      for &v in tri {
        used_by_tube[v as usize] = true;
      }
    }
  }

  let mut verts = raw.vertices.clone();
  let mut indices = indices_u32(&raw);
  let mut src: Vec<u32> = (0..n_verts as u32).collect();
  let mut push_vert = |verts: &mut Vec<f32>, o: usize| {
    verts.extend_from_slice(&raw.vertices[3 * o..3 * o + 3]);
    src.push(o as u32);
  };

  // Tube meridian seam split: wrapping tube tris get their low-U corners cloned at U+1.
  let mut seam_dup: FxHashMap<u32, u32> = FxHashMap::default();
  for (t, tri) in indices.chunks_mut(3).enumerate() {
    if is_cap[t] {
      continue;
    }
    let (mn, mx) = tri.iter().fold((f32::MAX, f32::MIN), |(mn, mx), &i| {
      let u = us[i as usize];
      (mn.min(u), mx.max(u))
    });
    if mx - mn <= 0.5 {
      continue;
    }
    for slot in tri {
      if us[*slot as usize] < 0.5 {
        let orig = *slot;
        *slot = *seam_dup.entry(orig).or_insert_with(|| {
          let new_i = (verts.len() / 3) as u32;
          let o = orig as usize;
          push_vert(&mut verts, o);
          us.push(us[o] + 1.);
          vs.push(vs[o]);
          tangents.push(tangents[o]);
          new_i
        });
      }
    }
  }

  // Caps: planar disk projection at the tube's texel density (÷circumference).  Shared rim verts
  // are cloned into cap-owned verts; cap-only verts (the fan centers) are re-projected in place.
  let disk = |o: usize| -> ([f32; 2], [f32; 4]) {
    let d = pos(o) - center;
    (
      [d.dot(&u_ref) / circumference, d.dot(&v_ref) / circumference],
      [u_ref.x, u_ref.y, u_ref.z, 1.],
    )
  };
  let mut cap_dup: FxHashMap<u32, u32> = FxHashMap::default();
  for (t, tri) in indices.chunks_mut(3).enumerate() {
    if !is_cap[t] {
      continue;
    }
    for slot in tri {
      let o = *slot as usize;
      let (uv, tan) = disk(o);
      if used_by_tube[o] {
        *slot = *cap_dup.entry(*slot).or_insert_with(|| {
          let new_i = (verts.len() / 3) as u32;
          push_vert(&mut verts, o);
          us.push(uv[0]);
          vs.push(uv[1]);
          tangents.push(tan);
          new_i
        });
      } else {
        us[o] = uv[0];
        vs[o] = uv[1];
        tangents[o] = tan;
      }
    }
  }

  let solved = Solved {
    verts,
    indices,
    uvs: us.iter().zip(&vs).flat_map(|(&u, &v)| [u, v]).collect(),
    tangents: tangents.into_iter().flatten().collect(),
    src,
  };
  Ok(rebuild_split_mesh(
    mesh,
    &raw,
    &solved,
    scale,
    sharp_threshold_rad,
  ))
}

// The BFF-backed types (auto/unwrap/disk/sphere) only run under wasm, so these E2E tests cover the
// native `planar` path plus argument/dispatch handling.  The BFF path is verified in-browser.
#[cfg(test)]
mod tests {
  use std::rc::Rc;

  use mesh::linked_mesh::ChannelStore;

  use super::{UvParams, UvType};

  fn render_uvs(src: &str) -> Vec<[f32; 2]> {
    let ctx = crate::parse_and_eval_program(src).unwrap();
    let rendered = ctx.rendered_meshes.into_inner();
    let ChannelStore::Vec2(uv) = &rendered[0].mesh.mesh.vertex_channels["uv"].store else {
      panic!("expected a Vec2 `uv` channel on the output mesh");
    };
    uv.values().copied().collect()
  }

  #[test]
  fn planar_attaches_uv_and_tangent() {
    let ctx =
      crate::parse_and_eval_program("box(2, 2, 2) | compute_uvs(type='planar') | render").unwrap();
    let mesh = &ctx.rendered_meshes.into_inner()[0].mesh.mesh;
    assert!(
      mesh.vertex_channels.contains_key("uv"),
      "planar attaches a uv channel"
    );
    assert!(
      mesh.vertex_channels.contains_key("tangent"),
      "planar attaches a tangent channel"
    );

    let ChannelStore::Vec2(uv) = &mesh.vertex_channels["uv"].store else {
      panic!("uv channel should be Vec2");
    };
    let spread = uv
      .values()
      .map(|v| v[0].abs().max(v[1].abs()))
      .fold(0f32, f32::max);
    assert!(
      spread > 0.1,
      "planar UVs should span the projection plane, got spread {spread}"
    );
    // planar authors no seams/normals, so it keeps default render finalize (weld + recompute).
    assert_eq!(mesh.flags, 0, "planar should not set any mesh flags");
  }

  #[test]
  fn planar_scale_multiplies_uvs() {
    let max_radius = |scale: &str| {
      let src = format!("box(2, 2, 2) | compute_uvs(type='planar', scale={scale}) | render");
      render_uvs(&src)
        .iter()
        .map(|v| v[0].hypot(v[1]))
        .fold(0f32, f32::max)
    };
    let (a, b) = (max_radius("1"), max_radius("3"));
    assert!(
      (b / a - 3.).abs() < 1e-3,
      "scale=3 should triple UVs: {a} -> {b}"
    );
  }

  #[test]
  fn unknown_type_errors() {
    for (src, needle) in [
      (
        "compute_uvs(type='unwrap', options={ up: 'diagonal' })",
        "must be one of",
      ),
      (
        "compute_uvs(type='unwrap', options={ up: '+y', fallback: '-y' })",
        "must not be parallel",
      ),
      (
        "compute_uvs(type='unwrap', options={ bogus: 1 })",
        "Unknown option",
      ),
    ] {
      let err = crate::parse_and_eval_program(&format!("box(1, 1, 1) | {src} | render"))
        .unwrap_err()
        .to_string();
      assert!(err.contains(needle), "{src}: {err}");
    }

    let err = crate::parse_and_eval_program("box(1, 1, 1) | compute_uvs(type='nope') | render")
      .unwrap_err();
    assert!(format!("{err}").contains("Invalid `type`"), "got: {err}");

    // `pre_split` passes option validation (it's read by the wasm-side solve)
    let err = crate::parse_and_eval_program(
      "box(1, 1, 1) | compute_uvs(type='unwrap', options={ pre_split: false }) | render",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("only supported in wasm"), "got: {err}");
  }

  fn v_bounds(uv: &[[f32; 2]]) -> (f32, f32) {
    let (mut min_v, mut max_v) = (f32::MAX, f32::MIN);
    for v in uv {
      assert!(
        v[0].is_finite() && v[1].is_finite(),
        "UV must be finite, got {v:?}"
      );
      min_v = min_v.min(v[1]);
      max_v = max_v.max(v[1]);
    }
    (min_v, max_v)
  }

  /// Widest U spread of any face — the seam split's job is to keep this below 0.5 (no face bridges
  /// the U = 0/1 discontinuity), which is the property that actually makes a tiling texture
  /// seamless.
  fn max_face_u_span(mesh: &mesh::LinkedMesh<()>) -> f32 {
    let uv = &mesh.vertex_channels["uv"];
    let mut worst = 0f32;
    for (_, face) in mesh.iter_faces() {
      let (mut lo, mut hi) = (f32::MAX, f32::MIN);
      for &v in &face.vertices {
        let u = uv.get(v).unwrap()[0];
        lo = lo.min(u);
        hi = hi.max(u);
      }
      worst = worst.max(hi - lo);
    }
    worst
  }

  fn collect_uvs(mesh: &mesh::LinkedMesh<()>) -> Vec<[f32; 2]> {
    let ChannelStore::Vec2(uv) = &mesh.vertex_channels["uv"].store else {
      panic!("uv channel should be Vec2");
    };
    uv.values().copied().collect()
  }

  #[test]
  fn cylindrical_isotropic_wraps_and_splits_seam() {
    use mesh::linked_mesh::mesh_flags;

    // Tall cylinder (height 4 > diameter 2) so face-normal PCA reliably resolves the axis.
    let ctx = crate::parse_and_eval_program(
      "cylinder(1, 4, 24) | compute_uvs(type='cylindrical') | render",
    )
    .unwrap();
    let mesh = &ctx.rendered_meshes.into_inner()[0].mesh.mesh;
    assert!(
      mesh.has_flag(mesh_flags::NO_WELD),
      "cylindrical opts out of the weld to keep its seam"
    );
    assert!(
      max_face_u_span(mesh) < 0.5,
      "a face bridges the U seam: {}",
      max_face_u_span(mesh)
    );

    let (min_v, max_v) = v_bounds(&collect_uvs(mesh));
    // Isotropic V: circumference-scaled (≈axial/2π ≈ ±0.32 here), NOT the raw ±2 world height.
    assert!(
      max_v < 0.5 && min_v > -0.5 && max_v > 0.2,
      "isotropic V should be circumference-scaled, got {min_v}..{max_v}"
    );
  }

  #[test]
  fn cylindrical_normalize_v_spans_unit() {
    let ctx = crate::parse_and_eval_program(
      "cylinder(1, 4, 24) | compute_uvs(type='cylindrical', options={ normalize_v: true }) | \
       render",
    )
    .unwrap();
    let mesh = &ctx.rendered_meshes.into_inner()[0].mesh.mesh;
    assert!(
      max_face_u_span(mesh) < 0.5,
      "seam split still holds in normalize_v mode"
    );
    // V is stretched to span the full axial extent (tube reaches ~1), unlike the isotropic ~0.32.
    let (_, max_v) = v_bounds(&collect_uvs(mesh));
    assert!(
      max_v > 0.9,
      "normalize_v should stretch V toward 1, got max_v {max_v}"
    );
  }

  #[test]
  fn seam_cutting_types_carry_other_attrs() {
    for ty in ["cylindrical", "tube", "strip"] {
      let ctx = crate::parse_and_eval_program(format!(
        "cylinder(1, 4, 24) | set_attr('t', |p| p.x + 10 * p.y + 100 * p.z) | \
         compute_uvs(type='{ty}') | render"
      ))
      .unwrap();
      let mesh = &ctx.rendered_meshes.borrow()[0].mesh.mesh;
      let t = &mesh.vertex_channels["t"];
      assert!(mesh.vertex_channels.contains_key("uv"), "{ty}");
      for (k, v) in mesh.vertices.iter() {
        let p = v.position;
        assert_eq!(t.get(k).unwrap()[0], p.x + 10. * p.y + 100. * p.z, "{ty}");
      }
    }
  }

  #[test]
  fn cylindrical_unknown_option_errors() {
    let err = crate::parse_and_eval_program(
      "cylinder(1, 4, 24) | compute_uvs(type='cylindrical', options={ bogus: 1 }) | render",
    )
    .unwrap_err();
    assert!(format!("{err}").contains("Unknown option"), "got: {err}");
  }

  #[test]
  fn nonpositive_scale_errors() {
    let err =
      crate::parse_and_eval_program("box(1, 1, 1) | compute_uvs(type='planar', scale=0) | render")
        .unwrap_err();
    assert!(format!("{err}").contains("scale"), "got: {err}");
  }

  const NAMED_SRC: &str = "box(2, 2, 2) | compute_uvs(type='planar', name='uv') | render";

  /// One rerun of `NAMED_SRC` on a warm ctx, asserting the control re-registers every time
  /// (a memo that swallowed it would make the control vanish on rerun).
  fn rerun(ctx: &crate::EvalCtx) -> Rc<crate::MeshHandle> {
    ctx.rendered_meshes.inner.borrow_mut().clear();
    ctx.rendered_controls.inner.borrow_mut().clear();
    crate::run_as_fresh_run(ctx, NAMED_SRC);
    assert_eq!(ctx.rendered_controls.inner.borrow().len(), 1);
    Rc::clone(&ctx.rendered_meshes.inner.borrow()[0].mesh)
  }

  fn uv_max_radius(mesh: &crate::MeshHandle) -> f32 {
    let ChannelStore::Vec2(uv) = &mesh.mesh.vertex_channels["uv"].store else {
      panic!("expected a Vec2 `uv` channel");
    };
    uv.values().map(|v| v[0].hypot(v[1])).fold(0f32, f32::max)
  }

  /// Registering a control makes `compute_uvs` side-effectful, which blocks const folding of the
  /// call — so the solve has to be memoized itself, or every rerun re-solves from scratch.
  #[test]
  fn solve_memoized_across_reruns() {
    let ctx = crate::EvalCtx::default();
    // holding run 0's output across run 1 keeps its address off the free list, so pointer
    // equality here can't be an allocator coincidence
    let first = rerun(&ctx);
    let second = rerun(&ctx);
    assert!(Rc::ptr_eq(&first, &second));
  }

  /// ...and the memo must not outlive the control value it was computed under.
  #[test]
  fn injected_params_invalidate_memo() {
    let ctx = crate::EvalCtx::default();
    *ctx.current_module.borrow_mut() = Some("root".to_owned());
    let inject = |scale: f32| {
      let params = UvParams {
        ty: UvType::Planar,
        scale,
        n_cones: 0,
        options: None,
      };
      crate::inject_gizmo(&ctx, "root", "uv", params.to_map_value());
    };

    let base = uv_max_radius(&rerun(&ctx));
    inject(3.);
    let scaled = uv_max_radius(&rerun(&ctx));
    assert!(
      (scaled / base - 3.).abs() < 1e-3,
      "{scaled} should be 3x {base}"
    );
    inject(1.);
    assert!((uv_max_radius(&rerun(&ctx)) - base).abs() < 1e-4);
  }
}

#[cfg(test)]
mod tube_tests {
  use std::rc::Rc;

  use mesh::linked_mesh::{mesh_flags, ChannelStore};

  fn rendered_mesh(src: &str) -> Rc<mesh::LinkedMesh<()>> {
    let ctx = crate::parse_and_eval_program(src).unwrap();
    Rc::clone(&ctx.rendered_meshes.into_inner()[0].mesh.mesh)
  }

  fn uvs(mesh: &mesh::LinkedMesh<()>) -> Vec<[f32; 2]> {
    let ChannelStore::Vec2(uv) = &mesh.vertex_channels["uv"].store else {
      panic!("uv channel should be Vec2");
    };
    uv.values().copied().collect()
  }

  /// No face may bridge the U = 0/1 seam; that's what makes a tiling texture seamless.
  fn max_face_u_span(mesh: &mesh::LinkedMesh<()>) -> f32 {
    let uv = &mesh.vertex_channels["uv"];
    let mut worst = 0f32;
    for (_, face) in mesh.iter_faces() {
      let (mut lo, mut hi) = (f32::MAX, f32::MIN);
      for &v in &face.vertices {
        let u = uv.get(v).unwrap()[0];
        lo = lo.min(u);
        hi = hi.max(u);
      }
      worst = worst.max(hi - lo);
    }
    worst
  }

  #[test]
  fn tube_on_straight_cylinder() {
    let mesh = rendered_mesh("cylinder(1, 4, 24) | compute_uvs(type='tube') | render");
    assert!(mesh.has_flag(mesh_flags::NO_WELD));
    assert!(mesh.vertex_channels.contains_key("tangent"));
    assert!(
      max_face_u_span(&mesh) < 0.5,
      "face bridges U seam: {}",
      max_face_u_span(&mesh)
    );
    for uv in uvs(&mesh) {
      assert!(
        uv[0].is_finite() && uv[1].is_finite(),
        "non-finite UV {uv:?}"
      );
    }
    // height 4 / circumference 2pi -> isotropic V spans ~0.64; caps' islands stay near origin
    let max_v = uvs(&mesh).iter().map(|uv| uv[1]).fold(f32::MIN, f32::max);
    assert!(
      max_v > 0.3 && max_v < 2.,
      "isotropic V should be arc/perimeter-scaled, got {max_v}"
    );
  }

  #[test]
  fn tube_on_bent_pipe() {
    let src = "extrude_pipe(radius=0.4, resolution=8, path=0..16 -> |i| { t = i / 15\n \
               v3(sin(t*pi)*2.5, t*5, 0) }) | compute_uvs(type='tube') | render";
    let mesh = rendered_mesh(src);
    assert!(
      max_face_u_span(&mesh) < 0.5,
      "face bridges U seam: {}",
      max_face_u_span(&mesh)
    );
    let all = uvs(&mesh);
    for uv in &all {
      assert!(
        uv[0].is_finite() && uv[1].is_finite(),
        "non-finite UV {uv:?}"
      );
    }
    // long thin tube: isotropic V must span multiple wraps (spine_len >> cross-section perimeter)
    let max_v = all.iter().map(|uv| uv[1]).fold(f32::MIN, f32::max);
    assert!(
      max_v > 1.5,
      "expected multiple V wraps on a long tube, got max_v {max_v}"
    );
  }

  #[test]
  fn tube_normalize_v() {
    let src = "extrude_pipe(radius=0.4, resolution=8, path=0..16 -> |i| { t = i / 15\n \
               v3(sin(t*pi)*2.5, t*5, 0) }) | compute_uvs(type='tube', options={ normalize_v: \
               true }) | render";
    let mesh = rendered_mesh(src);
    let max_v = uvs(&mesh).iter().map(|uv| uv[1]).fold(f32::MIN, f32::max);
    assert!(
      max_v > 0.9 && max_v < 1.6,
      "normalize_v should make V span ~0..1, got max_v {max_v}"
    );
  }

  #[test]
  fn tube_debug_dump_c_ring() {
    if std::env::var("GEO_TUBE_DEBUG_DUMP").is_err() {
      return;
    }
    // C-shaped arc tube (mesh CSG is wasm-only, so build the ring class via extrude_pipe)
    let src = "extrude_pipe(radius=0.7, resolution=8, path=0..49 -> |i| {\nt = 0.05 + 0.9 * (i / \
               48)\na = t * pi * 2\nv3(cos(a) * 4, 0, sin(a) * 4)\n}) | compute_uvs(type='tube') \
               | render";
    crate::parse_and_eval_program(src).unwrap();
  }

  #[test]
  fn tube_rejects_genus_1() {
    // hand-built torus: mesh CSG is wasm-only in tests (native eval_mesh_boolean returns an
    // empty mesh), so construct genus-1 directly
    let (nu, nv) = (12usize, 8usize);
    let mut verts = Vec::new();
    for i in 0..nu {
      let a = i as f32 / nu as f32 * std::f32::consts::TAU;
      for j in 0..nv {
        let b = j as f32 / nv as f32 * std::f32::consts::TAU;
        let r = 3. + b.cos();
        verts.push(mesh::linked_mesh::Vec3::new(
          a.cos() * r,
          b.sin(),
          a.sin() * r,
        ));
      }
    }
    let mut idx: Vec<u32> = Vec::new();
    for i in 0..nu {
      for j in 0..nv {
        let (i1, j1) = ((i + 1) % nu, (j + 1) % nv);
        let [a, b, c, d] = [i * nv + j, i1 * nv + j, i1 * nv + j1, i * nv + j1].map(|x| x as u32);
        idx.extend_from_slice(&[a, b, c, a, c, d]);
      }
    }
    let lm = mesh::LinkedMesh::from_indexed_vertices(&verts, &idx, None, None);
    let handle = crate::MeshHandle::new(Rc::new(lm));
    let err = super::tube_uvs(&handle, 1., 0.8, None).unwrap_err();
    assert!(format!("{err}").contains("Euler"), "got: {err}");
  }

  #[test]
  fn tube_unknown_option_errors() {
    let err = crate::parse_and_eval_program(
      "cylinder(1, 4, 24) | compute_uvs(type='tube', options={ bogus: 1 }) | render",
    )
    .unwrap_err();
    assert!(format!("{err}").contains("Unknown option"), "got: {err}");
  }
}

#[cfg(test)]
mod strip_tests {
  use std::rc::Rc;

  use mesh::linked_mesh::{mesh_flags, ChannelStore};

  fn rendered_mesh(src: &str) -> Rc<mesh::LinkedMesh<()>> {
    let ctx = crate::parse_and_eval_program(src).unwrap();
    Rc::clone(&ctx.rendered_meshes.into_inner()[0].mesh.mesh)
  }

  fn uvs(mesh: &mesh::LinkedMesh<()>) -> Vec<[f32; 2]> {
    let ChannelStore::Vec2(uv) = &mesh.vertex_channels["uv"].store else {
      panic!("uv channel should be Vec2");
    };
    uv.values().copied().collect()
  }

  const SQUARE_PIPE: &str =
    "extrude_pipe(5, 4, 0..20 -> |i| v3(i*3, sin(i * 0.1) * 10, 0), adaptive_path_sampling=false)";

  #[test]
  fn strip_on_square_pipe() {
    let mesh = rendered_mesh(&format!(
      "{SQUARE_PIPE} | compute_uvs(type='strip') | render"
    ));
    assert!(mesh.has_flag(mesh_flags::NO_WELD));
    assert!(mesh.vertex_channels.contains_key("tangent"));

    let all = uvs(&mesh);
    for uv in &all {
      assert!(
        uv[0].is_finite() && uv[1].is_finite(),
        "non-finite UV {uv:?}"
      );
    }
    // strips mapped STRAIGHT: every vertex sits on a rail, so V takes at most 2 distinct values
    // per island (6 islands: 4 sides + 2 caps).  A curved/conformal unwrap would produce a
    // near-continuous V distribution.
    let mut distinct_v: Vec<f32> = Vec::new();
    for uv in &all {
      if !distinct_v.iter().any(|&v| (v - uv[1]).abs() < 1e-3) {
        distinct_v.push(uv[1]);
      }
    }
    assert!(
      distinct_v.len() <= 12,
      "expected <=2 V values per island, got {distinct_v:?}"
    );
    // U runs the full length of the pipe in world units (path length > 55)
    let max_u = all.iter().map(|uv| uv[0]).fold(f32::MIN, f32::max);
    assert!(
      max_u > 50.,
      "U should span the strip arc length, got max {max_u}"
    );

    // near-isometry: a mis-paired rail reading passes the V check but shears U, stretching every
    // rung ~15%+; the true reading is within ~1%
    let uv_ch = &mesh.vertex_channels["uv"];
    let (mut num, mut den) = (0f32, 0f32);
    for (_, e) in mesh.edges.iter() {
      if e.faces.is_empty() {
        continue;
      }
      let [a, b] = e.vertices;
      let l3 = (mesh.vertices[a].position - mesh.vertices[b].position).norm();
      let (ua, ub) = (uv_ch.get(a).unwrap(), uv_ch.get(b).unwrap());
      num += ((ua[0] - ub[0]).hypot(ua[1] - ub[1]) - l3).abs();
      den += l3;
    }
    let distortion = num / den;
    assert!(
      distortion < 0.05,
      "strip map should be near-isometric, got distortion {distortion}"
    );
  }

  #[test]
  fn strip_closed_ring_integer_wrap() {
    let src = "extrude_pipe(2, 4, 0..32 -> |i| { a = i / 32 * pi * 2\n v3(cos(a)*8, sin(a)*8, 0) \
               }, connect_ends=true, close_ends=false, adaptive_path_sampling=false) | \
               compute_uvs(type='strip') | render";
    let mesh = rendered_mesh(src);
    let all = uvs(&mesh);
    for uv in &all {
      assert!(
        uv[0].is_finite() && uv[1].is_finite(),
        "non-finite UV {uv:?}"
      );
    }
    // each of the 4 ring strips is cut + rounded to an integer repeat count: every rail's max U
    // is a whole number, and no face straddles the cut with a huge U span
    let max_u = all.iter().map(|uv| uv[0]).fold(f32::MIN, f32::max);
    assert!(
      max_u > 10.,
      "ring circumference ~50, expected large U extent, got {max_u}"
    );
    assert!(
      (max_u - max_u.round()).abs() < 1e-3,
      "closed strip U should be integer, got {max_u}"
    );
    let uv_ch = &mesh.vertex_channels["uv"];
    let mut worst = 0f32;
    for (_, face) in mesh.iter_faces() {
      let (mut lo, mut hi) = (f32::MAX, f32::MIN);
      for &v in &face.vertices {
        let u = uv_ch.get(v).unwrap()[0];
        lo = lo.min(u);
        hi = hi.max(u);
      }
      worst = worst.max(hi - lo);
    }
    assert!(worst < 5., "face straddles the ring cut: U span {worst}");
  }

  #[test]
  fn strip_classifies_square_caps() {
    // 2-triangle square caps have an exact rung-score tie (diagonal walk direction); the
    // candidate-retry must classify them regardless of how trig ulps break the tie, so
    // fallback:'error' succeeds on a capped pipe.
    for src in [
      format!(
        "{SQUARE_PIPE} | compute_uvs(type='strip', options={{ fallback: 'error' }}) | render"
      ),
      "extrude_pipe(5, 4, 0..20 -> |i| v3(i*3, 0, 0)) | compute_uvs(type='strip', options={ \
       fallback: 'error' }) | render"
        .to_owned(),
    ] {
      crate::parse_and_eval_program(src).unwrap();
    }
  }

  #[test]
  fn strip_fallback_planar_and_error() {
    // smooth cylinder wall: one big dual-cyclic patch, not a strip
    let src = "cylinder(1, 4, 24) | compute_uvs(type='strip') | render";
    let mesh = rendered_mesh(src);
    for uv in uvs(&mesh) {
      assert!(
        uv[0].is_finite() && uv[1].is_finite(),
        "non-finite UV {uv:?}"
      );
    }

    let err = crate::parse_and_eval_program(
      "cylinder(1, 4, 24) | compute_uvs(type='strip', options={ fallback: 'error' }) | render",
    )
    .unwrap_err();
    assert!(
      format!("{err}").contains("not a quad/tri strip"),
      "got: {err}"
    );
  }

  /// UV inspection utility: evals `GEO_STRIP_DEBUG_SRC` (default: the verbatim square pipe) and
  /// writes every rendered mesh to `GEO_STRIP_DEBUG_DUMP` as an OBJ with `vt` UVs, openable in
  /// Blender or analyzable directly.
  /// `GEO_STRIP_DEBUG_DUMP=/tmp/strips.obj cargo test strip_debug_dump -- --nocapture`
  #[test]
  fn strip_debug_dump() {
    let Ok(out_path) = std::env::var("GEO_STRIP_DEBUG_DUMP") else {
      return;
    };
    let src = std::env::var("GEO_STRIP_DEBUG_SRC").unwrap_or_else(|_| {
      "extrude_pipe(5, 4, 0..20 -> |i| v3(i*3, sin(i * 0.1) * 10, 0)) | compute_uvs(type='strip') \
       | render"
        .to_owned()
    });
    let ctx = crate::EvalCtx::default();
    let include_prelude = std::env::var("GEO_STRIP_DEBUG_PRELUDE").is_ok();
    crate::parse_and_eval_program_with_ctx(src, &ctx, include_prelude).unwrap();
    let mut out = String::new();
    let mut base = 1usize;
    for (mi, rm) in ctx.rendered_meshes.into_inner().iter().enumerate() {
      let m = &rm.mesh.mesh;
      let uv_ch = m.vertex_channels.get("uv");
      out.push_str(&format!("o mesh{mi}\n"));
      let mut idx = fxhash::FxHashMap::default();
      for (k, v) in m.iter_vertices() {
        idx.insert(k, base + idx.len());
        let p = v.position;
        out.push_str(&format!("v {} {} {}\n", p.x, p.y, p.z));
        let uv = uv_ch
          .and_then(|c| c.get(k))
          .map(|v| [v[0], v[1]])
          .unwrap_or([0., 0.]);
        out.push_str(&format!("vt {} {}\n", uv[0], uv[1]));
      }
      for (_, f) in m.iter_faces() {
        let [a, b, c] = f.vertices;
        out.push_str(&format!(
          "f {}/{} {}/{} {}/{}\n",
          idx[&a], idx[&a], idx[&b], idx[&b], idx[&c], idx[&c]
        ));
      }
      base += idx.len();
    }
    std::fs::write(&out_path, out).unwrap();
    println!("wrote {out_path}");
  }

  #[test]
  fn strip_unknown_option_errors() {
    let err = crate::parse_and_eval_program(
      "box(1, 1, 1) | compute_uvs(type='strip', options={ bogus: 1 }) | render",
    )
    .unwrap_err();
    assert!(format!("{err}").contains("Unknown option"), "got: {err}");
  }
}
