//! Exact distance to a path's own segments. Each segment is cut into pieces monotone in x and y,
//! so a piece's box is its endpoints' box and a horizontal line crosses it at most once. Lines and
//! circular arcs then have closed forms; on Béziers (quadratics elevated to cubics) and elliptical
//! arcs every foot point is isolated before Newton polishes it, so a nearer one is never missed.

use std::{cell::Cell, hash::Hasher};

use bytemuck::{Pod, Zeroable};
use mesh::transfer::{Reader, Writer};

use super::{mix, Sample, V};
use crate::{
  builtins::trace_path::sample_path_subpaths,
  path::{FillRule, Path, PathSegment},
  ErrorStack, EvalCtx,
};

const LINE: u32 = 0;
const CIRCLE: u32 = 1;
const CUBIC: u32 = 2;
const ELLIPSE: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
struct Piece {
  kind: u32,
  /// Feature id of the tangent-continuous run this piece belongs to.
  run: u32,
  /// Feature ids of the start and end joints; a smooth joint takes the run's id.
  v0: u32,
  v1: u32,
  s: V,
  e: V,
  /// Line: `e - s`, `(1 / |e - s|², _)`. Circle: center, `(radius, _)`. Cubic: its control
  /// points. Ellipse: center, the axes `a`, `b` of `c + a cos θ + b sin θ`, `(θ0, θ1)`.
  p: [V; 4],
}

// four u32s then f64 pairs: no padding
unsafe impl Zeroable for Piece {}
unsafe impl Pod for Piece {}
unsafe impl mesh::transfer::Pod for Piece {}

fn cross(a: V, b: V) -> f64 {
  a.x * b.y - a.y * b.x
}

impl Piece {
  fn new(kind: u32, s: V, e: V, p: [V; 4]) -> Self {
    Piece {
      kind,
      run: 0,
      v0: 0,
      v1: 0,
      s,
      e,
      p,
    }
  }

  fn line(s: V, e: V) -> Self {
    let d = e - s;
    Self::new(
      LINE,
      s,
      e,
      [d, V::new(1. / d.norm_squared(), 0.), V::zeros(), V::zeros()],
    )
  }

  fn lo(&self) -> V {
    self.s.inf(&self.e)
  }

  fn hi(&self) -> V {
    self.s.sup(&self.e)
  }

  /// Position and first two derivatives of a curved piece at `u ∈ [0, 1]`.
  fn eval3(&self, u: f64) -> (V, V, V) {
    let p = &self.p;
    if self.kind == CUBIC {
      let v = 1. - u;
      let (d0, d1, d2) = (p[1] - p[0], p[2] - p[1], p[3] - p[2]);
      (
        p[0] * (v * v * v) + p[1] * (3. * v * v * u) + p[2] * (3. * v * u * u) + p[3] * (u * u * u),
        (d0 * (v * v) + d1 * (2. * v * u) + d2 * (u * u)) * 3.,
        ((d1 - d0) * v + (d2 - d1) * u) * 6.,
      )
    } else {
      let span = p[3].y - p[3].x;
      let (sin, cos) = (p[3].x + span * u).sin_cos();
      (
        p[0] + p[1] * cos + p[2] * sin,
        (p[2] * cos - p[1] * sin) * span,
        -(p[1] * cos + p[2] * sin) * (span * span),
      )
    }
  }

  /// A cubic as `a u³ + b u² + c u + d`, for Horner evaluation in tight loops.
  fn power_basis(&self) -> [V; 4] {
    let p = &self.p;
    [
      p[3] - p[0] + (p[1] - p[2]) * 3.,
      (p[0] + p[2]) * 3. - p[1] * 6.,
      (p[1] - p[0]) * 3.,
      p[0],
    ]
  }

  /// An elliptical piece's position and first derivative at `u`.
  fn ellipse2(&self, u: f64) -> (V, V) {
    let p = &self.p;
    let span = p[3].y - p[3].x;
    let (sin, cos) = (p[3].x + span * u).sin_cos();
    (
      p[0] + p[1] * cos + p[2] * sin,
      (p[2] * cos - p[1] * sin) * span,
    )
  }

  fn nearer_end(&self, x: V) -> (f64, f64, V) {
    let (ds, de) = ((x - self.s).norm_squared(), (x - self.e).norm_squared());
    if ds <= de {
      (ds, 0., self.s)
    } else {
      (de, 1., self.e)
    }
  }

  /// `(squared distance, u, foot point)`; `u` is exactly 0 or 1 at an end.
  fn closest(&self, x: V) -> (f64, f64, V) {
    match self.kind {
      LINE => {
        let h = ((x - self.s).dot(&self.p[0]) * self.p[1].x).clamp(0., 1.);
        let q = self.s + self.p[0] * h;
        ((x - q).norm_squared(), h, q)
      }
      CIRCLE => {
        let (c, w) = (self.p[0], x - self.p[0]);
        let (a, b) = (self.s - c, self.e - c);
        let turn = cross(a, b);
        let wn = w.norm();
        if turn != 0. && wn > 0. && cross(a, w) * turn >= 0. && cross(w, b) * turn >= 0. {
          let q = c + w * (self.p[1].x / wn);
          return ((x - q).norm_squared(), 0.5, q);
        }
        self.nearer_end(x)
      }
      _ => {
        let mut best = self.nearer_end(x);
        if self.kind == CUBIC {
          self.cubic_feet(x, self.p, 0., 1., 0, &mut best);
        } else {
          self.ellipse_feet(x, &mut best);
        }
        best
      }
    }
  }

  /// Folds into `best` every interior foot point of the cubic part `q` (over `[u0, u1]` of this
  /// piece) on `x`: the zeros of `g = (B - x) · B'` where it turns from negative to positive. `g`
  /// is a quintic whose Bernstein coefficients bound its zeros by their sign changes, so parts
  /// with several are halved until each holds at most one.
  fn cubic_feet(&self, x: V, q: [V; 4], u0: f64, u1: f64, depth: u32, best: &mut (f64, f64, V)) {
    let a = q.map(|p| p - x);
    let b = [q[1] - q[0], q[2] - q[1], q[3] - q[2]];
    let c = [
      a[0].dot(&b[0]),
      (3. * a[1].dot(&b[0]) + 2. * a[0].dot(&b[1])) / 5.,
      (3. * a[2].dot(&b[0]) + 6. * a[1].dot(&b[1]) + a[0].dot(&b[2])) / 10.,
      (a[3].dot(&b[0]) + 6. * a[2].dot(&b[1]) + 3. * a[1].dot(&b[2])) / 10.,
      (2. * a[3].dot(&b[1]) + 3. * a[2].dot(&b[2])) / 5.,
      a[3].dot(&b[2]),
    ];
    let (mut changes, mut first, mut last) = (0, 0., 0.);
    for &v in c.iter().filter(|&&v| v != 0.) {
      changes += (last * v < 0.) as u32;
      if first == 0. {
        first = v;
      }
      last = v;
    }
    if changes == 0 || changes == 1 && first > 0. {
      return;
    }
    let mut consider = |u: f64| {
      let q = self.eval3(u).0;
      let d2 = (x - q).norm_squared();
      if d2 < best.0 {
        *best = (d2, u, q);
      }
    };
    if changes == 1 {
      // the outer coefficients approximate `g` at the part's ends
      let guess = u0 + (u1 - u0) * first / (first - last);
      let [a, b, c, d] = self.power_basis();
      consider(bracketed_root(
        |u| {
          let w = ((a * u + b) * u + c) * u + d - x;
          let d1 = (a * (3. * u) + b * 2.) * u + c;
          let d2 = a * (6. * u) + b * 2.;
          (w.dot(&d1), d1.norm_squared() + w.dot(&d2))
        },
        u0,
        u1,
        guess,
      ));
      return;
    }
    let mid = 0.5 * (u0 + u1);
    // a zero exactly at the cut would vanish from both halves' coefficients
    consider(mid);
    if depth < 24 {
      let (l, r) = (cubic_part(q, 0., 0.5), cubic_part(q, 0.5, 1.));
      self.cubic_feet(x, l, u0, mid, depth + 1, best);
      self.cubic_feet(x, r, mid, u1, depth + 1, best);
    }
  }

  /// [`Self::cubic_feet`] for an elliptical piece, whose `g` is a trig polynomial
  /// `α sin θ + β cos θ + γ sin 2θ + δ cos 2θ`: an interval is searched only while the bound on
  /// `g'` leaves room for a zero in it.
  fn ellipse_feet(&self, x: V, best: &mut (f64, f64, V)) {
    let [c, a, b, th] = self.p;
    let w = c - x;
    let (al, be, ga, de) = (
      -w.dot(&a),
      w.dot(&b),
      0.5 * (b.norm_squared() - a.norm_squared()),
      a.dot(&b),
    );
    let g = |t: f64| {
      let ((s, c), (s2, c2)) = (t.sin_cos(), (2. * t).sin_cos());
      (
        al * s + be * c + ga * s2 + de * c2,
        al * c - be * s + 2. * (ga * c2 - de * s2),
      )
    };
    // bounds on `|g'|` and `|g''|`
    let lip = al.abs() + be.abs() + 2. * (ga.abs() + de.abs());
    let lip2 = al.abs() + be.abs() + 4. * (ga.abs() + de.abs());
    let mut consider = |t: f64| {
      let u = (t - th.x) / (th.y - th.x);
      let q = self.eval3(u).0;
      let d2 = (x - q).norm_squared();
      if d2 < best.0 {
        *best = (d2, u, q);
      }
    };
    let (lo, hi) = (th.x.min(th.y), th.x.max(th.y));
    let mut stack = [(0f64, 0f64, 0f64, 0f64); 64];
    stack[0] = (lo, g(lo).0, hi, g(hi).0);
    let mut sp = 1usize;
    while sp > 0 {
      sp -= 1;
      let (ta, ga_, tb, gb) = stack[sp];
      let (tm, w) = (0.5 * (ta + tb), tb - ta);
      let (gm, dm) = g(tm);
      // `g` is monotone here, so it has at most the one zero its end signs show
      if dm.abs() > lip2 * 0.5 * w || w < 1e-9 * (1. + hi.abs()) || sp + 2 > stack.len() {
        if ga_ == 0. {
          consider(ta);
        }
        if gb == 0. {
          consider(tb);
        }
        if ga_ < 0. && gb > 0. {
          consider(bracketed_root(g, ta, tb, ta + w * ga_ / (ga_ - gb)));
        }
      } else if (ga_ > 0.) != (gb > 0.) || ga_.abs() + gb.abs() <= lip * w {
        // a zero exactly at the cut can sit on the shared endpoint of both halves
        if gm == 0. {
          consider(tm);
        }
        stack[sp] = (ta, ga_, tm, gm);
        stack[sp + 1] = (tm, gm, tb, gb);
        sp += 2;
      }
    }
  }

  /// Direction of travel at `u` (`q` its point), for normals on the outline itself.
  fn tangent(&self, u: f64, q: V) -> V {
    match self.kind {
      LINE => self.p[0],
      CIRCLE => {
        let r = q - self.p[0];
        V::new(-r.y, r.x) * cross(self.s - self.p[0], self.e - self.p[0]).signum()
      }
      _ => {
        let d = self.eval3(u).1;
        if d.norm_squared() > 1e-24 || self.kind != CUBIC {
          return d;
        }
        // a cusp end: the curve leaves along the first control leg that has a length
        let p = &self.p;
        let legs = if u < 0.5 {
          [p[1] - p[0], p[2] - p[0], p[3] - p[0]]
        } else {
          [p[3] - p[2], p[3] - p[1], p[3] - p[0]]
        };
        legs
          .into_iter()
          .find(|l| l.norm_squared() > 1e-24)
          .unwrap_or(d)
      }
    }
  }

  /// The piece's x where it crosses height `y`, which lies within its y span.
  fn x_at(&self, y: f64) -> f64 {
    match self.kind {
      LINE => self.s.x + (y - self.s.y) / self.p[0].y * self.p[0].x,
      CIRCLE => {
        let (c, r) = (self.p[0], self.p[1].x);
        let dx = (r * r - (y - c.y) * (y - c.y)).max(0.).sqrt();
        if self.s.x + self.e.x >= 2. * c.x {
          c.x + dx
        } else {
          c.x - dx
        }
      }
      _ => {
        let up = self.e.y > self.s.y;
        let (mut lo, mut hi) = (0., 1.);
        let mut u = ((y - self.s.y) / (self.e.y - self.s.y)).clamp(0., 1.);
        let pb = (self.kind == CUBIC).then(|| self.power_basis());
        let at = |u: f64| match pb {
          Some([a, b, c, d]) => (
            ((a * u + b) * u + c) * u + d,
            (a * (3. * u) + b * 2.) * u + c,
          ),
          None => self.ellipse2(u),
        };
        for _ in 0..60 {
          let (q, d1) = at(u);
          let f = q.y - y;
          if (f > 0.) == up {
            hi = u;
          } else {
            lo = u;
          }
          let next = u - f / d1.y;
          let next = if next > lo && next < hi {
            next
          } else {
            0.5 * (lo + hi)
          };
          if (next - u).abs() <= 1e-14 {
            return q.x;
          }
          u = next;
        }
        at(u).0.x
      }
    }
  }
}

/// Zero of `g` (value, slope) in `[lo, hi]`, where it rises from negative to positive: Newton from
/// `u`, bisecting whenever a step leaves the bracket.
fn bracketed_root(g: impl Fn(f64) -> (f64, f64), mut lo: f64, mut hi: f64, u: f64) -> f64 {
  // strictly inside: at a cusp end `g` is exactly zero without being the minimum
  let pad = 1e-3 * (hi - lo);
  let mut u = u.clamp(lo + pad, hi - pad);
  for _ in 0..80 {
    let (gu, du) = g(u);
    if gu < 0. {
      lo = u;
    } else {
      hi = u;
    }
    let next = u - gu / du;
    let next = if next > lo && next < hi {
      next
    } else {
      0.5 * (lo + hi)
    };
    // the distance is stationary here, so its error is only quadratic in this tolerance
    if (next - u).abs() <= 1e-10 * (1. + u.abs()) {
      return next;
    }
    u = next;
  }
  u
}

fn to_v(p: crate::Vec2) -> V {
  V::new(p.x as f64, p.y as f64)
}

/// Roots of `a t² + b t + c` strictly inside `(0, 1)`.
fn unit_roots(a: f64, b: f64, c: f64, out: &mut Vec<f64>) {
  let mut push = |t: f64| {
    if t > 1e-9 && t < 1. - 1e-9 {
      out.push(t)
    }
  };
  let scale = a.abs().max(b.abs()).max(c.abs());
  if a.abs() <= 1e-12 * scale {
    if b != 0. {
      push(-c / b);
    }
    return;
  }
  let disc = b * b - 4. * a * c;
  if disc >= 0. {
    let q = -0.5 * (b + disc.sqrt().copysign(b));
    push(q / a);
    if q != 0. {
      push(c / q);
    }
  }
}

/// The sub-curve of cubic `p` over `[t0, t1]`.
fn cubic_part(p: [V; 4], t0: f64, t1: f64) -> [V; 4] {
  let at = |t: f64| {
    let v = 1. - t;
    p[0] * (v * v * v) + p[1] * (3. * v * v * t) + p[2] * (3. * v * t * t) + p[3] * (t * t * t)
  };
  let d = |t: f64| {
    let v = 1. - t;
    ((p[1] - p[0]) * (v * v) + (p[2] - p[1]) * (2. * v * t) + (p[3] - p[2]) * (t * t)) * 3.
  };
  let (a, b, h) = (at(t0), at(t1), (t1 - t0) / 3.);
  [a, a + d(t0) * h, b - d(t1) * h, b]
}

/// Appends `seg`, starting from `s`, as monotone pieces. Chaining every start to the previous end
/// keeps joints exact: an arc's own start is recomputed with trig and misses by an ulp, which
/// would make a ray through the joint count it twice.
fn push_segment(seg: &PathSegment, s: V, out: &mut Vec<Piece>) {
  let e = to_v(seg.end());
  let start = out.len();
  match *seg {
    PathSegment::Line { .. } => {
      if (e - s).norm_squared() > 0. {
        out.push(Piece::line(s, e));
      }
    }
    PathSegment::Quadratic { ctrl, .. } => {
      let c = to_v(ctrl);
      push_cubic(
        [s, s + (c - s) * (2. / 3.), e + (c - e) * (2. / 3.), e],
        out,
      );
    }
    PathSegment::Cubic { ctrl1, ctrl2, .. } => push_cubic([s, to_v(ctrl1), to_v(ctrl2), e], out),
    PathSegment::Arc {
      center,
      rx,
      ry,
      cos_phi,
      sin_phi,
      theta_start,
      theta_delta,
      ..
    } => {
      let (c, rx, ry) = (to_v(center), rx as f64, ry as f64);
      let (cos, sin) = (cos_phi as f64, sin_phi as f64);
      let (a, b) = (V::new(cos * rx, sin * rx), V::new(-sin * ry, cos * ry));
      let (t0, dt) = (theta_start as f64, theta_delta as f64);
      let (lo, hi) = (t0.min(t0 + dt), t0.max(t0 + dt));
      let mut ts = vec![lo, hi];
      for base in [b.x.atan2(a.x), b.y.atan2(a.y)] {
        let k0 = ((lo - base) / std::f64::consts::PI).ceil() as i64;
        let k1 = ((hi - base) / std::f64::consts::PI).floor() as i64;
        ts.extend(
          (k0..=k1)
            .map(|k| base + k as f64 * std::f64::consts::PI)
            .filter(|&t| t > lo + 1e-9 && t < hi - 1e-9),
        );
      }
      ts.sort_by(|x, y| x.total_cmp(y));
      if dt < 0. {
        ts.reverse();
      }
      let circle = (rx - ry).abs() <= 1e-6 * rx.max(ry);
      let at = |t: f64| c + a * t.cos() + b * t.sin();
      for w in ts.windows(2) {
        let (ps, pe) = (at(w[0]), at(w[1]));
        out.push(if circle {
          let r = V::new(0.5 * (rx + ry), 0.);
          Piece::new(CIRCLE, ps, pe, [c, r, V::zeros(), V::zeros()])
        } else {
          Piece::new(ELLIPSE, ps, pe, [c, a, b, V::new(w[0], w[1])])
        });
      }
    }
  }
  // pin the ends to the segment's own, so joints between segments coincide exactly
  if out.len() > start {
    out[start].s = s;
    let last = out.len() - 1;
    out[last].e = e;
    if out[start].kind == CUBIC {
      out[start].p[0] = s;
    }
    if out[last].kind == CUBIC {
      out[last].p[3] = e;
    }
  }
}

fn push_cubic(p: [V; 4], out: &mut Vec<Piece>) {
  let (d0, d1, d2) = (p[1] - p[0], p[2] - p[1], p[3] - p[2]);
  // derivative / 3 = a t² + b t + c
  let (a, b, c) = (d0 - d1 * 2. + d2, (d1 - d0) * 2., d0);
  let mut ts = vec![0., 1.];
  unit_roots(a.x, b.x, c.x, &mut ts);
  unit_roots(a.y, b.y, c.y, &mut ts);
  unit_roots(-cross(a, b), 2. * cross(c, a), cross(c, b), &mut ts);
  ts.sort_by(|x, y| x.total_cmp(y));
  ts.dedup_by(|x, y| *x - *y < 1e-9);
  let mut prev: Option<V> = None;
  for w in ts.windows(2) {
    let mut q = cubic_part(p, w[0], w[1]);
    if let Some(end) = prev {
      q[0] = end;
    }
    prev = Some(q[3]);
    if (q[3] - q[0]).norm_squared() > 0. {
      out.push(Piece::new(CUBIC, q[0], q[3], q));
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

/// Children at `left` and `left + 1`; `left == 0` marks a leaf over pieces `start..end`.
#[derive(Clone, Copy)]
struct BvhNode {
  lo: V,
  hi: V,
  start: u32,
  end: u32,
  left: u32,
}

const BVH_LEAF: usize = 4;

fn build_bvh(pieces: &[Piece]) -> Vec<BvhNode> {
  fn go(pieces: &[Piece], start: usize, end: usize, ix: usize, out: &mut Vec<BvhNode>) {
    let (lo, hi) = pieces[start..end]
      .iter()
      .fold((pieces[start].lo(), pieces[start].hi()), |(lo, hi), p| {
        (lo.inf(&p.lo()), hi.sup(&p.hi()))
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
      go(pieces, start, mid, left, out);
      go(pieces, mid, end, left + 1, out);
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
  go(pieces, 0, pieces.len(), 0, &mut out);
  out
}

thread_local! {
  static NEXT_LEAF_ID: Cell<u64> = const { Cell::new(1) };
}

/// Nearest piece as `(squared distance, piece, u, foot point)`.
type Hit = (f64, usize, f64, V);

/// Exact distance to a path, signed by its fill rule. Open subpaths add unsigned distance only.
pub(crate) struct Leaf {
  /// Pieces of closed subpaths occupy `..n_closed`.
  pieces: Vec<Piece>,
  n_closed: usize,
  fill: FillRule,
  pub(super) lo: V,
  pub(super) hi: V,
  /// Over piece index ranges, which follow path order and so stay spatially tight.
  bvh: Vec<BvhNode>,
  /// Closed-subpath pieces spanning each of `n_rows` horizontal bands of height `row_h`.
  rows: Buckets,
  row_h: f64,
  id: u64,
  pub(super) content: u64,
}

impl Leaf {
  pub(super) fn encode(&self, w: &mut Writer) {
    w.slice(&self.pieces);
    w.pod([self.n_closed as u32, self.fill.to_clipper2_u32()]);
    w.pod([self.lo, self.hi]);
    w.pod(self.row_h);
    self.rows.encode(w);
    w.pod(self.content);
  }

  pub(super) fn decode(r: &mut Reader) -> Self {
    let pieces: Vec<Piece> = r.vec();
    let [n_closed, fill] = r.pod::<[u32; 2]>();
    let [lo, hi] = r.pod();
    Leaf {
      bvh: build_bvh(&pieces),
      pieces,
      n_closed: n_closed as usize,
      fill: FillRule::from_clipper2_u32(fill).unwrap(),
      lo,
      hi,
      row_h: r.pod(),
      rows: Buckets::decode(r),
      id: NEXT_LEAF_ID.with(|c| c.replace(c.get() + 1)),
      content: r.pod(),
    }
  }

  /// A concrete path keeps its exact segments; a lazy one is flattened at `curve_angle_radians`.
  pub(super) fn from_path(
    path: &Path,
    fill: FillRule,
    curve_angle_radians: f32,
    ctx: &EvalCtx,
  ) -> Result<Option<Self>, ErrorStack> {
    let loops: Vec<(Vec<Piece>, bool)> = if path.first_lazy_name().is_none() {
      path
        .leaves()
        .into_iter()
        .map(|sp| {
          let (mut pieces, first) = (Vec::new(), to_v(sp.start));
          for seg in sp.segments.iter() {
            push_segment(
              seg,
              pieces.last().map_or(first, |p: &Piece| p.e),
              &mut pieces,
            );
          }
          if let Some(last) = pieces
            .last()
            .map(|p| p.e)
            .filter(|l| sp.closed && *l != first)
          {
            pieces.push(Piece::line(last, first));
          }
          (pieces, sp.closed)
        })
        .collect()
    } else {
      sample_path_subpaths(ctx, path, curve_angle_radians, 64, None)?
        .into_iter()
        .map(|(pts, closed)| {
          let mut pts: Vec<V> = pts.iter().map(|&p| to_v(p)).collect();
          pts.dedup_by(|a, b| (*a - *b).norm() <= 1e-12);
          if closed && pts.len() > 1 && (pts[0] - pts[pts.len() - 1]).norm() <= 1e-12 {
            pts.pop();
          }
          if pts.len() < 2 {
            return (Vec::new(), closed);
          }
          let n = if closed { pts.len() } else { pts.len() - 1 };
          let pieces = (0..n).map(|i| Piece::line(pts[i], pts[(i + 1) % pts.len()]));
          (pieces.collect(), closed)
        })
        .collect()
    };
    Ok(Self::new(loops, fill))
  }

  fn new(mut loops: Vec<(Vec<Piece>, bool)>, fill: FillRule) -> Option<Self> {
    loops.retain(|(p, closed)| !p.is_empty() && !(*closed && p.len() < 2));
    loops.sort_by_key(|(_, closed)| !closed);
    let total: usize = loops.iter().map(|(p, _)| p.len()).sum();
    if total == 0 {
      return None;
    }
    // ids: joint `i` (where piece `i` starts) is `i`, run `r` is `total + r`, and the far end of an
    // open subpath starting at piece `b` is `2 * total + b`
    let total = total as u32;
    let mut pieces: Vec<Piece> = Vec::new();
    let mut n_closed = 0;
    for (mut ps, closed) in loops {
      let base = pieces.len() as u32;
      let m = ps.len();
      let smooth = |a: &Piece, b: &Piece| {
        let (ta, tb) = (a.tangent(1., a.e), b.tangent(0., b.s));
        ta.dot(&tb) > 0. && cross(ta, tb).abs() <= 1e-4 * ta.norm() * tb.norm()
      };
      let joint_smooth: Vec<bool> = (0..m)
        .map(|k| (k > 0 || closed) && smooth(&ps[(k + m - 1) % m], &ps[k]))
        .collect();
      let mut run = base;
      for k in 0..m {
        if !joint_smooth[k] || k == 0 {
          run = base + k as u32;
        }
        ps[k].run = total + run;
      }
      if closed && joint_smooth[0] {
        let last = ps[m - 1].run;
        ps.iter_mut()
          .filter(|p| p.run == last)
          .for_each(|p| p.run = total + base);
      }
      for k in 0..m {
        let joint = |k: usize| {
          if joint_smooth[k % m] {
            ps[k % m].run
          } else {
            base + (k % m) as u32
          }
        };
        let v1 = if k + 1 == m && !closed {
          2 * total + base
        } else {
          joint(k + 1)
        };
        (ps[k].v0, ps[k].v1) = (joint(k), v1);
      }
      pieces.extend(ps);
      if closed {
        n_closed = pieces.len();
      }
    }
    let (mut lo, mut hi) = (pieces[0].lo(), pieces[0].hi());
    for p in &pieces {
      lo = lo.inf(&p.lo());
      hi = hi.sup(&p.hi());
    }
    let n_rows = n_closed.clamp(1, 4096);
    let row_h = ((hi.y - lo.y) / n_rows as f64).max(1e-12);
    let row = |y: f64| (((y - lo.y) / row_h).floor().max(0.) as usize).min(n_rows - 1);
    let rows = Buckets::build(n_rows, |put| {
      for (i, p) in pieces[..n_closed].iter().enumerate() {
        for r in row(p.lo().y)..=row(p.hi().y) {
          put(r, i as u32);
        }
      }
    });
    let mut hasher = fxhash::FxHasher::default();
    hasher.write_u8(fill as u8);
    hasher.write_usize(n_closed);
    hasher.write(bytemuck::cast_slice(&pieces));
    Some(Self {
      bvh: build_bvh(&pieces),
      pieces,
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

  pub(super) fn bytes(&self) -> usize {
    self.pieces.len() * std::mem::size_of::<Piece>()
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
      let pc = &self.pieces[i as usize];
      if (pc.s.y > p.y) != (pc.e.y > p.y)
        && (p.x < pc.s.x.min(pc.e.x) || p.x < pc.s.x.max(pc.e.x) && p.x < pc.x_at(p.y))
      {
        winding += if pc.e.y > pc.s.y { 1 } else { -1 };
      }
    }
    self.fill.accepts(winding)
  }

  /// The nearest piece closer than `sqrt(bound)`; piece `usize::MAX` when there is none.
  fn nearest_within(&self, p: V, bound: f64) -> Hit {
    let box_d2 = |lo: V, hi: V| (lo - p).sup(&(p - hi)).sup(&V::zeros()).norm_squared();
    let mut best: Hit = (bound, usize::MAX, 0., p);
    // the BVH is balanced, so its depth stays under 32
    let mut stack = [0u32; 48];
    let mut sp = 1;
    while sp > 0 {
      sp -= 1;
      let node = &self.bvh[stack[sp] as usize];
      if box_d2(node.lo, node.hi) >= best.0 {
        continue;
      }
      if node.left == 0 {
        for i in node.start as usize..node.end as usize {
          let pc = &self.pieces[i];
          if pc.kind != LINE && box_d2(pc.lo(), pc.hi()) >= best.0 {
            continue;
          }
          let (d2, u, q) = pc.closest(p);
          if d2 < best.0 {
            best = (d2, i, u, q);
          }
        }
        continue;
      }
      let (l, r) = (node.left, node.left + 1);
      let dl = box_d2(self.bvh[l as usize].lo, self.bvh[l as usize].hi);
      let dr = box_d2(self.bvh[r as usize].lo, self.bvh[r as usize].hi);
      // nearer child on top
      let (near, far) = if dl <= dr { (l, r) } else { (r, l) };
      stack[sp] = far;
      stack[sp + 1] = near;
      sp += 2;
    }
    best
  }

  pub(super) fn eval_unless_above(&self, p: V, sign: f64, c: f64) -> Option<Sample> {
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

  pub(super) fn eval(&self, p: V) -> Sample {
    self.sample(p, self.inside(p), self.nearest_within(p, f64::INFINITY))
  }

  fn sample(&self, p: V, inside: bool, (d2, i, u, q): Hit) -> Sample {
    let d = d2.sqrt();
    let s = if inside { -1. } else { 1. };
    let pc = &self.pieces[i];
    let g = if d > 1e-12 {
      (p - q) * (s / d)
    } else {
      let t = pc.tangent(u, q);
      let n = V::new(t.y, -t.x)
        .try_normalize(1e-12)
        .unwrap_or_else(V::zeros);
      let mut step = 1e-7 * (self.hi - self.lo).max().max(1e-12);
      let mut flipped = false;
      for _ in 0..6 {
        let probe = n * step;
        let a = self.inside(p + probe);
        let b = self.inside(p - probe);
        if a != b {
          flipped = a;
          break;
        }
        step *= 0.1;
      }
      if flipped {
        -n
      } else {
        n
      }
    };
    let local = if u <= 0. {
      pc.v0
    } else if u >= 1. {
      pc.v1
    } else {
      pc.run
    };
    Sample {
      d: s * d,
      g,
      feat: mix(self.id, local as u64),
    }
  }
}
