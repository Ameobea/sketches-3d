use std::{
  cell::{Cell, OnceCell},
  hash::Hasher,
  rc::Rc,
};

use nalgebra::{Matrix2, Matrix3, Vector2};

use crate::{
  builtins::trace_path::sample_path_subpaths,
  path::{FillRule, Path},
  transfer::{Dec, Enc, Res},
  ArgType, Callable, DynamicCallable, ErrorStack, EvalCtx, Sym, Value, Vec2,
};
use fxhash::FxHashMap;
use mesh::transfer::{Reader, Writer};

#[cfg(test)]
mod tests;
mod trace;

pub(crate) type V = Vector2<f64>;

pub(crate) struct Sample {
  pub d: f64,
  pub g: V,
  /// Identifies the nearest geometric feature and every active `min`/`max` branch; the outline
  /// can only crease where this changes.
  pub feat: u64,
}

fn mix(a: u64, b: u64) -> u64 {
  (a ^ b.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    .rotate_left(23)
    .wrapping_mul(0xD6E8_FEB8_6659_FD93)
}

/// Every node is 1-Lipschitz, which the tracer's root isolation relies on.
pub(crate) enum Node {
  Leaf(Leaf),
  Offset(Rc<Node>, f64),
  Neg(Rc<Node>),
  Min(Rc<Node>, Rc<Node>),
  Max(Rc<Node>, Rc<Node>),
  Lerp(Rc<Node>, Rc<Node>, f64),
  /// `scale * inner(inv * p)` for a similarity `fwd = inv⁻¹` with uniform factor `scale`.
  Xform {
    inner: Rc<Node>,
    inv: Matrix3<f64>,
    fwd: Matrix3<f64>,
    scale: f64,
  },
}

type Aabb = (V, V);

fn union(a: Aabb, b: Aabb) -> Aabb {
  (a.0.inf(&b.0), a.1.sup(&b.1))
}

fn encode_node(node: &Rc<Node>, e: &mut Enc) -> Res {
  e.shared(node, |e, node| {
    match node {
      Node::Leaf(leaf) => {
        e.w.pod(0u8);
        leaf.encode(&mut e.w);
      }
      Node::Offset(n, r) => {
        e.w.pod(1u8);
        encode_node(n, e)?;
        e.w.pod(*r);
      }
      Node::Neg(n) => {
        e.w.pod(2u8);
        encode_node(n, e)?;
      }
      Node::Min(a, b) | Node::Max(a, b) => {
        e.w.pod(if matches!(node, Node::Min(..)) {
          3u8
        } else {
          4
        });
        encode_node(a, e)?;
        encode_node(b, e)?;
      }
      Node::Lerp(a, b, t) => {
        e.w.pod(5u8);
        encode_node(a, e)?;
        encode_node(b, e)?;
        e.w.pod(*t);
      }
      Node::Xform {
        inner,
        inv,
        fwd,
        scale,
      } => {
        e.w.pod(6u8);
        encode_node(inner, e)?;
        e.w.slice(inv.as_slice());
        e.w.slice(fwd.as_slice());
        e.w.pod(*scale);
      }
    }
    Ok(())
  })
}

fn decode_node(d: &mut Dec) -> Rc<Node> {
  d.shared(|d| {
    Rc::new(match d.tag() {
      0 => Node::Leaf(Leaf::decode(&mut d.r)),
      1 => Node::Offset(decode_node(d), d.r.pod()),
      2 => Node::Neg(decode_node(d)),
      3 => Node::Min(decode_node(d), decode_node(d)),
      4 => Node::Max(decode_node(d), decode_node(d)),
      5 => Node::Lerp(decode_node(d), decode_node(d), d.r.pod()),
      6 => Node::Xform {
        inner: decode_node(d),
        inv: Matrix3::from_column_slice(&d.r.vec::<f64>()),
        fwd: Matrix3::from_column_slice(&d.r.vec::<f64>()),
        scale: d.r.pod(),
      },
      tag => crate::transfer::bad(tag),
    })
  })
}

impl Node {
  pub(crate) fn eval(&self, p: V) -> Sample {
    match self {
      Node::Leaf(leaf) => leaf.eval(p),
      Node::Offset(n, r) => {
        let mut s = n.eval(p);
        s.d -= r;
        s
      }
      Node::Neg(n) => {
        let s = n.eval(p);
        Sample {
          d: -s.d,
          g: -s.g,
          feat: s.feat,
        }
      }
      Node::Min(a, b) | Node::Max(a, b) => {
        let (sa, sb) = (a.eval(p), b.eval(p));
        let first = (sa.d <= sb.d) == matches!(self, Node::Min(..));
        let s = if first { sa } else { sb };
        Sample {
          feat: mix(s.feat, first as u64),
          ..s
        }
      }
      Node::Lerp(a, b, t) => {
        let (sa, sb) = (a.eval(p), b.eval(p));
        Sample {
          d: sa.d + (sb.d - sa.d) * t,
          g: sa.g + (sb.g - sa.g) * *t,
          feat: mix(mix(sa.feat, 2), sb.feat),
        }
      }
      Node::Xform {
        inner, inv, scale, ..
      } => {
        let s = inner.eval((inv * p.push(1.)).xy());
        Sample {
          d: s.d * scale,
          g: inv.fixed_view::<2, 2>(0, 0).transpose() * s.g * *scale,
          feat: s.feat,
        }
      }
    }
  }

  /// Box containing `{p : self(p) <= c}`; `None` when that set is unbounded.
  fn sublevel(&self, c: f64) -> Option<Aabb> {
    match self {
      Node::Leaf(leaf) => {
        let pad = V::repeat(c.max(0.));
        Some((leaf.lo - pad, leaf.hi + pad))
      }
      Node::Offset(n, r) => n.sublevel(c + r),
      Node::Neg(_) => None,
      Node::Min(a, b) | Node::Lerp(a, b, _) => Some(union(a.sublevel(c)?, b.sublevel(c)?)),
      Node::Max(a, b) => match (a.sublevel(c), b.sublevel(c)) {
        (Some(a), Some(b)) => Some((a.0.sup(&b.0), a.1.inf(&b.1))),
        (a, b) => a.or(b),
      },
      Node::Xform {
        inner, fwd, scale, ..
      } => {
        let (lo, hi) = inner.sublevel(c / scale)?;
        let corner = |x: f64, y: f64| (fwd * V::new(x, y).push(1.)).xy();
        let a = (corner(lo.x, lo.y), corner(lo.x, lo.y));
        Some(
          [(hi.x, lo.y), (lo.x, hi.y), (hi.x, hi.y)]
            .into_iter()
            .fold(a, |acc, (x, y)| union(acc, (corner(x, y), corner(x, y)))),
        )
      }
    }
  }

  fn hash(&self, h: &mut dyn Hasher) {
    match self {
      Node::Leaf(leaf) => h.write_u64(leaf.content),
      Node::Offset(n, r) => {
        h.write_u8(1);
        h.write_u64(r.to_bits());
        n.hash(h);
      }
      Node::Neg(n) => {
        h.write_u8(2);
        n.hash(h);
      }
      Node::Min(a, b) | Node::Max(a, b) => {
        h.write_u8(3 + matches!(self, Node::Max(..)) as u8);
        a.hash(h);
        b.hash(h);
      }
      Node::Lerp(a, b, t) => {
        h.write_u8(5);
        h.write_u64(t.to_bits());
        a.hash(h);
        b.hash(h);
      }
      Node::Xform { inner, fwd, .. } => {
        h.write_u8(6);
        fwd.iter().for_each(|v| h.write_u64(v.to_bits()));
        inner.hash(h);
      }
    }
  }

  fn node_count(&self) -> usize {
    1 + match self {
      Node::Leaf(_) => 0,
      Node::Offset(n, _) | Node::Neg(n) | Node::Xform { inner: n, .. } => n.node_count(),
      Node::Min(a, b) | Node::Max(a, b) | Node::Lerp(a, b, _) => a.node_count() + b.node_count(),
    }
  }

  fn leaf_bytes(&self) -> usize {
    match self {
      Node::Leaf(leaf) => leaf.bytes(),
      Node::Offset(n, _) | Node::Neg(n) | Node::Xform { inner: n, .. } => n.leaf_bytes(),
      Node::Min(a, b) | Node::Max(a, b) | Node::Lerp(a, b, _) => a.leaf_bytes() + b.leaf_bytes(),
    }
  }
}

/// CSR buckets: `items[starts[i]..starts[i + 1]]`.
#[derive(Default)]
struct Buckets {
  starts: Vec<u32>,
  items: Vec<u32>,
}

impl Buckets {
  fn build(n: usize, mut each: impl FnMut(&mut dyn FnMut(usize, u32))) -> Self {
    let mut counts = vec![0u32; n + 1];
    each(&mut |b, _| counts[b + 1] += 1);
    for i in 0..n {
      counts[i + 1] += counts[i];
    }
    let mut items = vec![0u32; counts[n] as usize];
    let mut cursor = counts.clone();
    each(&mut |b, item| {
      items[cursor[b] as usize] = item;
      cursor[b] += 1;
    });
    Self {
      starts: counts,
      items,
    }
  }

  fn get(&self, b: usize) -> &[u32] {
    &self.items[self.starts[b] as usize..self.starts[b + 1] as usize]
  }
}

const SEG_FEAT: u64 = 1 << 40;

/// Exact distance to a flattened path, signed by its fill rule. Open subpaths add unsigned
/// distance only.
pub(crate) struct Leaf {
  a: Vec<V>,
  e: Vec<V>,
  inv_len2: Vec<f64>,
  /// Feature ids of each segment's two end vertices, shared between adjacent segments.
  verts: Vec<(u32, u32)>,
  /// Segments of closed subpaths occupy `..n_closed`.
  n_closed: usize,
  fill: FillRule,
  lo: V,
  hi: V,
  origin: V,
  cell: f64,
  dims: (usize, usize),
  cells: Buckets,
  rows: Buckets,
  id: u64,
  content: u64,
}

thread_local! {
  static NEXT_LEAF_ID: Cell<u64> = const { Cell::new(1) };
}

impl Buckets {
  fn encode(&self, w: &mut Writer) {
    w.slice(&self.starts);
    w.slice(&self.items);
  }

  fn decode(r: &mut Reader) -> Self {
    Buckets {
      starts: r.vec(),
      items: r.vec(),
    }
  }
}

impl Leaf {
  fn encode(&self, w: &mut Writer) {
    w.slice(&self.a);
    w.slice(&self.e);
    w.slice(&self.inv_len2);
    w.slice(&self.verts.iter().map(|&(a, b)| [a, b]).collect::<Vec<_>>());
    w.pod([self.n_closed as u32, self.fill.to_clipper2_u32()]);
    w.pod([self.lo, self.hi, self.origin]);
    w.pod(self.cell);
    w.pod([self.dims.0 as u32, self.dims.1 as u32]);
    self.cells.encode(w);
    self.rows.encode(w);
    w.pod(self.content);
  }

  fn decode(r: &mut Reader) -> Self {
    let (a, e, inv_len2) = (r.vec(), r.vec(), r.vec());
    let verts = r
      .vec::<[u32; 2]>()
      .into_iter()
      .map(|[a, b]| (a, b))
      .collect();
    let [n_closed, fill] = r.pod::<[u32; 2]>();
    let [lo, hi, origin] = r.pod();
    let cell = r.pod();
    let [w, h] = r.pod::<[u32; 2]>();
    Leaf {
      a,
      e,
      inv_len2,
      verts,
      n_closed: n_closed as usize,
      fill: FillRule::from_clipper2_u32(fill).unwrap(),
      lo,
      hi,
      origin,
      cell,
      dims: (w as usize, h as usize),
      cells: Buckets::decode(r),
      rows: Buckets::decode(r),
      id: NEXT_LEAF_ID.with(|c| c.replace(c.get() + 1)),
      content: r.pod(),
    }
  }

  fn new(mut loops: Vec<(Vec<Vec2>, bool)>, fill: FillRule) -> Option<Self> {
    loops.sort_by_key(|(_, closed)| !closed);
    let (mut a, mut e, mut verts) = (Vec::new(), Vec::new(), Vec::new());
    let mut n_closed = 0;
    let mut hasher = fxhash::FxHasher::default();
    hasher.write_u8(fill as u8);
    for (pts, closed) in &loops {
      let pts: Vec<V> = pts
        .iter()
        .map(|p| V::new(p.x as f64, p.y as f64))
        .collect::<Vec<_>>();
      let mut pts: Vec<V> = pts
        .iter()
        .enumerate()
        .filter(|&(i, p)| i == 0 || (p - pts[i - 1]).norm() > 1e-12)
        .map(|(_, p)| *p)
        .collect();
      if *closed && pts.len() > 1 && (pts[0] - pts[pts.len() - 1]).norm() <= 1e-12 {
        pts.pop();
      }
      let m = pts.len();
      if m < 2 || (*closed && m < 3) {
        continue;
      }
      hasher.write_u8(*closed as u8);
      pts.iter().for_each(|p| {
        hasher.write_u64(p.x.to_bits());
        hasher.write_u64(p.y.to_bits());
      });
      let base = a.len();
      let count = if *closed { m } else { m - 1 };
      for i in 0..count {
        a.push(pts[i]);
        e.push(pts[(i + 1) % m] - pts[i]);
        let next = if *closed { (i + 1) % m } else { i + 1 };
        verts.push(((base + i) as u32, (base + next) as u32));
      }
      if !*closed {
        verts[base + count - 1].1 = u32::MAX - base as u32;
      } else {
        n_closed = a.len();
      }
    }
    if a.is_empty() {
      return None;
    }
    let (mut lo, mut hi) = (a[0], a[0]);
    for (p, d) in a.iter().zip(&e) {
      lo = lo.inf(p).inf(&(p + d));
      hi = hi.sup(p).sup(&(p + d));
    }
    let n = a.len();
    let res = ((2 * n) as f64).sqrt().ceil().clamp(4., 128.);
    let cell = ((hi - lo).max() / res).max(1e-12);
    let dims = (
      ((hi.x - lo.x) / cell).floor() as usize + 1,
      ((hi.y - lo.y) / cell).floor() as usize + 1,
    );
    let span = |v0: f64, v1: f64, origin: f64, len: usize| {
      let c = |v: f64| (((v - origin) / cell).floor().max(0.) as usize).min(len - 1);
      c(v0.min(v1))..=c(v0.max(v1))
    };
    let cells = Buckets::build(dims.0 * dims.1, |put| {
      for i in 0..n {
        let b = a[i] + e[i];
        for y in span(a[i].y, b.y, lo.y, dims.1) {
          for x in span(a[i].x, b.x, lo.x, dims.0) {
            put(y * dims.0 + x, i as u32);
          }
        }
      }
    });
    let rows = Buckets::build(dims.1, |put| {
      for i in 0..n_closed {
        for y in span(a[i].y, a[i].y + e[i].y, lo.y, dims.1) {
          put(y, i as u32);
        }
      }
    });
    Some(Self {
      inv_len2: e.iter().map(|e| 1. / e.norm_squared()).collect(),
      a,
      e,
      verts,
      n_closed,
      fill,
      lo,
      hi,
      origin: lo,
      cell,
      dims,
      cells,
      rows,
      id: NEXT_LEAF_ID.with(|c| c.replace(c.get() + 1)),
      content: hasher.finish(),
    })
  }

  fn bytes(&self) -> usize {
    self.a.len() * 60
      + (self.cells.items.len() + self.cells.starts.len() + self.rows.items.len()) * 4
  }

  fn inside(&self, p: V) -> bool {
    if self.n_closed == 0 || p.y < self.lo.y || p.y > self.hi.y {
      return false;
    }
    let row = (((p.y - self.origin.y) / self.cell) as usize).min(self.dims.1 - 1);
    let mut winding = 0;
    for &i in self.rows.get(row) {
      let (a, e) = (self.a[i as usize], self.e[i as usize]);
      if (a.y > p.y) != (a.y + e.y > p.y) && p.x < a.x + (p.y - a.y) / e.y * e.x {
        winding += if e.y > 0. { 1 } else { -1 };
      }
    }
    self.fill.accepts(winding)
  }

  /// Nearest segment as `(squared distance, segment, param in [0, 1])`.
  fn nearest(&self, p: V) -> (f64, usize, f64) {
    let (nx, ny) = (self.dims.0 as i64, self.dims.1 as i64);
    let rel = (p - self.origin) / self.cell;
    let (cx, cy) = (
      (rel.x.floor() as i64).clamp(0, nx - 1),
      (rel.y.floor() as i64).clamp(0, ny - 1),
    );
    let mut best = (f64::INFINITY, 0, 0.);
    let visit = |x: i64, y: i64, best: &mut (f64, usize, f64)| {
      for &i in self.cells.get((y * nx + x) as usize) {
        let i = i as usize;
        let w = p - self.a[i];
        let h = (w.dot(&self.e[i]) * self.inv_len2[i]).clamp(0., 1.);
        let d2 = (w - self.e[i] * h).norm_squared();
        if d2 < best.0 {
          *best = (d2, i, h);
        }
      }
    };
    for r in 0.. {
      let (x0, x1, y0, y1) = (cx - r, cx + r, cy - r, cy + r);
      for x in x0.max(0)..=x1.min(nx - 1) {
        if y0 >= 0 {
          visit(x, y0, &mut best);
        }
        if y1 < ny && r > 0 {
          visit(x, y1, &mut best);
        }
      }
      for y in (y0 + 1).max(0)..=(y1 - 1).min(ny - 1) {
        if x0 >= 0 {
          visit(x0, y, &mut best);
        }
        if x1 < nx {
          visit(x1, y, &mut best);
        }
      }
      // distance from `p` to the nearest cell not visited yet, per side that can still grow
      let mut reach = f64::INFINITY;
      if x0 > 0 {
        reach = reach.min(rel.x - x0 as f64);
      }
      if x1 < nx - 1 {
        reach = reach.min((x1 + 1) as f64 - rel.x);
      }
      if y0 > 0 {
        reach = reach.min(rel.y - y0 as f64);
      }
      if y1 < ny - 1 {
        reach = reach.min((y1 + 1) as f64 - rel.y);
      }
      if reach == f64::INFINITY || best.0 <= (reach.max(0.) * self.cell).powi(2) {
        break;
      }
    }
    best
  }

  fn eval(&self, p: V) -> Sample {
    let (d2, i, h) = self.nearest(p);
    let d = d2.sqrt();
    let s = if self.inside(p) { -1. } else { 1. };
    let g = if d > 1e-12 {
      (p - self.a[i] - self.e[i] * h) * (s / d)
    } else {
      let n = V::new(self.e[i].y, -self.e[i].x).normalize();
      let probe = n * (1e-7 * (self.hi - self.lo).max());
      if self.inside(p + probe) && !self.inside(p - probe) {
        -n
      } else {
        n
      }
    };
    let local = if h <= 0. {
      self.verts[i].0 as u64
    } else if h >= 1. {
      self.verts[i].1 as u64
    } else {
      SEG_FEAT | i as u64
    };
    Sample {
      d: s * d,
      g,
      feat: mix(self.id, local),
    }
  }
}

pub struct Sdf2d {
  pub(crate) root: Rc<Node>,
  callable: OnceCell<Rc<Callable>>,
}

/// Evaluation only, shareable across threads: it reads the node tree and never touches a
/// refcount or the callable cell.
#[derive(Clone, Copy)]
pub(crate) struct SyncSdf<'a>(&'a Sdf2d);

unsafe impl Sync for SyncSdf<'_> {}

impl SyncSdf<'_> {
  pub(crate) fn eval(&self, p: Vec2) -> f32 {
    self.0.eval(p)
  }
}

impl std::fmt::Debug for Sdf2d {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "<sdf2d: {} node(s)>", self.root.node_count())
  }
}

impl Sdf2d {
  pub(crate) fn encode(&self, e: &mut Enc) -> Res {
    encode_node(&self.root, e)
  }

  pub(crate) fn decode(d: &mut Dec) -> Self {
    Self {
      root: decode_node(d),
      callable: OnceCell::new(),
    }
  }

  fn new(node: Node) -> Self {
    Self {
      root: Rc::new(node),
      callable: OnceCell::new(),
    }
  }

  pub(crate) fn from_path(
    path: &Rc<Path>,
    fill_rule: Option<FillRule>,
    curve_angle_radians: f32,
    ctx: &EvalCtx,
  ) -> Result<Self, ErrorStack> {
    let loops = sample_path_subpaths(ctx, path, curve_angle_radians, 64, None)?;
    let fill = fill_rule.or(path.fill_rule).unwrap_or(FillRule::NonZero);
    Leaf::new(loops, fill)
      .map(|leaf| Self::new(Node::Leaf(leaf)))
      .ok_or_else(|| ErrorStack::new("sdf: path is empty"))
  }

  pub(crate) fn eval(&self, p: Vec2) -> f32 {
    self.root.eval(V::new(p.x as f64, p.y as f64)).d as f32
  }

  pub(crate) fn shared(&self) -> SyncSdf<'_> {
    SyncSdf(self)
  }

  pub(crate) fn offset(&self, r: f32) -> Self {
    Self::new(Node::Offset(Rc::clone(&self.root), r as f64))
  }

  pub(crate) fn neg(&self) -> Self {
    Self::new(Node::Neg(Rc::clone(&self.root)))
  }

  pub(crate) fn min(&self, o: &Self) -> Self {
    Self::new(Node::Min(Rc::clone(&self.root), Rc::clone(&o.root)))
  }

  pub(crate) fn max(&self, o: &Self) -> Self {
    Self::new(Node::Max(Rc::clone(&self.root), Rc::clone(&o.root)))
  }

  /// `t` is clamped to `[0, 1]`: extrapolating would break the distance bound.
  pub(crate) fn lerp(&self, o: &Self, t: f32) -> Self {
    Self::new(Node::Lerp(
      Rc::clone(&self.root),
      Rc::clone(&o.root),
      t.clamp(0., 1.) as f64,
    ))
  }

  pub(crate) fn transformed(&self, m: &Matrix3<f32>, fn_name: &str) -> Result<Self, ErrorStack> {
    let fwd: Matrix3<f64> = m.cast();
    let lin: Matrix2<f64> = fwd.fixed_view::<2, 2>(0, 0).into_owned();
    let scale = lin.determinant().abs().sqrt();
    let similar = scale > 1e-12
      && (lin.transpose() * lin - Matrix2::identity() * (scale * scale)).norm()
        <= 1e-5 * scale * scale;
    let Some(inv) = fwd.try_inverse().filter(|_| similar) else {
      return Err(ErrorStack::new(format!(
        "{fn_name}: an sdf2d can only be moved, rotated, mirrored and uniformly scaled; a \
         non-uniform scale or shear would stop its values from being distances"
      )));
    };
    Ok(Self::new(Node::Xform {
      inner: Rc::clone(&self.root),
      inv,
      fwd,
      scale,
    }))
  }

  pub(crate) fn content_hash(&self, h: &mut dyn Hasher) {
    self.root.hash(h)
  }

  pub(crate) fn retained_bytes(&self) -> usize {
    self.root.leaf_bytes() + self.root.node_count() * 64
  }

  pub(crate) fn to_path(
    &self,
    angle_tol_radians: f32,
    crease_degrees: f32,
  ) -> Result<Path, ErrorStack> {
    let fail = |msg: String| ErrorStack::new(format!("sdf_to_path: {msg}"));
    let at = |p: V| format!("({:.4}, {:.4})", p.x, p.y);
    let bounds = self.root.sublevel(0.).ok_or_else(|| {
      fail(
        "the field's inside is unbounded (it is a complement such as `-f`), so it has no closed \
         outline; intersect it with a bounded shape first"
          .to_owned(),
      )
    })?;
    let loops = trace::trace(
      &self.root,
      bounds,
      angle_tol_radians as f64,
      crease_degrees as f64,
    )
    .map_err(|err| {
      fail(match err {
        trace::TraceError::Empty => "the field is never negative, so it has no outline. An open \
                                     path's distance needs an offset first (`sdf(p) - 0.1`), and \
                                     shapes blended with `lerp` have to overlap."
          .to_owned(),
        trace::TraceError::Pinch(p) => format!(
          "the outline touches itself near {}: the shape is exactly at the point of splitting or \
           merging there, so it has no well-defined outline. Nudge whatever controls it (a `lerp` \
           mix, an offset) slightly.",
          at(p)
        ),
        trace::TraceError::Flat(p) => format!(
          "the field is exactly zero over a whole region near {} (for example two shapes that \
           share an edge, blended at a mix of 0.5), so it has no outline there. Nudge the mix or \
           offset slightly.",
          at(p)
        ),
        trace::TraceError::Budget => {
          "the outline is too intricate to trace within the evaluation budget".to_owned()
        }
      })
    })?;
    let to_f32 = |p: &V| Vec2::new(p.x as f32, p.y as f32);
    let anchors = loops.iter().map(|l| l.anchors.clone()).collect();
    let polylines = loops
      .iter()
      .map(|l| (l.pts.iter().map(to_f32).collect(), true))
      .collect();
    Ok(Path::from_polylines(polylines, Some(anchors)).with_fill_rule(Some(FillRule::NonZero)))
  }

  /// The field as an ordinary `|p: vec2|: float` callable.
  pub(crate) fn as_callable(&self) -> &Rc<Callable> {
    self.callable.get_or_init(|| {
      Rc::new(Callable::Dynamic {
        name: "sdf2d".to_owned(),
        inner: Box::new(SdfFn(Self {
          root: Rc::clone(&self.root),
          callable: OnceCell::new(),
        })),
      })
    })
  }
}

pub(crate) struct SdfFn(pub(crate) Sdf2d);

impl DynamicCallable for SdfFn {
  fn as_any(&self) -> &dyn std::any::Any {
    self
  }

  fn is_side_effectful(&self) -> bool {
    false
  }

  fn is_rng_dependent(&self) -> bool {
    false
  }

  fn invoke(
    &self,
    args: &[Value],
    kwargs: &FxHashMap<Sym, Value>,
    ctx: &EvalCtx,
  ) -> Result<Value, ErrorStack> {
    // higher-order builtins pass extras such as the element index
    ctx.call_sdf2d(&self.0, &args[..args.len().min(1)], kwargs)
  }

  fn get_return_type_hint(&self) -> Option<ArgType> {
    Some(ArgType::Float)
  }

  fn content_hash(&self, hasher: &mut dyn Hasher) -> Option<()> {
    self.0.content_hash(hasher);
    Some(())
  }
}
