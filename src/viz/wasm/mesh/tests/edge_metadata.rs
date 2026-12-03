use mesh::linked_mesh::{LinkedMesh, Vec3};
use nalgebra::Matrix4;

fn quad() -> LinkedMesh<()> {
  let verts = [0., 0., 0., 1., 0., 0., 1., 0., 1., 0., 0., 1.];
  LinkedMesh::from_raw_indexed(&verts, &[0, 2, 1, 0, 3, 2], None, None)
}

fn assert_edges_follow_vertices(mesh: &LinkedMesh<()>) {
  for face in mesh.faces.values() {
    for i in 0..3 {
      let mut ends = [face.vertices[i], face.vertices[(i + 1) % 3]];
      ends.sort();
      assert_eq!(mesh.edges[face.edges[i]].vertices, ends);
    }
  }
}

#[test]
fn winding_flips_keep_face_edges_aligned() {
  let mut flipped = quad();
  flipped.flip_normals();
  assert_edges_follow_vertices(&flipped);

  let mut mirrored = quad();
  mirrored.bake_transform(Matrix4::new_nonuniform_scaling(&Vec3::new(-1., 1., 1.)));
  assert_edges_follow_vertices(&mirrored);
}

/// Splitting an edge of a flipped face must leave the sharp flag on the halves of the edge it was
/// on rather than on a neighbour.
#[test]
fn sharp_flag_stays_put_when_splitting_a_flipped_face() {
  let mut mesh = quad();
  let pos = |m: &LinkedMesh<()>, e| {
    let mut ends = m.edges[e].vertices.map(|v| {
      let p = m.vertices[v].position;
      [p.x, p.z]
    });
    ends.sort_by(|a, b| a.partial_cmp(b).unwrap());
    ends
  };
  let find =
    |m: &LinkedMesh<()>, ends: [[f32; 2]; 2]| m.edges.keys().find(|&e| pos(m, e) == ends).unwrap();
  let side = find(&mesh, [[1., 0.], [1., 1.]]);
  mesh.edges[side].sharp = true;
  mesh.flip_normals();
  let border = find(&mesh, [[0., 0.], [1., 0.]]);
  mesh.split_edge(
    border,
    mesh::linked_mesh::EdgeSplitPos::middle(),
    mesh::linked_mesh::DisplacementNormalMethod::Interpolate,
  );
  let sharp: Vec<_> = mesh
    .edges
    .iter()
    .filter(|(_, e)| e.sharp)
    .map(|(k, _)| pos(&mesh, k))
    .collect();
  assert_eq!(sharp, [[[1., 0.], [1., 1.]]]);
}

fn sharp_edges(mesh: &LinkedMesh<()>) -> Vec<[[f32; 2]; 2]> {
  let mut out: Vec<_> = mesh
    .edges
    .values()
    .filter(|e| e.sharp)
    .map(|e| {
      let mut ends = e.vertices.map(|v| {
        let p = mesh.vertices[v].position;
        [p.x, p.z]
      });
      ends.sort_by(|a, b| a.partial_cmp(b).unwrap());
      ends
    })
    .collect();
  out.sort_by(|a, b| a.partial_cmp(b).unwrap());
  out
}

#[test]
fn sharp_flags_survive_append_and_plane_subdivision() {
  let mut src = quad();
  for e in src.edges.values_mut() {
    e.sharp = e.faces.len() == 2 || e.vertices.iter().all(|&v| src.vertices[v].position.z == 0.);
  }
  let marked = sharp_edges(&src);
  assert_eq!(marked.len(), 2);

  let mut joined: LinkedMesh<()> = LinkedMesh::new(0, 0, None);
  joined.append(&src, &Matrix4::identity());
  assert_eq!(sharp_edges(&joined), marked);

  // x = 0.5 cuts both the border edge and the diagonal
  joined.subdivide_by_plane(&mesh::linked_mesh::Plane {
    normal: Vec3::x(),
    w: 0.5,
  });
  assert_eq!(
    sharp_edges(&joined),
    [
      [[0., 0.], [0.5, 0.]],
      [[0., 0.], [0.5, 0.5]],
      [[0.5, 0.], [1., 0.]],
      [[0.5, 0.5], [1., 1.]],
    ]
  );
}
