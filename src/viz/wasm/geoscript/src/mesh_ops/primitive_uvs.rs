//! Analytic UVs for primitive meshes.  UVs are per-vertex, so every seam duplicates vertices and
//! the result is flagged `NO_WELD`; flat maps are in world units, wrapped maps span U once with V
//! in circumferences (square texels), matching `compute_uvs`' planar and cylindrical conventions.

use std::f32::consts::TAU;

use fxhash::FxHashMap;
use mesh::{
  linked_mesh::{mesh_flags, Vec3},
  LinkedMesh,
};

use super::compute_uvs::attach_uv_tangent;

type CornerUv = ([f32; 2], [f32; 4], u32);

/// Assigns each triangle corner the UV, tangent and chart id `f` gives it.  Corners of a shared
/// vertex stay shared only while they agree on chart and UV.
fn corner_uvs(
  mesh: &LinkedMesh<()>,
  f: impl Fn(&[Vec3; 3], Vec3) -> [CornerUv; 3],
) -> LinkedMesh<()> {
  let raw = mesh.to_raw_indexed(false, false, false);
  let pos = |i: usize| {
    Vec3::new(
      raw.vertices[3 * i],
      raw.vertices[3 * i + 1],
      raw.vertices[3 * i + 2],
    )
  };
  let (mut verts, mut uvs, mut tangents) = (Vec::new(), Vec::new(), Vec::new());
  let mut indices = Vec::with_capacity(raw.indices.len());
  let mut split: FxHashMap<(usize, u32, [i32; 2]), u32> = FxHashMap::default();
  for tri in raw.indices.chunks(3) {
    let ps = [
      pos(tri[0] as usize),
      pos(tri[1] as usize),
      pos(tri[2] as usize),
    ];
    let normal = (ps[1] - ps[0]).cross(&(ps[2] - ps[0])).normalize();
    for (&orig, (uv, tangent, chart)) in tri.iter().zip(f(&ps, normal)) {
      // Quantized: the same corner reached through two faces of one chart differs by rounding.
      let key = (
        orig as usize,
        chart,
        uv.map(|c| (c * 65536.).round() as i32),
      );
      indices.push(*split.entry(key).or_insert_with(|| {
        verts.extend_from_slice(&raw.vertices[3 * orig as usize..][..3]);
        uvs.extend_from_slice(&uv);
        tangents.extend_from_slice(&tangent);
        (uvs.len() / 2 - 1) as u32
      }));
    }
  }
  let mut out = LinkedMesh::from_raw_indexed(&verts, &indices, None, None);
  attach_uv_tangent(&mut out, &uvs, Some(&tangents), 1.);
  if out.vertices.len() != mesh.vertices.len() {
    out.flags |= mesh_flags::NO_WELD;
  }
  out
}

/// Planar projection onto the corner's own face, U along `up × normal` so textures read upright
/// and unmirrored from outside.
fn facet(p: Vec3, normal: Vec3) -> CornerUv {
  let up = if normal.y.abs() > 0.999 {
    Vec3::new(0., 0., -normal.y.signum())
  } else {
    Vec3::new(0., 1., 0.)
  };
  let t = up.cross(&normal).normalize();
  let b = normal.cross(&t);
  let chart = [normal.x, normal.y, normal.z].iter().fold(0, |acc, c| {
    acc << 10 | ((c * 511.).round() as i32 + 512) as u32
  });
  ([p.dot(&t), p.dot(&b)], [t.x, t.y, t.z, 1.], chart + 1)
}

/// One planar chart per flat face: every crease becomes a seam.
pub fn facet_uvs(mesh: &LinkedMesh<()>) -> LinkedMesh<()> {
  corner_uvs(mesh, |ps, normal| ps.map(|p| facet(p, normal)))
}

/// Surface of revolution about Y: U wraps once with a single meridian seam, V is `arc(p)` — the
/// distance along the profile — in circumferences of `radius`.  Corners on the axis take the mean
/// U of their triangle.  With `flat_caps`, faces normal to the axis get a planar disk instead.
pub fn revolved_uvs(
  mesh: &LinkedMesh<()>,
  radius: f32,
  flat_caps: bool,
  arc: impl Fn(Vec3) -> f32,
) -> LinkedMesh<()> {
  let circumference = TAU * radius;
  corner_uvs(mesh, |ps, normal| {
    if flat_caps && normal.y.abs() > 0.999 {
      return ps.map(|p| {
        let (uv, tangent, _) = facet(p, normal);
        (uv.map(|c| c / circumference), tangent, 1)
      });
    }
    let on_axis = ps.map(|p| p.x.hypot(p.z) < radius * 1e-5);
    let mut us = ps.map(|p| 0.5 - p.z.atan2(p.x) / TAU);
    let off_axis = |us: &[f32; 3]| {
      (0..3)
        .filter(|&i| !on_axis[i])
        .map(|i| us[i])
        .collect::<Vec<_>>()
    };
    let spread = off_axis(&us);
    if spread.iter().fold(0f32, |a, &u| a.max(u)) - spread.iter().fold(1f32, |a, &u| a.min(u)) > 0.5
    {
      for u in &mut us {
        *u += if *u < 0.5 { 1. } else { 0. };
      }
    }
    let wrapped = off_axis(&us);
    let mean = wrapped.iter().sum::<f32>() / wrapped.len().max(1) as f32;
    [0, 1, 2].map(|i| {
      let u = if on_axis[i] { mean } else { us[i] };
      let theta = (0.5 - u) * TAU;
      (
        [u, arc(ps[i]) / circumference],
        [theta.sin(), 0., -theta.cos(), 1.],
        0,
      )
    })
  })
}

/// Equirectangular: V is latitude, so the map is isotropic at the equator and pinches at the poles.
pub fn sphere_uvs(mesh: &LinkedMesh<()>, radius: f32) -> LinkedMesh<()> {
  revolved_uvs(mesh, radius, false, |p| {
    radius * (p.y / radius).clamp(-1., 1.).asin()
  })
}

/// `half_height` is half the cylindrical section; the hemispheres continue V along their arcs.
pub fn capsule_uvs(mesh: &LinkedMesh<()>, radius: f32, half_height: f32) -> LinkedMesh<()> {
  revolved_uvs(mesh, radius, false, |p| {
    let over = (p.y.abs() - half_height).max(0.);
    p.y.signum() * (p.y.abs().min(half_height) + radius * (over / radius).min(1.).asin())
  })
}

/// V runs up the slant, so texels stay square at the base.
pub fn cone_uvs(mesh: &LinkedMesh<()>, radius: f32, height: f32) -> LinkedMesh<()> {
  let slant = radius.hypot(height) / height;
  revolved_uvs(mesh, radius, true, |p| p.y * slant)
}

#[cfg(test)]
mod tests {
  use mesh::linked_mesh::mesh_flags;

  /// Per-face UV corners of the first rendered mesh, plus its vertex count and flags.
  fn face_uvs(src: &str) -> (Vec<[[f32; 2]; 3]>, usize, u32) {
    let ctx = crate::parse_and_eval_program(src).unwrap();
    let mesh = &ctx.rendered_meshes.into_inner()[0].mesh.mesh;
    let uv = &mesh.vertex_channels["uv"];
    let faces = mesh
      .faces
      .values()
      .map(|f| f.vertices.map(|k| uv.get(k).map(|v| [v[0], v[1]]).unwrap()))
      .collect();
    (faces, mesh.vertices.len(), mesh.flags)
  }

  #[test]
  fn primitives_carry_unmirrored_seam_split_uvs() {
    for src in [
      "grid(4, 2) | render",
      "box(2, 3, 4, uvs=true) | render",
      "box(2, uvs=true) | render",
      "icosphere(3, 3, uvs=true) | render",
      "cylinder(2, 5, 16, 2, uvs=true) | render",
      "capsule(2, 5, 4, 16, 2, uvs=true) | render",
      "cone(2, 5, 16, 2, uvs=true) | render",
      "octahedron(2, uvs=true) | render",
      "tetrahedron(2, uvs=true) | render",
      "dodecahedron(2, uvs=true) | render",
      "icosahedron(2, uvs=true) | render",
      "bipyramid(5, 2, 3, uvs=true) | render",
    ] {
      let (faces, _, _) = face_uvs(src);
      for [a, b, c] in &faces {
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        assert!(
          area > 0.,
          "{src}: mirrored or degenerate face {a:?} {b:?} {c:?}"
        );
        let us = [a[0], b[0], c[0]];
        let spread =
          us.iter().fold(f32::MIN, |m, &u| m.max(u)) - us.iter().fold(f32::MAX, |m, &u| m.min(u));
        assert!(
          !["icosphere", "cylinder", "capsule", "cone"]
            .iter()
            .any(|p| src.starts_with(p))
            || spread < 0.5,
          "{src}: face bridges the U seam"
        );
      }
    }
  }

  #[test]
  fn seams_split_only_where_needed() {
    let (_, grid_verts, grid_flags) = face_uvs("grid(4, 2) | render");
    assert_eq!((grid_verts, grid_flags), (9, 0));

    let (faces, verts, flags) = face_uvs("box(2, uvs=true) | render");
    assert_eq!((verts, flags), (24, mesh_flags::NO_WELD));
    for face in &faces {
      for [u, v] in face {
        assert!(
          u.abs() == 1. && v.abs() == 1.,
          "world-unit planar chart, got {face:?}"
        );
      }
    }

    let plain = crate::parse_and_eval_program("box(2) | render").unwrap();
    let plain = &plain.rendered_meshes.into_inner()[0].mesh.mesh;
    assert!(plain.vertices.len() == 8 && !plain.vertex_channels.contains_key("uv"));

    // U wraps exactly once and V spans a quarter circumference each side of the equator.
    let (faces, ..) = face_uvs("icosphere(3, 3, uvs=true) | render");
    let (mut u_min, mut u_max, mut v_max) = (f32::MAX, f32::MIN, 0f32);
    for [u, v] in faces.iter().flatten() {
      (u_min, u_max, v_max) = (u_min.min(*u), u_max.max(*u), v_max.max(v.abs()));
    }
    assert!(
      u_min >= 0. && u_max > 1. && u_max < 1.5,
      "u range {u_min}..{u_max}"
    );
    assert!((v_max - 0.25).abs() < 1e-4, "v max {v_max}");
  }
}
