use std::rc::Rc;
use std::str::FromStr;

#[cfg(target_arch = "wasm32")]
use fxhash::FxHashMap;
use mesh::linked_mesh::Mat4;
use mesh::linked_mesh::Vec3;
use mesh::linked_mesh::{Channel, FaceKey, VertexKey};
use mesh::LinkedMesh;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

use crate::ErrorStack;
use crate::MeshHandle;

/// `m`'s mesh data (moved out when nothing else holds it) plus the frame (transform, inverse)
/// other meshes get appended into. A singular transform (e.g. zero scale) is baked in so the
/// frame stays invertible.
pub(crate) fn mesh_append_base(m: Rc<MeshHandle>) -> (LinkedMesh<()>, Mat4, Mat4) {
  let transform = m.transform;
  let mut mesh = match Rc::try_unwrap(m) {
    Ok(h) => Rc::unwrap_or_clone(h.mesh),
    Err(m) => (*m.mesh).clone(),
  };
  match transform.try_inverse() {
    Some(inv) => (mesh, transform, inv),
    None => {
      mesh.bake_transform(transform);
      (mesh, Mat4::identity(), Mat4::identity())
    }
  }
}

pub(crate) fn has_full_shading_normals(m: &LinkedMesh<()>) -> bool {
  !m.shading_normals.is_empty() && m.shading_normals.len() == m.vertices.len()
}

/// After moving or adding vertices of a source mesh to get `mesh`: drops cached displacement
/// normals and rebuilds a complete authored shading-normal set if the source had one (the
/// renderer would otherwise use it verbatim).
pub(crate) fn refresh_stale_normals(
  src_had_full_normals: bool,
  mesh: &mut LinkedMesh<()>,
  ctx: &crate::EvalCtx,
) {
  mesh.displacement_normals.clear();
  mesh.edge_displacement_normals.clear();
  if src_had_full_normals {
    mesh.recompute_shading_normals_preserving_seams(
      ctx.read_sharp_angle_threshold_degrees().to_radians(),
    );
  } else {
    mesh.shading_normals.clear();
  }
}

#[cfg(target_arch = "wasm32")]
#[inline]
fn read_raw_cgal_output_mesh() -> Result<LinkedMesh<()>, ErrorStack> {
  if let Some(err) = cgal_get_last_error() {
    return Err(ErrorStack::new(err));
  }

  let out_verts = cgal_get_output_mesh_verts();
  let out_indices = cgal_get_output_mesh_indices();
  cgal_clear_output_mesh();

  Ok(LinkedMesh::from_raw_indexed(
    &out_verts,
    &out_indices,
    None,
    None,
  ))
}

#[cfg(target_arch = "wasm32")]
#[inline]
pub(crate) fn read_cgal_output_mesh(
  transform: Mat4,
  material: Option<Rc<crate::Material>>,
) -> Result<MeshHandle, ErrorStack> {
  let out_mesh = read_raw_cgal_output_mesh()?;

  Ok(MeshHandle::new_with(Rc::new(out_mesh), transform, material))
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(module = "src/geoscript/modelData")]
extern "C" {
  fn model_data_is_loaded(name: &str) -> bool;
  fn model_data_get_verts(name: &str) -> Vec<f32>;
  fn model_data_get_indices(name: &str) -> Vec<u32>;
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn baked_model_mesh(name: &str) -> Result<LinkedMesh<()>, ErrorStack> {
  crate::or_async_dep_bit(crate::DEP_BIT_MODEL_DATA);
  if !model_data_is_loaded(name) {
    return Err(ErrorStack::new_uninitialized_module_with_args(
      "model_data",
      std::iter::once(name.to_owned()),
    ));
  }
  Ok(LinkedMesh::from_raw_indexed(
    &model_data_get_verts(name),
    &model_data_get_indices(name),
    None,
    None,
  ))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn baked_model_mesh(name: &str) -> Result<LinkedMesh<()>, ErrorStack> {
  Ok(match name {
    "utah_teapot" => LinkedMesh::new_utah_teapot(),
    _ => LinkedMesh::new_stanford_bunny(),
  })
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(module = "src/geoscript/manifold")]
extern "C" {
  pub fn simplify(handle: usize, tolerance: f32) -> Vec<u32>;
  pub fn convex_hull(verts: &[f32]) -> Vec<u32>;
  pub fn split_by_plane(
    handle: usize,
    transform: &[f32],
    plane_normal_x: f32,
    plane_normal_y: f32,
    plane_normal_z: f32,
    plane_offset: f32,
  );
  pub fn get_split_output(split_ix: usize) -> Vec<u32>;
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(module = "src/geoscript/geodesics")]
extern "C" {
  pub fn trace_geodesic_path(
    mesh_verts: &[f32],
    mesh_indices: &[u32],
    path: &[f32],
    full_path: bool,
    start_pos_local_space: &[f32],
    up_dir_world_space: &[f32],
  ) -> Vec<f32>;
  pub fn get_geodesic_error() -> String;
  pub fn get_geodesics_loaded() -> bool;
}

#[cfg(not(target_arch = "wasm32"))]
pub fn get_geodesics_loaded() -> bool {
  true
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(module = "src/viz/wasm/cgal/cgal")]
extern "C" {
  pub fn cgal_get_last_error() -> Option<String>;
  pub fn cgal_alpha_wrap_mesh(
    mesh_verts: &[f32],
    mesh_indices: &[u32],
    relative_alpha: f32,
    relative_offset: f32,
    manifold: bool,
    seeds: &[f32],
  );
  pub fn cgal_alpha_wrap_points(
    points: &[f32],
    relative_alpha: f32,
    relative_offset: f32,
    manifold: bool,
    seeds: &[f32],
  );
  pub fn cgal_get_output_mesh_verts() -> Vec<f32>;
  pub fn cgal_get_output_mesh_indices() -> Vec<u32>;
  pub fn cgal_clear_output_mesh();
  pub fn cgal_catmull_smooth_mesh(mesh_verts: &[f32], mesh_indices: &[u32], iterations: u32);
  pub fn cgal_loop_smooth_mesh(mesh_verts: &[f32], mesh_indices: &[u32], iterations: u32);
  pub fn cgal_doosabin_smooth_mesh(mesh_verts: &[f32], mesh_indices: &[u32], iterations: u32);
  pub fn cgal_sqrt_smooth_mesh(mesh_verts: &[f32], mesh_indices: &[u32], iterations: u32);
  pub fn cgal_remesh_planar_patches(
    mesh_verts: &[f32],
    mesh_indices: &[u32],
    feature_edges: &[u32],
    max_angle_deg: f32,
    max_offset: f32,
    least_squares: bool,
  );
  pub fn cgal_remesh_isotropic(
    mesh_verts: &[f32],
    mesh_indices: &[u32],
    feature_edges: &[u32],
    target_edge_length: f32,
    iterations: u32,
    protect_borders: bool,
    auto_sharp_edges: bool,
    sharp_angle_threshold_degrees: f32,
  );
  pub fn cgal_remesh_delaunay(
    mesh_verts: &[f32],
    mesh_indices: &[u32],
    target_edge_length: f32,
    facet_distance: f32,
    auto_sharp_edges: bool,
    sharp_angle_threshold_degrees: f32,
  );
  pub fn cgal_self_union(mesh_verts: &[f32], mesh_indices: &[u32], nonzero: bool);
  pub fn cgal_get_is_loaded() -> bool;
}

#[cfg(not(target_arch = "wasm32"))]
pub fn trace_geodesic_path(
  _mesh_verts: &[f32],
  _mesh_indices: &[u32],
  _path: &[f32],
  _full_path: bool,
  _start_pos_local_space: &[f32],
  _up_dir_world_space: &[f32],
) -> Vec<f32> {
  Vec::new()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn get_geodesic_error() -> String {
  String::new()
}

/// Per-channel deviation treated as equivalent to a positional error of `dist_tol`: `attr_tol` ×
/// the channel's value range, except `uv`, which is held to `dist_tol` of texture sliding via the
/// mesh's mean UV density. Constant and direction channels are omitted.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn attr_budgets<'a>(
  mesh: &'a LinkedMesh<()>,
  attr_tol: f32,
  dist_tol: f32,
) -> Vec<(&'a Channel<VertexKey>, usize, f32)> {
  let mut names: Vec<_> = mesh.vertex_channels.keys().collect();
  names.sort_unstable();
  let mut out = Vec::new();
  for name in names {
    let ch = &mesh.vertex_channels[name];
    if ch.spatial == mesh::linked_mesh::SpatialXform::Direction {
      continue;
    }
    let lanes = ch.store.arity();
    let budget = if name == mesh::attrs::UV {
      let (mut uv_area, mut area) = (0., 0.);
      for face in mesh.faces.values() {
        let [Some(a), Some(b), Some(c)] = face.vertices.map(|v| ch.get(v)) else {
          continue;
        };
        uv_area += ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
        area += face.area(&mesh.vertices) * 2.;
      }
      dist_tol * (uv_area / area).sqrt()
    } else {
      let (mut lo, mut hi) = ([f32::INFINITY; 4], [f32::NEG_INFINITY; 4]);
      for v in mesh.vertices.keys().filter_map(|v| ch.get(v)) {
        for i in 0..lanes {
          lo[i] = lo[i].min(v[i]);
          hi[i] = hi[i].max(v[i]);
        }
      }
      attr_tol * (0..lanes).map(|i| hi[i] - lo[i]).fold(0., f32::max)
    };
    if budget > 0. && budget.is_finite() {
      out.push((ch, lanes, budget));
    }
  }
  out
}

/// Samples `src`'s passive channels onto `dst` by nearest point: each `dst` vertex takes the
/// barycentric blend of the closest `src` triangle (both in world space). Exact wherever `dst` lies
/// on `src`'s surface.
pub fn transfer_attrs_into(
  src: &MeshHandle,
  dst: &mut LinkedMesh<()>,
  dst_transform: &nalgebra::Matrix4<f32>,
) -> Result<(), ErrorStack> {
  if src.mesh.vertex_channels.is_empty() || dst.vertices.is_empty() {
    return Ok(());
  }
  if src.mesh.faces.is_empty() {
    return Err(ErrorStack::new(
      "transfer_attrs: source mesh has no triangles",
    ));
  }
  let bvh = src.get_or_create_bvh();
  let src_faces: Vec<FaceKey> = src.mesh.faces.keys().collect();
  let slots = dst.vertex_slots();
  let mut channels: Vec<(&String, &Channel<VertexKey>, Channel<VertexKey>)> = src
    .mesh
    .vertex_channels
    .iter()
    .map(|(name, ch)| (name, ch, ch.empty_like().with_capacity(slots)))
    .collect();

  let points: Vec<Vec3> = (dst.vertices.values())
    .map(|vtx| (dst_transform * vtx.position.push(1.)).xyz())
    .collect();
  let hits = bvh.shared().closest_points(&points);
  for (key, (tri, bary, _)) in dst.vertices.keys().zip(hits) {
    let face = &src.mesh.faces[src_faces[tri as usize]];
    let srcs = [
      (face.vertices[0], bary[0]),
      (face.vertices[1], bary[1]),
      (face.vertices[2], bary[2]),
    ];
    for (_, src_ch, dst_ch) in channels.iter_mut() {
      if let Some(v) = src_ch.blend(&srcs) {
        dst_ch.set(key, v);
      }
    }
  }
  for (name, _, ch) in channels {
    dst.vertex_channels.insert(name.clone(), ch);
  }
  Ok(())
}

/// Re-tessellating ops rebuild their output from flat buffers; this samples the input's attributes
/// back onto it.
pub(crate) fn with_transferred_attrs(
  src: &MeshHandle,
  mut out: MeshHandle,
) -> Result<MeshHandle, ErrorStack> {
  if !src.mesh.vertex_channels.is_empty() {
    let transform = out.transform;
    transfer_attrs_into(src, Rc::make_mut(&mut out.mesh), &transform)?;
    // A handle built before the transfer has no lanes for the new channels.
    out.manifold_handle = Rc::new(crate::ManifoldHandle::new_empty());
  }
  Ok(out)
}

/// Positions + indices for CGAL with attribute-seam duplicates welded, which CGAL would otherwise
/// see as open boundaries. Attributes are re-transferred onto the output.
#[cfg(target_arch = "wasm32")]
fn cgal_input(mesh: &LinkedMesh<()>) -> (Vec<f32>, Vec<u32>) {
  let mut ix_of = fxhash::FxHashMap::default();
  let mut verts = Vec::with_capacity(mesh.vertices.len() * 3);
  let mut indices = Vec::with_capacity(mesh.faces.len() * 3);
  for face in mesh.faces.values() {
    for &vk in &face.vertices {
      indices.push(*ix_of.entry(vk).or_insert_with(|| {
        verts.extend_from_slice(mesh.vertices[vk].position.as_slice());
        (verts.len() / 3 - 1) as u32
      }));
    }
  }
  super::slivers::weld_coincident_vertices(&verts, &indices).unwrap_or((verts, indices))
}

#[cfg(target_arch = "wasm32")]
fn cgal_result(src: &MeshHandle) -> Result<MeshHandle, ErrorStack> {
  with_transferred_attrs(
    src,
    read_cgal_output_mesh(src.transform, src.material.clone())?,
  )
}

#[cfg(target_arch = "wasm32")]
fn carry_split_sharp_edges(src: &MeshHandle) -> impl FnOnce(&mut LinkedMesh<()>) + '_ {
  |out| {
    let mut sharp = super::sharp_edges::SharpEdges::default();
    sharp.add(&src.mesh, &Mat4::identity());
    sharp.carry(out)
  }
}

/// Samples `src`'s attributes back onto remesher output `out` per face corner.
#[cfg(target_arch = "wasm32")]
fn with_corner_attrs(
  src: &MeshHandle,
  mut out: MeshHandle,
  sharp_angle_degrees: f32,
  mark_sharp: impl FnOnce(&mut LinkedMesh<()>),
) -> Result<MeshHandle, ErrorStack> {
  if src.mesh.vertex_channels.is_empty() {
    mark_sharp(Rc::make_mut(&mut out.mesh));
  } else {
    let raw = Rc::try_unwrap(out.mesh).ok().unwrap();
    out.mesh = Rc::new(super::attr_remesh::transfer_corner_attrs(
      src,
      raw,
      &out.transform,
      sharp_angle_degrees.to_radians(),
      mark_sharp,
    ));
    out.manifold_handle = Rc::new(crate::ManifoldHandle::new_empty());
  }
  Ok(out)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn verify_cgal_loaded() -> Result<(), ErrorStack> {
  crate::or_async_dep_bit(crate::DEP_BIT_CGAL);
  if !cgal_get_is_loaded() {
    Err(ErrorStack::new_uninitialized_module("cgal"))
  } else {
    Ok(())
  }
}

#[derive(Clone, Copy, Debug)]
pub enum SimplifyEngine {
  Meshopt,
  Manifold,
}

pub fn simplify_mesh(
  mesh: &MeshHandle,
  tolerance: f32,
  engine: SimplifyEngine,
  sharp_angle_degrees: f32,
  attr_tolerance: Option<f32>,
) -> Result<MeshHandle, ErrorStack> {
  if !tolerance.is_finite() || tolerance <= 0. {
    return Err(ErrorStack::new(
      "Invalid `tolerance` passed to `simplify`; must be finite and greater than zero",
    ));
  }
  if mesh.mesh.faces.is_empty() {
    return Ok(mesh.clone(false, false, false));
  }
  match engine {
    SimplifyEngine::Meshopt => {
      super::meshopt::simplify(mesh, tolerance, sharp_angle_degrees, attr_tolerance)
    }
    SimplifyEngine::Manifold => simplify_manifold(mesh, tolerance),
  }
}

#[cfg(target_arch = "wasm32")]
fn simplify_manifold(mesh: &MeshHandle, tolerance: f32) -> Result<MeshHandle, ErrorStack> {
  use std::cell::RefCell;

  use crate::ManifoldHandle;

  let handle = mesh.get_or_create_handle().map_err(|err| {
    if mesh.mesh.edges.values().any(|edge| edge.faces.len() == 1) {
      err.wrap(
        "engine=\"manifold\" requires a closed mesh; use engine=\"meshopt\" for open surfaces",
      )
    } else {
      err
    }
  })?;
  let encoded_output =
    crate::mesh_ops::mesh_boolean::take_manifold_output(simplify(handle, tolerance));

  let layout = mesh.manifold_handle.layout();
  let out = crate::mesh_ops::mesh_boolean::decode_manifold_output(&encoded_output);
  let mut out_mesh = crate::mesh_ops::mesh_boolean::manifold_output_to_mesh(&out, &layout, false);
  super::sharp_edges::carry_sharp_chains(&mesh.mesh, &mut out_mesh);
  Ok(MeshHandle {
    mesh: Rc::new(out_mesh),
    transform: mesh.transform,
    manifold_handle: Rc::new(ManifoldHandle::with_layout(out.handle, layout)),
    aabb: RefCell::new(None),
    bvh: RefCell::new(None),
    material: mesh.material.clone(),
  })
}

#[cfg(not(target_arch = "wasm32"))]
fn simplify_manifold(mesh: &MeshHandle, _tolerance: f32) -> Result<MeshHandle, ErrorStack> {
  Ok(mesh.clone(false, false, false))
}

#[cfg(target_arch = "wasm32")]
pub fn convex_hull_from_verts(verts: &[Vec3]) -> Result<MeshHandle, ErrorStack> {
  use std::cell::RefCell;

  use crate::ManifoldHandle;

  let verts = unsafe { std::slice::from_raw_parts(verts.as_ptr() as *const f32, verts.len() * 3) };

  crate::mesh_ops::mesh_boolean::require_manifold()?;
  let encoded_output = crate::mesh_ops::mesh_boolean::take_manifold_output(convex_hull(verts));
  let out = crate::mesh_ops::mesh_boolean::decode_manifold_output(&encoded_output);
  let out_mesh = crate::mesh_ops::mesh_boolean::manifold_output_to_mesh(&out, &[], false);
  Ok(MeshHandle {
    mesh: Rc::new(out_mesh),
    transform: Mat4::identity(),
    manifold_handle: Rc::new(ManifoldHandle::new(out.handle)),
    aabb: RefCell::new(None),
    bvh: RefCell::new(None),
    material: None,
  })
}

#[cfg(not(target_arch = "wasm32"))]
pub fn convex_hull_from_verts(_verts: &[Vec3]) -> Result<MeshHandle, ErrorStack> {
  Ok(MeshHandle::new(Rc::new(LinkedMesh::new(0, 0, None))))
}

#[cfg(target_arch = "wasm32")]
pub fn split_mesh_by_plane(
  mesh: &MeshHandle,
  plane_normal: Vec3,
  plane_offset: f32,
) -> Result<(MeshHandle, MeshHandle), ErrorStack> {
  use mesh::linked_mesh::{mesh_flags, Arity, Channel, FlipXform, Interp, SpatialXform};

  use crate::ManifoldHandle;

  // Authored shading normals ride through the split as a direction lane; Manifold interpolates
  // them onto the vertices it creates along the cut.
  const NORMALS: &str = "__normal";
  let authored =
    !mesh.mesh.vertices.is_empty() && mesh.mesh.shading_normals.len() == mesh.mesh.vertices.len();
  let carrier;
  let mesh = if authored {
    let mut m = (*mesh.mesh).clone();
    let mut ch = Channel::new(
      Arity::Vec3,
      Interp::LerpNormalize,
      FlipXform::Identity,
      SpatialXform::Direction,
    )
    .with_capacity(m.vertex_slots());
    for (k, n) in m.shading_normals.iter() {
      ch.set(k, [n.x, n.y, n.z, 0.]);
    }
    m.vertex_channels.insert(NORMALS.to_owned(), ch);
    carrier = MeshHandle::new_with(Rc::new(m), mesh.transform, mesh.material.clone());
    &carrier
  } else {
    mesh
  };

  let handle = mesh.get_or_create_handle()?;
  let layout = mesh.manifold_handle.layout();
  split_by_plane(
    handle,
    mesh.transform.as_slice(),
    plane_normal.x,
    plane_normal.y,
    plane_normal.z,
    plane_offset,
  );

  let mut sharp = super::sharp_edges::SharpEdges::default();
  sharp.add(&mesh.mesh, &mesh.transform);
  let half = |ix: usize| {
    let encoded = crate::mesh_ops::mesh_boolean::take_manifold_output(get_split_output(ix));
    let out = crate::mesh_ops::mesh_boolean::decode_manifold_output(&encoded);
    // With normals to keep, the cap stays unwelded from the surface it cuts: its vertices need
    // the cap's own.
    let mut m = crate::mesh_ops::mesh_boolean::manifold_output_to_mesh(&out, &layout, authored);
    sharp.carry(&mut m);
    let mut manifold_handle = ManifoldHandle::with_layout(out.handle, layout.clone());
    if let Some(ch) = m.vertex_channels.remove(NORMALS) {
      // that handle's layout carries the normals lane, which this mesh no longer has
      manifold_handle = ManifoldHandle::new_empty();
      let mut cap: Vec<_> = Vec::new();
      for k in m.vertices.keys() {
        let [x, y, z, _] = ch.get(k).unwrap_or_default();
        match Vec3::new(x, y, z).try_normalize(0.5) {
          Some(n) => {
            m.shading_normals.insert(k, n);
          }
          None => cap.push(k),
        }
      }
      for k in cap {
        let n: Vec3 = m.vertices[k]
          .edges
          .iter()
          .flat_map(|&e| m.edges[e].faces.iter())
          .map(|&f| m.faces[f].normal(&m.vertices))
          .sum();
        m.shading_normals
          .insert(k, n.try_normalize(1e-12).unwrap_or_else(Vec3::y));
      }
      m.flags |= mesh_flags::NO_WELD;
    }
    MeshHandle {
      mesh: Rc::new(m),
      transform: Mat4::identity(),
      manifold_handle: Rc::new(manifold_handle),
      aabb: Default::default(),
      bvh: Default::default(),
      material: mesh.material.clone(),
    }
  };
  Ok((half(0), half(1)))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn split_mesh_by_plane(
  _mesh: &MeshHandle,
  _plane_normal: Vec3,
  _plane_offset: f32,
) -> Result<(MeshHandle, MeshHandle), ErrorStack> {
  Err(ErrorStack::new(
    "Mesh splitting by plane is not supported outside of wasm.",
  ))
}

#[cfg(target_arch = "wasm32")]
fn vec3s_as_f32s(points: &[Vec3]) -> &[f32] {
  unsafe { std::slice::from_raw_parts(points.as_ptr() as *const f32, points.len() * 3) }
}

#[cfg(target_arch = "wasm32")]
pub fn alpha_wrap_mesh(
  mesh: &MeshHandle,
  relative_alpha: f32,
  relative_offset: f32,
  manifold: bool,
  seeds: &[Vec3],
) -> Result<MeshHandle, ErrorStack> {
  verify_cgal_loaded()?;
  let (verts, indices) = cgal_input(&mesh.mesh);
  cgal_alpha_wrap_mesh(
    &verts,
    &indices,
    relative_alpha,
    relative_offset,
    manifold,
    vec3s_as_f32s(seeds),
  );
  cgal_result(mesh)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn alpha_wrap_mesh(
  _mesh: &MeshHandle,
  _relative_alpha: f32,
  _relative_offset: f32,
  _manifold: bool,
  _seeds: &[Vec3],
) -> Result<MeshHandle, ErrorStack> {
  Err(ErrorStack::new(
    "Alpha wrapping is not supported outside of wasm",
  ))
}

pub enum SmoothType {
  CatmullClark,
  Loop,
  DooSabin,
  Sqrt,
}

impl FromStr for SmoothType {
  type Err = ErrorStack;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s.to_lowercase().as_str() {
      "catmull" | "catmullclark" | "catmull-clark" | "catmull_clark" | "catmull clark" => {
        Ok(SmoothType::CatmullClark)
      }
      "loop" => Ok(SmoothType::Loop),
      "doosabin" | "doo-sabin" | "doo_sabin" | "doo sabin" => Ok(SmoothType::DooSabin),
      "sqrt" => Ok(SmoothType::Sqrt),
      _ => Err(ErrorStack::new(format!(
        "Invalid smooth type: {s}.  Expected one of: CatmullClark, Loop, DooSabin, Sqrt",
      ))),
    }
  }
}

#[cfg(target_arch = "wasm32")]
pub fn smooth_mesh(
  mesh: &MeshHandle,
  smooth_type: SmoothType,
  iterations: u32,
) -> Result<MeshHandle, ErrorStack> {
  verify_cgal_loaded()?;
  let (verts, indices) = cgal_input(&mesh.mesh);
  let smooth = match smooth_type {
    SmoothType::CatmullClark => cgal_catmull_smooth_mesh,
    SmoothType::Loop => cgal_loop_smooth_mesh,
    SmoothType::DooSabin => cgal_doosabin_smooth_mesh,
    SmoothType::Sqrt => cgal_sqrt_smooth_mesh,
  };
  smooth(&verts, &indices, iterations);
  cgal_result(mesh)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn smooth_mesh(
  _mesh: &MeshHandle,
  _smooth_type: SmoothType,
  _iterations: u32,
) -> Result<MeshHandle, ErrorStack> {
  Err(ErrorStack::new(
    "Mesh smoothing is not supported outside of wasm",
  ))
}

#[cfg(target_arch = "wasm32")]
pub fn alpha_wrap_points(
  points: &[Vec3],
  relative_alpha: f32,
  relative_offset: f32,
  manifold: bool,
  seeds: &[Vec3],
) -> Result<MeshHandle, ErrorStack> {
  verify_cgal_loaded()?;

  cgal_alpha_wrap_points(
    vec3s_as_f32s(points),
    relative_alpha,
    relative_offset,
    manifold,
    vec3s_as_f32s(seeds),
  );

  read_cgal_output_mesh(Mat4::identity(), None)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn alpha_wrap_points(
  _points: &[Vec3],
  _relative_alpha: f32,
  _relative_offset: f32,
  _manifold: bool,
  _seeds: &[Vec3],
) -> Result<MeshHandle, ErrorStack> {
  Err(ErrorStack::new(
    "Alpha wrapping is not supported outside of wasm",
  ))
}

#[cfg(target_arch = "wasm32")]
pub fn remesh_planar_patches(
  mesh: &MeshHandle,
  max_angle_deg: f32,
  max_offset: f32,
  least_squares: bool,
  attr_tolerance: Option<f32>,
  sharp_angle_degrees: f32,
) -> Result<MeshHandle, ErrorStack> {
  verify_cgal_loaded()?;
  let input =
    super::attr_remesh::remesh_input(&mesh.mesh, attr_tolerance.map(|tol| (tol, max_offset)));
  cgal_remesh_planar_patches(
    &input.verts,
    &input.indices,
    &input.features,
    max_angle_deg,
    max_offset,
    least_squares,
  );
  with_corner_attrs(
    mesh,
    read_cgal_output_mesh(mesh.transform, mesh.material.clone())?,
    sharp_angle_degrees,
    |out| super::sharp_edges::carry_sharp_chains(&mesh.mesh, out),
  )
}

#[cfg(not(target_arch = "wasm32"))]
pub fn remesh_planar_patches(
  _mesh: &MeshHandle,
  _max_angle_deg: f32,
  _max_offset: f32,
  _least_squares: bool,
  _attr_tolerance: Option<f32>,
  _sharp_angle_degrees: f32,
) -> Result<MeshHandle, ErrorStack> {
  Err(ErrorStack::new(
    "Planar patch remeshing is not supported outside of wasm",
  ))
}

#[cfg(target_arch = "wasm32")]
pub fn isotropic_remesh(
  mesh: &MeshHandle,
  target_edge_length: f32,
  max_iterations: u32,
  protect_borders: bool,
  auto_sharp_edges: bool,
  sharp_angle_threshold_degrees: f32,
  shading_sharp_angle_degrees: f32,
) -> Result<MeshHandle, ErrorStack> {
  verify_cgal_loaded()?;
  let input = super::attr_remesh::remesh_input(&mesh.mesh, None);
  cgal_remesh_isotropic(
    &input.verts,
    &input.indices,
    &input.features,
    target_edge_length,
    max_iterations,
    protect_borders,
    auto_sharp_edges,
    sharp_angle_threshold_degrees,
  );
  with_corner_attrs(
    mesh,
    read_cgal_output_mesh(mesh.transform, mesh.material.clone())?,
    shading_sharp_angle_degrees,
    carry_split_sharp_edges(mesh),
  )
}

#[cfg(not(target_arch = "wasm32"))]
pub fn isotropic_remesh(
  _mesh: &MeshHandle,
  _target_edge_length: f32,
  _max_iterations: u32,
  _protect_borders: bool,
  _auto_sharp_edges: bool,
  _sharp_angle_threshold_degrees: f32,
  _shading_sharp_angle_degrees: f32,
) -> Result<MeshHandle, ErrorStack> {
  Err(ErrorStack::new(
    "Isotropic remeshing is not supported outside of wasm",
  ))
}

#[cfg(target_arch = "wasm32")]
pub fn delaunay_remesh(
  mesh: &MeshHandle,
  target_edge_length: f32,
  facet_distance: f32,
  auto_sharp_edges: bool,
  sharp_angle_threshold_degrees: f32,
  shading_sharp_angle_degrees: f32,
) -> Result<MeshHandle, ErrorStack> {
  verify_cgal_loaded()?;
  let (verts, indices) = cgal_input(&mesh.mesh);
  cgal_remesh_delaunay(
    &verts,
    &indices,
    target_edge_length,
    facet_distance,
    auto_sharp_edges,
    sharp_angle_threshold_degrees,
  );
  let mut out = read_cgal_output_mesh(mesh.transform, mesh.material.clone())?;
  // Delaunay remeshing sometimes flips components (only manifold ones can be re-oriented).
  Rc::make_mut(&mut out.mesh).orient_connected_components_outward();
  with_corner_attrs(
    mesh,
    out,
    shading_sharp_angle_degrees,
    carry_split_sharp_edges(mesh),
  )
}

#[cfg(not(target_arch = "wasm32"))]
pub fn delaunay_remesh(
  _mesh: &MeshHandle,
  _target_edge_length: f32,
  _facet_distance: f32,
  _auto_sharp_edges: bool,
  _sharp_angle_threshold_degrees: f32,
  _shading_sharp_angle_degrees: f32,
) -> Result<MeshHandle, ErrorStack> {
  Err(ErrorStack::new(
    "Delaunay remeshing is not supported outside of wasm",
  ))
}

/// The source triangle under each face of `out`, a self-union of `src` in `src`'s local space.
/// Along the way, edges where two of `src`'s sheets were cut through each other are marked sharp
/// (they are creases by construction, whatever their dihedral angle), and edges that are pieces
/// of one of `src`'s own edges take that edge's flag.
#[cfg(target_arch = "wasm32")]
fn mark_cut_curves(src: &MeshHandle, out: &mut LinkedMesh<()>) -> FxHashMap<FaceKey, FaceKey> {
  let bvh = src.get_or_create_bvh();
  let src_faces: Vec<FaceKey> = src.mesh.faces.keys().collect();
  let world = |p: Vec3| (src.transform * p.push(1.)).xyz();
  let pos = |m: &LinkedMesh<()>, vk: VertexKey| m.vertices[vk].position;

  let (mut lo, mut hi) = (Vec3::repeat(f32::INFINITY), Vec3::repeat(f32::NEG_INFINITY));
  let mut centroids = Vec::with_capacity(out.faces.len());
  for face in out.faces.values() {
    let [a, b, c] = face.vertices.map(|vk| pos(out, vk));
    (lo, hi) = (lo.inf(&a).inf(&b).inf(&c), hi.sup(&a).sup(&b).sup(&c));
    centroids.push(world((a + b + c) / 3.));
  }
  let under = bvh.shared().closest_points(&centroids);
  let face_src: FxHashMap<FaceKey, FaceKey> = (out.faces.keys())
    .zip(under)
    .map(|(fk, (tri, ..))| (fk, src_faces[tri as usize]))
    .collect();
  // Slack for the snap rounding and pinch separation the union applies to vertices.
  let tol_sq = (5e-5 * (hi - lo).magnitude()).powi(2);

  let sharp: Vec<_> = out
    .edges
    .iter()
    .filter(|(_, e)| e.faces.len() == 2)
    .filter_map(|(ek, e)| {
      let (sa, sb) = (face_src[&e.faces[0]], face_src[&e.faces[1]]);
      if sa == sb {
        return None;
      }
      let shared = src.mesh.faces[sa]
        .edges
        .into_iter()
        .find(|k| src.mesh.faces[sb].edges.contains(k))
        .map(|k| &src.mesh.edges[k])
        .filter(|se| {
          let [a, b] = se.vertices.map(|vk| pos(&src.mesh, vk));
          let ab = b - a;
          e.vertices.iter().all(|&vk| {
            let p = pos(out, vk);
            let t = ((p - a).dot(&ab) / ab.norm_squared()).clamp(0., 1.);
            (a + ab * t - p).norm_squared() <= tol_sq
          })
        });
      Some((ek, shared.is_none_or(|se| se.sharp)))
    })
    .collect();
  for (ek, sharp) in sharp {
    out.edges[ek].sharp = sharp;
  }
  face_src
}

/// Gives each vertex of `out` the channel values of `src` at that point of the source triangle
/// under one of its faces. Exact for vertices `src` already had; on a cut curve, where the two
/// sheets disagree, the first face's sheet wins.
#[cfg(target_arch = "wasm32")]
fn transfer_attrs_by_source(
  src: &LinkedMesh<()>,
  out: &mut LinkedMesh<()>,
  face_src: &FxHashMap<FaceKey, FaceKey>,
) {
  let mut channels: Vec<_> = src
    .vertex_channels
    .iter()
    .map(|(name, ch)| (name, ch, ch.empty_like().with_capacity(out.vertex_slots())))
    .collect();
  let mut done =
    fxhash::FxHashSet::with_capacity_and_hasher(out.vertices.len(), Default::default());
  for (fk, face) in out.faces.iter() {
    let keys = src.faces[face_src[&fk]].vertices;
    let tri = keys.map(|vk| src.vertices[vk].position);
    for vk in face.vertices {
      if !done.insert(vk) {
        continue;
      }
      let p = out.vertices[vk].position;
      let bary = match tri.iter().position(|q| *q == p) {
        Some(ix) => std::array::from_fn(|i| (i == ix) as u8 as f32),
        None => super::attr_remesh::plane_bary(&p, &tri),
      };
      let srcs = [(keys[0], bary[0]), (keys[1], bary[1]), (keys[2], bary[2])];
      for (_, src_ch, dst_ch) in channels.iter_mut() {
        if let Some(v) = src_ch.blend(&srcs) {
          dst_ch.set(vk, v);
        }
      }
    }
  }
  for (name, _, ch) in channels {
    out.vertex_channels.insert(name.clone(), ch);
  }
}

#[cfg(target_arch = "wasm32")]
pub fn self_union(
  mesh: &MeshHandle,
  nonzero: bool,
  split_seams: bool,
  shading_sharp_angle_degrees: f32,
) -> Result<MeshHandle, ErrorStack> {
  verify_cgal_loaded()?;
  let (verts, indices) = cgal_input(&mesh.mesh);
  cgal_self_union(&verts, &indices, nonzero);
  let mut out = read_cgal_output_mesh(mesh.transform, mesh.material.clone())?;
  if split_seams {
    return with_corner_attrs(mesh, out, shading_sharp_angle_degrees, |out| {
      mark_cut_curves(mesh, out);
    });
  }
  let face_src = mark_cut_curves(mesh, Rc::make_mut(&mut out.mesh));
  if !mesh.mesh.vertex_channels.is_empty() {
    transfer_attrs_by_source(&mesh.mesh, Rc::make_mut(&mut out.mesh), &face_src);
    // A handle built before the transfer has no lanes for the new channels.
    out.manifold_handle = Rc::new(crate::ManifoldHandle::new_empty());
  }
  Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn self_union(
  _mesh: &MeshHandle,
  _nonzero: bool,
  _split_seams: bool,
  _shading_sharp_angle_degrees: f32,
) -> Result<MeshHandle, ErrorStack> {
  Err(ErrorStack::new(
    "self_union is not supported outside of wasm",
  ))
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(module = "src/geoscript/text_to_path")]
extern "C" {
  fn get_cached_text_to_svg_path(
    text: &str,
    font_family: &str,
    font_size: f32,
    font_weight: &str,
    font_style: &str,
    letter_spacing: f32,
  ) -> Option<String>;
  fn get_cached_text_to_svg_err(
    text: &str,
    font_family: &str,
    font_size: f32,
    font_weight: &str,
    font_style: &str,
    letter_spacing: f32,
  ) -> Option<String>;
}

/// Returns `None` if not yet cached, `Err` if fetch failed, `Ok(svg_string)` if ready.
#[cfg(target_arch = "wasm32")]
pub(crate) fn get_cached_svg_path_str(
  text: &str,
  font_family: &str,
  font_size: f32,
  font_weight: &str,
  font_style: &str,
  letter_spacing: f32,
) -> Result<Option<String>, ErrorStack> {
  if let Some(err) = get_cached_text_to_svg_err(
    text,
    font_family,
    font_size,
    font_weight,
    font_style,
    letter_spacing,
  ) {
    return Err(ErrorStack::new(err));
  }
  Ok(get_cached_text_to_svg_path(
    text,
    font_family,
    font_size,
    font_weight,
    font_style,
    letter_spacing,
  ))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn get_cached_svg_path_str(
  _text: &str,
  _font_family: &str,
  _font_size: f32,
  _font_weight: &str,
  _font_style: &str,
  _letter_spacing: f32,
) -> Result<Option<String>, ErrorStack> {
  Err(ErrorStack::new(
    "text_to_* builtins are not supported outside of wasm",
  ))
}

pub(crate) fn tessellate_svg_path_with_lyon(
  svg_path: &str,
  width: f32,
  height: f32,
) -> Result<LinkedMesh<()>, ErrorStack> {
  use lyon_extra::parser::{ParserOptions, PathParser, Source};
  use lyon_tessellation::{
    geom::Point, geometry_builder::Positions, path::Path, BuffersBuilder, FillOptions, FillRule,
    FillTessellator, VertexBuffers,
  };

  let mut builder = Path::builder();
  PathParser::new()
    .parse(
      &ParserOptions::DEFAULT,
      &mut Source::new(svg_path.chars()),
      &mut builder,
    )
    .map_err(|e| ErrorStack::new(format!("Error parsing SVG path: {e:?}")))?;
  let path = builder.build();

  let mut buffers: VertexBuffers<Point<f32>, u32> = VertexBuffers::new();
  {
    let mut vertex_builder = BuffersBuilder::new(&mut buffers, Positions);
    FillTessellator::new()
      .tessellate_path(
        &path,
        &FillOptions::default().with_fill_rule(FillRule::NonZero),
        &mut vertex_builder,
      )
      .map_err(|e| ErrorStack::new(format!("Lyon tessellation error: {e:?}")))?;
  }

  if buffers.vertices.is_empty() {
    return Err(ErrorStack::new("Lyon tessellation produced no vertices"));
  }

  // Scale to fit width/height
  if width > 0. || height > 0. {
    let (min_x, max_x, min_y, max_y) = buffers.vertices.iter().fold(
      (
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
      ),
      |(nx, xx, ny, xy), p| (nx.min(p.x), xx.max(p.x), ny.min(p.y), xy.max(p.y)),
    );
    let mw = max_x - min_x;
    let mh = max_y - min_y;
    let ar = mw / mh;
    let (sx, sy) = if width > 0. && height > 0. {
      (width / mw, height / mh)
    } else if width > 0. {
      (width / mw, (width / ar) / mh)
    } else {
      ((height * ar) / mw, height / mh)
    };
    for v in &mut buffers.vertices {
      v.x = (v.x - min_x) * sx;
      v.y = (v.y - min_y) * sy;
    }
  }

  // Pack as flat XZ-plane vertex buffer (y=0)
  let mut verts_flat = Vec::with_capacity(buffers.vertices.len() * 3);
  for p in &buffers.vertices {
    verts_flat.extend_from_slice(&[p.x, 0., p.y]);
  }

  Ok(LinkedMesh::from_raw_indexed(
    &verts_flat,
    &buffers.indices,
    None,
    None,
  ))
}
