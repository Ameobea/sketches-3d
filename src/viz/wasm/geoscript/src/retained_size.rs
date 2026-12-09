//! Retained-size accounting for values held by the cross-run const-eval cache.

use std::rc::Rc;

use fxhash::FxHashMap;
use mesh::{
  linked_mesh::{Edge, Face, Vec3, Vertex},
  LinkedMesh,
};

use crate::{Callable, Plane, TexKind, Value};

/// One allocation the cache keeps alive. Every edge into it — from a cache entry or from a parent
/// allocation — holds one ref, and it's dropped (releasing its own edges) when the last goes.
pub(crate) struct Node {
  bytes: usize,
  refs: u32,
  children: Vec<usize>,
}

/// By address. Mirrors the reachability graph of the cached values so that an allocation is
/// walked once for as long as it stays retained, however many entries share it: texture ops
/// freely share plane buffers and cached values wrap each other. Only allocations owned through
/// an `Rc` reachable from a value are tracked; lazily-populated memo fields (mip chains, cached
/// BVHs) can be replaced behind a shared reference, which would leave a stale address.
pub(crate) type Retained = FxHashMap<usize, Node>;

/// Takes a ref on everything `value` keeps alive, stopping at allocations already retained.
/// Returns the root refs to hand back to [`release`] and the bytes newly retained.
pub(crate) fn retain(retained: &mut Retained, value: &Value) -> (Vec<usize>, usize) {
  let mut walk = Walk {
    retained,
    frames: Vec::new(),
    roots: Vec::new(),
    added: 0,
  };
  walk.value(value);
  (walk.roots, walk.added)
}

/// Returns the bytes freed.
pub(crate) fn release(retained: &mut Retained, roots: &[usize]) -> usize {
  let mut freed = 0;
  let mut stack = roots.to_vec();
  while let Some(addr) = stack.pop() {
    let Some(node) = retained.get_mut(&addr) else {
      continue;
    };
    node.refs -= 1;
    if node.refs == 0 {
      let node = retained.remove(&addr).unwrap();
      freed += node.bytes;
      stack.extend(node.children);
    }
  }
  freed
}

/// Bytes [`release`] would free for these roots, leaving `retained` untouched.
pub(crate) fn releasable(retained: &Retained, roots: &[usize]) -> usize {
  let mut dropped: FxHashMap<usize, u32> = FxHashMap::default();
  let mut freed = 0;
  let mut stack = roots.to_vec();
  while let Some(addr) = stack.pop() {
    let Some(node) = retained.get(&addr) else {
      continue;
    };
    let n = dropped.entry(addr).or_default();
    *n += 1;
    if *n == node.refs {
      freed += node.bytes;
      stack.extend(&node.children);
    }
  }
  freed
}

struct Walk<'a> {
  retained: &'a mut Retained,
  /// One per in-progress `value`/`path`/`callable` call: the first allocation it added, which
  /// owns whatever else that call reaches.
  frames: Vec<Option<usize>>,
  roots: Vec<usize>,
  added: usize,
}

/// Slotmap arenas are sized by capacity, not live count — a mesh decimated from 1M verts still
/// holds the 1M-slot arena. Inline `SmallVec` storage only, so adjacency that spilled to the
/// heap is missed; average valence sits under the 9-edge inline capacity.
fn linked_mesh_bytes(m: &LinkedMesh<()>) -> usize {
  m.vertices.capacity() * size_of::<Vertex>()
    + m.faces.capacity() * size_of::<Face<()>>()
    + m.edges.capacity() * size_of::<Edge>()
    + (m.shading_normals.capacity()
      + m.displacement_normals.capacity()
      + m.edge_displacement_normals.capacity())
      * size_of::<Vec3>()
}

/// Estimate of what the Manifold-side copy of a mesh holds in that module's heap: f64 positions
/// and normals per vertex; halfedges, face normal, tri ref and ~2 BVH nodes per triangle.
fn manifold_twin_bytes(m: &LinkedMesh<()>) -> usize {
  m.vertices.len() * 48 + m.faces.len() * 200
}

impl Walk<'_> {
  /// False when this allocation was already retained, in which case there's nothing below it
  /// left to walk.
  fn charge(&mut self, addr: usize, bytes: usize) -> bool {
    let owner = self.frames.iter().rev().find_map(|f| *f);
    let is_new = match self.retained.get_mut(&addr) {
      Some(node) => {
        node.refs += 1;
        false
      }
      None => {
        self.retained.insert(
          addr,
          Node {
            bytes,
            refs: 1,
            children: Vec::new(),
          },
        );
        self.added += bytes;
        true
      }
    };
    match owner {
      Some(owner) => self.retained.get_mut(&owner).unwrap().children.push(addr),
      None => self.roots.push(addr),
    }
    if is_new {
      if let Some(frame @ None) = self.frames.last_mut() {
        *frame = Some(addr);
      }
    }
    is_new
  }

  fn framed(&mut self, walk: impl FnOnce(&mut Self)) {
    self.frames.push(None);
    walk(self);
    self.frames.pop();
  }

  fn str_buf(&mut self, s: &str) {
    if !s.is_empty() {
      self.charge(s.as_ptr() as usize, s.len());
    }
  }

  fn value(&mut self, value: &Value) {
    self.framed(|w| w.value_inner(value));
  }

  fn value_inner(&mut self, value: &Value) {
    match value {
      Value::Texture(tex) => {
        let planes = match &tex.storage.kind {
          TexKind::Planes(planes) => planes,
          TexKind::View(view) => &view.planes,
        };
        let spine = size_of::<crate::TextureHandle>() + planes.len() * size_of::<Rc<Plane>>();
        if !self.charge(Rc::as_ptr(tex) as usize, spine) {
          return;
        }
        for plane in planes {
          self.charge(
            Rc::as_ptr(plane) as usize,
            size_of::<Vec<f32>>() + plane.len() * size_of::<f32>(),
          );
        }
      }
      Value::Mesh(handle) => {
        let is_new = self.charge(Rc::as_ptr(handle) as usize, size_of::<crate::MeshHandle>());
        // Created on the mesh's first boolean, which is usually after its handle was first
        // retained, so it's looked for on every visit.
        if handle.manifold_handle.get() != 0 {
          self.charge(
            Rc::as_ptr(&handle.manifold_handle) as usize,
            manifold_twin_bytes(&handle.mesh),
          );
        }
        if !is_new {
          return;
        }
        self.charge(
          Rc::as_ptr(&handle.mesh) as usize,
          linked_mesh_bytes(&handle.mesh),
        );
        if let Some(material) = &handle.material {
          self.charge(Rc::as_ptr(material) as usize, size_of::<crate::Material>());
        }
      }
      Value::Sequence(seq) => {
        let addr = Rc::as_ptr(seq) as *const u8 as usize;
        if !self.charge(addr, size_of_val(&**seq)) {
          return;
        }
        if let Some(eager) = crate::seq_as_eager(&**seq) {
          // Views of one store differ in length, so each walks its own elements.
          self.charge(
            eager.inner.store_addr(),
            size_of::<Vec<Value>>() + eager.inner.capacity() * size_of::<Value>(),
          );
          for el in eager.inner.iter() {
            self.value(el);
          }
          return;
        }
        // Lazy sequences hold their source seq and callables here. Two variants
        // (`point_distribute`, mesh vertex iteration) also hold a mesh they don't report,
        // so those undercount by one handle.
        for dep in seq.consumption_deps().into_iter().flatten() {
          self.value(&dep);
        }
      }
      Value::Map(map) => {
        let bytes = size_of::<crate::ValueMap>() + map.len() * (size_of::<(String, Value)>() + 1);
        if !self.charge(Rc::as_ptr(map) as usize, bytes) {
          return;
        }
        for (key, val) in map.iter() {
          self.str_buf(key);
          self.value(val);
        }
      }
      Value::Callable(callable) => {
        if self.charge(Rc::as_ptr(callable) as usize, size_of::<Callable>()) {
          self.callable(callable);
        }
      }
      Value::Path(path) => self.path(path),
      Value::String(s) => self.str_buf(s),
      Value::Material(m) => {
        self.charge(Rc::as_ptr(m) as usize, size_of::<crate::Material>());
      }
      Value::Sdf2d(s) => {
        self.charge(Rc::as_ptr(s) as usize, s.retained_bytes());
      }
      Value::Sampler(s) => {
        self.charge(
          Rc::as_ptr(s) as usize,
          size_of::<crate::materials::Sampler>(),
        );
      }
      Value::Mat4(m) => {
        self.charge(Rc::as_ptr(m) as usize, size_of::<crate::Mat4>());
      }
      Value::Vec4(v) => {
        self.charge(Rc::as_ptr(v) as usize, size_of::<crate::Vec4>());
      }
      Value::Light(light) => {
        self.charge(&**light as *const _ as usize, size_of::<crate::Light>());
      }
      Value::Nil
      | Value::Int(_)
      | Value::Float(_)
      | Value::Vec2(_)
      | Value::Vec3(_)
      | Value::Bool(_) => (),
    }
  }

  fn path(&mut self, path: &Rc<crate::path::Path>) {
    self.framed(|w| w.path_inner(path));
  }

  fn path_inner(&mut self, path: &Rc<crate::path::Path>) {
    use crate::path::{PathKind, PathSegment};
    if !self.charge(Rc::as_ptr(path) as usize, size_of::<crate::path::Path>()) {
      return;
    }
    match &path.kind {
      PathKind::Subpath(sp) => {
        let (segs_ptr, segs_cap) = sp.segments.alloc();
        self.charge(segs_ptr, segs_cap * size_of::<PathSegment>());
        let (lens_ptr, lens_cap) = sp.cumulative_lengths.alloc();
        self.charge(lens_ptr, lens_cap * 4);
        let (anchors_ptr, anchors_cap) = sp.anchors.alloc();
        self.charge(anchors_ptr, anchors_cap);
        for seg in &sp.segments {
          if let PathSegment::Quadratic { table, .. }
          | PathSegment::Cubic { table, .. }
          | PathSegment::Arc { table, .. } = seg
          {
            self.charge(
              table.cumulative.as_ptr() as usize,
              table.cumulative.capacity() * 4,
            );
          }
        }
      }
      PathKind::Group(g) => {
        self.charge(
          g.children.as_ptr() as usize,
          g.children.capacity() * size_of::<Rc<crate::path::Path>>(),
        );
        for c in &g.children {
          self.path(c);
        }
      }
      PathKind::Abstract(a) => {
        self.charge(Rc::as_ptr(a) as *const () as usize, 64);
        for c in &a.children() {
          self.path(c);
        }
        if let Some(c) = a.closure() {
          if self.charge(Rc::as_ptr(c) as usize, size_of::<Callable>()) {
            self.callable(c);
          }
        }
      }
    }
  }

  fn callable(&mut self, callable: &Callable) {
    self.framed(|w| w.callable_inner(callable));
  }

  fn callable_inner(&mut self, callable: &Callable) {
    match callable {
      Callable::Closure(closure) => {
        let addr = Rc::as_ptr(&closure.captures) as *const u8 as usize;
        if self.charge(addr, closure.captures.len() * size_of::<Value>()) {
          for captured in closure.captures.iter() {
            self.value(captured);
          }
        }
      }
      Callable::PartiallyAppliedFn(paf) => {
        for arg in paf.args.iter().chain(paf.kwargs.values()) {
          self.value(arg);
        }
        if self.charge(Rc::as_ptr(&paf.inner) as usize, size_of::<Callable>()) {
          self.callable(&paf.inner);
        }
      }
      Callable::ComposedFn(composed) => {
        for inner in &composed.inner {
          if self.charge(Rc::as_ptr(inner) as usize, size_of::<Callable>()) {
            self.callable(inner);
          }
        }
      }
      Callable::Builtin { .. } | Callable::Dynamic { .. } => (),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn shared_allocations_live_until_their_last_holder() {
    let ctx =
      crate::parse_and_eval_program("inner = [[1, 2], [3, 4]]\na = [inner, 1]\nb = [inner, 2]")
        .unwrap();
    let get = |name| ctx.get_global(name).unwrap();
    let (_, inner_bytes) = retain(&mut Retained::default(), &get("inner"));

    let mut retained = Retained::default();
    let (a_roots, a_added) = retain(&mut retained, &get("a"));
    let (b_roots, b_added) = retain(&mut retained, &get("b"));
    assert_eq!(a_added, b_added + inner_bytes);

    assert_eq!(release(&mut retained, &a_roots), a_added - inner_bytes);
    assert_eq!(release(&mut retained, &b_roots), b_added + inner_bytes);
    assert!(retained.is_empty());
  }
}
