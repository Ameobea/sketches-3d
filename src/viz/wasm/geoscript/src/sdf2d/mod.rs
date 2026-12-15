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

pub(crate) mod profile;
pub(crate) mod smooth;
#[cfg(test)]
mod tests;
pub(crate) mod trace;

use smooth::{smin_f64, Blend};

pub(crate) type V = Vector2<f64>;

#[derive(Clone, Copy)]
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
  /// Smooth min (or max: `-smin(-a, -b)`) of blend width `k >= 0`.
  Smooth {
    a: Rc<Node>,
    b: Rc<Node>,
    k: f64,
    kind: Blend,
    max: bool,
  },
  Abs(Rc<Node>),
  /// `inner` at `p` reflected into the half-plane `dot(p, n) >= 0`; `n` is unit.
  Fold(Rc<Node>, V),
  /// `inner(p - clamp(p, -h, h))`, `h >= 0`.
  Elongate(Rc<Node>, V),
  /// `scale * inner(inv * p)` for a similarity `fwd = inv⁻¹` with uniform factor `scale`.
  Xform {
    inner: Rc<Node>,
    inv: Matrix3<f64>,
    fwd: Matrix3<f64>,
    scale: f64,
  },
}

type Aabb = (V, V);

fn xform_sample(s: Sample, inv: &Matrix3<f64>, scale: f64) -> Sample {
  Sample {
    d: s.d * scale,
    g: inv.fixed_view::<2, 2>(0, 0).transpose() * s.g * scale,
    feat: s.feat,
  }
}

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
      Node::Smooth { a, b, k, kind, max } => {
        e.w.pod(7u8);
        encode_node(a, e)?;
        encode_node(b, e)?;
        e.w.pod(*k);
        e.w.pod([*kind as u8, *max as u8]);
      }
      Node::Abs(n) => {
        e.w.pod(8u8);
        encode_node(n, e)?;
      }
      Node::Fold(n, v) | Node::Elongate(n, v) => {
        e.w.pod(if matches!(node, Node::Fold(..)) {
          9u8
        } else {
          10
        });
        encode_node(n, e)?;
        e.w.pod(*v);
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
      7 => {
        let (a, b, k) = (decode_node(d), decode_node(d), d.r.pod());
        let [kind, max] = d.r.pod::<[u8; 2]>();
        Node::Smooth {
          a,
          b,
          k,
          kind: Blend::from_u8(kind),
          max: max != 0,
        }
      }
      8 => Node::Abs(decode_node(d)),
      9 => Node::Fold(decode_node(d), d.r.pod()),
      10 => Node::Elongate(decode_node(d), d.r.pod()),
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
        let min = matches!(self, Node::Min(..));
        let sign = if min { 1. } else { -1. };
        let swap = min && b.near_key(p) < a.near_key(p);
        let (x, y) = if swap { (b, a) } else { (a, b) };
        let sx = x.eval(p);
        let Some(sy) = y.eval_unless_above(p, sign, sign * sx.d) else {
          return Sample {
            feat: mix(sx.feat, !swap as u64),
            ..sx
          };
        };
        let (sa, sb) = if swap { (sy, sx) } else { (sx, sy) };
        let first = (sa.d <= sb.d) == min;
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
      } => xform_sample(inner.eval((inv * p.push(1.)).xy()), inv, *scale),
      Node::Smooth { a, b, k, kind, max } => {
        let flip = if *max { -1. } else { 1. };
        let width = match kind {
          Blend::Exp | Blend::Root if *k > 0. => None,
          _ => Some(k.max(0.) * kind.scale()),
        };
        let swap = !*max && b.near_key(p) < a.near_key(p);
        let (x, y) = if swap { (b, a) } else { (a, b) };
        let sx = x.eval(p);
        let sy = match width {
          Some(w) => y.eval_unless_above(p, flip, flip * sx.d + w),
          None => Some(y.eval(p)),
        };
        let Some(sy) = sy else {
          return Sample {
            feat: mix(sx.feat, !swap as u64),
            ..sx
          };
        };
        let (sa, sb) = if swap { (sy, sx) } else { (sx, sy) };
        let (d, w) = smin_f64(*kind, sa.d * flip, sb.d * flip, *k);
        let feat = if w == 1. {
          mix(sa.feat, 1)
        } else if w == 0. {
          mix(sb.feat, 0)
        } else {
          mix(mix(sa.feat, 3), sb.feat)
        };
        Sample {
          d: d * flip,
          g: sa.g * w + sb.g * (1. - w),
          feat,
        }
      }
      Node::Abs(n) => {
        let s = n.eval(p);
        let sign = if s.d < 0. { -1. } else { 1. };
        Sample {
          d: s.d.abs(),
          g: s.g * sign,
          feat: s.feat,
        }
      }
      Node::Fold(n, axis) => {
        let side = p.dot(axis);
        if side >= 0. {
          return n.eval(p);
        }
        let reflect = |v: V| v - axis * (2. * v.dot(axis));
        let s = n.eval(reflect(p));
        Sample {
          d: s.d,
          g: reflect(s.g),
          feat: mix(s.feat, 4),
        }
      }
      Node::Elongate(n, h) => {
        let q = p - V::new(p.x.clamp(-h.x, h.x), p.y.clamp(-h.y, h.y));
        let s = n.eval(q);
        let region = |c: f64, h: f64| (c > h) as u64 + 2 * (c < -h) as u64;
        Sample {
          d: s.d,
          g: s.g.zip_map(&q, |g, q| if q == 0. { 0. } else { g }),
          feat: mix(s.feat, 5 + region(p.x, h.x) + 3 * region(p.y, h.y)),
        }
      }
    }
  }

  /// `None` when `sign * self(p) > c` is proven without a full evaluation, else the sample.
  fn eval_unless_above(&self, p: V, sign: f64, c: f64) -> Option<Sample> {
    match self {
      Node::Leaf(leaf) => leaf.eval_unless_above(p, sign, c),
      Node::Offset(n, r) => n.eval_unless_above(p, sign, c + sign * r).map(|mut s| {
        s.d -= r;
        s
      }),
      Node::Neg(n) => n.eval_unless_above(p, -sign, c).map(|s| Sample {
        d: -s.d,
        g: -s.g,
        feat: s.feat,
      }),
      Node::Xform {
        inner, inv, scale, ..
      } => inner
        .eval_unless_above((inv * p.push(1.)).xy(), sign, c / scale)
        .map(|s| xform_sample(s, inv, *scale)),
      _ => Some(self.eval(p)),
    }
  }

  /// Heuristic nearness used only to pick which `min` operand to evaluate first.
  fn near_key(&self, p: V) -> f64 {
    match self {
      Node::Leaf(l) => (l.lo - p).sup(&(p - l.hi)).sup(&V::zeros()).norm_squared(),
      Node::Offset(n, _) | Node::Xform { inner: n, .. } => n.near_key(p),
      _ => 0.,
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
      Node::Max(a, b)
      | Node::Smooth {
        a, b, max: true, ..
      } => match (a.sublevel(c), b.sublevel(c)) {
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
      Node::Smooth { a, b, k, .. } => Some(union(a.sublevel(c + k)?, b.sublevel(c + k)?)),
      Node::Abs(n) => n.sublevel(c),
      Node::Fold(n, axis) => {
        let (lo, hi) = n.sublevel(c)?;
        let reflect = |x: f64, y: f64| {
          let v = V::new(x, y);
          let r = v - axis * (2. * v.dot(axis));
          (r, r)
        };
        Some(
          [(lo.x, lo.y), (hi.x, lo.y), (lo.x, hi.y), (hi.x, hi.y)]
            .into_iter()
            .fold((lo, hi), |acc, (x, y)| union(acc, reflect(x, y))),
        )
      }
      Node::Elongate(n, h) => n.sublevel(c).map(|(lo, hi)| (lo - h, hi + h)),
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
      Node::Smooth { a, b, k, kind, max } => {
        h.write_u8(7);
        h.write_u64(k.to_bits());
        h.write_u8(*kind as u8 | (*max as u8) << 7);
        a.hash(h);
        b.hash(h);
      }
      Node::Abs(n) => {
        h.write_u8(8);
        n.hash(h);
      }
      Node::Fold(n, v) | Node::Elongate(n, v) => {
        h.write_u8(if matches!(self, Node::Fold(..)) {
          9
        } else {
          10
        });
        h.write_u64(v.x.to_bits());
        h.write_u64(v.y.to_bits());
        n.hash(h);
      }
    }
  }

  fn children(&self) -> [Option<&Rc<Node>>; 2] {
    match self {
      Node::Leaf(_) => [None, None],
      Node::Offset(n, _)
      | Node::Neg(n)
      | Node::Abs(n)
      | Node::Fold(n, _)
      | Node::Elongate(n, _)
      | Node::Xform { inner: n, .. } => [Some(n), None],
      Node::Min(a, b) | Node::Max(a, b) | Node::Lerp(a, b, _) | Node::Smooth { a, b, .. } => {
        [Some(a), Some(b)]
      }
    }
  }

  fn node_count(&self) -> usize {
    1 + self
      .children()
      .into_iter()
      .flatten()
      .map(|n| n.node_count())
      .sum::<usize>()
  }

  fn leaf_bytes(&self) -> usize {
    match self {
      Node::Leaf(leaf) => leaf.bytes(),
      _ => self
        .children()
        .into_iter()
        .flatten()
        .map(|n| n.leaf_bytes())
        .sum(),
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
  /// Over segment index ranges, which follow path order and so stay spatially tight.
  bvh: Vec<BvhNode>,
  /// Closed-subpath segments spanning each of `n_rows` horizontal bands of height `row_h`.
  rows: Buckets,
  row_h: f64,
  id: u64,
  content: u64,
}

/// Children at `left` and `left + 1`; `left == 0` marks a leaf over segments `start..end`.
#[derive(Clone, Copy)]
struct BvhNode {
  lo: V,
  hi: V,
  start: u32,
  end: u32,
  left: u32,
}

const BVH_LEAF: usize = 4;

fn build_bvh(a: &[V], e: &[V]) -> Vec<BvhNode> {
  fn go(a: &[V], e: &[V], start: usize, end: usize, ix: usize, out: &mut Vec<BvhNode>) {
    let (lo, hi) = (start..end).fold((a[start], a[start]), |(lo, hi), i| {
      (
        lo.inf(&a[i]).inf(&(a[i] + e[i])),
        hi.sup(&a[i]).sup(&(a[i] + e[i])),
      )
    });
    let left = if end - start <= BVH_LEAF {
      0
    } else {
      out.extend([out[ix]; 2]);
      out.len() - 2
    };
    out[ix] = BvhNode {
      lo,
      hi,
      start: start as u32,
      end: end as u32,
      left: left as u32,
    };
    if left != 0 {
      let mid = (start + end) / 2;
      go(a, e, start, mid, left, out);
      go(a, e, mid, end, left + 1, out);
    }
  }
  let zero = V::zeros();
  let mut out = vec![BvhNode {
    lo: zero,
    hi: zero,
    start: 0,
    end: 0,
    left: 0,
  }];
  go(a, e, 0, a.len(), 0, &mut out);
  out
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
    w.pod([self.lo, self.hi]);
    w.pod(self.row_h);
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
    let [lo, hi] = r.pod();
    let row_h = r.pod();
    let rows = Buckets::decode(r);
    Leaf {
      bvh: build_bvh(&a, &e),
      a,
      e,
      inv_len2,
      verts,
      n_closed: n_closed as usize,
      fill: FillRule::from_clipper2_u32(fill).unwrap(),
      lo,
      hi,
      rows,
      row_h,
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
    let n_rows = n_closed.clamp(1, 4096);
    let row_h = ((hi.y - lo.y) / n_rows as f64).max(1e-12);
    let row = |y: f64| (((y - lo.y) / row_h).floor().max(0.) as usize).min(n_rows - 1);
    let rows = Buckets::build(n_rows, |put| {
      for i in 0..n_closed {
        let (y0, y1) = (a[i].y, a[i].y + e[i].y);
        for r in row(y0.min(y1))..=row(y0.max(y1)) {
          put(r, i as u32);
        }
      }
    });
    Some(Self {
      inv_len2: e.iter().map(|e| 1. / e.norm_squared()).collect(),
      bvh: build_bvh(&a, &e),
      a,
      e,
      verts,
      n_closed,
      fill,
      lo,
      hi,
      rows,
      row_h,
      id: NEXT_LEAF_ID.with(|c| c.replace(c.get() + 1)),
      content: hasher.finish(),
    })
  }

  fn bytes(&self) -> usize {
    self.a.len() * 60
      + self.bvh.len() * std::mem::size_of::<BvhNode>()
      + (self.rows.items.len() + self.rows.starts.len()) * 4
  }

  fn inside(&self, p: V) -> bool {
    if self.n_closed == 0 || p.y < self.lo.y || p.y > self.hi.y {
      return false;
    }
    let row = (((p.y - self.lo.y) / self.row_h) as usize).min(self.rows.starts.len() - 2);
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
    self.nearest_within(p, f64::INFINITY)
  }

  /// Like [`Self::nearest`] among segments closer than `sqrt(bound)`; segment `usize::MAX` when
  /// there are none.
  fn nearest_within(&self, p: V, bound: f64) -> (f64, usize, f64) {
    let box_d2 = |n: &BvhNode| (n.lo - p).sup(&(p - n.hi)).sup(&V::zeros()).norm_squared();
    let mut best = (bound, usize::MAX, 0.);
    // the BVH is balanced, so its depth stays under 32
    let mut stack = [0u32; 48];
    let mut sp = 1;
    while sp > 0 {
      sp -= 1;
      let node = &self.bvh[stack[sp] as usize];
      if box_d2(node) >= best.0 {
        continue;
      }
      if node.left == 0 {
        for i in node.start as usize..node.end as usize {
          let w = p - self.a[i];
          let h = (w.dot(&self.e[i]) * self.inv_len2[i]).clamp(0., 1.);
          let d2 = (w - self.e[i] * h).norm_squared();
          if d2 < best.0 {
            best = (d2, i, h);
          }
        }
        continue;
      }
      let (l, r) = (node.left, node.left + 1);
      let (dl, dr) = (box_d2(&self.bvh[l as usize]), box_d2(&self.bvh[r as usize]));
      // nearer child on top
      let (near, far) = if dl <= dr { (l, r) } else { (r, l) };
      stack[sp] = far;
      stack[sp + 1] = near;
      sp += 2;
    }
    best
  }

  fn eval_unless_above(&self, p: V, sign: f64, c: f64) -> Option<Sample> {
    let inside = self.inside(p);
    // `sign * self(p)` is the unsigned distance; otherwise it is never above `c` cheaply
    let unsigned = (sign > 0.) != inside;
    if unsigned && c < 0. {
      return None;
    }
    let bound = if unsigned { c * c } else { f64::INFINITY };
    let hit = self.nearest_within(p, bound);
    (hit.1 != usize::MAX).then(|| self.sample(p, inside, hit))
  }

  fn eval(&self, p: V) -> Sample {
    self.sample(p, self.inside(p), self.nearest(p))
  }

  fn sample(&self, p: V, inside: bool, (d2, i, h): (f64, usize, f64)) -> Sample {
    let d = d2.sqrt();
    let s = if inside { -1. } else { 1. };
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

/// Closed loops (points, anchor flags) as one path, in the shape `sdf_to_path` returns.
pub(crate) fn loops_to_path(loops: impl Iterator<Item = (Vec<V>, Vec<bool>)>) -> Path {
  let (polylines, anchors) = loops
    .map(|(pts, anchors)| {
      let pts = pts
        .iter()
        .map(|p| Vec2::new(p.x as f32, p.y as f32))
        .collect();
      ((pts, true), anchors)
    })
    .unzip();
  Path::from_polylines(polylines, Some(anchors)).with_fill_rule(Some(FillRule::NonZero))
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

  pub(crate) fn smooth(&self, o: &Self, k: f32, kind: Blend, max: bool) -> Self {
    Self::new(Node::Smooth {
      a: Rc::clone(&self.root),
      b: Rc::clone(&o.root),
      k: k.max(0.) as f64,
      kind,
      max,
    })
  }

  pub(crate) fn abs(&self) -> Self {
    Self::new(Node::Abs(match &*self.root {
      Node::Neg(n) => Rc::clone(n),
      _ => Rc::clone(&self.root),
    }))
  }

  pub(crate) fn xor(&self, o: &Self) -> Self {
    self.min(o).max(&self.max(o).neg())
  }

  /// `None` for a zero `normal`.
  pub(crate) fn fold(&self, normal: Vec2) -> Option<Self> {
    let n = V::new(normal.x as f64, normal.y as f64).try_normalize(1e-12)?;
    Some(Self::new(Node::Fold(Rc::clone(&self.root), n)))
  }

  pub(crate) fn elongate(&self, h: Vec2) -> Self {
    Self::new(Node::Elongate(
      Rc::clone(&self.root),
      V::new(h.x.abs() as f64, h.y.abs() as f64),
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
    let loops = self.trace_loops(angle_tol_radians, crease_degrees, &trace::DEFAULT_OPTS)?;
    Ok(loops_to_path(loops.into_iter().map(|l| (l.pts, l.anchors))))
  }

  pub(crate) fn trace_loops(
    &self,
    angle_tol_radians: f32,
    crease_degrees: f32,
    opts: &trace::Opts,
  ) -> Result<Vec<trace::Loop>, ErrorStack> {
    let fail = |msg: String| ErrorStack::new(format!("sdf_to_path: {msg}"));
    let at = |p: V| format!("({:.4}, {:.4})", p.x, p.y);
    let bounds = self.root.sublevel(0.).ok_or_else(|| {
      fail(
        "the field's inside is unbounded (it is a complement such as `-f`), so it has no closed \
         outline; intersect it with a bounded shape first"
          .to_owned(),
      )
    })?;
    trace::trace(
      &self.root,
      bounds,
      angle_tol_radians as f64,
      crease_degrees as f64,
      opts,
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
    })
  }

  /// Newton-projects `p` onto the zero set; `p` itself when that does not reduce `|f|`.
  pub(crate) fn project(&self, p: Vec2) -> Vec2 {
    let start = V::new(p.x as f64, p.y as f64);
    let (mut x, mut s) = (start, self.root.eval(start));
    let d0 = s.d.abs();
    for _ in 0..4 {
      let g2 = s.g.norm_squared();
      if s.d.abs() <= 1e-10 * (1. + x.norm()) || g2 < 1e-24 {
        break;
      }
      x -= s.g * (s.d / g2);
      s = self.root.eval(x);
    }
    if s.d.abs() > d0 {
      return p;
    }
    Vec2::new(x.x as f32, x.y as f32)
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
