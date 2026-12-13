//! Byte codec for moving a `LinkedMesh` between wasm instances. Arenas are compacted on the way
//! out (slot order, adjacency order and every side table kept), so a decoded mesh is the
//! canonical dense form of its source and re-encodes to the same bytes. Input is trusted: it only
//! ever comes from `encode` in the same binary.

use fxhash::FxHashMap;
use smallvec::SmallVec;

use crate::{
  arena::{Arena, Key, SideMap},
  linked_mesh::{
    Channel, ChannelStore, Edge, EdgeKey, Face, FaceKey, FlipXform, Interp, SpatialXform, Vec3,
    Vertex, VertexKey, Weld,
  },
  LinkedMesh,
};

/// Plain data with no padding or invalid bit patterns, copied bytewise.
///
/// # Safety
/// Every bit pattern of `size_of::<Self>()` bytes must be a valid value.
pub unsafe trait Pod: Copy {}
unsafe impl Pod for u8 {}
unsafe impl Pod for u32 {}
unsafe impl Pod for i64 {}
unsafe impl Pod for u64 {}
unsafe impl Pod for f32 {}
unsafe impl Pod for f64 {}
unsafe impl<T: Pod, const N: usize> Pod for [T; N] {}
unsafe impl Pod for Vec3 {}
unsafe impl Pod for nalgebra::Vector2<f32> {}
unsafe impl Pod for nalgebra::Vector2<f64> {}

#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
  pub fn pod<T: Pod>(&mut self, v: T) {
    self.raw(std::slice::from_ref(&v));
  }

  fn raw<T: Pod>(&mut self, v: &[T]) {
    self.0.extend_from_slice(unsafe {
      std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), std::mem::size_of_val(v))
    });
  }

  pub fn count(&mut self, n: usize) {
    self.pod(n as u32);
  }

  pub fn slice<T: Pod>(&mut self, v: &[T]) {
    self.count(v.len());
    self.raw(v);
  }

  pub fn str(&mut self, s: &str) {
    self.slice(s.as_bytes());
  }

  pub fn bool(&mut self, b: bool) {
    self.pod(b as u8);
  }
}

pub struct Reader<'a>(pub &'a [u8]);

impl Reader<'_> {
  pub fn pod<T: Pod>(&mut self) -> T {
    let (head, rest) = self.0.split_at(size_of::<T>());
    self.0 = rest;
    unsafe { head.as_ptr().cast::<T>().read_unaligned() }
  }

  pub fn count(&mut self) -> usize {
    self.pod::<u32>() as usize
  }

  pub fn vec<T: Pod>(&mut self) -> Vec<T> {
    let n = self.count();
    let (head, rest) = self.0.split_at(n * size_of::<T>());
    self.0 = rest;
    let mut out = Vec::<T>::with_capacity(n);
    unsafe {
      std::ptr::copy_nonoverlapping(head.as_ptr(), out.as_mut_ptr().cast::<u8>(), head.len());
      out.set_len(n);
    }
    out
  }

  pub fn str(&mut self) -> String {
    String::from_utf8(self.vec()).unwrap()
  }

  pub fn bool(&mut self) -> bool {
    self.pod::<u8>() != 0
  }
}

/// Slot index → position among occupied slots; `None` when that's already the identity.
struct Dense(Option<Vec<u32>>);

impl Dense {
  fn of<K: Key, V>(arena: &Arena<K, V>) -> Self {
    if arena.is_dense() {
      return Dense(None);
    }
    let mut map = vec![u32::MAX; arena.slot_count()];
    for (i, k) in arena.keys().enumerate() {
      map[k.ix() as usize] = i as u32;
    }
    Dense(Some(map))
  }

  fn ix<K: Key>(&self, k: K) -> u32 {
    match &self.0 {
      Some(map) => map[k.ix() as usize],
      None => k.ix(),
    }
  }
}

fn write_adjacency<'a, K: Key + 'a>(
  w: &mut Writer,
  lists: impl Iterator<Item = &'a [K]>,
  dense: &Dense,
) {
  let (mut counts, mut flat) = (Vec::new(), Vec::new());
  for list in lists {
    counts.push(list.len() as u32);
    flat.extend(list.iter().map(|&k| dense.ix(k)));
  }
  w.slice(&counts);
  w.slice(&flat);
}

fn read_adjacency<K: Key, C: FromIterator<K>>(r: &mut Reader) -> impl Iterator<Item = C> {
  let (counts, flat) = (r.vec::<u32>(), r.vec::<u32>());
  let mut at = 0;
  counts.into_iter().map(move |n| {
    let start = at;
    at += n as usize;
    flat[start..at].iter().map(|&i| K::dense(i)).collect()
  })
}

fn write_side<K: Key, V: Pod + Default>(
  w: &mut Writer,
  map: &SideMap<K, V>,
  dense: &Dense,
  n: usize,
) {
  let full = map.len() == n;
  w.bool(full);
  let values: Vec<V> = map.values().copied().collect();
  if !full {
    w.slice(&map.keys().map(|k| dense.ix(k)).collect::<Vec<_>>());
  }
  w.slice(&values);
}

fn read_side<K: Key, V: Pod + Default>(r: &mut Reader, n: usize) -> SideMap<K, V> {
  if r.bool() {
    return SideMap::from_dense(r.vec());
  }
  let (keys, values) = (r.vec::<u32>(), r.vec::<V>());
  let mut map = SideMap::with_capacity(if keys.is_empty() { 0 } else { n });
  for (k, v) in keys.into_iter().zip(values) {
    map.insert(K::dense(k), v);
  }
  map
}

fn write_channels<K: Key>(
  w: &mut Writer,
  channels: &FxHashMap<String, Channel<K>>,
  dense: &Dense,
  n: usize,
) {
  let mut names: Vec<&String> = channels.keys().collect();
  names.sort_unstable();
  w.count(names.len());
  for name in names {
    let c = &channels[name];
    w.str(name);
    w.slice(&[
      c.interp as u8,
      c.flip as u8,
      c.spatial as u8,
      c.weld as u8,
      c.store.arity() as u8,
    ]);
    match &c.store {
      ChannelStore::Scalar(m) => write_side(w, m, dense, n),
      ChannelStore::Vec2(m) => write_side(w, m, dense, n),
      ChannelStore::Vec3(m) => write_side(w, m, dense, n),
      ChannelStore::Vec4(m) => write_side(w, m, dense, n),
    }
  }
}

fn read_channels<K: Key>(r: &mut Reader, n: usize) -> FxHashMap<String, Channel<K>> {
  (0..r.count())
    .map(|_| {
      let name = r.str();
      let tags = r.vec::<u8>();
      let store = match tags[4] {
        1 => ChannelStore::Scalar(read_side(r, n)),
        2 => ChannelStore::Vec2(read_side(r, n)),
        3 => ChannelStore::Vec3(read_side(r, n)),
        _ => ChannelStore::Vec4(read_side(r, n)),
      };
      let channel = Channel {
        interp: [Interp::Lerp, Interp::LerpNormalize][tags[0] as usize],
        flip: [FlipXform::Identity, FlipXform::Negate][tags[1] as usize],
        spatial: [SpatialXform::Identity, SpatialXform::Direction][tags[2] as usize],
        weld: [Weld::Blend, Weld::Min, Weld::Max][tags[3] as usize],
        store,
      };
      (name, channel)
    })
    .collect()
}

impl LinkedMesh<()> {
  pub fn encode(&self, w: &mut Writer) {
    let (nv, ne, nf) = (self.vertices.len(), self.edges.len(), self.faces.len());
    let (vd, ed, fd) = (
      Dense::of(&self.vertices),
      Dense::of(&self.edges),
      Dense::of(&self.faces),
    );
    w.slice(&[nv as u32, ne as u32, nf as u32, self.flags]);
    w.bool(self.transform.is_some());
    if let Some(t) = &self.transform {
      w.slice(t.as_slice());
    }

    w.slice(
      &self
        .vertices
        .values()
        .map(|v| v.position)
        .collect::<Vec<_>>(),
    );
    write_adjacency(w, self.vertices.values().map(|v| &v.edges[..]), &ed);

    let edge_verts: Vec<[u32; 2]> = self
      .edges
      .values()
      .map(|e| e.vertices.map(|k| vd.ix(k)))
      .collect();
    w.slice(&edge_verts);
    write_adjacency(w, self.edges.values().map(|e| &e.faces[..]), &fd);
    w.slice(
      &self
        .edges
        .values()
        .map(|e| e.sharp as u8)
        .collect::<Vec<_>>(),
    );

    let faces: Vec<[u32; 6]> = self
      .faces
      .values()
      .map(|f| {
        let (v, e) = (f.vertices.map(|k| vd.ix(k)), f.edges.map(|k| ed.ix(k)));
        [v[0], v[1], v[2], e[0], e[1], e[2]]
      })
      .collect();
    w.slice(&faces);

    write_side(w, &self.shading_normals, &vd, nv);
    write_side(w, &self.displacement_normals, &vd, nv);
    write_side(w, &self.edge_displacement_normals, &ed, ne);
    write_channels(w, &self.vertex_channels, &vd, nv);
    write_channels(w, &self.edge_channels, &ed, ne);
  }

  pub fn decode(r: &mut Reader) -> Self {
    let [nv, ne, _nf, flags] = r.vec::<u32>()[..] else {
      unreachable!()
    };
    let (nv, ne) = (nv as usize, ne as usize);
    let transform = r
      .bool()
      .then(|| crate::linked_mesh::Mat4::from_column_slice(&r.vec::<f32>()));

    let positions = r.vec::<Vec3>();
    let vertices = Arena::from_vec(
      positions
        .into_iter()
        .zip(read_adjacency::<EdgeKey, _>(r))
        .map(|(position, edges)| Vertex { position, edges })
        .collect(),
    );

    let edge_verts = r.vec::<[u32; 2]>();
    let edge_faces: Vec<SmallVec<[FaceKey; 2]>> = read_adjacency::<FaceKey, _>(r).collect();
    let sharp = r.vec::<u8>();
    let edges = Arena::from_vec(
      edge_verts
        .into_iter()
        .zip(edge_faces)
        .zip(sharp)
        .map(|((v, faces), sharp)| Edge {
          vertices: v.map(VertexKey::dense),
          faces,
          sharp: sharp != 0,
        })
        .collect(),
    );

    let faces = Arena::from_vec(
      r.vec::<[u32; 6]>()
        .into_iter()
        .map(|f| Face {
          vertices: [f[0], f[1], f[2]].map(VertexKey::dense),
          edges: [f[3], f[4], f[5]].map(EdgeKey::dense),
          data: (),
        })
        .collect(),
    );

    LinkedMesh {
      vertices,
      faces,
      edges,
      transform,
      shading_normals: read_side(r, nv),
      displacement_normals: read_side(r, nv),
      edge_displacement_normals: read_side(r, ne),
      vertex_channels: read_channels(r, nv),
      edge_channels: read_channels(r, ne),
      flags,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::Triangle;

  #[test]
  fn sparse_arenas_compact_to_a_fixed_point() {
    let p = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
    let (a, b, c, d) = (p(0., 0., 0.), p(1., 0., 0.), p(0., 1., 0.), p(0., 0., 1.));
    let mut mesh: LinkedMesh<()> = LinkedMesh::from_triangles([
      Triangle::new(a, c, b),
      Triangle::new(a, b, d),
      Triangle::new(b, c, d),
      Triangle::new(c, a, d),
    ]);
    let first = mesh.faces.keys().next().unwrap();
    mesh.remove_face(first);
    assert!(!mesh.faces.is_dense());

    let encode = |m: &LinkedMesh<()>| {
      let mut w = Writer::default();
      m.encode(&mut w);
      w.0
    };
    let bytes = encode(&mesh);
    let out = LinkedMesh::decode(&mut Reader(&bytes));
    assert!(out.faces.is_dense() && out.edges.is_dense());
    assert_eq!(encode(&out), bytes);
    let raw = |m: &LinkedMesh<()>| {
      let raw = m.to_raw_indexed(false, false, false);
      (raw.vertices, raw.indices)
    };
    assert_eq!(raw(&mesh), raw(&out));
  }
}
