//! Carries explicit sharp-edge flags from an op's inputs onto the mesh it rebuilds.
use fxhash::{FxHashMap, FxHashSet};
use mesh::linked_mesh::Vec3;
#[cfg(any(target_arch = "wasm32", test))]
use mesh::linked_mesh::{Edge, Mat4, VertexKey};
use mesh::LinkedMesh;
use smallvec::SmallVec;

pub(super) fn bits(p: Vec3) -> [u32; 3] {
  [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()]
}

/// Sharp edges of the inputs of an op that cuts or splits edges in place, in the output's space.
#[cfg(any(target_arch = "wasm32", test))]
#[derive(Default)]
pub(crate) struct SharpEdges {
  verts: Vec<Vec3>,
  segs: Vec<[u32; 2]>,
}

#[cfg(any(target_arch = "wasm32", test))]
impl SharpEdges {
  pub fn add(&mut self, mesh: &LinkedMesh<()>, transform: &Mat4) {
    if !mesh.edges.values().any(|e| e.sharp) {
      return;
    }
    let mut ix_of = FxHashMap::default();
    let verts = &mut self.verts;
    let mut ix = |vk: VertexKey| {
      let p = (transform * mesh.vertices[vk].position.push(1.)).xyz();
      *ix_of.entry(bits(p)).or_insert_with(|| {
        verts.push(p);
        verts.len() as u32 - 1
      })
    };
    mesh.vertices.keys().for_each(|vk| {
      ix(vk);
    });
    let sharp = mesh.edges.values().filter(|e| e.sharp);
    self.segs.extend(sharp.map(|e| e.vertices.map(&mut ix)));
  }

  /// Marks an edge of `out` sharp if it is a piece of one of these: each end is either that
  /// edge's own vertex or a vertex the op created on it. Ends are matched to input vertices rather
  /// than by distance alone since the far side of a sliver along a crease is just as close to it.
  pub fn carry(&self, out: &mut LinkedMesh<()>) {
    self.carry_where(out, |_| true)
  }

  /// `carry` restricted to the edges `eligible` accepts.
  pub fn carry_where(&self, out: &mut LinkedMesh<()>, eligible: impl Fn(&Edge) -> bool) {
    let Some(&first) = self.verts.first().filter(|_| !self.segs.is_empty()) else {
      return;
    };
    let (lo, hi) = self
      .verts
      .iter()
      .fold((first, first), |(lo, hi), p| (lo.inf(p), hi.sup(p)));
    // a few f32 ulps at the inputs' scale: what re-deriving a position costs
    let tol = 2e-6 * (hi - lo).magnitude();
    let ends = |s: u32| self.segs[s as usize].map(|i| self.verts[i as usize]);
    let len = |s| {
      let [a, b] = ends(s);
      (b - a).magnitude()
    };
    let n_segs = self.segs.len() as u32;
    // Segments are binned at half-cell steps, so a point on one finds it within its 3x3x3.
    let h = ((0..n_segs).map(len).sum::<f32>() / n_segs as f32).max(4. * tol);
    let cell = |p: Vec3| <[i32; 3]>::from(p.map(|x| (x / h).floor() as i32));
    type Grid = FxHashMap<[i32; 3], SmallVec<[u32; 4]>>;
    let (mut vtx_grid, mut seg_grid) = (Grid::default(), Grid::default());
    for (i, &p) in self.verts.iter().enumerate() {
      vtx_grid.entry(cell(p)).or_default().push(i as u32);
    }
    for s in 0..n_segs {
      let [a, b] = ends(s);
      let steps = (len(s) / h * 2.).ceil().max(1.);
      for step in 0..=steps as u32 {
        let slot = seg_grid
          .entry(cell(a.lerp(&b, step as f32 / steps)))
          .or_default();
        if slot.last() != Some(&s) {
          slot.push(s);
        }
      }
    }
    fn around<'a>(grid: &'a Grid, [x, y, z]: [i32; 3]) -> impl Iterator<Item = u32> + 'a {
      (0..27)
        .filter_map(move |n| grid.get(&[x + n % 3 - 1, y + n / 3 % 3 - 1, z + n / 9 - 1]))
        .flatten()
        .copied()
    }
    let input_vtx = |p: Vec3| {
      around(&vtx_grid, cell(p))
        .map(|i| (i, (self.verts[i as usize] - p).norm_squared()))
        .filter(|&(_, d)| d <= tol * tol)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
    };
    let mut input_of: FxHashMap<VertexKey, Option<u32>> = FxHashMap::default();
    for e in out.edges.values_mut().filter(|e| !e.sharp && eligible(e)) {
      let [p, q] = e.vertices.map(|vk| {
        let p = out.vertices[vk].position;
        (p, *input_of.entry(vk).or_insert_with(|| input_vtx(p)))
      });
      e.sharp = (p.1.is_none() || p.1 != q.1)
        && around(&seg_grid, cell((p.0 + q.0) * 0.5)).any(|s| {
          let [a, b] = ends(s);
          let ab = b - a;
          [p, q].iter().all(|&(p, input)| match input {
            Some(i) => self.segs[s as usize].contains(&i),
            None => {
              let t = ((p - a).dot(&ab) / ab.norm_squared()).clamp(0., 1.);
              (a + ab * t - p).norm_squared() <= tol * tol
            }
          })
        });
    }
  }
}

/// For ops that only drop vertices: marks an edge of `out` sharp when `src`'s sharp edges chain
/// between its endpoints through vertices `out` no longer has.
pub(crate) fn carry_sharp_chains(src: &LinkedMesh<()>, out: &mut LinkedMesh<()>) {
  let mut adj: FxHashMap<[u32; 3], SmallVec<[[u32; 3]; 2]>> = FxHashMap::default();
  for e in src.edges.values().filter(|e| e.sharp) {
    let [a, b] = e.vertices.map(|vk| bits(src.vertices[vk].position));
    for (a, b) in [(a, b), (b, a)] {
      let nbrs = adj.entry(a).or_default();
      if !nbrs.contains(&b) {
        nbrs.push(b);
      }
    }
  }
  if adj.is_empty() {
    return;
  }
  let kept: FxHashSet<_> = out.vertices.values().map(|v| bits(v.position)).collect();
  for e in out.edges.values_mut().filter(|e| !e.sharp) {
    let [u, v] = e.vertices.map(|vk| bits(out.vertices[vk].position));
    e.sharp = adj.get(&u).is_some_and(|starts| {
      starts.iter().any(|&start| {
        let (mut prev, mut cur) = (u, start);
        while cur != v && !kept.contains(&cur) {
          let [a, b] = adj[&cur][..] else {
            return false;
          };
          (prev, cur) = (cur, if a == prev { b } else { a });
        }
        cur == v
      })
    });
  }
}
